//! Compare control, travel and defense curves with their delivered cast windows.
use super::*;

#[derive(Clone, Copy, Debug)]
enum Skill {
    Gift,
    Verse,
    Chains,
    Quibble,
    Polite,
    Accord,
    Wolf,
    Landing,
    Fish,
    Whirl,
    Light,
    Trampoline,
    Plasma,
    Frenzy,
    Trouble,
    Zoom,
}
use Skill::*;

fn prepare(skill: Skill, rank: u8) -> (Duel, usize) {
    let (hero, slot, aim, range, ticks) = match skill {
        Gift => ("Adagio", A, 0., 4.9, 9),
        Verse => ("Adagio", C, 0., 8.9, 46),
        Chains => ("Churnwalker", A, 10., 8.4, 18),
        Quibble => ("Phinn", A, 2., 2.0, 24),
        Polite => ("Phinn", B, 0., 7.9, 18),
        Accord => ("Phinn", C, 10., 7.0, 34),
        Wolf => ("Yates", A, 10., 9.4, 20),
        Landing => ("Yates", C, 6., 8.0, 72),
        Fish => ("Lorelai", A, 8., 8.0, 28),
        Whirl => ("Ishtar", B, 0., 3.4, 12),
        Light => ("Malene", B, 0., 2.0, 7),
        Trampoline => ("Petal", B, 8., 2.0, 17),
        Plasma => ("Kinetic", B, 6., 2.0, 9),
        Frenzy => ("Koshka", C, -1., 4.0, 12),
        Trouble => ("Reza", B, 4., 2.0, 10),
        Zoom => ("Vox", A, 3.8, 2.0, 16),
    };
    parameters(skill, hero, slot);
    let mut d = Duel::new(SoloBotsFold, hero, range);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_ability_ranks(0, [rank; 3]);
    let start = d.seat.history.len();
    d.seat.wire_history = Some(Vec::new());
    let target = match skill {
        Gift | Verse | Polite | Whirl | Light => CastTarget::SelfCast,
        Frenzy => CastTarget::Entity(d.victim),
        _ => CastTarget::Point(Position { x: aim, y: 0. }),
    };
    d.order(Command::Cast { slot, target });
    walk(&mut d, ticks);
    (d, start)
}

// Pin every native rank, including the intermediate rows between the sampled casts.
fn parameters(skill: Skill, hero: &str, slot: AbilitySlot) {
    use halcyon_data::AbilitySlot as DataSlot;
    let vars: &[(&str, &[f32])] = match skill {
        Gift => &[
            ("BurnRadius", &[5.0; 5]),
            ("BurnDuration", &[5.0, 5.5, 6.0, 6.5, 7.0]),
            ("Slow_Strength", &[0.7; 5]),
            ("Slow_Duration", &[0.9; 5]),
        ],
        Verse => &[
            ("FortifiedHealthStrength", &[300.0, 550.0, 800.0]),
            ("EffectRadius", &[9.0; 3]),
        ],
        Chains => &[
            ("Shot Speed", &[22.; 5]),
            ("Range", &[8.5, 8.5, 8.5, 8.5, 9.5]),
        ],
        Quibble => &[
            ("CCDuration", &[1.1; 5]),
            ("SlowAmount", &[0.55, 0.6, 0.65, 0.7, 0.0]),
        ],
        Polite => &[
            ("PullInSpeed", &[12.; 5]),
            ("Range", &[8.0; 5]),
            (
                "Fortified Health Base",
                &[100.0, 125.0, 150.0, 175.0, 225.0],
            ),
            ("MaxHealthScaling", &[0.05; 5]),
            ("DefenseFinnStatScaling", &[0.18; 5]),
            ("Duration", &[2.0, 2.0, 2.0, 2.0, 3.0]),
        ],
        Accord => &[("PullDuration", &[0.41; 3])],
        Wolf => &[
            ("SHOT_SPEED", &[28.; 5]),
            ("RANGE", &[9.5; 5]),
            ("PULL_SPEED", &[35.; 5]),
        ],
        Landing => &[
            ("RANGE", &[180.; 3]),
            ("BARRIER_DURATION", &[3.; 3]),
            ("IMPACT_RADIUS", &[6.0; 3]),
            ("SLOW_STRENGTH", &[0.3, 0.4, 0.5]),
            ("SLOW_DURATION", &[3.; 3]),
        ],
        Fish => &[
            ("RANGE", &[8.0, 8.0, 8.0, 8.0, 9.5]),
            ("STUN_DURATION", &[0.5; 5]),
            ("STUN_DURATION_RATIO", &[0.0002; 5]),
            ("STUN_DURATION_CAP", &[1.; 5]),
            ("REG_DELAY_TIME", &[0.8; 5]),
        ],
        Whirl => &[
            ("SLOW_STRENGTH", &[0.45, 0.45, 0.45, 0.45, 0.6]),
            ("SLOW_DURATION", &[2.; 5]),
            ("DAMAGE_RADIUS", &[3.5; 5]),
            ("SPEEDBOOST", &[2.; 5]),
            ("SPEEDBOOST_DURATION", &[2.; 5]),
        ],
        Light => &[
            ("Duration", &[3.0; 5]),
            ("Movespeed Boost", &[0.8, 1.0, 1.2, 1.4, 1.8]),
        ],
        Trampoline => &[("MOVE_DISTANCE", &[6.5; 5]), ("Dash Duration", &[0.7; 5])],
        Plasma => &[
            ("RANGE", &[4.5; 5]),
            ("DASH_DURATION", &[0.2; 5]),
            ("ABILITY_SWAP_DURATION", &[3.0; 5]),
        ],
        Frenzy => &[("Stun_Duration", &[2.2; 3]), ("Range", &[6.; 3])],
        Trouble => &[
            ("DASH_DURATION", &[0.2; 5]),
            ("EMPOWERED_DURATION", &[3.0; 5]),
        ],
        Zoom => &[("Dash Distance", &[3.8; 5]), ("Dash Duration", &[0.4; 5])],
    };
    let template = EntityTemplate::from_hero_id(hero).unwrap();
    let slot = match slot {
        A => DataSlot::A,
        B => DataSlot::B,
        C => DataSlot::C,
    };
    for &(key, expected) in vars {
        let row = GameData::builtin()
            .ability_ranks_for_slot(template, slot, key)
            .unwrap();
        assert_eq!(row, expected, "{hero} {slot:?} {key}");
    }
}

// Wire order, operand bits and handle allocation are regression observations from
// the seeded Fold duel. A live movement retains the original anchor until landing.
// A restored scene declares the position at its own checkpoint.
struct Window {
    events: &'static [(u64, Step)],
    energy: u32,
    hp: u32,
    barrier: u32,
    fortified: u32,
    position: [u32; 2],
}

fn window(skill: Skill, rank: u8, path: Route) -> Window {
    match (skill, rank) {
        (Accord, 1) => Window {
            events: &[
                (702, Point(2, 0x41200000, FLOOR)),
                (711, Cooldown(0x4f7024a5, 90.0)),
                (711, Energy(0x43520000, 1)),
                (720, Energy(0x401e1480, 0)),
                (722, Push(ENEMY, 0x4156a258, [0x3fc00000, FLOOR, 0])),
                (722, Compact(OWNER, 61, 100016, 16486)),
                (722, Impact(ENEMY, 0xc2a6aaab, 10, 1, 0)),
            ],
            energy: 0x43547852,
            hp: 0x4423eaab,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40e00000]
            } else {
                [0, 0x3fc00000]
            },
        },
        (Accord, 2) => Window {
            events: &[
                (702, Point(2, 0x41200000, FLOOR)),
                (711, Cooldown(0x4f7024a5, 75.0)),
                (711, Energy(0x43520000, 1)),
                (720, Energy(0x401e1480, 0)),
                (722, Push(ENEMY, 0x4156a258, [0x3fc00000, FLOOR, 0])),
                (722, Compact(OWNER, 61, 100016, 16486)),
                (722, Impact(ENEMY, 0xc37a0000, 10, 1, 0)),
            ],
            energy: 0x43547852,
            hp: 0x43f48000,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40e00000]
            } else {
                [0, 0x3fc00000]
            },
        },
        (Accord, 3) => Window {
            events: &[
                (702, Point(2, 0x41200000, FLOOR)),
                (711, Cooldown(0x4f7024a5, 60.0)),
                (711, Energy(0x43520000, 1)),
                (720, Energy(0x401e1480, 0)),
                (722, Push(ENEMY, 0x4156a258, [0x3fc00000, FLOOR, 0])),
                (722, Compact(OWNER, 61, 100016, 16486)),
                (722, Impact(ENEMY, 0xc3d05555, 10, 1, 0)),
            ],
            energy: 0x43547852,
            hp: 0x43a12aab,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40e00000]
            } else {
                [0, 0x3fc00000]
            },
        },
        (Chains, 1) => Window {
            events: &[
                (702, Point(0, 0x41200000, FLOOR)),
                (709, Cooldown(0xe65fcfc6, 5.0)),
                (709, Energy(0x43b40000, 1)),
                (716, Compact(OWNER, 61, 100008, 16486)),
                (716, Compact(ENEMY, 775, 4194903, 18432)),
                (716, Impact(ENEMY, 0xc2055555, 10, 1, 0)),
                (716, Adjust(0xe65fcfc6, -4.65)),
                (720, Energy(0x40185200, 0)),
            ],
            energy: 0x43b530a4,
            hp: 0x443142fd,
            barrier: 0,
            fortified: 0,
            position: [0, 0x41066666],
        },
        (Chains, 3) => Window {
            events: &[
                (702, Point(0, 0x41200000, FLOOR)),
                (709, Cooldown(0xe65fcfc6, 4.0)),
                (709, Energy(0x43b40000, 1)),
                (716, Compact(OWNER, 61, 100008, 16486)),
                (716, Compact(ENEMY, 775, 4194903, 18432)),
                (716, Impact(ENEMY, 0xc2c80000, 10, 1, 0)),
                (716, Adjust(0xe65fcfc6, -3.65)),
                (720, Energy(0x40185200, 0)),
            ],
            energy: 0x43b530a4,
            hp: 0x44209852,
            barrier: 0,
            fortified: 0,
            position: [0, 0x41066666],
        },
        (Chains, 5) => Window {
            events: &[
                (702, Point(0, 0x41200000, FLOOR)),
                (709, Cooldown(0xe65fcfc6, 3.0)),
                (709, Energy(0x43b40000, 1)),
                (716, Compact(OWNER, 61, 100008, 16486)),
                (716, Compact(ENEMY, 775, 4194903, 18432)),
                (716, Impact(ENEMY, 0xc326aaab, 10, 1, 0)),
                (716, Adjust(0xe65fcfc6, -2.65)),
                (720, Energy(0x40185200, 0)),
            ],
            energy: 0x43b530a4,
            hp: 0x440feda7,
            barrier: 0,
            fortified: 0,
            position: [0, 0x41066666],
        },
        (Fish, 1) => Window {
            events: &[
                (709, Point(0, 0x41000000, FLOOR)),
                (709, Anchor(0, 0)),
                (709, Compact(OWNER, 61, 30000, 16486)),
                (709, Cooldown(0x70760f00, 12.0)),
                (709, Energy(0x43960000, 1)),
                (709, Compact(40000, 949, 30001, 14950)),
                (720, Energy(0x405e1480, 0)),
                (725, Compact(OWNER, 61, 100016, 16486)),
                (725, Compact(ENEMY, 22, 4194820, 14336)),
                (725, Compact(40000, 950, 30003, 18432)),
                (725, Impact(ENEMY, 0xc2055555, 10, 1, 0)),
            ],
            energy: 0x4397bc29,
            hp: 0x44306aab,
            barrier: 0,
            fortified: 0,
            position: [0, 0x41000000],
        },
        (Fish, 3) => Window {
            events: &[
                (709, Point(0, 0x41000000, FLOOR)),
                (709, Anchor(0, 0)),
                (709, Compact(OWNER, 61, 30000, 16486)),
                (709, Cooldown(0x70760f00, 11.0)),
                (709, Energy(0x438c0000, 1)),
                (709, Compact(40000, 949, 30001, 14950)),
                (720, Energy(0x405e1480, 0)),
                (725, Compact(OWNER, 61, 100016, 16486)),
                (725, Compact(ENEMY, 22, 4194820, 14336)),
                (725, Compact(40000, 950, 30003, 18432)),
                (725, Impact(ENEMY, 0xc2b75555, 10, 1, 0)),
            ],
            energy: 0x438dbc29,
            hp: 0x4421d555,
            barrier: 0,
            fortified: 0,
            position: [0, 0x41000000],
        },
        (Fish, 5) => Window {
            events: &[
                (709, Point(0, 0x41000000, FLOOR)),
                (709, Anchor(0, 0)),
                (709, Compact(OWNER, 61, 30000, 16486)),
                (709, Cooldown(0x70760f00, 10.0)),
                (709, Energy(0x43820000, 1)),
                (709, Compact(40000, 949, 30001, 14950)),
                (720, Energy(0x405e1480, 0)),
                (725, Compact(OWNER, 61, 100016, 16486)),
                (725, Compact(ENEMY, 22, 4194820, 14336)),
                (725, Compact(40000, 950, 30003, 18432)),
                (725, Impact(ENEMY, 0xc3332aab, 10, 1, 0)),
            ],
            energy: 0x4383bc29,
            hp: 0x440bf555,
            barrier: 0,
            fortified: 0,
            position: [0, 0x41000000],
        },
        (Frenzy, 1) => Window {
            events: &[
                (702, Target(2, ENEMY)),
                (702, Cooldown(0x6a863145, 80.0)),
                (702, Energy(0x43200000, 1)),
                (702, Compact(ENEMY, 22, 4194820, 16486)),
                (703, Compact(OWNER, 61, 100000, 16486)),
                (703, Compact(OWNER, 396, 4194579, 16896)),
                (703, Impact(ENEMY, 0xc1d41f07, 10, 1, 0)),
                (707, Compact(OWNER, 61, 100001, 16486)),
                (707, Impact(ENEMY, 0xc1d41f07, 10, 1, 0)),
                (711, Compact(OWNER, 61, 100010, 16486)),
                (711, Impact(ENEMY, 0xc1d41f07, 10, 1, 0)),
            ],
            energy: 0x43200000,
            hp: 0x4424dd18,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40800000]
            } else {
                [0x40800000, 0x40800000]
            },
        },
        (Frenzy, 2) => Window {
            events: &[
                (702, Target(2, ENEMY)),
                (702, Cooldown(0x6a863145, 65.0)),
                (702, Energy(0x43020000, 1)),
                (702, Compact(ENEMY, 22, 4194820, 16486)),
                (703, Compact(OWNER, 61, 100000, 16486)),
                (703, Compact(OWNER, 396, 4194579, 16896)),
                (703, Impact(ENEMY, 0xc22e3e0f, 10, 1, 0)),
                (707, Compact(OWNER, 61, 100001, 16486)),
                (707, Impact(ENEMY, 0xc22e3e0f, 10, 1, 0)),
                (711, Compact(OWNER, 61, 100010, 16486)),
                (711, Impact(ENEMY, 0xc22e3e0f, 10, 1, 0)),
            ],
            energy: 0x43020000,
            hp: 0x4418145d,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40800000]
            } else {
                [0x40800000, 0x40800000]
            },
        },
        (Frenzy, 3) => Window {
            events: &[
                (702, Target(2, ENEMY)),
                (702, Cooldown(0x6a863145, 50.0)),
                (702, Energy(0x42c80000, 1)),
                (702, Compact(ENEMY, 22, 4194820, 16486)),
                (703, Compact(OWNER, 61, 100000, 16486)),
                (703, Compact(OWNER, 396, 4194579, 16896)),
                (703, Impact(ENEMY, 0xc2726c9b, 10, 1, 0)),
                (707, Compact(OWNER, 61, 100001, 16486)),
                (707, Impact(ENEMY, 0xc2726c9b, 10, 1, 0)),
                (711, Compact(OWNER, 61, 100010, 16486)),
                (711, Impact(ENEMY, 0xc2726c9b, 10, 1, 0)),
            ],
            energy: 0x42c80000,
            hp: 0x440b4ba2,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40800000]
            } else {
                [0x40800000, 0x40800000]
            },
        },
        (Gift, 1) => Window {
            events: &[
                (702, Target(0, u32::MAX)),
                (702, Compact(ENEMY, 387, 30000, 17664)),
                (702, Cooldown(0xdd767e13, 12.0)),
                (702, Energy(0x438c0000, 1)),
                (702, Compact(ENEMY, 389, 4194822, 15155)),
                (702, Compact(ENEMY, 387, 4194899, 17664)),
            ],
            energy: 0x438c0000,
            hp: 0x4438c000,
            barrier: 0,
            fortified: 0,
            position: [0, 0x409ccccd],
        },
        (Gift, 3) => Window {
            events: &[
                (702, Target(0, u32::MAX)),
                (702, Compact(ENEMY, 387, 30000, 17920)),
                (702, Cooldown(0xdd767e13, 10.0)),
                (702, Energy(0x437a0000, 1)),
                (702, Compact(ENEMY, 389, 4194822, 15155)),
                (702, Compact(ENEMY, 387, 4194899, 17920)),
            ],
            energy: 0x437a0000,
            hp: 0x4438c000,
            barrier: 0,
            fortified: 0,
            position: [0, 0x409ccccd],
        },
        (Gift, 5) => Window {
            events: &[
                (702, Target(0, u32::MAX)),
                (702, Compact(ENEMY, 387, 30000, 18176)),
                (702, Cooldown(0xdd767e13, 8.0)),
                (702, Energy(0x435c0000, 1)),
                (702, Compact(ENEMY, 389, 4194822, 15155)),
                (702, Compact(ENEMY, 387, 4194899, 18176)),
            ],
            energy: 0x435c0000,
            hp: 0x4438c000,
            barrier: 0,
            fortified: 0,
            position: [0, 0x409ccccd],
        },
        (Landing, 1) => Window {
            events: &[
                (702, Point(3, 0x40c00000, FLOOR)),
                (721, Push(ENEMY, 0x41400000, [0x41300000, FLOOR, 0])),
                (721, Compact(OWNER, 61, 100016, 16486)),
                (721, Cooldown(0xd4effaca, 100.0)),
                (721, Energy(0x42940000, 1)),
                (721, Compact(OWNER, 1151, 4194648, 16896)),
                (721, Compact(ENEMY, 22, 4194820, 14950)),
                (721, Compact(OWNER, 347, 4194580, 16896)),
                (721, Compact(ENEMY, 1150, 4194822, 16896)),
                (721, Impact(ENEMY, 0xc391d555, 10, 1, 0)),
                (721, Barrier(0x439f47ae, 0)),
                (740, Energy(0x4008f5c0, 0)),
                (760, Energy(0x4008f5c0, 0)),
            ],
            energy: 0x429c8f5c,
            hp: 0x43e30bf3,
            barrier: 0x439f47ae,
            fortified: 0,
            position: if path == Live {
                [0, 0x41000000]
            } else {
                [0x40c00000, 0x41300000]
            },
        },
        (Light, 1) => Window {
            events: &[
                (702, Target(2, u32::MAX)),
                (702, Cooldown(0x26728e30, 12.0)),
                (702, Energy(0x43700000, 1)),
                (702, Compact(OWNER, 21, 4194579, 16896)),
                (702, Compact(OWNER, 880, 4194580, 16896)),
                (702, Barrier(0x42960000, 0)),
            ],
            energy: 0x43700000,
            hp: 0x4438c000,
            barrier: 0x42960000,
            fortified: 0,
            position: [0, 0x40000000],
        },
        (Light, 3) => Window {
            events: &[
                (702, Target(2, u32::MAX)),
                (702, Cooldown(0x26728e30, 12.0)),
                (702, Energy(0x435c0000, 1)),
                (702, Compact(OWNER, 21, 4194579, 16896)),
                (702, Compact(OWNER, 880, 4194580, 16896)),
                (702, Barrier(0x43250000, 0)),
            ],
            energy: 0x435c0000,
            hp: 0x4438c000,
            barrier: 0x43250000,
            fortified: 0,
            position: [0, 0x40000000],
        },
        (Landing, 2) => Window {
            events: &[
                (702, Point(3, 0x40c00000, FLOOR)),
                (721, Push(ENEMY, 0x41400000, [0x41300000, FLOOR, 0])),
                (721, Compact(OWNER, 61, 100016, 16486)),
                (721, Cooldown(0xd4effaca, 90.0)),
                (721, Energy(0x42940000, 1)),
                (721, Compact(OWNER, 1151, 4194648, 16896)),
                (721, Compact(ENEMY, 22, 4194820, 14950)),
                (721, Compact(OWNER, 347, 4194580, 16896)),
                (721, Compact(ENEMY, 1150, 4194822, 16896)),
                (721, Impact(ENEMY, 0xc3dac000, 10, 1, 0)),
                (721, Barrier(0x43ddc7ae, 0)),
                (740, Energy(0x4008f5c0, 0)),
                (760, Energy(0x4008f5c0, 0)),
            ],
            energy: 0x429c8f5c,
            hp: 0x439a2148,
            barrier: 0x43ddc7ae,
            fortified: 0,
            position: if path == Live {
                [0, 0x41000000]
            } else {
                [0x40c00000, 0x41300000]
            },
        },
        (Light, 5) => Window {
            events: &[
                (702, Target(2, u32::MAX)),
                (702, Cooldown(0x26728e30, 12.0)),
                (702, Energy(0x43480000, 1)),
                (702, Compact(OWNER, 21, 4194579, 16896)),
                (702, Compact(OWNER, 880, 4194580, 16896)),
                (702, Barrier(0x43960000, 0)),
            ],
            energy: 0x43480000,
            hp: 0x4438c000,
            barrier: 0x43960000,
            fortified: 0,
            position: [0, 0x40000000],
        },
        (Plasma, 1) => Window {
            events: &[
                (702, Point(1, 0x40c00000, FLOOR)),
                (702, Cooldown(0x21c558ca, 20.0)),
                (702, Cooldown(0x20c55737, 0.0)),
                (702, Energy(0x42ee0000, 1)),
                (702, Compact(OWNER, 1073, 4194612, 16896)),
            ],
            energy: 0x42ee0000,
            hp: 0x4438c000,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40000000]
            } else {
                [0x40900000, 0x40000000]
            },
        },
        (Landing, 3) => Window {
            events: &[
                (702, Point(3, 0x40c00000, FLOOR)),
                (721, Push(ENEMY, 0x41400000, [0x41300000, FLOOR, 0])),
                (721, Compact(OWNER, 61, 100016, 16486)),
                (721, Cooldown(0xd4effaca, 80.0)),
                (721, Energy(0x42940000, 1)),
                (721, Compact(OWNER, 1151, 4194648, 16896)),
                (721, Compact(ENEMY, 22, 4194820, 14950)),
                (721, Compact(OWNER, 347, 4194580, 16896)),
                (721, Compact(ENEMY, 1150, 4194822, 16896)),
                (721, Impact(ENEMY, 0xc411d555, 10, 1, 0)),
                (721, Barrier(0x440e23d7, 0)),
                (740, Energy(0x4008f5c0, 0)),
                (760, Energy(0x4008f5c0, 0)),
            ],
            energy: 0x429c8f5c,
            hp: 0x43226d3c,
            barrier: 0x440e23d7,
            fortified: 0,
            position: if path == Live {
                [0, 0x41000000]
            } else {
                [0x40c00000, 0x41300000]
            },
        },
        (Polite, 1) => Window {
            events: &[
                (702, Target(1, u32::MAX)),
                (717, Push(ENEMY, 0x41400000, [0x409ccccd, FLOOR, 0])),
                (717, Compact(OWNER, 61, 100008, 16486)),
                (717, Cooldown(0x4e702312, 10.0)),
                (717, Energy(0x43660000, 1)),
                (717, Compact(OWNER, 632, 4194597, 16384)),
                (717, Impact(ENEMY, 0xc27a0000, 10, 1, 0)),
                (717, FortifiedHealth(0x431b6667, 0)),
                (720, Energy(0x401e1480, 0)),
            ],
            energy: 0x43687852,
            hp: 0x4429f852,
            barrier: 0,
            fortified: 0x431b6667,
            position: match path {
                Live => [0, 0x40fccccd],
                Seek => [0, 0x40c33334],
                Observer | Reconnect => [0, 0x409ccccd],
            },
        },
        (Plasma, 3) => Window {
            events: &[
                (702, Point(1, 0x40c00000, FLOOR)),
                (702, Cooldown(0x21c558ca, 16.0)),
                (702, Cooldown(0x20c55737, 0.0)),
                (702, Energy(0x42da0000, 1)),
                (702, Compact(OWNER, 1073, 4194612, 16896)),
            ],
            energy: 0x42da0000,
            hp: 0x4438c000,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40000000]
            } else {
                [0x40900000, 0x40000000]
            },
        },
        (Plasma, 5) => Window {
            events: &[
                (702, Point(1, 0x40c00000, FLOOR)),
                (702, Cooldown(0x21c558ca, 12.0)),
                (702, Cooldown(0x20c55737, 0.0)),
                (702, Energy(0x42c60000, 1)),
                (702, Compact(OWNER, 1073, 4194612, 16896)),
            ],
            energy: 0x42c60000,
            hp: 0x4438c000,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40000000]
            } else {
                [0x40900000, 0x40000000]
            },
        },
        (Polite, 3) => Window {
            events: &[
                (702, Target(1, u32::MAX)),
                (717, Push(ENEMY, 0x41400000, [0x409ccccd, FLOOR, 0])),
                (717, Compact(OWNER, 61, 100008, 16486)),
                (717, Cooldown(0x4e702312, 9.0)),
                (717, Energy(0x435c0000, 1)),
                (717, Compact(OWNER, 632, 4194597, 16384)),
                (717, Impact(ENEMY, 0xc311d555, 10, 1, 0)),
                (717, FortifiedHealth(0x434d6667, 0)),
                (720, Energy(0x401e1480, 0)),
            ],
            energy: 0x435e7852,
            hp: 0x441522fd,
            barrier: 0,
            fortified: 0x434d6667,
            position: match path {
                Live => [0, 0x40fccccd],
                Seek => [0, 0x40c33334],
                Observer | Reconnect => [0, 0x409ccccd],
            },
        },
        (Quibble, 1) => Window {
            events: &[
                (702, Point(0, 0x40000000, FLOOR)),
                (717, Compact(OWNER, 61, 100008, 16486)),
                (717, Cooldown(0x4d70217f, 10.0)),
                (717, Energy(0x43660000, 1)),
                (717, Compact(ENEMY, 629, 4194822, 15462)),
                (717, Impact(ENEMY, 0xc326aaab, 10, 1, 0)),
                (720, Energy(0x401e1480, 0)),
            ],
            energy: 0x43687852,
            hp: 0x440feda7,
            barrier: 0,
            fortified: 0,
            position: [0, 0x40000000],
        },
        (Polite, 5) => Window {
            events: &[
                (702, Target(1, u32::MAX)),
                (717, Push(ENEMY, 0x41400000, [0x409ccccd, FLOOR, 0])),
                (717, Compact(OWNER, 61, 100008, 16486)),
                (717, Cooldown(0x4e702312, 8.0)),
                (717, Energy(0x43520000, 1)),
                (717, Compact(OWNER, 632, 4194597, 16896)),
                (717, Impact(ENEMY, 0xc3652aab, 10, 1, 0)),
                (717, FortifiedHealth(0x438c3333, 0)),
                (720, Energy(0x401e1480, 0)),
            ],
            energy: 0x43547852,
            hp: 0x44004da7,
            barrier: 0,
            fortified: 0x438c3333,
            position: match path {
                Live => [0, 0x40fccccd],
                Seek => [0, 0x40c33334],
                Observer | Reconnect => [0, 0x409ccccd],
            },
        },
        (Quibble, 3) => Window {
            events: &[
                (702, Point(0, 0x40000000, FLOOR)),
                (717, Compact(OWNER, 61, 100008, 16486)),
                (717, Cooldown(0x4d70217f, 8.0)),
                (717, Energy(0x435c0000, 1)),
                (717, Compact(ENEMY, 629, 4194822, 15462)),
                (717, Impact(ENEMY, 0xc3a6aaab, 10, 1, 0)),
                (720, Energy(0x401e1480, 0)),
            ],
            energy: 0x435e7852,
            hp: 0x43cc85f9,
            barrier: 0,
            fortified: 0,
            position: [0, 0x40000000],
        },
        (Trampoline, 1) => Window {
            events: &[
                (702, Point(1, 0x41000000, FLOOR)),
                (702, Cooldown(0xbb69e93f, 15.0)),
                (702, Energy(0x43a50000, 1)),
                (702, Compact(OWNER, 423, 4194584, 17664)),
                (702, Compact(40000, 430, 30000, 18944)),
            ],
            energy: 0x43a50000,
            hp: 0x4438c000,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40000000]
            } else {
                [0x40d00000, 0x40000000]
            },
        },
        (Quibble, 5) => Window {
            events: &[
                (702, Point(0, 0x40000000, FLOOR)),
                (717, Compact(OWNER, 61, 100008, 16486)),
                (717, Cooldown(0x4d70217f, 6.0)),
                (717, Energy(0x43520000, 1)),
                (717, Compact(ENEMY, 22, 4194820, 15462)),
                (717, Impact(ENEMY, 0xc3fa0000, 10, 1, 0)),
                (720, Energy(0x401e1480, 0)),
            ],
            energy: 0x43547852,
            hp: 0x43726148,
            barrier: 0,
            fortified: 0,
            position: [0, 0x40000000],
        },
        (Trampoline, 3) => Window {
            events: &[
                (702, Point(1, 0x41000000, FLOOR)),
                (702, Cooldown(0xbb69e93f, 14.0)),
                (702, Energy(0x43a00000, 1)),
                (702, Compact(OWNER, 423, 4194584, 17664)),
                (702, Compact(40000, 430, 30000, 18944)),
            ],
            energy: 0x43a00000,
            hp: 0x4438c000,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40000000]
            } else {
                [0x40d00000, 0x40000000]
            },
        },
        (Trouble, 1) => Window {
            events: &[
                (702, Point(1, 0x40800000, FLOOR)),
                (703, Compact(OWNER, 61, 100000, 16486)),
                (703, Cooldown(0xaf1bdced, 0.5)),
                (703, Energy(0x43a00000, 1)),
                (703, Compact(OWNER, 892, 4194583, 16896)),
                (703, Impact(ENEMY, 0xc2855555, 10, 1, 0)),
            ],
            energy: 0x43a00000,
            hp: 0x44281555,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40000000]
            } else {
                [0x40800000, 0x40000000]
            },
        },
        (Trampoline, 5) => Window {
            events: &[
                (702, Point(1, 0x41000000, FLOOR)),
                (702, Cooldown(0xbb69e93f, 12.0)),
                (702, Energy(0x439b0000, 1)),
                (702, Compact(OWNER, 423, 4194584, 17664)),
                (702, Compact(40000, 430, 30000, 18944)),
            ],
            energy: 0x439b0000,
            hp: 0x4438c000,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40000000]
            } else {
                [0x40d00000, 0x40000000]
            },
        },
        (Trouble, 3) => Window {
            events: &[
                (702, Point(1, 0x40800000, FLOOR)),
                (703, Compact(OWNER, 61, 100000, 16486)),
                (703, Cooldown(0xaf1bdced, 0.5)),
                (703, Energy(0x43910000, 1)),
                (703, Compact(OWNER, 892, 4194583, 16896)),
                (703, Impact(ENEMY, 0xc2e95555, 10, 1, 0)),
            ],
            energy: 0x43910000,
            hp: 0x441b9555,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40000000]
            } else {
                [0x40800000, 0x40000000]
            },
        },
        (Verse, 1) => Window {
            events: &[
                (702, Target(2, u32::MAX)),
                (741, Compact(OWNER, 61, 100032, 16486)),
                (741, Cooldown(0xdf768139, 100.0)),
                (741, Energy(0x43820000, 1)),
                (741, Compact(OWNER, 391, 4194581, 16640)),
                (741, Impact(ENEMY, 0xc426aaab, 10, 1, 0)),
                (741, FortifiedHealth(0x43960000, 0)),
            ],
            energy: 0x43820000,
            hp: 0x4290aaa8,
            barrier: 0,
            fortified: 0x43960000,
            position: [0, 0x410e6666],
        },
        (Trouble, 5) => Window {
            events: &[
                (702, Point(1, 0x40800000, FLOOR)),
                (703, Compact(OWNER, 61, 100000, 16486)),
                (703, Cooldown(0xaf1bdced, 0.2)),
                (703, Energy(0x43820000, 1)),
                (703, Compact(OWNER, 892, 4194583, 16896)),
                (703, Impact(ENEMY, 0xc326aaab, 10, 1, 0)),
            ],
            energy: 0x43820000,
            hp: 0x440f1555,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40000000]
            } else {
                [0x40800000, 0x40000000]
            },
        },
        (Verse, 2) => Window {
            events: &[
                (702, Target(2, u32::MAX)),
                (741, Compact(OWNER, 61, 100032, 16486)),
                (741, Cooldown(0xdf768139, 80.0)),
                (741, Energy(0x43520000, 1)),
                (741, Compact(OWNER, 391, 4194581, 16640)),
                (741, Impact(ENEMY, 0xc438c000, 10, 1, 0)),
                (741, FortifiedHealth(0x44098000, 0)),
            ],
            energy: 0x43520000,
            hp: 0,
            barrier: 0,
            fortified: 0x44098000,
            position: [0, 0x410e6666],
        },
        (Whirl, 1) => Window {
            events: &[
                (702, Compact(OWNER, 61, 100000, 16486)),
                (702, Target(1, u32::MAX)),
                (702, Cooldown(0xb7cfda74, 12.0)),
                (702, Energy(0x42fc0000, 1)),
                (702, Compact(OWNER, 21, 4194579, 16384)),
                (702, Compact(ENEMY, 35, 4194822, 16384)),
                (702, Impact(ENEMY, 0xc2055555, 10, 1, 0)),
            ],
            energy: 0x42fc0000,
            hp: 0x44306aab,
            barrier: 0,
            fortified: 0,
            position: [0, 0x4059999a],
        },
        (Whirl, 3) => Window {
            events: &[
                (702, Compact(OWNER, 61, 100000, 16486)),
                (702, Target(1, u32::MAX)),
                (702, Cooldown(0xb7cfda74, 11.0)),
                (702, Energy(0x42e80000, 1)),
                (702, Compact(OWNER, 21, 4194579, 16384)),
                (702, Compact(ENEMY, 35, 4194822, 16384)),
                (702, Impact(ENEMY, 0xc2c80000, 10, 1, 0)),
            ],
            energy: 0x42e80000,
            hp: 0x441fc000,
            barrier: 0,
            fortified: 0,
            position: [0, 0x4059999a],
        },
        (Verse, 3) => Window {
            events: &[
                (702, Target(2, u32::MAX)),
                (741, Compact(OWNER, 61, 100032, 16486)),
                (741, Cooldown(0xdf768139, 60.0)),
                (741, Energy(0x43200000, 1)),
                (741, Compact(OWNER, 391, 4194581, 16640)),
                (741, Impact(ENEMY, 0xc438c000, 10, 1, 0)),
                (741, FortifiedHealth(0x44480000, 0)),
            ],
            energy: 0x43200000,
            hp: 0,
            barrier: 0,
            fortified: 0x44480000,
            position: [0, 0x410e6666],
        },
        (Whirl, 5) => Window {
            events: &[
                (702, Compact(OWNER, 61, 100000, 16486)),
                (702, Target(1, u32::MAX)),
                (702, Cooldown(0xb7cfda74, 9.0)),
                (702, Energy(0x42d40000, 1)),
                (702, Compact(OWNER, 21, 4194579, 16384)),
                (702, Compact(ENEMY, 35, 4194822, 16384)),
                (702, Impact(ENEMY, 0xc3480000, 10, 1, 0)),
            ],
            energy: 0x42d40000,
            hp: 0x4406c000,
            barrier: 0,
            fortified: 0,
            position: [0, 0x4059999a],
        },
        (Wolf, 1) => Window {
            events: &[
                (702, Point(0, 0x41200000, FLOOR)),
                (704, Cooldown(0xd2eff7a4, 18.0)),
                (704, Energy(0x42bc0000, 1)),
                (710, Push(ENEMY, 0x420c0000, [0x3fbffffc, FLOOR, 0])),
                (710, Compact(OWNER, 61, 100000, 16486)),
                (710, Compact(ENEMY, 22, 4194820, 13926)),
                (710, Impact(ENEMY, 0xc3098000, 10, 1, 0)),
                (720, Energy(0x4008f5c0, 0)),
            ],
            energy: 0x42c047ae,
            hp: 0x44173852,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x41166666]
            } else {
                [0, 0x3fbffffc]
            },
        },
        (Zoom, 1) => Window {
            events: &[
                (702, Point(0, 0x40733333, FLOOR)),
                (703, Point(3, 0x40733333, FLOOR)),
                (703, Cooldown(0x19616cf9, 7.0)),
                (703, Energy(0x43200000, 1)),
            ],
            energy: 0x43200000,
            hp: 0x4438c000,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40000000]
            } else {
                [0x40733333, 0x40000000]
            },
        },
        (Wolf, 3) => Window {
            events: &[
                (702, Point(0, 0x41200000, FLOOR)),
                (704, Cooldown(0xd2eff7a4, 16.0)),
                (704, Energy(0x42bc0000, 1)),
                (710, Push(ENEMY, 0x420c0000, [0x3fbffffc, FLOOR, 0])),
                (710, Compact(OWNER, 61, 100000, 16486)),
                (710, Compact(ENEMY, 22, 4194820, 13926)),
                (710, Impact(ENEMY, 0xc38fc000, 10, 1, 0)),
                (720, Energy(0x4008f5c0, 0)),
            ],
            energy: 0x42c047ae,
            hp: 0x43e370a4,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x41166666]
            } else {
                [0, 0x3fbffffc]
            },
        },
        (Zoom, 3) => Window {
            events: &[
                (702, Point(0, 0x40733333, FLOOR)),
                (703, Point(3, 0x40733333, FLOOR)),
                (703, Cooldown(0x19616cf9, 6.0)),
                (703, Energy(0x43160000, 1)),
            ],
            energy: 0x43160000,
            hp: 0x4438c000,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40000000]
            } else {
                [0x40733333, 0x40000000]
            },
        },
        (Wolf, 5) => Window {
            events: &[
                (702, Point(0, 0x41200000, FLOOR)),
                (704, Cooldown(0xd2eff7a4, 12.0)),
                (704, Energy(0x42bc0000, 1)),
                (710, Push(ENEMY, 0x420c0000, [0x3fbffffc, FLOOR, 0])),
                (710, Compact(OWNER, 61, 100000, 16486)),
                (710, Compact(ENEMY, 22, 4194820, 13926)),
                (710, Impact(ENEMY, 0xc3dac000, 10, 1, 0)),
                (720, Energy(0x4008f5c0, 0)),
            ],
            energy: 0x42c047ae,
            hp: 0x439870a4,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x41166666]
            } else {
                [0, 0x3fbffffc]
            },
        },
        (Zoom, 5) => Window {
            events: &[
                (702, Point(0, 0x40733333, FLOOR)),
                (703, Point(3, 0x40733333, FLOOR)),
                (703, Cooldown(0x19616cf9, 4.0)),
                (703, Energy(0x430c0000, 1)),
            ],
            energy: 0x430c0000,
            hp: 0x4438c000,
            barrier: 0,
            fortified: 0,
            position: if path == Live {
                [0, 0x40000000]
            } else {
                [0x40733333, 0x40000000]
            },
        },

        _ => unreachable!(),
    }
}

async fn exercise(skill: Skill, rank: u8, path: Route) {
    let (mut d, start) = prepare(skill, rank);
    let w = window(skill, rank, path);
    let m = check_cast(&mut d, path, start, w.events, w.energy, w.hp).await;
    let caster = &m.actors[&OWNER];
    assert_eq!(
        (caster.barrier.to_bits(), caster.fortified.to_bits()),
        (w.barrier, w.fortified)
    );
    assert_eq!(
        [
            caster.position[0].to_bits(),
            m.actors[&ENEMY].position[0].to_bits()
        ],
        w.position
    );
}

macro_rules! ranks {
    ($($name:ident => ($skill:ident, $rank:literal)),+ $(,)?)=>{
        $(async fn $name(path: Route){exercise($skill,$rank,path).await;})+
        delivery_routes!($($name),+);
    }
}

ranks!(
    accord_rank_1 => (Accord, 1),
    accord_rank_2 => (Accord, 2),
    accord_rank_3 => (Accord, 3),
    chains_rank_1 => (Chains, 1),
    chains_rank_3 => (Chains, 3),
    chains_rank_5 => (Chains, 5),
    fish_rank_1 => (Fish, 1),
    fish_rank_3 => (Fish, 3),
    fish_rank_5 => (Fish, 5),
    frenzy_rank_1 => (Frenzy, 1),
    frenzy_rank_2 => (Frenzy, 2),
    frenzy_rank_3 => (Frenzy, 3),
    gift_rank_1 => (Gift, 1),
    gift_rank_3 => (Gift, 3),
    gift_rank_5 => (Gift, 5),
    landing_rank_1 => (Landing, 1),
    landing_rank_2 => (Landing, 2),
    landing_rank_3 => (Landing, 3),
    light_rank_1 => (Light, 1),
    light_rank_3 => (Light, 3),
    light_rank_5 => (Light, 5),
    plasma_rank_1 => (Plasma, 1),
    plasma_rank_3 => (Plasma, 3),
    plasma_rank_5 => (Plasma, 5),
    polite_rank_1 => (Polite, 1),
    polite_rank_3 => (Polite, 3),
    polite_rank_5 => (Polite, 5),
    quibble_rank_1 => (Quibble, 1),
    quibble_rank_3 => (Quibble, 3),
    quibble_rank_5 => (Quibble, 5),
    trampoline_rank_1 => (Trampoline, 1),
    trampoline_rank_3 => (Trampoline, 3),
    trampoline_rank_5 => (Trampoline, 5),
    trouble_rank_1 => (Trouble, 1),
    trouble_rank_3 => (Trouble, 3),
    trouble_rank_5 => (Trouble, 5),
    verse_rank_1 => (Verse, 1),
    verse_rank_2 => (Verse, 2),
    verse_rank_3 => (Verse, 3),
    whirl_rank_1 => (Whirl, 1),
    whirl_rank_3 => (Whirl, 3),
    whirl_rank_5 => (Whirl, 5),
    wolf_rank_1 => (Wolf, 1),
    wolf_rank_3 => (Wolf, 3),
    wolf_rank_5 => (Wolf, 5),
    zoom_rank_1 => (Zoom, 1),
    zoom_rank_3 => (Zoom, 3),
    zoom_rank_5 => (Zoom, 5),
);
