//! Nature's Wrath in ARAL 02. The first 0411 is reconstructed from
//! #17377. Inara's dash and Lance's Combat Roll are recorded requests.
use super::*;
use halcyon_protocol::{BuffChange, ModifyCooldownBody};
use std::collections::BTreeSet;

const LANCE: u32 = 1501;
const RINGO: u32 = 1505;
const DASH: u64 = 18;
const ROLL: u64 = 94;
const OPENING: usize = 17377;

fn trace() -> Samples {
    let mut f = primary_samples();
    f.extend(
        fixtures::indexed(include_str!(
            "../../../../modes/aral/fixtures/inara_rally.tsv"
        ))
        .map(|(game, n, m)| {
            assert_eq!(game, 2);
            (n, m)
        }),
    );
    f.extend(
        fixtures::indexed(include_str!(
            "../../../../modes/aral/fixtures/dash_projectiles.tsv"
        ))
        .filter(|(g, n, _)| *g == 2 && matches!(*n, 17608..=17616 | 17663 | 18318..=18324))
        .map(|(_, n, m)| (n, m)),
    );
    f
}

fn start(r: &mut Room, f: &Samples) -> (mpsc::Receiver<Delivery>, mpsc::Receiver<Delivery>) {
    let mut rx = lineup(r, f);
    let equip = EquippedTalent::read_body(&f[&2563].body).unwrap();
    assert_eq!((equip.actor, equip.level), (LANCE, 10));
    const ROLLOUT: &str = "Talent_Lance_Rollout";
    let talent = grant(&f[&2564]).unwrap();
    assert_eq!(
        Some(talent.prefix.definition),
        halcyon_data::talent_buff_definition(ROLLOUT)
    );
    r.world
        .set_named_talent(
            r.world.entities[1].id,
            Some((ROLLOUT, NonZeroU8::new(equip.level).unwrap())),
            GameData::builtin(),
        )
        .unwrap();
    let (_, ally) = take_scene(r, 1);
    r.world.tick = 30 * TICK_HZ;
    for (i, n) in [(CASTER, 17378), (5, 17424), (1, 17439)] {
        r.world.entities.set_position(i, correction(&f[&n]));
    }
    advance(r, &mut rx, 1);
    progression(r, f, OPENING);
    r.world
        .entities
        .set_ability_ranks(1, ranks(f, OPENING, LANCE));
    assert_eq!(level(f, OPENING, LANCE), 6);
    let play = PlayTargetAbilityBody::read_exact_or_padded(&f[&OPENING].body).unwrap();
    assert_eq!(
        (play.actor, play.selector, play.target),
        (INARA, 2, u32::MAX)
    );
    let request = RequestTargetAbilityBody {
        target: play.target,
        selector: play.selector,
    }
    .encode_padded();
    assert!(r.receive(CASTER, 0, request).unwrap().is_empty());
    (rx, ally)
}

fn rally(m: &Message) -> Option<BuffPrefix> {
    let b = grant(m)?.prefix;
    (b.source == INARA
        && matches!(
            Def::from_raw(b.definition),
            Some(
                Def::InaraCSpeedBoostControl | Def::InaraCHasDashAvailable | Def::InaraCSpeedBoost
            )
        ))
    .then_some(b)
}

fn check_open(sent: &[Message], f: &Samples) -> (u32, u32) {
    let first = sent
        .iter()
        .position(|m| ResourceChange::read(m).is_some_and(|c| c.actor == INARA && c.value < 0.))
        .unwrap();
    let cast = &sent[first..];
    let rows: Vec<_> = cast
        .iter()
        .take(12)
        .map(|m| (m.known_opcode(), grant(m).map(|g| g.prefix.definition)))
        .collect();
    assert!(cast.len() >= 6, "{rows:?}");
    for (i, n) in (17376..=17381).enumerate() {
        assert_eq!(cast[i].opcode, f[&n].opcode, "#{n} {rows:?}");
        check_mapped(&cast[i], &f[&n], |id| id, n);
    }
    let control = rally(&cast[4]).unwrap();
    let dash = rally(&cast[5]).unwrap();
    assert_ne!(control.instance, dash.instance);
    (control.instance, dash.instance)
}

fn check_dash(sent: &[Message], f: &Samples, window: u32) -> u32 {
    let first = sent
        .iter()
        .position(|m| {
            m.is(Opcode::PlayPointAbility)
                && PlayPointAbilityBody::read_body(&m.body).unwrap().actor == INARA
        })
        .unwrap();
    let rows: Vec<_> = sent[first..]
        .iter()
        .take(16)
        .map(|m| (m.known_opcode(), grant(m).map(|g| g.prefix.definition)))
        .collect();
    let mut projectile = None;
    for (i, n) in (17608..=17616).enumerate() {
        let m = &sent[first + i];
        let sample = &f[&n];
        assert_eq!(m.opcode, sample.opcode, "#{n}: {rows:?}");
        match m.known_opcode().unwrap() {
            Opcode::CancelBuff => {
                let b = m.buff_mutation().unwrap();
                let original = sample.buff_mutation().unwrap();
                assert_eq!(
                    original.instance,
                    grant(&f[&17381]).unwrap().prefix.instance
                );
                assert_eq!(
                    (b.target, b.instance, b.change),
                    (INARA, window, BuffChange::Cancel)
                );
            }
            Opcode::ModifyCooldown => {
                let body = |m: &Message| ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
                assert_eq!(body(m), body(sample));
            }
            Opcode::AutoMoveTo => {
                // The projected two-unit endpoint differs by one f32 step
                // per horizontal axis. Each speed must follow its own end.
                let origin = correction(&f[&17609]);
                let actual = m.forced_move().unwrap();
                let expected = sample.forced_move().unwrap();
                assert_eq!((actual.actor, actual.mode), (expected.actor, expected.mode));
                for i in [0, 2] {
                    assert!(
                        actual.destination[i]
                            .to_bits()
                            .abs_diff(expected.destination[i].to_bits())
                            <= 1
                    );
                }
                assert_eq!(actual.destination[1], expected.destination[1]);
                for motion in [actual, expected] {
                    let [x, h, y] = motion.destination;
                    assert_eq!(
                        motion.speed,
                        (x - origin.x).hypot(y - origin.y).hypot(h) / 0.2
                    );
                }
            }
            _ if tracked(sample).is_some() => {
                let mut wire = m.clone();
                wire.pad_transport_body();
                let fire = tracked(&wire).unwrap();
                let mut expected = tracked(sample).unwrap();
                expected.projectile = fire.projectile;
                assert_eq!(fire, expected);
                projectile = Some(fire.projectile);
            }
            _ => check_mapped(m, sample, |id| id, n),
        }
    }
    projectile.unwrap()
}

#[tokio::test]
async fn rush_closes_only_the_dash_window_and_rollout_leaves_the_moving_aura() {
    let f = trace();
    let shared = reserved_aral(Uuid::from_u128(0xb98d_3255));
    let r = &mut *shared.lock().unwrap();
    let (mut rx, mut ally) = start(r, &f);
    let mut pulses = f
        .iter()
        .filter(|(_, m)| rally(m).is_some_and(|b| b.definition == Def::InaraCSpeedBoost.as_raw()));
    let mut ids = BTreeSet::new();
    let mut flight = None;
    let mut window = 0;
    let mut finishes = 0;
    for tick in 0..=140 {
        if tick == DASH {
            assert_eq!(
                r.receive(CASTER, 0, f[&17606].clone()).unwrap(),
                [f[&17606].clone()]
            );
        }
        if tick == ROLL {
            r.world.entities.set_position(1, correction(&f[&18324]));
            assert_eq!(
                r.receive(1, 0, f[&18317].clone()).unwrap(),
                [f[&18317].clone()]
            );
        }
        let sent = advance(r, &mut rx, 1);
        let allied = std::iter::from_fn(|| ally.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect::<Vec<_>>();
        if tick == 0 {
            let (control, dash) = check_open(&sent, &f);
            assert_eq!(check_open(&allied, &f), (control, dash));
            window = dash;
        }
        if tick == DASH {
            let id = check_dash(&sent, &f, window);
            assert_eq!(check_dash(&allied, &f, window), id);
            flight = Some(id);
        }
        if tick == ROLL {
            let m = sent
                .iter()
                .find(|m| m.forced_move().is_some_and(|p| p.actor == LANCE))
                .unwrap();
            let actual = m.forced_move().unwrap();
            let sample = f[&18323].forced_move().unwrap();
            assert_eq!(
                (actual.actor, actual.mode, actual.destination),
                (sample.actor, sample.mode, sample.destination)
            );
            assert!(actual.speed.to_bits().abs_diff(sample.speed.to_bits()) <= 1);
        }
        if let Some(id) = flight {
            for (p, flag) in sent.iter().filter_map(|m| end(m, id)) {
                let (wanted, original_flag) =
                    end(&f[&17663], tracked(&f[&17614]).unwrap().projectile).unwrap();
                near(p, wanted);
                assert_eq!((tick, flag), (DASH + 6, original_flag));
                finishes += 1;
            }
        }
        assert!(sent.iter().all(no_override));
        assert!(
            !sent
                .iter()
                .filter_map(Message::buff_mutation)
                .any(|m| ids.contains(&m.instance))
        );
        assert!(
            !sent
                .iter()
                .filter_map(AttributeChange::read)
                .any(|c| matches!(c.actor, LANCE | INARA | RINGO)
                    && c.index == 18
                    && c.value.abs() == 2.5)
        );
        if tick == DASH {
            let motion = sent
                .iter()
                .position(|m| m.forced_move().is_some_and(|p| p.actor == INARA))
                .unwrap();
            let first = sent
                .iter()
                .position(|m| {
                    rally(m).is_some_and(|b| b.definition == Def::InaraCSpeedBoost.as_raw())
                })
                .unwrap();
            assert!(first > motion + 1);
        }
        let buffs = |ms: &[Message]| ms.iter().filter_map(rally).collect::<Vec<_>>();
        assert_eq!(buffs(&sent), buffs(&allied), "tick {tick}");
        let speed = sent
            .iter()
            .filter(|m| rally(m).is_some_and(|b| b.definition == Def::InaraCSpeedBoost.as_raw()))
            .collect::<Vec<_>>();
        let due = tick >= 2 && (tick - 2) % 4 == 0;
        let count = if !due {
            0
        } else if tick < ROLL + 8 {
            3
        } else {
            2
        };
        assert_eq!(
            speed.len(),
            count,
            "tick {tick}: {:?}, {:?}",
            buffs(&sent),
            [1, 3].map(|i| r.world.entities.position(i))
        );
        for m in speed {
            let (&n, sample) = pulses.next().unwrap();
            check_mapped(m, sample, |id| id, n);
            assert!(ids.insert(rally(m).unwrap().instance), "duplicate #{n}");
        }
    }
    assert!(pulses.next().is_none());
    assert_eq!((ids.len(), finishes), (95, 1));
}

fn by_slot(frames: &[Message]) -> Vec<BuffPrefix> {
    let mut active: Vec<_> = frames.iter().filter_map(rally).collect();
    active.sort_by_key(|b| (b.target, b.definition));
    active
}

fn no_override(m: &Message) -> bool {
    use halcyon_protocol::{ClearAbilityOverrideBody, OverrideAbilityBody};
    match m.known_opcode() {
        Some(Opcode::OverrideAbility) => {
            OverrideAbilityBody::read_exact_or_padded(&m.body)
                .unwrap()
                .actor
                != INARA
        }
        Some(Opcode::ClearAbilityOverride) => {
            ClearAbilityOverrideBody::read_exact_or_padded(&m.body)
                .unwrap()
                .actor
                != INARA
        }
        _ => true,
    }
}

#[derive(Clone, Copy, Debug)]
enum Join {
    Player,
    Observer,
    Recording,
}

fn resume(join: Join) {
    use crate::transport::recording::keyframe::Snapshot;
    let f = trace();
    let shared = reserved_aral(Uuid::from_u128(0xb98d_3255));
    let r = &mut *shared.lock().unwrap();
    let (mut rx, mut ally) = start(r, &f);
    let mut timeline = vec![];
    let mut slots = BTreeMap::new();
    let mut window = 0;
    for tick in 0..=278 {
        if tick == DASH {
            assert_eq!(
                r.receive(CASTER, 0, f[&17606].clone()).unwrap(),
                [f[&17606].clone()]
            );
        }
        let sent = advance(r, &mut rx, 1);
        while ally.try_recv().is_ok() {}
        if tick == 0 {
            window = check_open(&sent, &f).1;
        }
        for b in sent.iter().filter_map(rally) {
            let end = tick + (b.duration() * TICK_HZ as f32) as u64;
            slots.insert((b.target, b.definition), (end, b));
        }
        slots.retain(|_, (end, b)| *end > tick && !(b.instance == window && tick >= DASH));
        assert!(sent.iter().all(no_override));
        timeline.push((r.world.tick, sent));
        if !matches!(tick, 0 | 6 | 7 | DASH | 19 | 139 | 140 | 277 | 278) {
            continue;
        }
        let frames = match join {
            Join::Observer => {
                assert!(by_slot(&observer_join(r, Some(INARA))).is_empty());
                observer_join(r, None)
            }
            Join::Player => {
                let (scene, new_rx) = take_scene(r, CASTER);
                rx = new_rx;
                scene
            }
            Join::Recording => {
                Snapshot::capture(r, CASTER, r.world.tick).render_timeline(&timeline)
            }
        };
        assert!(frames.iter().all(no_override));
        let expected = slots
            .values()
            .map(|&(end, mut b)| {
                b.set_duration((end - tick) as f32 / TICK_HZ as f32);
                b
            })
            .collect::<Vec<_>>();
        assert_eq!(by_slot(&frames), expected, "{join:?} at {tick}");
        assert_eq!(
            slots.len(),
            match tick {
                0 => 2,
                6 | 7 => 5,
                DASH | 19 | 139 => 4,
                140 | 277 => 3,
                278 => 0,
                _ => unreachable!(),
            }
        );
    }
}

#[tokio::test]
async fn player_recovers_one_live_instance_per_pulsing_slot() {
    resume(Join::Player)
}

#[tokio::test]
async fn observer_recovers_only_declared_pulses_and_the_unused_button() {
    resume(Join::Observer)
}

#[tokio::test]
async fn seek_uses_the_latest_witnessed_pulse_and_the_original_button() {
    resume(Join::Recording)
}

#[tokio::test]
async fn unused_dash_expires_silently_and_begins_one_effective_cooldown() {
    let f = trace();
    let shared = reserved_aral(Uuid::from_u128(0xb98d_3255));
    let r = &mut *shared.lock().unwrap();
    let (mut rx, mut ally) = start(r, &f);
    let mut instances = BTreeSet::new();
    let original = ModifyCooldownBody::read_exact_or_padded(&f[&17612].body).unwrap();
    let mut cds = vec![];
    for tick in 0..=278 {
        let sent = advance(r, &mut rx, 1);
        while ally.try_recv().is_ok() {}
        assert!(sent.iter().all(no_override));
        instances.extend(sent.iter().filter_map(rally).map(|b| b.instance));
        assert!(
            !sent
                .iter()
                .filter_map(Message::buff_mutation)
                .any(|m| instances.contains(&m.instance))
        );
        cds.extend(
            sent.iter()
                .filter(|m| m.is(Opcode::ModifyCooldown))
                .map(|m| ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap())
                .filter(|b| b.owner == INARA && b.key == original.key)
                .map(|b| (tick, b)),
        );
        if matches!(tick, 199 | 200) {
            let (scene, next) = take_scene(r, CASTER);
            rx = next;
            let marker = by_slot(&scene)
                .into_iter()
                .find(|b| b.definition == Def::InaraCHasDashAvailable.as_raw());
            assert_eq!(marker.is_some(), tick == 199);
        }
    }
    assert_eq!(cds, [(200, original)]);
}
