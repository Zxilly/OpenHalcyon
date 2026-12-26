//! 8454884c #7094..7175. The enemy sees Blackfeather 1505 as 1500 in
//! this harness. Keep Rona at 1501 and compare the wire operands as bits.
use super::*;
use halcyon_protocol::{
    ActorResource, BuffDefinition as Def, ImpactBody, PlayTargetAbilityBody, StopActorBody,
};
use halcyon_sim::{BasicItem, Command};

const CASTER: u32 = 1500;
const RONA: u32 = 1501;

fn grant(message: &Message, def: Def, duration: u16) -> u32 {
    assert!(message.is(Opcode::ApplyBuffExtended));
    let Fields::BuffApplication(buff) = message.fields().unwrap() else {
        panic!("missing {def:?}")
    };
    let p = buff.prefix;
    assert_eq!(
        (p.target, p.source, p.definition, p.duration_bits),
        (RONA, CASTER, def.as_raw(), duration)
    );
    let extras = buff.extras.unwrap();
    assert_eq!((extras.stacks, extras.words), (3, [0; 4]));
    p.instance
}

fn focus(message: &Message) -> Option<f32> {
    let c = ResourceChange::read(message)?;
    (c.actor == CASTER && c.resource() == ActorResource::SecondaryResource).then_some(c.value)
}

#[tokio::test]
async fn moving_feint_pays_before_stop_and_returns_focus_before_vamp() {
    aral_with_opponent(
        EntityTemplate::Blackfeather,
        Some(EntityTemplate::Rona),
        |r, _| {
            r.world.entities.set_level(0, 4);
            r.world.entities.set_ability_ranks(0, [3, 1, 0]);
            // Purchases #1973..2015 and #2680..2717.
            for (seat, items) in [(0, &[505, 500][..]), (1, &[513, 477, 475][..])] {
                for &item in items {
                    equip_at_base(r, seat, BasicItem::from_template(item).unwrap());
                }
            }
            r.world.entities.set_hp(0, 500.);
            let mut enemy = watch_from(r, 1);
            r.visible[1].extend([1, 2]);
            r.world
                .command(1, Command::MoveTo(Position { x: 8., y: 4. }))
                .unwrap();
            advance(r, &mut enemy, 5);
            assert!(r.world.entities.movement_step(0, r.world.tick).is_some());
            r.receive(
                0,
                0,
                RequestTargetAbilityBody {
                    target: RONA,
                    selector: 0,
                }
                .encode_padded(),
            )
            .unwrap();
            let launch = advance(r, &mut enemy, 1);
            let debit = launch.iter().position(|m| focus(m).is_some()).unwrap();
            let start = &launch[debit..];
            assert!(!launch[..debit].iter().any(|m| m.is(Opcode::StopActor)));
            assert!(start[0].is(Opcode::ModifyActorResource));
            assert_eq!(focus(&start[0]), Some(-50.));
            assert!(start[1].is(Opcode::StopActor));
            assert_eq!(
                StopActorBody::read_with_padding(&start[1].body)
                    .unwrap()
                    .0
                    .actor,
                CASTER
            );
            assert!(start[2].is(Opcode::PlayTargetAbility));
            let play = PlayTargetAbilityBody::read_exact_or_padded(&start[2].body).unwrap();
            assert_eq!((play.actor, play.target, play.selector), (CASTER, RONA, 0));
            assert!(start[3].is(Opcode::MoveToCorrection));
            let dash = start
                .iter()
                .position(|m| m.forced_move().is_some_and(|d| d.actor == CASTER))
                .unwrap();
            assert_eq!(
                start.iter().position(|m| focus(m) == Some(1.)),
                Some(dash + 1)
            );

            let sent = advance(r, &mut enemy, 10);
            let hit = sent
                .iter()
                .position(|m| {
                    m.is(Opcode::HealthImpact)
                        && ImpactBody::read_body(&m.body)
                            .is_ok_and(|h| h.source == CASTER && h.target == RONA)
                })
                .unwrap();
            let contact = &sent[hit..];
            for (index, target, source, bits, word) in [
                (0, RONA, CASTER, 0xc354_2350, 15),
                (3, CASTER, u32::MAX, 0x41a9_b5da, 5),
            ] {
                assert!(contact[index].is(Opcode::HealthImpact));
                let h = ImpactBody::read_body(&contact[index].body).unwrap();
                assert_eq!(
                    (
                        h.target,
                        h.source,
                        h.operand.to_bits(),
                        h.word,
                        h.byte,
                        h.flag
                    ),
                    (target, source, bits, word, 0, 0)
                );
            }
            assert!(contact[1].is(Opcode::ModifyActorResource));
            assert_eq!(focus(&contact[1]), Some(10.));
            let rage = ResourceChange::read(&contact[2]).unwrap();
            assert_eq!(
                (rage.actor, rage.resource(), rage.value.to_bits()),
                (RONA, ActorResource::SecondaryResource, 0x40f3_7fb9)
            );
            let mark = grant(&contact[4], Def::BlackfeatherHeartThrob, 0x4700);
            let flash = grant(&contact[5], Def::BlackfeatherAImpactEffect, 0x2e66);
            assert_ne!(mark, flash);
            assert!(contact[6].is(Opcode::ApplyBuffCompact));
            assert!(contact[7].is(Opcode::ModifyCooldown));
            assert!(
                !sent
                    .iter()
                    .any(|m| m.buff_stack().is_some_and(|s| s.instance == mark))
            );
            assert_eq!(
                launch
                    .iter()
                    .chain(&sent)
                    .filter_map(focus)
                    .filter(|v| *v != 1.)
                    .collect::<Vec<_>>(),
                [-50., 10.]
            );
            for opening in late_openings(r) {
                let mut marks = opening.iter().filter_map(|m| match m.fields().ok()? {
                    Fields::BuffApplication(b) if b.prefix.instance == mark => Some((m, b)),
                    _ => None,
                });
                let (m, b) = marks.next().unwrap();
                assert!(m.is(Opcode::ApplyBuffExtended));
                assert_eq!(b.prefix.definition, Def::BlackfeatherHeartThrob.as_raw());
                assert_eq!(b.extras.unwrap().stacks, 3);
                assert!((6. ..7.).contains(&b.prefix.duration()));
                assert!(marks.next().is_none());
            }
        },
    );
}

#[tokio::test]
async fn ordinary_blackfeather_attacks_keep_the_compact_single_stack_and_weapon_word() {
    // 8454884c #7309. A fresh single stack uses the same seven-second clock.
    aral_with_opponent(
        EntityTemplate::Blackfeather,
        Some(EntityTemplate::Rona),
        |r, rx| {
            r.world.entities.set_position(1, Position { x: 1., y: 4. });
            r.world.command(1, Command::Attack(2)).unwrap();
            let sent = advance(r, rx, TICK_HZ);
            let weapon = sent
                .iter()
                .filter(|m| m.is(Opcode::HealthImpact))
                .filter_map(|m| ImpactBody::read_body(&m.body).ok())
                .find(|h| (h.source, h.target, h.byte) == (CASTER, RONA, 0))
                .unwrap();
            assert_eq!(weapon.word, 5);
            let (message, buff) = sent
                .iter()
                .find_map(|m| match m.fields().ok()? {
                    Fields::BuffApplication(b)
                        if b.prefix.definition == Def::BlackfeatherHeartThrob.as_raw() =>
                    {
                        Some((m, b))
                    }
                    _ => None,
                })
                .unwrap();
            assert!(message.is(Opcode::ApplyBuffCompact));
            assert_eq!(buff.prefix.duration_bits, 0x4700);
            assert!(buff.extras.is_none());
        },
    );
}
