//! Warrior cast payments, motion, contact and restoration across all four queues.
use super::*;
use measurements::{Step::*, actions};
use rank_delivery::rank_two;
use rank_transitions::{place, self_order};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Skill {
    LeoLeap,
    LeoRush,
    LeoEmpower,
    Bounce,
    Roll,
    Spire,
    Valkyrie,
    ValkyrieEdge,
    Flame,
    Chain,
    Dive,
    Jawbreaker,
    Punch,
    Taunt,
    Knockaway,
}
use Skill::*;

fn prepare(q: KnownQueue, skill: Skill) -> (Duel, usize) {
    let (hero, slot, distance, aim, ticks) = match skill {
        LeoLeap => ("Leo", B, 7.5, 12., 13),
        LeoRush => ("Leo", C, 6., 6., 18),
        LeoEmpower => ("Leo", C, 2., 3., 25),
        Bounce => ("Ozo", B, 2., 0., 12),
        Roll => ("Ozo", C, 3., 0., 35),
        Spire => ("Reim", A, 3., 3., 35),
        Valkyrie => ("Reim", C, 2., 2., 32),
        ValkyrieEdge => ("Reim", C, 2., 5., 32),
        Flame => ("Shin", A, 6., 8., 22),
        Chain => ("Shin", B, 6., 6., 20),
        Dive => ("Shin", C, 6., 7., 25),
        Jawbreaker => ("Tony", A, 3.5, 0., 6),
        Punch => ("Tony", A, 3.5, 3.5, 20),
        Taunt => ("Tony", B, 3., 3., 16),
        Knockaway => ("Tony", C, 2., 2., 38),
    };
    check_curves(hero, slot);
    let mut d = rank_two(q, hero);
    place(&d, d.enemy, distance);
    let start = d.seat.history.len();
    match skill {
        Roll | Bounce => {
            let order = Command::Cast {
                slot,
                target: CastTarget::Entity(d.victim),
            };
            if skill == Bounce {
                for _ in 0..2 {
                    d.order(order);
                    walk(&mut d, 7);
                }
            }
            d.order(order);
        }
        Jawbreaker => self_order(&mut d, A),
        Punch => {
            cast(&mut d, slot, aim);
            walk(&mut d, 1);
            d.order(Command::Attack(d.victim));
        }
        LeoEmpower => {
            cast(&mut d, C, aim);
            walk(&mut d, 17);
            cast(&mut d, A, aim);
        }
        _ => cast(&mut d, slot, aim),
    }
    walk(&mut d, ticks);
    (d, start)
}

// Independent inputs from the CE rank tables, including the overdrive rows.
// Some parameters affect simulation timing without a dedicated wire field.
fn check_curves(hero: &str, slot: AbilitySlot) {
    use halcyon_data::AbilitySlot as Slot;
    let rows: &[(&str, &[f32])] = match (hero, slot) {
        ("Leo", B) => &[
            ("RANGE", &[8.; 5]),
            ("DASH_SPEED", &[25.; 5]),
            ("SLOW_DURATION", &[1.5, 1.5, 1.5, 1.5, 2.0]),
        ],
        ("Leo", C) => &[
            ("EMPOWERED_BOOST", &[0.1, 0.15, 0.2]),
            ("A_BLEED_DURATION", &[3.; 3]),
            ("DASH_SPEED", &[30.; 3]),
            ("EMPOWER_DURATION", &[6.; 3]),
        ],
        ("Ozo", B) => &[
            ("FortifiedHealthDuration", &[1.5; 5]),
            ("BounceRadius", &[2.0; 5]),
            ("IntermediateBounceSlow", &[0.6; 5]),
            ("SlowDuration", &[1.; 5]),
            ("FinalRadius", &[3.9; 5]),
            ("Speed_Boost_Cap", &[4.5; 5]),
            ("SpeedBoostDurationCap", &[2.5; 5]),
        ],
        ("Ozo", C) => &[
            ("StunDuration", &[0.8; 3]),
            ("RollSpeed", &[20.0; 3]),
            ("RollDuration", &[1.0; 3]),
            ("PrimaryTargetFlingDistance", &[2.5; 3]),
            ("SecondaryTargetFlingDistance", &[2.5; 3]),
        ],
        ("Reim", A) => &[
            ("Radius", &[2.; 5]),
            ("First Hit Delay", &[0.5; 5]),
            ("Second Hit Delay", &[1.; 5]),
            ("Range", &[6.0, 6.0, 6.0, 6.0, 8.0]),
        ],
        ("Reim", C) => &[
            ("Delay Before Spawn", &[0.6; 3]),
            ("Spawn Warning Delay", &[0.8; 3]),
            ("Damage at Edge", &[0.5; 3]),
            ("Stun Radius", &[2.; 3]),
            ("AOE Radius", &[3.5; 3]),
            ("Stun Duration", &[0.9, 1.2, 1.5]),
            ("Slow Magnitude", &[0.8; 3]),
            ("Max Slow Duration", &[4., 5., 6.]),
            ("Min Slow Duration", &[2., 3., 4.]),
        ],
        ("Shin", A) => &[
            ("BonusRange", &[8.0, 8.0, 8.0, 8.0, 9.0]),
            ("Range", &[7.0, 7.0, 7.0, 7.0, 8.0]),
        ],
        ("Shin", B) => &[
            ("B_Slow", &[0.3, 0.325, 0.35, 0.375, 0.4]),
            ("B_Slow_Durartion", &[3.0, 3.0, 3.0, 3.0, 3.5]),
            ("Root_Duration", &[0.7, 0.7, 0.7, 0.7, 1.0]),
        ],
        ("Shin", C) => &[("RANGE", &[7.; 3])],
        ("Tony", A) => &[
            ("STUN_DURATION", &[0.8, 0.8, 0.8, 0.8, 1.2]),
            ("DASH_DISTANCE", &[3.5; 5]),
            ("DASH_SPEED", &[20.; 5]),
            ("EMPOWER_DURATION", &[4.0; 5]),
            ("BONUS_ATTACK_SPEED", &[0.4, 0.5, 0.6, 0.7, 0.8]),
            ("MOVEMENTSPEED_AMOUNT", &[2.0, 2.25, 2.5, 2.75, 3.0]),
        ],
        ("Tony", B) => &[
            ("DAMAGE_REDUCTION", &[0.25; 5]),
            ("STARTUP_DELAY", &[0.8; 5]),
            ("TAUNT_DURATION", &[1.2, 1.2, 1.2, 1.2, 1.6]),
            ("DURATION_WEAPONRATIO_CAP", &[200.; 5]),
            ("DURATION_WEAPONRATIO", &[0.004; 5]),
            ("DURATION_CAP", &[2.; 5]),
        ],
        ("Tony", C) => &[
            ("KNOCKAWAY_RADIUS", &[3.5; 3]),
            ("KNOCKAWAY_DISTANCE", &[8.0, 13.0, 18.0]),
            ("KNOCKAWAY_STUN_DURATION", &[0.3; 3]),
            ("MOVEMENTSPEED_AMOUNT", &[2.0, 2.25, 2.5]),
            ("ATTACKSPEED_AMOUNT", &[0.5, 0.6, 0.7]),
            ("SELFBUFF_DURATION", &[4.0; 3]),
            ("KNOCKAWAY_SPEED", &[15.; 3]),
        ],
        _ => unreachable!(),
    };
    let slot = match slot {
        A => Slot::A,
        B => Slot::B,
        C => Slot::C,
    };
    let template = EntityTemplate::from_hero_id(hero).unwrap();
    for &(key, expected) in rows {
        let actual = GameData::builtin()
            .ability_ranks_for_slot(template, slot, key)
            .unwrap_or_else(|| panic!("{hero} {slot:?} {key}"));
        assert_eq!(actual, expected, "{hero} {slot:?} {key}");
    }
}

fn motion(d: &Duel, start: usize, skill: Skill) {
    use ForcedMoveMode::{Dash, Knockback};
    let moves: Vec<_> = d.seat.history[start..]
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter(|m| m.is(Opcode::AutoMoveTo))
                .map(move |m| (*t, m.forced_move().unwrap()))
        })
        .filter(|(_, m)| m.actor == OWNER)
        .collect();
    let rise = d.seat.queue == SoloBots;
    let (tick, mode, speed, x) = match skill {
        LeoLeap => (713, Dash, 16., 8.),
        LeoRush => (709, Dash, 16., 6.),
        Bounce => (704, Knockback, 16., 2.),
        Roll => (717, Dash, 20., 3.),
        Dive => (702, Dash, 16., 7.),
        Punch => (if rise { 704 } else { 707 }, Dash, 20., 1.65),
        Taunt => (717, Dash, 16., 3.),
        Knockaway => (711, Dash, 16., 2.),
        _ => {
            assert!(moves.is_empty());
            return;
        }
    };
    let elevation = match d.seat.queue {
        CasualAral => 0x3d19_2e1f,
        SoloBots => 0x3d75_be29,
        _ => FLOOR,
    };
    assert_eq!(
        moves,
        [(
            tick,
            ForcedMove {
                actor: OWNER,
                mode,
                speed,
                destination: [x, f32::from_bits(elevation), 0.]
            }
        )]
    );
}

struct Checkpoint {
    energy: u32,
    health: u32,
    target: u32,
    definition: u16,
    // Wire instance, remaining duration (binary16), absolute expiry.
    routes: [(u32, u16, u64); 4],
}

async fn verify(
    q: KnownQueue,
    path: Route,
    skill: Skill,
    expected: &[(u64, measurements::Step)],
    checkpoint: Checkpoint,
) {
    let (mut d, start) = prepare(q, skill);
    assert_eq!(actions(&d, start), expected);
    motion(&d, start, skill);
    let victim = u32::from(wire_id(d.victim));
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&OWNER].energy.to_bits(), checkpoint.energy);
    assert_eq!(m.actors[&victim].hp.to_bits(), checkpoint.health);
    // Blitz also has a permanent movement-speed controller (21).
    // It must coexist with Shin's timed one on each delivery path.
    let (grants, permanent): (Vec<&ActiveWireBuff>, Vec<&ActiveWireBuff>) = m.actors
        [&checkpoint.target]
        .buffs
        .values()
        .filter(|g| g.prefix.definition == checkpoint.definition)
        .partition(|g| g.expires.is_some());
    assert_eq!(
        permanent.len(),
        usize::from(q == BlitzBotsSolo && checkpoint.definition == 21)
    );
    let grants: Vec<_> = grants
        .into_iter()
        .map(|g| {
            assert_eq!(
                (g.prefix.source, g.prefix.target),
                (OWNER, checkpoint.target)
            );
            (g.wire_instance, g.prefix.duration_bits, g.expires.unwrap())
        })
        .collect();
    let index = match path {
        Live => 0,
        Seek => 1,
        Observer => 2,
        Reconnect => 3,
    };
    assert_eq!(grants, [checkpoint.routes[index]]);
    if skill == ValkyrieEdge {
        assert!(active(&m, victim, Def::Stunned).is_none());
    }
}

// Rank-two regression observations. Each stream comes from the original
// live seat. Check its complete action sequence before inspecting restoration.
macro_rules! windows {
    ($name:ident, $queue:ident, $($case:ident: $skill:ident,$energy:literal,$health:literal,
       $target:expr,$definition:literal,$routes:expr,$steps:expr;)+) => {
        mod $name {
            use super::*;
            $(async fn $case(path:Route) {
                verify($queue,path,$skill,$steps,Checkpoint {
                    energy:$energy,health:$health,target:$target,definition:$definition,routes:$routes
                }).await;
            })+
            delivery_routes!($($case),+);
        }
    }
}

windows!(aral, CasualAral,
    leo_leap: LeoLeap, 0x43b56b85, 0x4469708d, ENEMY, 1193,
        [(7027, 0x3e00, 743), (4194822, 0x3d9a, 744), (7027, 0x3d9a, 744), (7027, 0x3d9a, 744)],
        &[(713, Energy(0xc2480000, 0)),
          (713, Point(1, 0x41400000, 0x3d192e1f)),
          (713, Compact(OWNER, 61, 100001, 0x4066)),
          (713, Compact(OWNER, 21, 4194579, 0x4200)),
          (713, Compact(ENEMY, 1193, 4194822, 0x3e00)),
          (713, Compact(1503, 1193, 4195334, 0x3e00)),
          (713, Compact(RISE_ENEMY, 1193, 4195846, 0x3e00)),
          (713, Impact(ENEMY, 0xc36d3dcb, 5, 0, 0)),
          (713, Impact(1503, 0xc3613bed, 5, 0, 0)),
          (713, Impact(RISE_ENEMY, 0xc37820d3, 5, 0, 0)),
          (713, Compact(OWNER, 1191, 4194639, 0x4200))];
    leo_rush: LeoRush, 0x4391ecbc, 0x445f73e3, OWNER, 1198,
        [(7027, 0x4600, 829), (4194640, 0x4573, 829), (7027, 0x4573, 829), (7027, 0x4573, 829)],
        &[(709, Energy(0xc2fa0000, 0)),
          (709, Point(2, 0x40c00000, 0x3d192e1f)),
          (709, Compact(OWNER, 61, 100001, 0x4066)),
          (709, Compact(OWNER, 21, 4194579, 0x4200)),
          (709, Impact(ENEMY, 0xc38cb08d, 5, 0, 0)),
          (709, Impact(1503, 0xc38591ad, 5, 0, 0)),
          (709, Impact(RISE_ENEMY, 0xc3932553, 5, 0, 0)),
          (709, Compact(OWNER, 1198, 4194640, 0x4600)),
          (709, Compact(OWNER, 1191, 4194639, 0x4200)),
          (720, Energy(0x40804dd3, 0))];
    leo_empower: LeoEmpower, 0x437adbe7, 0x43c65dab, OWNER, 1191,
        [(7028, 0x4200, 769), (4194639, 0x3ccd, 770), (7028, 0x409a, 792), (7028, 0x409a, 792)],
        &[(709, Energy(0xc2fa0000, 0)),
          (709, Point(2, 0x40400000, 0x3d192e1f)),
          (709, Push(ENEMY, 0x41600000, [0x40b00000, 0x3d192e1f, 0])),
          (709, Compact(OWNER, 61, 100001, 0x4066)),
          (709, Compact(OWNER, 21, 4194579, 0x4200)),
          (709, Compact(ENEMY, 22, 585, 0x3a66)),
          (709, Impact(ENEMY, 0xc3c069ee, 5, 0, 0)),
          (709, Compact(OWNER, 1198, 4194640, 0x4600)),
          (709, Compact(OWNER, 1191, 4194639, 0x4200)),
          (720, Energy(0x40804dd3, 0)),
          (731, Energy(0xc2340000, 0)),
          (731, Point(0, 0x40400000, 0x3d192e1f)),
          (731, Compact(OWNER, 61, 100002, 0x4066)),
          (731, Impact(ENEMY, 0xc3c6e90b, 5, 0, 0)),
          (740, Energy(0x40804dd3, 0))];
    bounce: Bounce, 0x43a8e591, 0x445968e4, OWNER, 732,
        [(7031, 0x4080, 763), (4194632, 0x3e9a, 764), (7031, 0x3e9a, 764), (7031, 0x3e9a, 764)],
        &[(704, Energy(0xc2c80000, 0)),
          (704, Target(3, ENEMY)),
          (704, Compact(OWNER, 61, 100000, 0x4066)),
          (704, Compact(OWNER, 733, 4194581, 0x3e00)),
          (704, Compact(ENEMY, 731, 4194822, 0x3c00)),
          (704, Impact(ENEMY, 0xc2b754a6, 10, 1, 0)),
          (704, FortifiedHealth(0x42711745, 0)),
          (710, Compact(OWNER, 61, 100002, 0x4066)),
          (710, Impact(ENEMY, 0xc2b754a6, 10, 1, 0)),
          (718, Compact(OWNER, 61, 100003, 0x4066)),
          (718, Compact(OWNER, 21, 4194579, 0x4080)),
          (718, Impact(ENEMY, 0xc2f470de, 10, 1, 0)),
          (718, Compact(OWNER, 732, 4194632, 0x4080)),
          (720, Energy(0x40be8312, 0))];
    roll: Roll, 0x439ee591, 0x445968e4, OWNER, 61,
        [(7025, 0x4066, 761), (100001, 0x3ccc, 761), (7028, 0x3ccd, 762), (7027, 0x3ccd, 762)],
        &[(717, Energy(0xc2f00000, 0)),
          (717, Target(8, ENEMY)),
          (717, Compact(ENEMY, 22, 586, 0x3a66)),
          (717, Push(ENEMY, 0x41400000, [0x3f000000, 0x3d192e1f, 0])),
          (717, Compact(OWNER, 61, 100001, 0x4066)),
          (717, Compact(OWNER, 734, 4194633, 0x30cd)),
          (717, Impact(ENEMY, 0xc398c68a, 10, 1, 0)),
          (720, Energy(0x40be8312, 0))];
    spire: Spire, 0x43800800, 0x4477f6fe, OWNER, 61,
        [(7023, 0x4066, 747), (30000, 0x37fd, 747), (7029, 0x3ccd, 762), (7028, 0x3ccd, 762)],
        &[(703, Energy(0xc20c0000, 0)),
          (703, Point(0, 0x40400000, 0x3d192e1f)),
          (703, Anchor(0, 0)),
          (703, Compact(OWNER, 61, 30000, 0x4066)),
          (711, Compact(40000, 653, 30001, 48128)),
          (711, FortifiedHealth(0x41700001, 0)),
          (711, Compact(ENEMY, 62, 2086, 0x3e00)),
          (711, Impact(ENEMY, 0xc298c68b, 74, 1, 0)),
          (720, Energy(0x40a20000, 0)),
          (731, FortifiedHealth(0x41a80000, 0)),
          (731, Compact(ENEMY, 62, 2090, 0x3e00)),
          (731, Impact(ENEMY, 0xc2d5e2c2, 74, 1, 0))];
    valkyrie: Valkyrie, 0x43261000, 0x444ed052, ENEMY, 22,
        [(588, 0x3ccc, 748), (588, 0x399a, 749), (588, 0x399a, 749), (588, 0x399a, 749)],
        &[(702, Energy(0xc2fa0000, 0)),
          (702, Point(2, 0x40000000, 0x3d192e1f)),
          (702, Anchor(0, 0)),
          (702, Compact(OWNER, 61, 30000, 0x4066)),
          (710, Compact(40000, 655, 30001, 48128)),
          (720, Energy(0x40a20000, 0)),
          (724, FortifiedHealth(0x42870000, 0)),
          (724, Compact(ENEMY, 62, 2086, 0x3e00)),
          (724, Impact(ENEMY, 0xc3abdf5c, 10, 1, 0)),
          (724, Compact(ENEMY, 658, 30002, 0x4500)),
          (724, Compact(ENEMY, 22, 588, 0x3ccc))];
    valkyrie_edge: ValkyrieEdge, 0x43261000, 0x4473a4c1, ENEMY, 658,
        [(7028, 0x4292, 790), (30002, 0x4192, 790), (7028, 0x4192, 790), (7028, 0x4192, 790)],
        &[(702, Energy(0xc2fa0000, 0)),
          (702, Point(2, 0x40a00000, 0x3d192e1f)),
          (702, Anchor(0, 0)),
          (702, Compact(OWNER, 61, 30000, 0x4066)),
          (710, Compact(40000, 655, 30001, 48128)),
          (720, Energy(0x40a20000, 0)),
          (724, FortifiedHealth(0x42870000, 0)),
          (724, Compact(ENEMY, 62, 2086, 0x3e00)),
          (724, Impact(ENEMY, 0xc3446cfb, 10, 1, 0)),
          (724, Compact(ENEMY, 658, 30002, 0x4292))];
    flame: Flame, 0x43a3b4cd, 0x44849377, OWNER, 21,
        [(7025, 0x4400, 782), (4194579, 0x41cd, 783), (7025, 0x41cd, 783), (7025, 0x41cd, 783)],
        &[(702, Energy(0xc2820000, 0)),
          (702, Point(0, 0x41000000, 0x3d192e1f)),
          (702, Compact(OWNER, 21, 4194579, 0x4400)),
          (706, Compact(OWNER, 61, 100000, 0x4066)),
          (706, Impact(ENEMY, 0xc2e529d0, 10, 1, 0)),
          (709, Compact(OWNER, 61, 100002, 0x4066)),
          (709, Impact(1503, 0xc2d86411, 10, 1, 0)),
          (709, Impact(RISE_ENEMY, 0xc2e793f6, 10, 1, 0)),
          (720, Energy(0x40cd3333, 0))];
    chain: Chain, 0x43a3b4cd, 0x4488653a, ENEMY, 1357,
        [(7027, 0x4200, 762), (4194822, 0x4000, 762), (7027, 0x4000, 762), (7027, 0x4000, 762)],
        &[(702, Energy(0xc2820000, 0)),
          (702, Point(1, 0x40c00000, 0x3d192e1f)),
          (702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Compact(OWNER, 21, 4194579, 0x4400)),
          (702, Compact(ENEMY, 1357, 4194822, 0x4200)),
          (702, Impact(ENEMY, 0xc2a80d98, 10, 1, 0)),
          (720, Energy(0x40cd3333, 0))];
    dive: Dive, 0x438834cd, 0x44760e1e, OWNER, 21,
        [(7026, 0x4400, 782), (4194579, 0x4180, 782), (7026, 0x4180, 782), (7026, 0x4180, 782)],
        &[(702, Energy(0xc2f00000, 0)),
          (702, Point(2, 0x40e00000, 0x3d192e1f)),
          (702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Compact(OWNER, 21, 4194579, 0x4400)),
          (702, Impact(ENEMY, 0xc33ef82d, 10, 1, 0)),
          (702, Impact(1503, 0xc3345364, 10, 1, 0)),
          (702, Impact(RISE_ENEMY, 0xc340fb4d, 10, 1, 0)),
          (720, Energy(0x40cd3333, 0))];
    jawbreaker: Jawbreaker, 0x43a70000, 0x44926000, OWNER, 860,
        [(7024, 0x4400, 782), (4194656, 0x4366, 782), (7024, 0x4366, 782), (7024, 0x4366, 782)],
        &[(702, Energy(0xc2340000, 0)),
          (702, Target(0, u32::MAX)),
          (702, Compact(OWNER, 61, 30000, 0x4066)),
          (702, Compact(OWNER, 860, 4194656, 0x4400)),
          (702, Compact(OWNER, 863, 4194659, 0x4400))];
    punch: Punch, 0x43a8b52f, 0x4460003e, OWNER, 862,
        [(7034, 0x4400, 782), (4194658, 0x41cd, 783), (7034, 0x41cd, 783), (7034, 0x41cd, 783)],
        &[(702, Energy(0xc2340000, 0)),
          (702, Point(0, 0x40600000, 0x3d192e1f)),
          (702, Compact(OWNER, 860, 4194656, 0x4400)),
          (702, Compact(OWNER, 863, 4194659, 0x4400)),
          (704, Target(1, ENEMY)),
          (704, Anchor(0, 0)),
          (704, Compact(OWNER, 61, 100001, 0x4066)),
          (704, Compact(OWNER, 66, 100000, 0x4066)),
          (707, Compact(OWNER, 61, 100002, 0x4066)),
          (707, Impact(ENEMY, 0xc2940000, 5, 0, 0)),
          (707, Impact(ENEMY, 0xc2832fab, 5, 0, 0)),
          (707, Compact(OWNER, 861, 4194657, 0x4400)),
          (715, Target(2, ENEMY)),
          (715, Anchor(0x3fd33333, 0)),
          (715, Compact(OWNER, 61, 100005, 0x4066)),
          (715, Compact(OWNER, 66, 100004, 0x4066)),
          (718, Compact(OWNER, 61, 100006, 0x4066)),
          (718, Impact(ENEMY, 0xc2940000, 5, 0, 0)),
          (718, Impact(ENEMY, 0xc2832fab, 5, 0, 0)),
          (718, Compact(OWNER, 862, 4194658, 0x4400)),
          (720, Energy(0x405a978d, 0))];
    taunt: Taunt, 0x43908000, 0x4489c808, ENEMY, 46,
        [(7029, 0x3ccd, 742), (4194826, 0x3c9a, 742), (7029, 0x3c9a, 742), (7029, 0x3c9a, 742)],
        &[(717, Energy(0xc2b40000, 0)),
          (717, Target(4, u32::MAX)),
          (717, Compact(OWNER, 61, 100001, 0x4066)),
          (717, Compact(OWNER, 864, 4194582, 0x3a66)),
          (717, Compact(ENEMY, 46, 4194826, 0x3ccd)),
          (717, Impact(ENEMY, 0xc2897f7d, 10, 1, 0))];
    knockaway: Knockaway, 0x438eea5e, 0x443d8240, OWNER, 4,
        [(7027, 0x4400, 791), (4194578, 0x411a, 792), (7027, 0x411a, 792), (7027, 0x411a, 792)],
        &[(711, Energy(0xc2c80000, 0)),
          (711, Point(5, 0x40000000, 0x3d192e1f)),
          (711, Compact(ENEMY, 22, 585, 0x34cc)),
          (711, Push(ENEMY, 0x41700000, [0x41600000, 0x3d192e1f, 0])),
          (711, Compact(OWNER, 61, 100001, 0x4066)),
          (711, Compact(40000, 867, 30000, 0x3a66)),
          (711, Compact(OWNER, 4, 4194578, 0x4400)),
          (711, Compact(OWNER, 21, 4194579, 0x4400)),
          (711, Impact(ENEMY, 0xc3d2ac23, 5, 0, 0)),
          (720, Energy(0x405a978d, 0)),
          (740, Energy(0x405a978d, 0))];
);

windows!(blitz, BlitzBotsSolo,
    leo_leap: LeoLeap, 0x43fc1eb8, 0x44cc7697, ENEMY, 1193,
        [(7089, 0x3e00, 743), (4194822, 0x3d9a, 744), (7089, 0x3d9a, 744), (7089, 0x3d9a, 744)],
        &[(702, Point(1, 0x41400000, 0x3be7a8f8)),
          (713, Compact(OWNER, 61, 100004, 0x4066)),
          (713, Cooldown(0x578d4647, 9.5)),
          (713, Energy(0x43fc1eb8, 1)),
          (713, Compact(OWNER, 21, 4194579, 0x4200)),
          (713, Compact(ENEMY, 1193, 4194822, 0x3e00)),
          (713, Impact(ENEMY, 0xc37f4b4b, 5, 0, 0)),
          (713, Compact(OWNER, 1191, 4194639, 0x4200))];
    leo_rush: LeoRush, 0x43d88e14, 0x44cc9ab2, OWNER, 1198,
        [(7087, 0x4600, 829), (4194640, 0x4573, 829), (7087, 0x4573, 829), (7087, 0x4573, 829)],
        &[(702, Point(2, 0x40c00000, 0x3be7a8f8)),
          (709, Compact(OWNER, 61, 100000, 0x4066)),
          (709, Cooldown(0x568d44b4, 65.0)),
          (709, Energy(0x43d69eb8, 1)),
          (709, Compact(OWNER, 21, 4194579, 0x4200)),
          (709, Impact(ENEMY, 0xc38bda5a, 5, 0, 0)),
          (709, Compact(OWNER, 1198, 4194640, 0x4600)),
          (709, Compact(OWNER, 1191, 4194639, 0x4200)),
          (720, Energy(0x4077ae00, 0))];
    leo_empower: LeoEmpower, 0x43c3fd70, 0x448fb2c1, OWNER, 1191,
        [(7089, 0x4200, 769), (4194639, 0x3ccd, 770), (7089, 0x409a, 792), (7089, 0x409a, 792)],
        &[(702, Point(2, 0x40400000, 0x3be7a8f8)),
          (709, Push(ENEMY, 0x41600000, [0x40b00000, 0x3be7a8f8, 0])),
          (709, Compact(OWNER, 61, 100000, 0x4066)),
          (709, Cooldown(0x568d44b4, 65.0)),
          (709, Energy(0x43d69eb8, 1)),
          (709, Compact(ENEMY, 22, 4194820, 0x3a66)),
          (709, Compact(OWNER, 21, 4194579, 0x4200)),
          (709, Impact(ENEMY, 0xc3b7f878, 5, 0, 0)),
          (709, Compact(OWNER, 1198, 4194640, 0x4600)),
          (709, Compact(OWNER, 1191, 4194639, 0x4200)),
          (720, Point(0, 0x40400000, 0x3be7a8f8)),
          (720, Energy(0x4077ae00, 0)),
          (731, Compact(OWNER, 61, 100013, 0x4066)),
          (731, Cooldown(0x588d47da, 7.5)),
          (731, Energy(0x43c20e14, 1)),
          (731, Impact(ENEMY, 0xc3d446c5, 5, 0, 0)),
          (740, Energy(0x4077ae00, 0))];
    bounce: Bounce, 0x43ed4000, 0x44ce0835, OWNER, 732,
        [(7093, 0x40b3, 765), (4194632, 0x3f00, 765), (7093, 0x3f00, 765), (7093, 0x3f00, 765)],
        &[(702, Target(3, ENEMY)),
          (704, Compact(OWNER, 61, 100000, 0x4066)),
          (704, Cooldown(0xf8b0c799, 9.5)),
          (704, Energy(0x43ea1eb8, 1)),
          (704, Compact(OWNER, 733, 4194581, 0x3e00)),
          (704, Compact(ENEMY, 731, 4194822, 0x3c00)),
          (704, Impact(ENEMY, 0xc2a0f859, 10, 1, 0)),
          (704, FortifiedHealth(0x427ce8ba, 0)),
          (710, Compact(OWNER, 61, 100001, 0x4066)),
          (710, Target(4, ENEMY)),
          (710, Energy(0x43ea1eb8, 1)),
          (710, Impact(ENEMY, 0xc2a0f859, 10, 1, 0)),
          (718, Compact(OWNER, 61, 100006, 0x4066)),
          (718, Target(4, ENEMY)),
          (718, Cooldown(0xf8b0c799, 8.8)),
          (718, Energy(0x43ea1eb8, 1)),
          (718, Compact(OWNER, 21, 4194579, 0x40b3)),
          (718, Impact(ENEMY, 0xc2d6a076, 10, 1, 0)),
          (718, Compact(OWNER, 732, 4194632, 0x40b3)),
          (720, Energy(0x40c85200, 0))];
    roll: Roll, 0x43e34000, 0x44ce0836, OWNER, 61,
        [(7087, 0x4066, 761), (100004, 0x3ccc, 761), (7094, 0x3ccd, 762), (7094, 0x3ccd, 762)],
        &[(702, Target(8, ENEMY)),
          (717, Push(ENEMY, 0x41400000, [0x3f000000, 0x3be7a8f8, 0])),
          (717, Compact(OWNER, 61, 100004, 0x4066)),
          (717, Cooldown(0xf7b0c606, 50.0)),
          (717, Energy(0x43e01eb8, 1)),
          (717, Compact(OWNER, 734, 4194633, 0x30cd)),
          (717, Compact(ENEMY, 22, 4194820, 0x3a66)),
          (717, Impact(ENEMY, 0xc386244a, 10, 1, 0)),
          (720, Energy(0x40c85200, 0))];
    spire: Spire, 0x43b70666, 0x44db723c, OWNER, 61,
        [(7087, 0x4066, 775), (100004, 0x3f99, 775), (7096, 0x3f9a, 776), (7096, 0x3f9a, 776)],
        &[(702, Point(0, 0x40400000, 0x3be7a8f8)),
          (703, Cooldown(0x59e6b9c5, 3.5)),
          (703, Energy(0x43b48000, 1)),
          (711, Compact(OWNER, 61, 100004, 0x4066)),
          (711, Compact(ENEMY, 656, 4194822, 0x3e00)),
          (711, Compact(40000, 653, 30000, 48128)),
          (711, Impact(ENEMY, 0xc286244a, 10, 1, 0)),
          (711, FortifiedHealth(0x41a0f859, 0)),
          (720, Energy(0x40a19980, 0)),
          (731, Compact(OWNER, 61, 100013, 0x4066)),
          (731, Impact(ENEMY, 0xc2bbcc68, 10, 1, 0)),
          (731, FortifiedHealth(0x4100c6b0, 0))];
    valkyrie: Valkyrie, 0x438a0666, 0x44c6a5cb, ENEMY, 22,
        [(7091, 0x3ccd, 752), (4194820, 0x3acd, 752), (7091, 0x3acd, 752), (7091, 0x3acd, 752)],
        &[(702, Point(2, 0x40000000, 0x3be7a8f8)),
          (705, Cooldown(0x57e6b69f, 75.0)),
          (705, Energy(0x43878000, 1)),
          (713, Compact(40000, 655, 30000, 48128)),
          (720, Energy(0x40a19980, 0)),
          (727, Compact(OWNER, 61, 100008, 0x4066)),
          (727, Compact(ENEMY, 22, 4194820, 0x3ccd)),
          (727, Impact(ENEMY, 0xc396e8d3, 10, 1, 0)),
          (727, FortifiedHealth(0x42b51764, 0)),
          (727, Compact(ENEMY, 658, 30001, 0x4500))];
    valkyrie_edge: ValkyrieEdge, 0x438a0666, 0x44d6d106, ENEMY, 658,
        [(7092, 0x4292, 793), (30001, 0x41df, 793), (7092, 0x41df, 793), (7092, 0x41df, 793)],
        &[(702, Point(2, 0x40a00000, 0x3be7a8f8)),
          (705, Cooldown(0x57e6b69f, 75.0)),
          (705, Energy(0x43878000, 1)),
          (713, Compact(40000, 655, 30000, 48128)),
          (720, Energy(0x40a19980, 0)),
          (727, Compact(OWNER, 61, 100008, 0x4066)),
          (727, Impact(ENEMY, 0xc32c77cd, 10, 1, 0)),
          (727, FortifiedHealth(0x424ef62a, 0)),
          (727, Compact(ENEMY, 658, 30001, 0x4292))];
    flame: Flame, 0x43da8666, 0x44e2fde1, OWNER, 21,
        [(7087, 0x4400, 782), (4194579, 0x41cd, 783), (7087, 0x41cd, 783), (7087, 0x41cd, 783)],
        &[(702, Point(0, 0x41000000, 0x3be7a8f8)),
          (702, Cooldown(0x34787a08, 5.5)),
          (702, Energy(0x43d78000, 1)),
          (702, Compact(OWNER, 21, 4194579, 0x4400)),
          (706, Compact(OWNER, 61, 100000, 0x4066)),
          (706, Impact(ENEMY, 0xc2c9366f, 10, 1, 0)),
          (720, Energy(0x40c19980, 0))];
    chain: Chain, 0x43da8666, 0x44e65863, ENEMY, 1357,
        [(7089, 0x4200, 762), (4194822, 0x4000, 762), (7089, 0x4000, 762), (7089, 0x4000, 762)],
        &[(702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Point(1, 0x40c00000, 0x3be7a8f8)),
          (702, Cooldown(0x37787ec1, 7.5)),
          (702, Energy(0x43d78000, 1)),
          (702, Compact(OWNER, 21, 4194579, 0x4400)),
          (702, Compact(ENEMY, 1357, 4194822, 0x4200)),
          (702, Impact(ENEMY, 0xc2938e51, 10, 1, 0)),
          (720, Energy(0x40c19980, 0))];
    dive: Dive, 0x43bf0666, 0x44da9b9c, OWNER, 21,
        [(7088, 0x4400, 782), (4194579, 0x4180, 782), (7088, 0x4180, 782), (7088, 0x4180, 782)],
        &[(702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Point(2, 0x40e00000, 0x3be7a8f8)),
          (702, Cooldown(0x36787d2e, 50.0)),
          (702, Energy(0x43bc0000, 1)),
          (702, Compact(OWNER, 21, 4194579, 0x4400)),
          (702, Impact(ENEMY, 0xc327ad5c, 10, 1, 0)),
          (720, Energy(0x40c19980, 0))];
    jawbreaker: Jawbreaker, 0x43f98000, 0x44ec6000, OWNER, 860,
        [(7086, 0x4400, 782), (4194656, 0x4366, 782), (7086, 0x4366, 782), (7086, 0x4366, 782)],
        &[(702, Target(0, u32::MAX)),
          (702, Compact(OWNER, 61, 30000, 0x4066)),
          (702, Cooldown(0x8a6cc9b4, 12.0)),
          (702, Energy(0x43f98000, 1)),
          (702, Compact(OWNER, 860, 4194656, 0x4400)),
          (702, Compact(OWNER, 863, 4194659, 0x4400))];
    punch: Punch, 0x43fb50a4, 0x44c7ad24, OWNER, 862,
        [(7098, 0x4400, 782), (4194658, 0x41cd, 783), (7098, 0x41cd, 783), (7098, 0x41cd, 783)],
        &[(702, Point(0, 0x40600000, 0x3be7a8f8)),
          (702, Cooldown(0x8a6cc9b4, 12.0)),
          (702, Energy(0x43f98000, 1)),
          (702, Compact(OWNER, 860, 4194656, 0x4400)),
          (702, Compact(OWNER, 863, 4194659, 0x4400)),
          (704, Target(1, ENEMY)),
          (704, Anchor(0, 0)),
          (704, Compact(OWNER, 61, 100001, 0x4066)),
          (704, Compact(OWNER, 66, 100000, 0x4066)),
          (707, Compact(OWNER, 61, 100002, 0x4066)),
          (707, Impact(ENEMY, 0xc2ade1e2, 5, 0, 0)),
          (707, Impact(ENEMY, 0xc2913f3f, 5, 0, 0)),
          (707, Compact(OWNER, 861, 4194657, 0x4400)),
          (717, Target(2, ENEMY)),
          (717, Anchor(0x3fd33333, 0)),
          (717, Compact(OWNER, 61, 100008, 0x4066)),
          (717, Compact(OWNER, 66, 100007, 0x4066)),
          (720, Compact(OWNER, 61, 100009, 0x4066)),
          (720, Impact(ENEMY, 0xc2ade1e2, 5, 0, 0)),
          (720, Impact(ENEMY, 0xc2913f3f, 5, 0, 0)),
          (720, Energy(0x40685200, 0)),
          (720, Compact(OWNER, 862, 4194658, 0x4400))];
    taunt: Taunt, 0x43e30000, 0x44e4d45c, ENEMY, 46,
        [(7091, 0x3ccd, 742), (4194826, 0x3c9a, 742), (7091, 0x3c9a, 742), (7091, 0x3c9a, 742)],
        &[(702, Target(4, u32::MAX)),
          (717, Compact(OWNER, 61, 100004, 0x4066)),
          (717, Cooldown(0x8d6cce6d, 18.0)),
          (717, Energy(0x43e30000, 1)),
          (717, Compact(OWNER, 864, 4194582, 0x3a66)),
          (717, Compact(ENEMY, 46, 4194826, 0x3ccd)),
          (717, Impact(ENEMY, 0xc2717485, 10, 1, 0))];
    knockaway: Knockaway, 0x43e1a148, 0x44c15ecc, OWNER, 4,
        [(7090, 0x4400, 791), (4194578, 0x411a, 792), (7090, 0x411a, 792), (7090, 0x411a, 792)],
        &[(702, Point(5, 0x40000000, 0x3be7a8f8)),
          (711, Push(ENEMY, 0x41700000, [0x41600000, 0x3be7a8f8, 0])),
          (711, Compact(OWNER, 61, 100004, 0x4066)),
          (711, Compact(40000, 867, 30000, 0x3a66)),
          (711, Cooldown(0x8c6cccda, 70.0)),
          (711, Energy(0x43de0000, 1)),
          (711, Compact(ENEMY, 22, 4194820, 0x34cd)),
          (711, Compact(OWNER, 4, 4194578, 0x4400)),
          (711, Compact(OWNER, 21, 4194579, 0x4400)),
          (711, Impact(ENEMY, 0xc3c58f0f, 5, 0, 0)),
          (720, Energy(0x40685200, 0)),
          (740, Energy(0x40685200, 0))];
);

windows!(fold, SoloBotsFold,
    leo_leap: LeoLeap, 0x438b0000, 0x4400fb14, ENEMY, 1193,
        [(7011, 0x3e00, 743), (4194822, 0x3d9a, 744), (7011, 0x3d9a, 744), (7011, 0x3d9a, 744)],
        &[(702, Point(1, 0x41400000, 0x3be7a8f8)),
          (713, Compact(OWNER, 61, 100008, 0x4066)),
          (713, Cooldown(0x578d4647, 9.5)),
          (713, Energy(0x438b0000, 1)),
          (713, Compact(OWNER, 21, 4194579, 0x4200)),
          (713, Compact(ENEMY, 1193, 4194822, 0x3e00)),
          (713, Impact(ENEMY, 0xc35f13b1, 5, 0, 0)),
          (713, Compact(OWNER, 1191, 4194639, 0x4200))];
    leo_rush: LeoRush, 0x434d6e14, 0x43e5d806, OWNER, 1198,
        [(7003, 0x4600, 829), (4194640, 0x4573, 829), (7003, 0x4573, 829), (7003, 0x4573, 829)],
        &[(702, Point(2, 0x40c00000, 0x3be7a8f8)),
          (709, Compact(OWNER, 61, 100000, 0x4066)),
          (709, Cooldown(0x568d44b4, 65.0)),
          (709, Energy(0x434b0000, 1)),
          (709, Compact(OWNER, 21, 4194579, 0x4200)),
          (709, Impact(ENEMY, 0xc38d589e, 5, 0, 0)),
          (709, Compact(OWNER, 1198, 4194640, 0x4600)),
          (709, Compact(OWNER, 1191, 4194639, 0x4200)),
          (720, Energy(0x401b8500, 0))];
    leo_empower: LeoEmpower, 0x4322dc28, 0x0, OWNER, 1191,
        [(7005, 0x4200, 769), (4194639, 0x3ccd, 770), (7005, 0x409a, 792), (7005, 0x409a, 792)],
        &[(702, Point(2, 0x40400000, 0x3be7a8f8)),
          (709, Push(ENEMY, 0x41600000, [0x40b00000, 0x3be7a8f8, 0])),
          (709, Compact(OWNER, 61, 100000, 0x4066)),
          (709, Cooldown(0x568d44b4, 65.0)),
          (709, Energy(0x434b0000, 1)),
          (709, Compact(ENEMY, 22, 4194820, 0x3a66)),
          (709, Compact(OWNER, 21, 4194579, 0x4200)),
          (709, Impact(ENEMY, 0xc3c709d9, 5, 0, 0)),
          (709, Compact(OWNER, 1198, 4194640, 0x4600)),
          (709, Compact(OWNER, 1191, 4194639, 0x4200)),
          (720, Point(0, 0x40400000, 0x3be7a8f8)),
          (720, Energy(0x401b8500, 0)),
          (731, Compact(OWNER, 61, 100025, 0x4066)),
          (731, Cooldown(0x588d47da, 7.5)),
          (731, Energy(0x43206e14, 1)),
          (731, Impact(ENEMY, 0xc3ac26cb, 5, 0, 0)),
          (740, Energy(0x401b8500, 0))];
    bounce: Bounce, 0x437d4ccd, 0x43cc85fa, OWNER, 732,
        [(7015, 0x4066, 762), (4194632, 0x3e66, 762), (7015, 0x3e66, 762), (7015, 0x3e66, 762)],
        &[(702, Target(3, ENEMY)),
          (704, Compact(OWNER, 61, 100000, 0x4066)),
          (704, Cooldown(0xf8b0c799, 9.5)),
          (704, Energy(0x437a0000, 1)),
          (704, Compact(OWNER, 733, 4194581, 0x3e00)),
          (704, Compact(ENEMY, 731, 4194822, 0x3c00)),
          (704, Impact(ENEMY, 0xc2c80000, 10, 1, 0)),
          (704, FortifiedHealth(0x4269ffff, 0)),
          (710, Compact(OWNER, 61, 100001, 0x4066)),
          (710, Target(4, ENEMY)),
          (710, Energy(0x437a0000, 1)),
          (710, Impact(ENEMY, 0xc2c80000, 10, 1, 0)),
          (718, Compact(OWNER, 61, 100010, 0x4066)),
          (718, Target(4, ENEMY)),
          (718, Cooldown(0xf8b0c799, 8.8)),
          (718, Energy(0x437a0000, 1)),
          (718, Compact(OWNER, 21, 4194579, 0x4066)),
          (718, Impact(ENEMY, 0xc3055555, 10, 1, 0)),
          (718, Compact(OWNER, 732, 4194632, 0x4066)),
          (720, Energy(0x40533340, 0))];
    roll: Roll, 0x43694ccd, 0x43cc85f9, OWNER, 61,
        [(7009, 0x4066, 761), (100008, 0x3ccc, 761), (7028, 0x3ccd, 762), (7028, 0x3ccd, 762)],
        &[(702, Target(8, ENEMY)),
          (717, Push(ENEMY, 0x41400000, [0x3f000000, 0x3be7a8f8, 0])),
          (717, Compact(OWNER, 61, 100008, 0x4066)),
          (717, Cooldown(0xf7b0c606, 50.0)),
          (717, Energy(0x43660000, 1)),
          (717, Compact(OWNER, 734, 4194633, 0x30cd)),
          (717, Compact(ENEMY, 22, 4194820, 0x3a66)),
          (717, Impact(ENEMY, 0xc3a6aaab, 10, 1, 0)),
          (720, Energy(0x40533340, 0))];
    spire: Spire, 0x433bf852, 0x44079852, OWNER, 61,
        [(7009, 0x4066, 775), (100008, 0x3f99, 775), (7030, 0x3f9a, 776), (7030, 0x3f9a, 776)],
        &[(702, Point(0, 0x40400000, 0x3be7a8f8)),
          (703, Cooldown(0x59e6b9c5, 3.5)),
          (703, Energy(0x43390000, 1)),
          (711, Compact(OWNER, 61, 100008, 0x4066)),
          (711, Compact(ENEMY, 656, 4194822, 0x3e00)),
          (711, Compact(40000, 653, 30000, 48128)),
          (711, Impact(ENEMY, 0xc2a6aaab, 10, 1, 0)),
          (711, FortifiedHealth(0x41c80001, 0)),
          (720, Energy(0x403e1480, 0)),
          (731, Compact(OWNER, 61, 100025, 0x4066)),
          (731, Impact(ENEMY, 0xc2e95555, 10, 1, 0)),
          (731, FortifiedHealth(0x411ffffe, 0))];
    valkyrie: Valkyrie, 0x42c3f0a4, 0x43b60000, ENEMY, 22,
        [(7019, 0x3ccd, 752), (4194820, 0x3acd, 752), (7019, 0x3acd, 752), (7019, 0x3acd, 752)],
        &[(702, Point(2, 0x40000000, 0x3be7a8f8)),
          (705, Cooldown(0x57e6b69f, 75.0)),
          (705, Energy(0x42be0000, 1)),
          (713, Compact(40000, 655, 30000, 48128)),
          (720, Energy(0x403e1480, 0)),
          (727, Compact(OWNER, 61, 100016, 0x4066)),
          (727, Compact(ENEMY, 22, 4194820, 0x3ccd)),
          (727, Impact(ENEMY, 0xc3bb8000, 10, 1, 0)),
          (727, FortifiedHealth(0x42e10001, 0)),
          (727, Compact(ENEMY, 658, 30001, 0x4500))];
    valkyrie_edge: ValkyrieEdge, 0x42c3f0a4, 0x44032db7, ENEMY, 658,
        [(7020, 0x4292, 793), (30001, 0x41df, 793), (7020, 0x41df, 793), (7020, 0x41df, 793)],
        &[(702, Point(2, 0x40a00000, 0x3be7a8f8)),
          (705, Cooldown(0x57e6b69f, 75.0)),
          (705, Energy(0x42be0000, 1)),
          (713, Compact(40000, 655, 30000, 48128)),
          (720, Energy(0x403e1480, 0)),
          (727, Compact(OWNER, 61, 100016, 0x4066)),
          (727, Impact(ENEMY, 0xc3564924, 10, 1, 0)),
          (727, FortifiedHealth(0x42809249, 0)),
          (727, Compact(ENEMY, 658, 30001, 0x4292))];
    flame: Flame, 0x43817c29, 0x441a5852, OWNER, 21,
        [(7001, 0x4400, 782), (4194579, 0x41cd, 783), (7001, 0x41cd, 783), (7001, 0x41cd, 783)],
        &[(702, Point(0, 0x41000000, 0x3be7a8f8)),
          (702, Cooldown(0x34787a08, 5.5)),
          (702, Energy(0x437f0000, 1)),
          (702, Compact(OWNER, 21, 4194579, 0x4400)),
          (706, Compact(OWNER, 61, 100000, 0x4066)),
          (706, Impact(ENEMY, 0xc2fa0000, 10, 1, 0)),
          (720, Energy(0x407e1480, 0))];
    chain: Chain, 0x43817c29, 0x4422ada7, ENEMY, 1357,
        [(7003, 0x4200, 762), (4194822, 0x4000, 762), (7003, 0x4000, 762), (7003, 0x4000, 762)],
        &[(702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Point(1, 0x40c00000, 0x3be7a8f8)),
          (702, Cooldown(0x37787ec1, 7.5)),
          (702, Energy(0x437f0000, 1)),
          (702, Compact(OWNER, 21, 4194579, 0x4400)),
          (702, Compact(ENEMY, 1357, 4194822, 0x4200)),
          (702, Impact(ENEMY, 0xc2b75555, 10, 1, 0)),
          (720, Energy(0x407e1480, 0))];
    dive: Dive, 0x434bf852, 0x440582fd, OWNER, 21,
        [(7002, 0x4400, 782), (4194579, 0x4180, 782), (7002, 0x4180, 782), (7002, 0x4180, 782)],
        &[(702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Point(2, 0x40e00000, 0x3be7a8f8)),
          (702, Cooldown(0x36787d2e, 50.0)),
          (702, Energy(0x43480000, 1)),
          (702, Compact(OWNER, 21, 4194579, 0x4400)),
          (702, Impact(ENEMY, 0xc3505555, 10, 1, 0)),
          (720, Energy(0x407e1480, 0))];
    jawbreaker: Jawbreaker, 0x436b0000, 0x4438c000, OWNER, 860,
        [(7002, 0x4400, 782), (4194656, 0x4366, 782), (7002, 0x4366, 782), (7002, 0x4366, 782)],
        &[(702, Target(0, u32::MAX)),
          (702, Compact(OWNER, 61, 30000, 0x4066)),
          (702, Cooldown(0x8a6cc9b4, 12.0)),
          (702, Energy(0x436b0000, 1)),
          (702, Compact(OWNER, 860, 4194656, 0x4400)),
          (702, Compact(OWNER, 863, 4194659, 0x4400))];
    punch: Punch, 0x436cdeb8, 0x43f74457, OWNER, 862,
        [(7016, 0x4400, 782), (4194658, 0x41cd, 783), (7016, 0x41cd, 783), (7016, 0x41cd, 783)],
        &[(702, Point(0, 0x40600000, 0x3be7a8f8)),
          (702, Cooldown(0x8a6cc9b4, 12.0)),
          (702, Energy(0x436b0000, 1)),
          (702, Compact(OWNER, 860, 4194656, 0x4400)),
          (702, Compact(OWNER, 863, 4194659, 0x4400)),
          (704, Target(1, ENEMY)),
          (704, Anchor(0, 0)),
          (704, Compact(OWNER, 61, 100000, 0x4066)),
          (707, Compact(OWNER, 61, 100001, 0x4066)),
          (707, Impact(ENEMY, 0xc27f6276, 5, 0, 0)),
          (707, Impact(ENEMY, 0xc2704ec5, 5, 0, 0)),
          (707, Compact(OWNER, 861, 4194657, 0x4400)),
          (716, Target(2, ENEMY)),
          (716, Anchor(0x3fd33333, 0)),
          (716, Compact(OWNER, 61, 100010, 0x4066)),
          (719, Compact(OWNER, 61, 100011, 0x4066)),
          (719, Impact(ENEMY, 0xc27f6276, 5, 0, 0)),
          (719, Impact(ENEMY, 0xc2704ec5, 5, 0, 0)),
          (719, Compact(OWNER, 862, 4194658, 0x4400)),
          (720, Energy(0x3fef5c00, 0))];
    taunt: Taunt, 0x433e0000, 0x44260000, ENEMY, 46,
        [(7012, 0x3ccd, 742), (4194826, 0x3c9a, 742), (7012, 0x3c9a, 742), (7012, 0x3c9a, 742)],
        &[(702, Target(4, u32::MAX)),
          (717, Compact(OWNER, 61, 100008, 0x4066)),
          (717, Cooldown(0x8d6cce6d, 18.0)),
          (717, Energy(0x433e0000, 1)),
          (717, Compact(OWNER, 864, 4194582, 0x3a66)),
          (717, Compact(ENEMY, 46, 4194826, 0x3ccd)),
          (717, Impact(ENEMY, 0xc2960000, 10, 1, 0))];
    knockaway: Knockaway, 0x4337bd70, 0x4397eb21, OWNER, 4,
        [(7012, 0x4400, 791), (4194578, 0x411a, 792), (7012, 0x411a, 792), (7012, 0x411a, 792)],
        &[(702, Point(5, 0x40000000, 0x3be7a8f8)),
          (711, Push(ENEMY, 0x41700000, [0x41600000, 0x3be7a8f8, 0])),
          (711, Compact(OWNER, 61, 100008, 0x4066)),
          (711, Compact(40000, 867, 30000, 0x3a66)),
          (711, Cooldown(0x8c6cccda, 70.0)),
          (711, Energy(0x43340000, 1)),
          (711, Compact(ENEMY, 22, 4194820, 0x34cd)),
          (711, Compact(OWNER, 4, 4194578, 0x4400)),
          (711, Compact(OWNER, 21, 4194579, 0x4400)),
          (711, Impact(ENEMY, 0xc3dcf627, 5, 0, 0)),
          (720, Energy(0x3fef5c00, 0)),
          (740, Energy(0x3fef5c00, 0))];
);

windows!(rise, SoloBots,
    leo_leap: LeoLeap, 0x438b0000, 0x43f80000, RISE_ENEMY, 1193,
        [(7044, 0x3e00, 743), (4195846, 0x3d9a, 744), (7044, 0x3d9a, 744), (7044, 0x3d9a, 744)],
        &[(702, Energy(0xc2480000, 0)),
          (702, Point(1, 0x41400000, 0)),
          (713, Compact(OWNER, 61, 100050, 0x4066)),
          (713, Cooldown(0x578d4647, 9.5)),
          (713, Compact(OWNER, 21, 4194579, 0x4200)),
          (713, Compact(RISE_ENEMY, 1193, 4195846, 0x3e00)),
          (713, Impact(RISE_ENEMY, 0xc3680000, 5, 0, 0)),
          (713, Compact(OWNER, 1191, 4194639, 0x4200))];
    leo_rush: LeoRush, 0x434d6e14, 0x43da9333, OWNER, 1198,
        [(7037, 0x4600, 829), (4194640, 0x4573, 829), (7037, 0x4573, 829), (7037, 0x4573, 829)],
        &[(702, Energy(0xc2fa0000, 0)),
          (702, Point(2, 0x40c00000, 0)),
          (709, Compact(OWNER, 61, 100034, 0x4066)),
          (709, Cooldown(0x568d44b4, 65.0)),
          (709, Compact(OWNER, 21, 4194579, 0x4200)),
          (709, Impact(RISE_ENEMY, 0xc3930000, 5, 0, 0)),
          (709, Compact(OWNER, 1198, 4194640, 0x4600)),
          (709, Compact(OWNER, 1191, 4194639, 0x4200)),
          (720, Energy(0x401b851f, 0))];
    leo_empower: LeoEmpower, 0x4322dc28, 0x0, OWNER, 1191,
        [(7039, 0x4200, 769), (4194639, 0x3ccd, 770), (7039, 0x409a, 792), (7039, 0x409a, 792)],
        &[(702, Energy(0xc2fa0000, 0)),
          (702, Point(2, 0x40400000, 0)),
          (709, Push(RISE_ENEMY, 0x41600000, [0x40b00000, 0x3d75be29, 0])),
          (709, Compact(OWNER, 61, 100034, 0x4066)),
          (709, Cooldown(0x568d44b4, 65.0)),
          (709, Compact(RISE_ENEMY, 22, 4195844, 0x3a66)),
          (709, Compact(OWNER, 21, 4194579, 0x4200)),
          (709, Impact(RISE_ENEMY, 0xc3cf0000, 5, 0, 0)),
          (709, Compact(OWNER, 1198, 4194640, 0x4600)),
          (709, Compact(OWNER, 1191, 4194639, 0x4200)),
          (720, Energy(0xc2340000, 0)),
          (720, Point(0, 0x40400000, 0)),
          (720, Energy(0x401b851f, 0)),
          (731, Compact(OWNER, 61, 100088, 0x4066)),
          (731, Cooldown(0x588d47da, 7.5)),
          (731, Impact(RISE_ENEMY, 0xc3c3f5c3, 5, 0, 0)),
          (740, Energy(0x401b851f, 0))];
    bounce: Bounce, 0x437d4ccd, 0x43c6e889, OWNER, 732,
        [(7051, 0x4066, 762), (4194632, 0x3e66, 762), (7051, 0x3e66, 762), (7051, 0x3e66, 762)],
        &[(702, Energy(0xc2c80000, 0)),
          (702, Target(3, RISE_ENEMY)),
          (704, Compact(OWNER, 61, 100034, 0x4066)),
          (704, Cooldown(0xf8b0c799, 9.5)),
          (704, Compact(OWNER, 733, 4194581, 0x3e00)),
          (704, Compact(RISE_ENEMY, 731, 4195846, 0x3c00)),
          (704, Impact(RISE_ENEMY, 0xc2c80000, 10, 1, 0)),
          (704, FortifiedHealth(0x4269ffff, 0)),
          (710, Compact(OWNER, 61, 100035, 0x4066)),
          (710, Target(4, RISE_ENEMY)),
          (710, Impact(RISE_ENEMY, 0xc2c80000, 10, 1, 0)),
          (718, Compact(OWNER, 61, 100052, 0x4066)),
          (718, Target(4, RISE_ENEMY)),
          (718, Cooldown(0xf8b0c799, 8.8)),
          (718, Compact(OWNER, 21, 4194579, 0x4066)),
          (718, Impact(RISE_ENEMY, 0xc3055555, 10, 1, 0)),
          (718, Compact(OWNER, 732, 4194632, 0x4066)),
          (720, Energy(0x40533333, 0))];
    roll: Roll, 0x43694ccd, 0x43c6e888, OWNER, 61,
        [(7042, 0x4066, 761), (100050, 0x3ccc, 761), (7066, 0x3ccd, 762), (7066, 0x3ccd, 762)],
        &[(702, Energy(0xc2f00000, 0)),
          (702, Target(8, RISE_ENEMY)),
          (717, Push(RISE_ENEMY, 0x41400000, [0x3f000000, 0x3d75be29, 0])),
          (717, Compact(OWNER, 61, 100050, 0x4066)),
          (717, Cooldown(0xf7b0c606, 50.0)),
          (717, Compact(OWNER, 734, 4194633, 0x30cd)),
          (717, Compact(RISE_ENEMY, 22, 4195844, 0x3a66)),
          (717, Impact(RISE_ENEMY, 0xc3a6aaab, 10, 1, 0)),
          (720, Energy(0x40533333, 0))];
    spire: Spire, 0x433bf852, 0x4404c99a, OWNER, 61,
        [(7042, 0x4066, 775), (100050, 0x3f99, 775), (7069, 0x3f9a, 776), (7069, 0x3f9a, 776)],
        &[(702, Energy(0xc20c0000, 0)),
          (702, Point(0, 0x40400000, 0)),
          (703, Cooldown(0x59e6b9c5, 3.5)),
          (711, Compact(OWNER, 61, 100050, 0x4066)),
          (711, Compact(RISE_ENEMY, 656, 4195846, 0x3e00)),
          (711, Compact(40000, 653, 30000, 48128)),
          (711, Impact(RISE_ENEMY, 0xc2a6aaab, 10, 1, 0)),
          (711, FortifiedHealth(0x41c80001, 0)),
          (720, Energy(0x403e147b, 0)),
          (731, Compact(OWNER, 61, 100087, 0x4066)),
          (731, Impact(RISE_ENEMY, 0xc2e95555, 10, 1, 0)),
          (731, FortifiedHealth(0x411ffffe, 0))];
    valkyrie: Valkyrie, 0x42c3f0a4, 0x43b08000, RISE_ENEMY, 22,
        [(7057, 0x3ccd, 752), (4195844, 0x3acd, 752), (7057, 0x3acd, 752), (7057, 0x3acd, 752)],
        &[(702, Energy(0xc2fa0000, 0)),
          (702, Point(2, 0x40000000, 0)),
          (705, Cooldown(0x57e6b69f, 75.0)),
          (713, Compact(40000, 655, 30000, 48128)),
          (720, Energy(0x403e147b, 0)),
          (727, Compact(OWNER, 61, 100070, 0x4066)),
          (727, Compact(RISE_ENEMY, 658, 30001, 0x4500)),
          (727, Compact(RISE_ENEMY, 22, 4195844, 0x3ccd)),
          (727, Impact(RISE_ENEMY, 0xc3bb8000, 10, 1, 0)),
          (727, FortifiedHealth(0x42e10001, 0))];
    valkyrie_edge: ValkyrieEdge, 0x42c3f0a4, 0x44006db7, RISE_ENEMY, 658,
        [(7058, 0x4292, 793), (30001, 0x41df, 793), (7058, 0x41df, 793), (7058, 0x41df, 793)],
        &[(702, Energy(0xc2fa0000, 0)),
          (702, Point(2, 0x40a00000, 0)),
          (705, Cooldown(0x57e6b69f, 75.0)),
          (713, Compact(40000, 655, 30000, 48128)),
          (720, Energy(0x403e147b, 0)),
          (727, Compact(OWNER, 61, 100070, 0x4066)),
          (727, Impact(RISE_ENEMY, 0xc3564924, 10, 1, 0)),
          (727, FortifiedHealth(0x42809249, 0)),
          (727, Compact(RISE_ENEMY, 658, 30001, 0x4292))];
    flame: Flame, 0x43817c29, 0x4417899a, OWNER, 21,
        [(7036, 0x4400, 782), (4194579, 0x41cd, 783), (7036, 0x41cd, 783), (7036, 0x41cd, 783)],
        &[(702, Energy(0xc2820000, 0)),
          (702, Point(0, 0x41000000, 0)),
          (702, Cooldown(0x34787a08, 5.5)),
          (702, Compact(OWNER, 21, 4194579, 0x4400)),
          (706, Compact(OWNER, 61, 100034, 0x4066)),
          (706, Impact(RISE_ENEMY, 0xc2fa0000, 10, 1, 0)),
          (720, Energy(0x407e147b, 0))];
    chain: Chain, 0x43817c29, 0x441fdeef, RISE_ENEMY, 1357,
        [(7038, 0x4200, 762), (4195846, 0x4000, 762), (7038, 0x4000, 762), (7038, 0x4000, 762)],
        &[(702, Compact(OWNER, 61, 100034, 0x4066)),
          (702, Energy(0xc2820000, 0)),
          (702, Point(1, 0x40c00000, 0)),
          (702, Cooldown(0x37787ec1, 7.5)),
          (702, Compact(OWNER, 21, 4194579, 0x4400)),
          (702, Compact(RISE_ENEMY, 1357, 4195846, 0x4200)),
          (702, Impact(RISE_ENEMY, 0xc2b75555, 10, 1, 0)),
          (720, Energy(0x407e147b, 0))];
    dive: Dive, 0x434bf852, 0x4402b445, OWNER, 21,
        [(7037, 0x4400, 782), (4194579, 0x4180, 782), (7037, 0x4180, 782), (7037, 0x4180, 782)],
        &[(702, Compact(OWNER, 61, 100034, 0x4066)),
          (702, Energy(0xc2f00000, 0)),
          (702, Point(2, 0x40e00000, 0)),
          (702, Cooldown(0x36787d2e, 50.0)),
          (702, Compact(OWNER, 21, 4194579, 0x4400)),
          (702, Impact(RISE_ENEMY, 0xc3505555, 10, 1, 0)),
          (720, Energy(0x407e147b, 0))];
    jawbreaker: Jawbreaker, 0x436b0000, 0x44360000, OWNER, 860,
        [(7035, 0x4400, 782), (4194656, 0x4366, 782), (7035, 0x4366, 782), (7035, 0x4366, 782)],
        &[(702, Energy(0xc2340000, 0)),
          (702, Target(0, u32::MAX)),
          (702, Compact(OWNER, 61, 30000, 0x4066)),
          (702, Compact(OWNER, 860, 4194656, 0x4400)),
          (702, Compact(OWNER, 863, 4194659, 0x4400))];
    punch: Punch, 0x436cdeb8, 0x440d9666, OWNER, 862,
        [(7063, 0x4400, 782), (4194658, 0x41cd, 783), (7063, 0x41cd, 783), (7063, 0x41cd, 783)],
        &[(702, Energy(0xc2340000, 0)),
          (702, Point(0, 0x40600000, 0)),
          (702, Compact(OWNER, 860, 4194656, 0x4400)),
          (702, Compact(OWNER, 863, 4194659, 0x4400)),
          (704, Target(1, RISE_ENEMY)),
          (704, Compact(OWNER, 61, 100035, 0x4066)),
          (704, Compact(OWNER, 66, 100034, 0x4066)),
          (704, Impact(RISE_ENEMY, 0xc2a4cccd, 5, 0, 0)),
          (704, Compact(OWNER, 861, 4194657, 0x4400)),
          (706, Anchor(0x3fd33333, 0)),
          (720, Energy(0x3fef5c29, 0)),
          (721, Target(2, RISE_ENEMY)),
          (721, Anchor(0x3fd33333, 0)),
          (721, Compact(OWNER, 61, 100069, 0x4066)),
          (721, Compact(OWNER, 66, 100068, 0x4066)),
          (721, Impact(RISE_ENEMY, 0xc2a4cccd, 5, 0, 0)),
          (721, Compact(OWNER, 862, 4194658, 0x4400))];
    taunt: Taunt, 0x433e0000, 0x44234000, RISE_ENEMY, 46,
        [(7046, 0x3ccd, 742), (4195850, 0x3c9a, 742), (7046, 0x3c9a, 742), (7046, 0x3c9a, 742)],
        &[(702, Energy(0xc2b40000, 0)),
          (702, Target(4, u32::MAX)),
          (717, Compact(OWNER, 61, 100050, 0x4066)),
          (717, Cooldown(0x8d6cce6d, 18.0)),
          (717, Compact(OWNER, 864, 4194582, 0x3a66)),
          (717, Compact(RISE_ENEMY, 46, 4195850, 0x3ccd)),
          (717, Impact(RISE_ENEMY, 0xc2960000, 10, 1, 0)),
          (718, Compact(OWNER, 858, 4194638, 0x4000)),
          (718, Compact(OWNER, 857, 30000, 0x4900)),
          (718, Compact(OWNER, 347, 4194580, 0x4000)),
          (718, Barrier(0x42700000, 0))];
    knockaway: Knockaway, 0x4337bd70, 0x43895999, OWNER, 4,
        [(7045, 0x4400, 791), (4194578, 0x411a, 792), (7045, 0x411a, 792), (7045, 0x411a, 792)],
        &[(702, Energy(0xc2c80000, 0)),
          (702, Point(5, 0x40000000, 0)),
          (711, Push(RISE_ENEMY, 0x41700000, [0x41600000, 0x3d75be29, 0])),
          (711, Compact(OWNER, 61, 100050, 0x4066)),
          (711, Compact(40000, 867, 30000, 0x3a66)),
          (711, Cooldown(0x8c6cccda, 70.0)),
          (711, Compact(RISE_ENEMY, 22, 4195844, 0x34cd)),
          (711, Compact(OWNER, 4, 4194578, 0x4400)),
          (711, Compact(OWNER, 21, 4194579, 0x4400)),
          (711, Impact(RISE_ENEMY, 0xc3e5cccd, 5, 0, 0)),
          (720, Energy(0x3fef5c29, 0)),
          (740, Energy(0x3fef5c29, 0))];
);
