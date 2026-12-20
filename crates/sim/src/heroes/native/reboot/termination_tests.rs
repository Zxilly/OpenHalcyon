//! ARAL 00 has one early break followed by an enemy-triggered reboot.
//! The uninterrupted case uses the content's charge and startup durations.
use super::*;
use crate::{CastTarget, CombatEvent, DamageSchool, Position, SimBuffKind, World};

const OWNER: u32 = 1;
const ENEMY: u32 = 2;

fn start() -> (World, Vec<Event>) {
    start_with(|_| {})
}

fn start_with(prepare: impl FnOnce(&mut World)) -> (World, Vec<Event>) {
    let mut w = World::new(43, 6);
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    let data = halcyon_data::GameData::builtin();
    w.select_hero(0, "Alpha", data).unwrap();
    w.select_hero(1, "Varya", data).unwrap();
    w.use_aral_lane().unwrap();
    w.enable_builtin_hero_kits();
    w.set_external_bot_driver(true);
    w.tick = 30 * TICK_HZ;
    w.entities.set_level(0, 12);
    w.entities.set_ability_ranks(0, [1, 1, 3]);
    prepare(&mut w);
    w.entities.set_position(0, Position { x: 0., y: 4. });
    w.entities.set_position(1, Position { x: 3., y: 4. });
    w.entities.set_max_hp(1, 3000.);
    w.entities.set_hp(1, 3000.);
    // The original cast occurs during hero combat. Keep controller 123's
    // out-of-combat healing separate from stat 1's natural regeneration.
    w.interrupt_aral_regen(0, 1);
    w.command(
        OWNER,
        Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::SelfCast,
        },
    )
    .unwrap();
    let opening = w.step();
    assert_eq!(
        w.alpha_detonation_deadline(OWNER),
        Some(w.tick + 3 * TICK_HZ)
    );
    assert_eq!(w.entities.hp(0), 1.);
    assert_eq!(w.entities.shield_state(0).barrier, 1000.);
    (w, opening)
}

fn count_blasts(events: &[Event]) -> usize {
    events.iter().filter(|event| matches!(event,
        Event::Combat(CombatEvent::Damage { source: OWNER, target: ENEMY, amount, .. }) if *amount > 0.
    )).count()
}

fn count_starts(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::HeroAbility(HeroAbilityEvent::AlphaSelfDestruct { source: OWNER })
            )
        })
        .count()
}

fn count_reboots(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::HeroAbility(HeroAbilityEvent::RebootStarted { actor: OWNER, .. })
            )
        })
        .count()
}

#[test]
fn aral_termination_protocol_swaps_speed_once_and_reboots_after_the_delayed_contact() {
    let (mut w, mut all) = start();
    let start = w.tick;
    for elapsed in 0..=3 * TICK_HZ {
        if elapsed != 0 {
            all.extend(w.step());
        }
        let movement = w.actor_move_speed_snapshot(0);
        let base = movement.base + movement.flat_bonus;
        match elapsed {
            0..=29 => {
                assert_eq!(movement.pct_amp, 0.);
                assert_eq!(movement.effective, base + 2.);
            }
            30..=59 => {
                assert_eq!(movement.pct_amp, -0.5);
                assert_eq!(movement.effective, base * 0.5);
            }
            _ => assert_eq!(movement.effective, base),
        }
        if elapsed < 3 * TICK_HZ {
            assert_eq!(w.entities.hp(0), 1., "charge tick {elapsed}");
            assert_eq!(count_starts(&all), 0);
        }
    }
    let grants: Vec<_> = all
        .iter()
        .filter_map(|event| match event {
            Event::Combat(CombatEvent::BuffApplied { buff, .. })
                if buff.target == OWNER
                    && matches!(
                        buff.kind,
                        SimBuffKind::AlphaTerminationSpeed | SimBuffKind::AlphaTerminationSlow
                    ) =>
            {
                Some((buff.kind, buff.source, buff.remaining_seconds))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        grants,
        [
            (SimBuffKind::AlphaTerminationSpeed, OWNER, 1.5),
            (SimBuffKind::AlphaTerminationSlow, OWNER, 1.5),
        ]
    );
    assert_eq!(w.alpha_detonation_deadline(OWNER), None);
    assert_eq!(w.entities.shield_state(0).barrier, 0.);
    assert_eq!(count_starts(&all), 1);
    for _ in 1..TICK_HZ / 2 {
        all.extend(w.step());
    }
    assert_eq!((count_blasts(&all), count_reboots(&all)), (0, 0));
    let contact = w.step();
    assert_eq!(w.tick, start + 3 * TICK_HZ + TICK_HZ / 2);
    assert_eq!(
        (count_blasts(&contact), count_reboots(&contact)),
        (1, 1),
        "{contact:?}"
    );
    assert!(w.entities.is_rebooting(0));
}

#[test]
fn aral_termination_protocol_first_phase_break_clears_speed_and_never_applies_slow() {
    let (mut w, mut events) = start();
    let active = |w: &World| {
        w.active_actor_buffs(OWNER).iter().any(|buff| {
            matches!(
                buff.kind,
                SimBuffKind::AlphaTerminationSpeed | SimBuffKind::AlphaTerminationSlow
            )
        })
    };
    assert!(active(&w));
    w.hurt(ENEMY, 1, 0, 1001., DamageSchool::True, &mut events);
    assert!(w.entities.is_rebooting(0));
    assert!(!active(&w));
    assert_eq!((count_starts(&events), count_reboots(&events)), (1, 1));
    for _ in 0..2 * TICK_HZ {
        events.extend(w.step());
        assert!(!active(&w));
    }
    assert_eq!((count_blasts(&events), count_reboots(&events)), (1, 1));
    assert!(!events.iter().any(|event| matches!(event,
        Event::Combat(CombatEvent::BuffApplied { buff, .. })
            if buff.target == OWNER && buff.kind == SimBuffKind::AlphaTerminationSlow
    )));
}

#[test]
fn aral_termination_protocol_survives_a_reboot_between_shield_break_and_blast() {
    let (mut w, mut all) = start_with(|w| {
        w.shop.enable_all_store_for_test();
        w.entities.set_gold(0, 10_000);
        w.purchase(OWNER, crate::BasicItem::SerpentMask).unwrap();
        w.entities.set_ability_ranks(0, [1, 1, 2]);
        for level in 4..11 {
            w.award_mode_pace(0, w.native_xp_required(level).unwrap());
        }
        assert_eq!(w.entities.level(1), 11);
    });
    for _ in 0..57 {
        all.extend(w.step());
    }
    w.hurt(ENEMY, 1, 0, 1000., DamageSchool::True, &mut all);
    assert_eq!(count_starts(&all), 1);
    assert!(!w.entities.is_rebooting(0));
    assert_eq!(w.alpha_detonation_deadline(OWNER), None);
    assert_eq!(w.entities.shield_state(0).barrier, 0.);
    for _ in 0..6 {
        all.extend(w.step());
    }
    w.hurt(ENEMY, 1, 0, 200., DamageSchool::True, &mut all);
    assert_eq!(count_reboots(&all), 1);
    let Some(Phase::Rebooting { until, instance }) = w.entities.reboot(0) else {
        panic!("an enemy hit should start the reboot");
    };
    for _ in 7..TICK_HZ / 2 {
        all.extend(w.step());
    }
    assert_eq!(count_blasts(&all), 0);
    let reboot_hp = w.entities.hp(0);
    let contact = w.step();
    assert_eq!(count_blasts(&contact), 1, "{contact:?}");
    // ARAL 00 #88997..98, followed by the debit against the original
    // life. The recharging body never receives the displayed recovery.
    let heals: Vec<_> = contact
        .iter()
        .filter_map(|event| match event {
            Event::Item(crate::ItemEvent::EquipmentHeal {
                actor: OWNER,
                kind: crate::EquipmentHeal::Vampirism,
                amount,
            }) => Some(amount.to_bits()),
            _ => None,
        })
        .collect();
    assert_eq!(heals, [0x42b8_5cf2], "{contact:?}");
    assert_eq!(w.entities.hp(0), reboot_hp);
    assert!(!contact.iter().any(|event| matches!(
        event,
        Event::Combat(CombatEvent::Heal { target: OWNER, .. })
    )));
    all.extend(contact);
    for _ in 0..TICK_HZ {
        all.extend(w.step());
    }
    assert_eq!(
        (count_starts(&all), count_blasts(&all), count_reboots(&all)),
        (1, 1, 1)
    );
    assert!(
        matches!(w.entities.reboot(0), Some(Phase::Rebooting { until: t, instance: i }) if (t, i) == (until, instance))
    );
}
