//! ARAL 00 field lifetime, including a rank change while the sigil is active
//! and a field that outlives Lyra. Only the owner and actor handles change.
use super::*;
use halcyon_protocol::{BuffDefinition as Def, ModifyCooldownBody, VisibilityBody};

fn cooldown(m: &Message) -> Option<ModifyCooldownBody> {
    if !m.is(Opcode::ModifyCooldown) {
        return None;
    }
    let c = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
    (c.key == halcyon_data::fnv1a_32_const("Ability__Lyra__A")).then_some(c)
}

fn sigil(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    rank: u8,
    cdr: f32,
) -> (Vec<Message>, u32) {
    let f: BTreeMap<_, _> = fixtures::indexed(LYRA).map(|(_, i, m)| (i, m)).collect();
    let anchor = PositionBody::read_body(&f[&6023].body).unwrap();
    let p = Position {
        x: anchor.x,
        y: anchor.y,
    };
    r.world.entities.set_position(0, p);
    let expected = spawn(&f[&6137]).unwrap();
    for i in 1..6 {
        r.world.entities.set_position(
            i,
            if i == 1 {
                Position {
                    x: expected.position[0],
                    y: expected.position[2],
                }
            } else {
                Position { x: 50., y: 0. }
            },
        );
    }
    r.world.entities[0].item_stats.cooldown = cdr;
    r.world.entities.set_ability_ranks(0, [rank, 0, 0]);
    let request = &f[&6018];
    assert_eq!(
        r.receive(0, 0, request.clone()).unwrap(),
        std::slice::from_ref(request)
    );
    let mut sent = advance(r, rx, 15);
    assert!(sent.iter().any(|m| shots(m).is_some()));
    assert!(
        sent.iter()
            .filter_map(spawn)
            .all(|b| b.template != expected.template)
    );
    assert!(
        !sent
            .iter()
            .filter_map(grant)
            .any(|b| b.prefix.definition == Def::LyraSpiritFlameDetonateAvailable.as_raw())
    );
    let mut pending = vec![];
    r.ability_wire
        .resume_children(&r.world, &r.scene_views[0], Some(0), &mut pending);
    assert!(
        pending
            .iter()
            .filter_map(spawn)
            .all(|b| b.template != expected.template)
    );
    sent.extend(advance(r, rx, 1));
    let child = sent
        .iter()
        .filter_map(spawn)
        .find(|b| b.template == expected.template)
        .expect("landing at 0.2 + 0.6 s");
    assert_eq!(sent.iter().filter_map(cooldown).count(), 0);
    let masks = sent
        .iter()
        .filter(|m| m.is(Opcode::ModifyVisibility))
        .filter_map(|m| VisibilityBody::read_body(&m.body).ok())
        .filter(|b| b.actor == child.actor)
        .collect::<Vec<_>>();
    assert_eq!(masks.len(), 8);
    for mask in masks {
        let viewer = match mask.index {
            1 => 2,
            2 => 1,
            index => index,
        };
        let b = VisibilityBody::read_body(&f[&(6156 + usize::from(viewer))].body).unwrap();
        assert_eq!((mask.state, mask.masks), (b.state, b.masks));
    }
    (sent, child.actor)
}

fn expected_cd(index: usize) -> ModifyCooldownBody {
    let mut cd = fixtures::indexed(LYRA)
        .find_map(|(_, n, m)| if n == index { cooldown(&m) } else { None })
        .unwrap();
    cd.owner = 1500;
    cd
}

#[tokio::test]
async fn lyra_sigil_closes_once_at_detonation_or_depletion_using_the_final_rank() {
    for (rank, cdr, index) in [(1, 0.075, 6307), (2, 0.075, 13251), (3, 0.175, 77819)] {
        aral(EntityTemplate::Lyra, |r, rx| {
            let (start, id) = sigil(r, rx, rank, cdr);
            let marker = |def: Def| {
                start
                    .iter()
                    .filter_map(grant)
                    .find(|b| b.prefix.definition == def.as_raw())
                    .unwrap()
                    .prefix
                    .instance
            };
            let child_marker = marker(Def::LyraSpiritFlame);
            let available = marker(Def::LyraSpiritFlameDetonateAvailable);
            if rank == 1 {
                let recast = RequestTargetAbilityBody {
                    target: u32::MAX,
                    selector: 1,
                }
                .encode_padded();
                assert!(r.receive(0, 0, recast).unwrap().is_empty());
            } else if rank == 3 {
                r.world.entities.set_ability_ranks(0, [4, 0, 0]);
            }
            let sent = advance(r, rx, 4 * TICK_HZ);
            assert_eq!(
                sent.iter().filter_map(cooldown).collect::<Vec<_>>(),
                [expected_cd(index)]
            );
            let timer = sent.iter().position(|m| cooldown(m).is_some()).unwrap();
            for (n, actor, instance) in
                [(timer - 2, id, child_marker), (timer - 1, 1500, available)]
            {
                let end = sent[n].buff_mutation().unwrap();
                assert!(sent[n].is(Opcode::CancelBuff));
                assert_eq!((end.target, end.instance), (actor, instance));
            }
            let detonate = Message::ability_target_used(1500, u32::MAX, 1);
            assert_eq!(
                sent.iter().filter(|m| **m == detonate).count(),
                usize::from(rank == 1)
            );
            assert!(
                sent[timer + 1..]
                    .iter()
                    .any(|m| m.is(Opcode::DestroyEntity) && m.body.starts_with(&id.to_be_bytes()))
            );
            assert!(!sent.iter().any(|m| shots(m).is_some()));
        });
    }
}

#[tokio::test]
async fn lyra_sigil_persists_after_the_owners_death_without_a_second_timer() {
    aral(EntityTemplate::Lyra, |r, rx| {
        let (_, id) = sigil(r, rx, 2, 0.075);
        let pos = r.world.entities.position(0);
        r.world.entities.set_position(
            1,
            Position {
                x: pos.x - 1.,
                y: pos.y,
            },
        );
        r.world.entities.set_hp(0, 1.);
        r.world.command(2, halcyon_sim::Command::Attack(1)).unwrap();
        let mut sent = advance(r, rx, TICK_HZ);
        let death = sent
            .iter()
            .position(|m| m.is(Opcode::ActorDeath) && m.body.starts_with(&1500u32.to_be_bytes()))
            .expect("melee hit");
        assert_eq!(cooldown(&sent[death + 1]), Some(expected_cd(55186)));
        let reveal = grant(&sent[death + 2]).unwrap().prefix;
        assert_eq!(
            (reveal.target, reveal.definition),
            (1500, Def::Revealed.as_raw())
        );
        let mut snapshot = vec![];
        r.ability_wire
            .resume_children(&r.world, &r.scene_views[0], Some(0), &mut snapshot);
        assert!(snapshot.iter().filter_map(spawn).any(|c| c.actor == id));
        assert!(
            snapshot
                .iter()
                .filter_map(ResourceChange::read)
                .any(|change| change.actor == id && change.set_mode == 1)
        );
        assert!(
            !snapshot
                .iter()
                .filter_map(grant)
                .any(|b| b.prefix.definition == Def::LyraSpiritFlameDetonateAvailable.as_raw())
        );
        sent.extend(advance(r, rx, 12 * TICK_HZ));
        assert_eq!(sent.iter().filter_map(cooldown).count(), 1);
        assert!(
            sent[death..]
                .iter()
                .filter_map(ResourceChange::read)
                .any(|change| change.actor == id && change.value < 0.)
        );
        assert!(
            sent.iter()
                .any(|m| m.is(Opcode::DestroyEntity) && m.body.starts_with(&id.to_be_bytes()))
        );
    });
}
