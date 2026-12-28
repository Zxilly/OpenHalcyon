//! First and final ranks of the native cast and impact tables. Drive actual
//! commands before reading the local, restored and spectator handler state.
use super::*;
use measurements::{Step::*, actions};
use rank_transitions::self_order;

fn check_curves(hero: &str, slot: AbilitySlot) {
    use halcyon_data::AbilitySlot as DataSlot;
    let rows: &[(&str, &[f32])] = match (hero, slot) {
        ("Alpha", B) => &[
            ("Health Cost", &[0.02; 5]),
            ("Health Cost Pct Inc Per Stack", &[0.02; 5]),
            ("Stacks Duration", &[8.; 5]),
            ("Max Stacks", &[4.; 5]),
        ],
        ("Anka", A) => &[
            ("Speed Amount", &[3.; 5]),
            ("Speed Duration", &[2.; 5]),
            ("TARGET_MARK_DUR", &[2.8; 5]),
            ("BLINK_AVAIL_DUR", &[2.5; 5]),
        ],
        ("Baptiste", B) => &[
            ("TETHER_DURATION", &[2.5; 5]),
            ("TETHER_RADIUS", &[4.; 5]),
            ("StunDuration", &[1.2, 1.2, 1.2, 1.2, 1.5]),
        ],
        ("Baptiste", C) => &[("DEBUFF_DURATION", &[1., 1.3, 1.6])],
        ("Caine", A) => &[("RANGE", &[8.0, 8.0, 8.0, 8.0, 9.5])],
        ("Grumpjaw", A) => &[("Minion Damage Multiplier", &[0.5; 5])],
        ("Gwen", B) => &[
            ("No Travel Duration", &[5.; 5]),
            ("Passive Speed Boost", &[0.6; 5]),
        ],
        ("Idris", A) => &[("Barrier Duration", &[2.; 5])],
        ("Inara", C) => &[
            ("RANGE", &[14.0; 3]),
            ("DECAYING_MSPD_STRENGTH", &[2.5; 3]),
            ("MSPD_DURATION", &[7.0, 8.0, 9.0]),
            ("DASH_AVAILABLE_DURATION", &[10.0; 3]),
        ],
        ("Ishtar", B) => &[("DAMAGE_REDUCTION", &[0.25; 5])],
        ("Karas", B) => &[
            ("FORWARD_DASH_DISTANCE", &[7.0; 5]),
            ("FORWARD_DASH_TIME", &[0.32; 5]),
        ],
        ("Kinetic", B) => &[("EMP_STUN_DURATION", &[0.2; 5])],
        ("Kinetic", C) => &[("RANGE", &[20.0; 3])],
        ("Koshka", B) => &[("BARRIER_DURATION", &[2.0; 5])],
        ("Hero009", B) => &[("LIFESTEAL_PER_STACK", &[0.05, 0.05, 0.05, 0.05, 0.075])],
        ("Lance", B) => &[
            ("Guard Arc Degrees", &[120.; 5]),
            ("Passive Damage Reduction Cap", &[0.5; 5]),
            ("Turret Mitigation", &[0.5; 5]),
        ],
        ("Lyra", A) => &[("Range", &[10.0, 10.0, 10.0, 10.0, 12.0])],
        ("Magnus", A) => &[("SPREAD_SHOTSPEED", &[12.; 5])],
        ("Magnus", C) => &[("MARKED_MULTIPLIER", &[0.5; 3])],
        ("Miho", A) => &[("Range", &[9.0; 5])],
        ("Miho", B) => &[("TIMEOUT_WINDOW", &[1.5; 5]), ("RANGE", &[9.0; 5])],
        ("Miho", C) => &[("RANGE", &[25.0; 3])],
        ("Petal", A) => &[
            ("LandMine Radius", &[1.9; 5]),
            ("Explosion Radius", &[1.9; 5]),
            ("KnockBackRange", &[1.0; 5]),
        ],
        ("Petal", C) => &[("Explode Radius", &[5.0; 3]), ("Slow", &[0.3; 3])],
        ("Ringo", B) => &[
            ("SpeedBuffDuration", &[4.; 5]),
            ("BonusASPDStrength", &[0.3, 0.4, 0.5, 0.6, 0.8]),
            ("BonusMSPDStrength", &[0.5, 0.5, 0.5, 0.5, 0.8]),
        ],
        ("Ringo", C) => &[
            ("ImpactSplashRadius", &[3.5; 3]),
            ("Burn_Duration", &[4.0; 3]),
        ],
        ("Hero016", A) => &[
            ("Range", &[8.; 5]),
            ("DashDuration", &[0.5; 5]),
            ("FirstImpactRadius", &[1.9; 5]),
            ("RagePerHeroHit", &[25., 25., 25., 25., 35.]),
            ("RupturedGroundDelay", &[0.8; 5]),
            ("Ground_Rupture_Duration", &[3.; 5]),
            ("Fortified_Health_Strength", &[50., 70., 90., 110., 150.]),
            ("Fortified_Health_Duration", &[4.; 5]),
            ("Ground_Rupture_Slow_Strength", &[0.4; 5]),
        ],
        ("Hero016", C) => &[
            ("FortifiedHealthStrength", &[50.0, 100.0, 150.0]),
            ("FortifiedHealthDuration", &[1.0; 3]),
            ("DamageRadius", &[1.9; 3]),
        ],
        ("Samuel", A) => &[
            ("Range", &[10.; 5]),
            ("Delay Before Second Shot", &[1.; 5]),
            ("Speed Boost While Firing", &[1.2; 5]),
            ("Empowered Splash Radius", &[3.; 5]),
        ],
        ("Samuel", B) => &[("Range", &[14.0, 18.0, 22.0, 26.0, 30.0])],
        ("Sanfeng", A) => &[
            ("COUNTER_BONUS", &[1.5; 5]),
            ("STUN_DURATION", &[0.6, 0.7, 0.8, 0.9, 1.0]),
            ("STANCE_DURATION", &[0.9; 5]),
            ("OVERDRIVE_DURATION", &[2.; 5]),
        ],
        ("Sanfeng", B) => &[("RANGE", &[9.0; 5])],
        ("Sanfeng", C) => &[("DAMAGE_RADIUS", &[6.5; 3]), ("STUN_DURATION", &[1.6; 3])],
        ("SAW", A) => &[
            ("LeapbackSpeed", &[18.0; 5]),
            ("LeapbackDistance", &[6.8; 5]),
            ("AttackOverrideDuration", &[2.2; 5]),
            ("Speed_Boost_Cap", &[3.0; 5]),
        ],
        ("SAW", C) => &[("SPLASH_RADIUS", &[3.0; 3])],
        ("Silvernail", A) => &[("TRIPWIRE_MAX_ALLOWED", &[3.; 5])],
        ("Silvernail", C) => &[("RANGE", &[9.0; 3]), ("MINIMUM_KNOCKBACK", &[2.2; 3])],
        ("Hero010", B) => &[
            ("DurationOnFire", &[5., 5., 5., 5., 7.]),
            ("Duration", &[8., 8., 8., 8., 10.]),
            ("Slow", &[0.4; 5]),
            ("SlowOnFire", &[0.2; 5]),
            ("MinionDmgReduce", &[0.5; 5]),
        ],
        ("Hero010", C) => &[
            ("SPEED_BOOST", &[1.0; 3]),
            ("TICKS_PER_SECOND", &[6.; 3]),
            ("Nonhero_Damage_Reduction", &[0.5; 3]),
        ],
        ("Skye", A) => &[
            ("MAX_DURATION", &[3.; 5]),
            ("Maximum_Slow_Strength", &[0.6; 5]),
        ],
        ("Varya", B) => &[
            ("REDASH_WINDOW", &[1.8; 5]),
            ("QUICK_SPEAR_WINDOW", &[2.5; 5]),
        ],
        ("Vox", A) => &[("Dash Shot Additional Range", &[2.0; 5])],
        ("Vox", B) => &[
            ("BounceBonusDamage", &[15.0, 30.0, 45.0, 60.0, 90.0]),
            ("BONUS_RESONANCE_RANGE", &[0.0, 0.0, 0.0, 0.0, 2.0]),
        ],
        ("Ylva", B) => &[("Range", &[5.5, 5.5, 5.5, 5.5, 7.5])],
        _ => unreachable!(),
    };
    let template = EntityTemplate::from_hero_id(hero).unwrap();
    let native = match slot {
        A => DataSlot::A,
        B => DataSlot::B,
        C => DataSlot::C,
    };
    for &(key, expected) in rows {
        let curve = GameData::builtin()
            .ability_ranks_for_slot(template, native, key)
            .unwrap();
        assert_eq!(curve, expected, "{hero} {slot:?} {key}");
    }
}

fn prepare(hero: &str, slot: AbilitySlot, rank: u8) -> (Duel, usize) {
    check_curves(hero, slot);
    let mut d = Duel::new(SoloBotsFold, hero, 1.5);
    {
        let mut r = d.seat.room.lock().unwrap();
        let e = &mut r.world.entities;
        e.set_ability_ranks(0, [rank, rank, rank.min(3)]);
    }
    let start = d.seat.history.len();
    match (hero, slot) {
        ("Hero016", C) => {
            d.order(Command::Attack(d.victim));
            for _ in 0..300 {
                walk(&mut d, 1);
                if d.seat.room.lock().unwrap().world.kit_resource(d.source) >= 60. {
                    break;
                }
            }
            d.order(Command::Stop);
            self_order(&mut d, C);
        }
        ("Hero009", B) => {
            d.order(Command::Attack(d.victim));
            walk(&mut d, 12);
            d.order(Command::Stop);
            d.order(Command::Cast {
                slot,
                target: CastTarget::Entity(d.victim),
            });
        }
        ("Petal", C) => {
            cast(&mut d, A, 1.);
            walk(&mut d, 25);
            self_order(&mut d, C);
        }
        ("SAW", _) => {
            self_order(&mut d, slot);
            walk(&mut d, 4);
            d.order(Command::Attack(d.victim));
        }
        ("Silvernail", A) => {
            cast(&mut d, A, 4.);
            walk(&mut d, 12);
            cast(&mut d, A, -4.);
        }
        ("Gwen" | "Inara" | "Ishtar" | "Koshka", _) | ("Ringo" | "Vox", B) | ("Sanfeng", A | C) => {
            self_order(&mut d, slot)
        }
        ("Alpha" | "Ylva", _) | ("Baptiste", B) | ("Ringo", C) => d.order(Command::Cast {
            slot,
            target: CastTarget::Entity(d.victim),
        }),
        ("Hero010", B) => {
            cast(&mut d, B, 1.5);
            walk(&mut d, 10);
            cast(&mut d, A, 5.);
        }
        ("Magnus", C) => {
            cast(&mut d, A, 4.);
            walk(&mut d, 13);
            cast(&mut d, C, 1.5);
        }
        (
            "Karas" | "Kinetic" | "Skye" | "Varya" | "Hero010" | "Caine" | "Anka" | "Silvernail"
            | "Baptiste",
            _,
        )
        | ("Magnus", A) => cast(&mut d, slot, 6.),
        ("Vox", A) => {
            self_order(&mut d, B);
            walk(&mut d, 10);
            cast(&mut d, A, 3.);
        }
        _ => cast(&mut d, slot, 1.5),
    }
    let ticks = match (hero, slot) {
        ("Baptiste", B) => 54,
        ("Ringo", C) | ("Hero010", C) | ("Sanfeng", C) => 48,
        ("Samuel", A) | ("Kinetic", C) | ("Magnus", C) | ("Lyra", A) => 34,
        ("Sanfeng", A) => 9,
        _ => 24,
    };
    walk(&mut d, ticks);
    (d, start)
}

fn balances(client: &WireClientModel) -> [u32; 5] {
    let owner = &client.actors[&OWNER];
    [
        owner.energy,
        owner.hp,
        client.actors[&ENEMY].hp,
        owner.barrier,
        owner.fortified,
    ]
    .map(f32::to_bits)
}

#[path = "../../../tests/sync_equivalence/native_cast_windows.rs"]
mod windows;
