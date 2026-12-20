//! Captured second presses. The original 042E anchors each dash and the
//! preceding 043As give its rank. A burst of repeated 0412s in ARAL 07
//! plays the first accepted point once, including its original elevation.
use super::*;
use halcyon_protocol::{ActorResource, AttributeChange, GrantAbilityBody, ModifyCooldownBody};
use halcyon_sim::NativeItemStat;

type Row = (u8, usize, Message);

#[derive(Clone, Copy)]
struct Timer {
    slot: AbilitySlot,
    expected: ModifyCooldownBody,
}

impl Timer {
    fn read(self, message: &Message) -> Option<ModifyCooldownBody> {
        message
            .is(Opcode::ModifyCooldown)
            .then(|| ModifyCooldownBody::read_exact_or_padded(&message.body).unwrap())
            .filter(|cd| cd.owner == self.expected.owner && cd.key == self.expected.key)
    }

    fn messages(self, sent: &[Message]) -> impl Iterator<Item = ModifyCooldownBody> + '_ {
        sent.iter().filter_map(move |m| self.read(m))
    }
}

fn to_landing(room: &Room, [x, _, y]: [f32; 3]) -> f32 {
    let actor = room.world.entities.position(0);
    (actor.x - x).hypot(actor.y - y)
}

fn replay_press(
    room: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    witness: &mut mpsc::Receiver<Delivery>,
    sample: &[Row],
    motion: Option<&Row>,
    timer: Timer,
) {
    let (game, n, _) = sample[0];
    let ((_, _, origin), actions) = sample.split_last().unwrap();
    let pos = PositionBody::read_body(&origin.body).unwrap();
    room.world
        .entities
        .set_position(0, Position { x: pos.x, y: pos.y });
    let mut expected = Vec::new();
    for (index, (_, _, msg)) in actions.iter().enumerate() {
        if msg.is(Opcode::RequestPointAbility) {
            let reply = room.receive(0, 0, msg.clone()).unwrap();
            if index == 0 {
                assert_eq!(reply, std::slice::from_ref(msg), "{game} #{n}");
            } else {
                assert!(reply.is_empty(), "{game} #{n} repeat {index}");
            }
        } else {
            assert!(msg.is(Opcode::PlayPointAbility));
            let play = PlayPointAbilityBody::read_exact_or_padded(&msg.body).unwrap();
            assert_eq!(pos.actor, play.actor);
            expected.push((play.selector, play.coordinates));
        }
    }
    let closes = game != 0 || expected[0].0 == 6;
    let mut caster = Vec::new();
    for _ in 0..12 {
        let frames = advance(room, rx, 1);
        for cd in timer.messages(&frames) {
            assert_eq!(cd, timer.expected, "{game} #{n}");
            let ticks = (cd.value * TICK_HZ as f32).round() as u64;
            assert_eq!(
                room.world.actor_cooldowns(1).unwrap()[timer.slot as usize],
                room.world.tick + ticks,
                "{game} #{n} server timer"
            );
        }
        if let Some((_, _, m)) = motion
            && frames
                .iter()
                .any(|p| p.forced_move().is_some_and(|d| d.actor == 1500))
        {
            assert!(
                to_landing(room, m.forced_move().unwrap().destination) > 0.01,
                "{game} #{n} instant dash"
            );
        }
        caster.extend(frames);
    }
    let ally = std::iter::from_fn(|| witness.try_recv().ok())
        .flat_map(Delivery::into_records)
        .collect::<Vec<_>>();
    for sent in [caster, ally] {
        assert_eq!(
            timer.messages(&sent).count(),
            usize::from(closes),
            "{game} #{n} timer"
        );
        if let Some((g, k, m)) = motion {
            assert_eq!(game, *g);
            let original = m.forced_move().unwrap();
            assert_eq!(original.actor, pos.actor);
            let mut dashes = sent
                .iter()
                .filter_map(Message::forced_move)
                .filter(|d| d.actor == 1500);
            let dash = dashes
                .next()
                .unwrap_or_else(|| panic!("{game} #{k} missing dash"));
            assert!(dashes.next().is_none(), "{game} #{k} duplicate dash");
            assert_eq!(dash.mode, original.mode);
            near(dash.destination, original.destination);
            assert!(
                (dash.speed - original.speed).abs() < 0.001,
                "{game} #{k} {dash:?} vs {original:?}"
            );
            assert!(
                to_landing(room, original.destination) < 0.001,
                "{game} #{k} wrong landing"
            );
        }
        if closes {
            let play = sent
                .iter()
                .position(|m| m.is(Opcode::PlayPointAbility))
                .unwrap();
            let cooldown = sent.iter().position(|m| timer.read(m).is_some()).unwrap();
            assert!(play < cooldown, "{game} #{n} timer before play");
            let dash = sent
                .iter()
                .position(|m| m.forced_move().is_some_and(|d| d.actor == 1500));
            if let Some(dash) = dash {
                // Super Punch and Rally Rush close on launch. Arc Recursion
                // closes only after the final movement has reached its goal.
                assert_eq!(
                    dash < cooldown,
                    timer.slot == AbilitySlot::B,
                    "{game} #{n} timer order"
                );
            }
        }
        let plays = sent
            .iter()
            .filter(|m| m.is(Opcode::PlayPointAbility))
            .map(|m| PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap())
            .filter(|p| p.actor == 1500)
            .map(|p| (p.selector, p.coordinates))
            .collect::<Vec<_>>();
        assert_eq!(
            plays.len(),
            expected.len(),
            "{game} #{n} {plays:?} vs {expected:?}"
        );
        for ((selector, actual), &(button, recorded)) in plays.into_iter().zip(&expected) {
            assert_eq!(selector, button, "{game} #{n}");
            assert_eq!(actual[1].to_bits(), recorded[1].to_bits(), "{game} #{n}");
            near(actual, recorded);
        }
        assert!(
            !sent.iter().filter_map(ResourceChange::read).any(|r| {
                r.actor == 1500 && r.resource() == ActorResource::Energy && r.value < 0.
            }),
            "{game} #{n} charged twice"
        );
    }
    assert!(room.seats[0].native_abilities.catalog_cast.is_none());
}

#[tokio::test]
async fn recorded_recast_points_varya_keep_height_and_pay_once_on_both_connections() {
    replay_hero(EntityTemplate::Varya, 21);
}

#[tokio::test]
async fn recorded_recast_points_amael_keep_height_and_pay_once_on_both_connections() {
    replay_hero(EntityTemplate::Amael, 15);
}

#[tokio::test]
async fn recorded_recast_points_inara_keep_height_and_pay_once_on_both_connections() {
    replay_hero(EntityTemplate::Inara, 1);
}

fn replay_hero(selected: EntityTemplate, count: usize) {
    let (grants, actions): (Vec<_>, Vec<_>) = fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/recast_points.tsv"
    ))
    .partition(|(_, _, m)| m.is(Opcode::GrantAbility));
    assert_eq!(grants.len(), 16);
    let (timers, actions): (Vec<_>, Vec<_>) = actions
        .into_iter()
        .partition(|(_, _, m)| m.is(Opcode::ModifyCooldown));
    assert_eq!(timers.len(), 30);
    let (stats, actions): (Vec<_>, Vec<_>) = actions
        .into_iter()
        .partition(|(_, _, m)| m.is(Opcode::ModifyActorAttribute));
    assert_eq!(stats.len(), 2);
    let (moves, actions): (Vec<_>, Vec<_>) = actions
        .into_iter()
        .partition(|(_, _, m)| m.is(Opcode::AutoMoveTo));
    assert_eq!(moves.len(), 21);
    let mut moves = moves.iter();
    let mut samples = actions.split_inclusive(|(_, _, m)| m.is(Opcode::MoveToCorrection));
    let mut presses = 0;
    while let Some(sample) = samples.next() {
        let (game, n, _) = sample[0];
        let pos = PositionBody::read_body(&sample.last().unwrap().2.body).unwrap();
        let (hero, slot, primary, wait) = match (game, pos.actor) {
            (0, 1504) => (EntityTemplate::Varya, AbilitySlot::B, 4, 24),
            (7, 1502) => (EntityTemplate::Varya, AbilitySlot::B, 4, 4),
            (1, 1504) | (2, 1500) => (EntityTemplate::Amael, AbilitySlot::A, 0, 31),
            (2, 1503) => (EntityTemplate::Inara, AbilitySlot::C, 2, 15),
            other => panic!("{other:?}"),
        };
        if hero != selected {
            if game == 0 {
                samples.next().unwrap();
            }
            continue;
        }
        let mut expected = timers
            .iter()
            .find_map(|(g, k, m)| {
                let cd = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
                (*g == game && *k > n && cd.owner == pos.actor).then_some(cd)
            })
            .unwrap();
        expected.owner = 1500;
        let timer = Timer { slot, expected };
        let cdr = stats
            .iter()
            .filter_map(|(g, k, m)| {
                let attr = AttributeChange::read(m).unwrap();
                assert_eq!(
                    NativeItemStat::try_from(attr.index),
                    Ok(NativeItemStat::CooldownSpeed)
                );
                (*g == game && *k < n && attr.actor == pos.actor).then_some(attr.value)
            })
            .sum();
        let rank = grants
            .iter()
            .filter(|(g, k, m)| {
                let grant = GrantAbilityBody::read_exact_or_padded(&m.body).unwrap();
                *g == game
                    && *k < n
                    && grant.actor == pos.actor
                    && grant.operand == u32::from(primary)
            })
            .count() as u8;
        assert!(rank > 0, "{game} #{n}");
        aral(hero, |room, rx| {
            let mut ranks = [0; 3];
            ranks[slot as usize] = rank;
            room.world.entities.set_ability_ranks(0, ranks);
            room.world.entities.set_energy(0, 600.);
            room.world.entities[0].item_stats.cooldown = cdr;
            let mut witness = watch_from(room, 2);
            room.receive(
                0,
                0,
                RequestTargetAbilityBody {
                    target: u32::MAX,
                    selector: primary,
                }
                .encode_padded(),
            )
            .unwrap();
            let start = advance(room, rx, wait);
            assert_eq!(
                start
                    .iter()
                    .filter_map(ResourceChange::read)
                    .filter(|r| {
                        r.actor == 1500 && r.resource() == ActorResource::Energy && r.value < 0.
                    })
                    .count(),
                1,
                "{game} #{n} opening"
            );
            assert_eq!(
                timer.messages(&start).count(),
                0,
                "{game} #{n} opening timer"
            );
            while witness.try_recv().is_ok() {}
            let dash = (hero == EntityTemplate::Varya).then(|| moves.next().unwrap());
            replay_press(room, rx, &mut witness, sample, dash, timer);
            presses += 1;
            if game == 0 {
                let redash = samples.next().unwrap();
                assert_eq!(redash[0].0, 0);
                replay_press(room, rx, &mut witness, redash, moves.next(), timer);
                presses += 1;
            }
            assert!(room.world.actor_ability_recast_stage(1, slot).is_none());
        });
    }
    assert_eq!(presses, count);
    if selected == EntityTemplate::Varya {
        assert!(moves.next().is_none());
    }
}
