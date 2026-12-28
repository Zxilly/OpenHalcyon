//! Action-specific assertions beyond the common capture sequence and receipt rules.
use super::*;

#[tokio::test]
async fn micro_trace_aral_cast_point_ability() {
    let fixture = load("aral_cast_point_ability");
    let actual = replay(&fixture);
    if let Err(diff) = check(&fixture, &actual) {
        panic!("{diff}");
    }
    let debits = actual
        .iter()
        .filter(|packet| {
            matches!(packet.detail, PacketDetail::Resource { resource: 3, value } if value < 0.)
        })
        .count();
    assert_eq!(debits, 1, "one cast is paid for once");
}

#[tokio::test]
async fn micro_trace_aral_hero_death_clear() {
    let fixture = load("aral_hero_death_clear");
    for rule in &fixture.forbidden_opcodes {
        let flags = rule.definition.and_then(NativeBuffFlags::from_raw).unwrap();
        assert!(flags.cleared_by_death());
    }
    assert_micro_trace("aral_hero_death_clear");
}

#[tokio::test]
async fn micro_trace_aral_aoe_lance_b_gythian_wall_two_heroes() {
    let actual = checked_replay("aral_aoe_lance_b_gythian_wall_two_heroes");
    let count = |accepts: &dyn Fn(&ActualPacket) -> bool| {
        actual.iter().filter(|packet| accepts(packet)).count()
    };
    let debits = count(&|packet| {
        packet.actor == ActorRoleOnWire::Subject
            && matches!(packet.detail, PacketDetail::Resource { resource: 3, value } if value < 0.)
    });
    assert_eq!(debits, 1, "one cast is paid for once");
    for opcode in [Opcode::StopActor, Opcode::PlayPointAbility] {
        assert_eq!(
            count(&|packet| packet.actor == ActorRoleOnWire::Subject && packet.opcode == opcode),
            1,
            "{opcode:?} must occur once at cast start"
        );
    }
    for role in [ActorRoleOnWire::Target, ActorRoleOnWire::Target2] {
        let impacts =
            count(&|packet| packet.actor == role && packet.opcode == Opcode::HealthImpact);
        assert_eq!(impacts, 1, "{role:?} is hit once");
    }
}

#[tokio::test]
async fn micro_trace_aral_fog_visibility_reveal_hide() {
    let actual = checked_replay("aral_fog_visibility_reveal_hide");
    let states: Vec<PacketDetail> = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target && packet.opcode == Opcode::ModifyVisibility
        })
        .map(|packet| packet.detail)
        .collect();
    let expected = [1, 0].map(|state| PacketDetail::Visibility { state });
    assert_eq!(states, expected, "each crossing is announced once");
}

#[tokio::test]
async fn micro_trace_aral_hero_kill_bounty_gold() {
    use halcyon_protocol::ActorResource;

    let actual = checked_replay("aral_hero_kill_bounty_gold");
    // The fixture checks causal order. Also reject duplicate payouts and
    // require a single point per streak, with no assist on this solo kill.
    let mut rewards = Vec::new();
    for packet in actual {
        if let PacketDetail::Resource { resource, value } = packet.detail {
            let kind = ActorResource::from_raw(resource);
            if matches!(
                kind,
                ActorResource::SpendableGold
                    | ActorResource::KillStreak
                    | ActorResource::DeathStreak
                    | ActorResource::Assists
            ) {
                rewards.push((packet.actor, kind, value));
            }
        }
    }
    assert_eq!(
        rewards,
        [
            (ActorRoleOnWire::Target, ActorResource::DeathStreak, 1.),
            (ActorRoleOnWire::Subject, ActorResource::SpendableGold, 250.),
            (ActorRoleOnWire::Subject, ActorResource::KillStreak, 1.),
        ]
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_fountain() {
    let actual = checked_replay("aral_item_activate_fountain");
    for role in [
        ActorRoleOnWire::Subject,
        ActorRoleOnWire::Ally,
        ActorRoleOnWire::Ally2,
    ] {
        let buff_grants = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(FOUNTAIN_BUFF),
                        }
            })
            .count();
        assert_eq!(
            buff_grants, 1,
            "{role:?} must receive Fountain buff (270) once"
        );
        let heals = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount > 0.)
            })
            .count();
        assert!(
            heals >= 1,
            "{role:?} must receive positive Fountain healing"
        );
    }
}

#[tokio::test]
async fn micro_trace_aral_ability_learn_glaive_b() {
    let actual = checked_replay("aral_ability_learn_glaive_b");
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.detail == PacketDetail::AbilityGrant { slot: 2 }
        })
        .count();
    assert_eq!(grants, 1, "Glaive B rank 1 emits a single 0x043A grant");
}

#[tokio::test]
async fn micro_trace_aral_flask_barrier_absorb_and_expire() {
    let actual = checked_replay("aral_flask_barrier_absorb_and_expire");
    let barrier_changes: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::Barrier =>
                    {
                        Some(value)
                    }
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        barrier_changes.len(),
        2,
        "expected initial barrier grant and single expiry reconciliation: {barrier_changes:?}"
    );
    assert!(
        (barrier_changes[0] - 220.).abs() <= FLOAT_TOLERANCE,
        "level 4 ARAL flask must grant +220 barrier, got {}",
        barrier_changes[0]
    );
    let expected_unspent = -(220. - 65.724 - 113.32);
    assert!(
        (barrier_changes[1] - expected_unspent).abs() <= 0.05,
        "unspent barrier reconciliation must equal {expected_unspent}, got {}",
        barrier_changes[1]
    );
    let damage_hits: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::HealthImpact { amount, .. } if amount < 0. => Some(amount),
                    _ => None,
                })
        })
        .collect();
    assert_eq!(damage_hits.len(), 2, "two hits must be absorbed on 0x041E");
}

#[tokio::test]
async fn micro_trace_aral_stun_celeste_b_core_collapse() {
    let fixture = load("aral_stun_celeste_b_core_collapse");
    let mut run = Replay::open(&fixture);
    run.prepare(&fixture);
    let start = run.act(&fixture);
    for _ in 1..fixture.step_ticks {
        run.client.step(&[]);
    }
    let actual = run.packets_since(start);
    if let Err(diff) = check(&fixture, &actual) {
        panic!("{diff}");
    }
    let stuns = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .count();
    assert_eq!(stuns, 1, "Core Collapse applies Stunned (22) once");
    // Natural stun expiry must not emit CancelBuff; target regains mobility afterwards.
    let cancel_stuns = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .count();
    assert_eq!(cancel_stuns, 0, "natural stun expiry is timer-based");
    let target_before = {
        let room = run.client.room.lock().unwrap();
        room.world.entities.position(TARGET_SEAT)
    };
    let target = run.target;
    run.client.step(&[(
        target,
        Command::MoveTo(Position {
            x: target_before.x + 4.,
            y: target_before.y,
        }),
    )]);
    for _ in 0..5 {
        run.client.step(&[]);
    }
    let target_after = {
        let room = run.client.room.lock().unwrap();
        room.world.entities.position(TARGET_SEAT)
    };
    assert_ne!(
        target_after, target_before,
        "target must regain movement after stun expires"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_healing_treant_kill_orb() {
    let actual = checked_replay("rise_solo_healing_treant_kill_orb");
    let has_bounty_gold = actual.iter().any(|packet| {
        packet.actor == ActorRoleOnWire::Subject
            && matches!(packet.detail, PacketDetail::Resource { resource, value }
                if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                && (value - 50.).abs() <= FLOAT_TOLERANCE)
    });
    assert!(has_bounty_gold, "Healing Treant kill must award +50 gold");
    let has_heal = actual.iter().any(|packet| {
        packet.actor == ActorRoleOnWire::Subject
            && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount > 0.)
    });
    assert!(
        has_heal,
        "Healing Treant orb landing must emit a positive HealthImpact heal"
    );
    let has_energy = actual.iter().any(|packet| {
        packet.actor == ActorRoleOnWire::Subject
            && matches!(packet.detail, PacketDetail::Resource { resource, value }
                if ActorResource::from_raw(resource) == ActorResource::Energy && value > 0.)
    });
    assert!(
        has_energy,
        "Healing Treant orb landing must emit positive Energy recovery"
    );
}

#[tokio::test]
async fn micro_trace_aral_aoe_reim_a_winter_spire_double_hit() {
    let actual = checked_replay("aral_aoe_reim_a_winter_spire_double_hit");
    let impacts: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Target)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::HealthImpact { amount, .. } if amount < 0. => Some(amount),
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        impacts.len(),
        2,
        "Winter Spire must hit twice (initial spire + delayed shatter): {impacts:?}"
    );
    let fortified: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::FortifiedHealth
                            && value > 0. =>
                    {
                        Some(value)
                    }
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        fortified.len(),
        2,
        "each Winter Spire hit must grant FortifiedHealth: {fortified:?}"
    );
}

#[tokio::test]
async fn micro_trace_aral_turret_destroy_team_gold() {
    let actual = checked_replay("aral_turret_destroy_team_gold");
    let payouts: Vec<(ActorRoleOnWire, f32)> = actual
        .iter()
        .filter_map(|packet| match packet.detail {
            PacketDetail::Resource { resource, value }
                if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                    && (value - 300.).abs() <= FLOAT_TOLERANCE =>
            {
                Some((packet.actor, value))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        payouts,
        [
            (ActorRoleOnWire::Ally2, 300.),
            (ActorRoleOnWire::Ally, 300.),
            (ActorRoleOnWire::Subject, 300.),
        ],
        "outer turret fall pays +300 gold once per team hero in descending seat order"
    );
    let decrements = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::NextTarget
                && packet.opcode == Opcode::DecrementBuffStack
        })
        .count();
    assert_eq!(
        decrements, 1,
        "inner turret invulnerability stack decrements once"
    );
}

#[tokio::test]
async fn micro_trace_aral_dash_idris_a_shroudstep() {
    let fixture = load("aral_dash_idris_a_shroudstep");
    let mut run = Replay::open(&fixture);
    run.prepare(&fixture);
    let before = run.subject_position();
    let start = run.act(&fixture);
    for _ in 1..fixture.step_ticks {
        run.client.step(&[]);
    }
    let actual = run.packets_since(start);
    if let Err(diff) = check(&fixture, &actual) {
        panic!("{diff}");
    }
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(dashes, 1, "Shroudstep emits a single 0x0403 AutoMoveTo");
    let after = run.subject_position();
    assert!(
        after.x > before.x + 1.,
        "Idris must displace along the dash vector: before={before:?} after={after:?}"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_weapon_infusion() {
    let actual = checked_replay("aral_item_activate_weapon_infusion");
    let stacks: Vec<u32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::BuffStack { count } => Some(count),
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        stacks,
        [7],
        "level 7 Weapon Infusion must emit 0x0443 stack=7"
    );
    let buffs = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(WEAPON_INFUSION_BUFF),
                    }
        })
        .count();
    assert_eq!(buffs, 1, "Weapon Infusion applies buff 283 once");
}

#[tokio::test]
async fn micro_trace_aral_item_activate_war_treads() {
    let actual = checked_replay("aral_item_activate_war_treads");
    let recipients: Vec<ActorRoleOnWire> = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(WAR_TREADS_BUFF),
                    }
        })
        .map(|packet| packet.actor)
        .collect();
    assert!(
        recipients.contains(&ActorRoleOnWire::Subject)
            && recipients.contains(&ActorRoleOnWire::Ally),
        "War Treads must apply buff 282 to both caster and nearby ally: {recipients:?}"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_atlas_pauldron() {
    let actual = checked_replay("aral_item_activate_atlas_pauldron");
    let slows = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(ATLAS_PAULDRON_BUFF),
                    }
        })
        .count();
    assert_eq!(slows, 1, "Atlas Pauldron applies debuff 295 once to target");
}

#[tokio::test]
async fn micro_trace_aral_dash_glaive_a_afterburn() {
    let actual = checked_replay("aral_dash_glaive_a_afterburn");
    let overrides = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::OverrideAbility
        })
        .count();
    assert_eq!(
        overrides, 3,
        "Afterburn must override all three basic attack selectors"
    );
    let has_windup = actual.iter().any(|packet| {
        packet.actor == ActorRoleOnWire::Subject
            && packet.opcode == Opcode::ApplyBuffCompact
            && packet.detail
                == PacketDetail::Buff {
                    definition: Some(GLAIVE_AFTERBURN_BUFF),
                }
    });
    assert!(has_windup, "Afterburn must grant knockback windup buff 408");
}

#[tokio::test]
async fn micro_trace_aral_cast_caine_b_once_more() {
    let actual = checked_replay("aral_cast_caine_b_once_more");
    let resets: Vec<u32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::Cooldown { key, value, .. } if value.abs() <= FLOAT_TOLERANCE => {
                        Some(key)
                    }
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        resets.len(),
        2,
        "Once More must reset both A and C cooldowns to 0: {resets:?}"
    );
    let has_fast_cast = actual.iter().any(|packet| {
        packet.actor == ActorRoleOnWire::Subject
            && packet.opcode == Opcode::ApplyBuffCompact
            && packet.detail
                == PacketDetail::Buff {
                    definition: Some(CAINE_B_FAST_CAST_BUFF),
                }
    });
    assert!(has_fast_cast, "Once More must grant FastCast buff 1210");
}

#[tokio::test]
async fn micro_trace_aral_cast_amael_a_charge() {
    let actual = checked_replay("aral_cast_amael_a_charge");
    let charged = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(AMAEL_CHARGED_BUFF),
                    }
        })
        .count();
    assert_eq!(
        charged, 1,
        "Amael A must transition into Charged buff 1365 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_varya_a_stormforged_spear() {
    let actual = checked_replay("aral_cast_varya_a_stormforged_spear");
    let impacts = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_A_IMPACT_BUFF),
                    }
        })
        .count();
    assert_eq!(
        impacts, 1,
        "Stormforged Spear must apply Impact buff 966 once on hit"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_alpha_b_core_charge() {
    let actual = checked_replay("rise_solo_alpha_b_core_charge");
    for def in [ALPHA_OVERLOAD_BUFF, ALPHA_OVERLOAD_DEBUFF] {
        let count = actual
            .iter()
            .filter(|packet| {
                packet.actor == ActorRoleOnWire::Subject
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(count, 1, "Core Charge must apply overload buff {def} once");
    }
}

#[tokio::test]
async fn micro_trace_aral_alpha_reboot_undead() {
    let actual = checked_replay("aral_alpha_reboot_undead");
    let undead = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ActorUndead
        })
        .count();
    assert_eq!(undead, 1, "lethal damage on Alpha emits 0x042F once");
    let rebooting = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(ALPHA_REBOOTING_BUFF),
                    }
        })
        .count();
    assert_eq!(
        rebooting, 1,
        "Alpha reboot must apply Rebooting buff 683 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_idris_c_shimmer_strike_orbit() {
    let actual = checked_replay("aral_idris_c_shimmer_strike_orbit");
    let orbits = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoOrbit
        })
        .count();
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::CancelAutoOrbit
        })
        .count();
    assert_eq!(
        (orbits, cancels),
        (1, 1),
        "Shimmer Strike must emit one 0x0406 AutoOrbit and one 0x0407 CancelAutoOrbit"
    );
    for (role, def) in [
        (ActorRoleOnWire::Ally, IDRIS_SHIMMER_ALLY_BUFF),
        (ActorRoleOnWire::Subject, IDRIS_SHIMMER_HANDLER_BUFF),
        (ActorRoleOnWire::Subject, IDRIS_SHIMMER_ATTACHED_BUFF),
    ] {
        let applied = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(applied, 1, "expected buff {def} once on {role:?}");
    }
}

#[tokio::test]
async fn micro_trace_aral_lyra_b_bright_bulwark_zone() {
    let actual = checked_replay("aral_lyra_b_bright_bulwark_zone");
    let creates = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::CreateZoneOfControl)
        .count();
    let destroys = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::DestroyZoneOfControl)
        .count();
    assert_eq!(
        (creates, destroys),
        (1, 1),
        "Mobile Bulwark must spawn and destroy exactly one 0x0421/0x0423 zone"
    );
}

#[tokio::test]
async fn micro_trace_aral_celeste_c_solar_storm_directed() {
    let actual = checked_replay("aral_celeste_c_solar_storm_directed");
    let fired = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::FireDirectedProjectile)
        .count();
    let detonated = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::DetonateProjectile)
        .count();
    let hits: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Target)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::HealthImpact { amount, .. } if amount < 0. => Some(amount),
                    _ => None,
                })
        })
        .collect();
    assert_eq!(fired, 3, "rank 1 Solar Storm fires 3 directed stars");
    assert_eq!(hits.len(), 3, "all 3 stars must hit target: {hits:?}");
    assert_eq!(
        detonated, 2,
        "only the 2 trailing stars detonate via 0x0410"
    );
}

#[tokio::test]
async fn micro_trace_aral_reim_fortified_health_gain_and_hit() {
    let fixture = load("aral_reim_fortified_health_gain_and_hit");
    let mut run = Replay::open(&fixture);
    run.prepare(&fixture);
    let hp_start = {
        let room = run.client.room.lock().unwrap();
        room.world.entities.hp(SUBJECT_SEAT)
    };
    let start = run.act(&fixture);
    for _ in 1..fixture.step_ticks {
        run.client.step(&[]);
    }
    let actual = run.packets_since(start);
    if let Err(diff) = check(&fixture, &actual) {
        panic!("{diff}");
    }
    let fortified_gain: f32 = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::FortifiedHealth =>
                    {
                        Some(value)
                    }
                    _ => None,
                })
        })
        .sum();
    assert!(
        fortified_gain > 0.,
        "Reim B must grant positive FortifiedHealth"
    );
    let incoming_hit = actual
        .iter()
        .find_map(|packet| {
            (packet.actor == ActorRoleOnWire::Subject)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::HealthImpact { amount, .. } if amount < 0. => Some(-amount),
                    _ => None,
                })
        })
        .expect("Reim must take an incoming hit while fortified");
    let (hp_end, fortified_end) = {
        let room = run.client.room.lock().unwrap();
        (
            room.world.entities.hp(SUBJECT_SEAT),
            room.world
                .entities
                .shield_state(SUBJECT_SEAT)
                .fortified_health,
        )
    };
    // Incoming attack is mitigated 50% by fortified health (capped by available fortified pool).
    let hp_drop = (hp_start - hp_end).max(0.);
    assert!(
        fortified_end < fortified_gain,
        "fortified pool must absorb part of the incoming hit: gain={fortified_gain}, end={fortified_end}"
    );
    assert!(
        hp_drop < incoming_hit,
        "50% fortified absorption must reduce HP loss below raw hit: hp_drop={hp_drop}, raw={incoming_hit}"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_proportional_hp() {
    fn client_041c_step(current: f32, max: f32, delta: f32) -> (f32, f32) {
        let next_max = max + delta;
        let next_current = if delta <= 0. {
            current.min(next_max).max(0.)
        } else if current > 0. && max > 0. {
            current + current * (delta / max)
        } else {
            current
        };
        (next_current, next_max)
    }

    let fixture = load("aral_item_upgrade_proportional_hp");
    let mut run = Replay::open(&fixture);
    run.prepare(&fixture);
    let (hp_before, max_hp_before) = {
        let room = run.client.room.lock().unwrap();
        (
            room.world.entities.hp(SUBJECT_SEAT),
            room.world.entities.max_hp(SUBJECT_SEAT),
        )
    };
    let start = run.act(&fixture);
    for _ in 1..fixture.step_ticks {
        run.client.step(&[]);
    }
    let actual = run.packets_since(start);
    if let Err(diff) = check(&fixture, &actual) {
        panic!("{diff}");
    }
    let (hp_after, max_hp_after) = {
        let room = run.client.room.lock().unwrap();
        (
            room.world.entities.hp(SUBJECT_SEAT),
            room.world.entities.max_hp(SUBJECT_SEAT),
        )
    };
    let (hp_mid, max_mid) = client_041c_step(hp_before, max_hp_before, -300.);
    let (expected_hp, expected_max) = client_041c_step(hp_mid, max_mid, 450.);
    let net_only_hp = hp_before + hp_before * (150. / max_hp_before);
    assert!(
        (expected_hp - net_only_hp).abs() > 1.,
        "setup must separate split -300/+450 scaling from net +150"
    );
    assert!(
        (max_hp_after - expected_max).abs() <= FLOAT_TOLERANCE,
        "upgraded max HP mismatch: got {max_hp_after}, expected {expected_max}"
    );
    assert!(
        (hp_after - expected_hp).abs() <= 0.25,
        "upgraded HP must follow sequential 0x041C clamp+scale: got {hp_after}, expected {expected_hp}"
    );
}

#[tokio::test]
async fn micro_trace_aral_lyra_a_imperial_sigil_heal() {
    let actual = checked_replay("aral_lyra_a_imperial_sigil_heal");
    let recast = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LYRA_SIGIL_RECAST_BUFF),
                    }
        })
        .count();
    assert_eq!(recast, 1, "Imperial Sigil must grant recast buff 716 once");
    for role in [ActorRoleOnWire::Ally, ActorRoleOnWire::Ally2] {
        let heals = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount > 0.)
            })
            .count();
        assert!(heals >= 1, "{role:?} must receive positive Sigil healing");
        let speed = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && packet.opcode == Opcode::ApplyBuffExtended
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(LYRA_SIGIL_SPEED_BUFF),
                        }
            })
            .count();
        assert!(speed >= 1, "{role:?} must receive Sigil speed boost 715");
    }
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_a_jawbreaker_punch() {
    let actual = checked_replay("rise_solo_tony_a_jawbreaker_punch");
    let clears = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ClearAbilityOverride
        })
        .count();
    assert_eq!(clears, 6, "Jawbreaker punch 1 must clear all 6 overrides");
    let stage2 = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(TONY_CHARGED_ATTACK_2_BUFF),
                    }
        })
        .count();
    assert_eq!(stage2, 1, "Jawbreaker punch 1 must equip stage-2 buff 861");
}

#[tokio::test]
async fn micro_trace_aral_cast_lance_c_combat_roll() {
    let actual = checked_replay("aral_cast_lance_c_combat_roll");
    let rolls = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LANCE_COMBAT_ROLL_BUFF),
                    }
        })
        .count();
    assert_eq!(rolls, 1, "Combat Roll must apply buff 752 once");
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(dashes, 1, "Combat Roll must emit one 0x0403 AutoMoveTo");
}

#[tokio::test]
async fn micro_trace_aral_cast_caine_a_quick_draw() {
    let actual = checked_replay("aral_cast_caine_a_quick_draw");
    let shots = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::FirePointProjectile)
        .count();
    let detonations = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::DetonateProjectile)
        .count();
    let slows = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(CAINE_A_SLOW_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (shots, detonations, slows),
        (3, 3, 3),
        "Quick Draw volley must fire 3 bullets, detonate 3, and apply slow 1207 3 times"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_ringo_a_achilles_shot() {
    let actual = checked_replay("aral_cast_ringo_a_achilles_shot");
    let slows = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(RINGO_ACHILLES_SLOW_BUFF),
                    }
        })
        .count();
    assert_eq!(slows, 1, "Achilles Shot must apply slow buff 380 once");
}

#[tokio::test]
async fn micro_trace_aral_cast_glaive_b_twisted_stroke() {
    let actual = checked_replay("aral_cast_glaive_b_twisted_stroke");
    let hits: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Target)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::HealthImpact { amount, .. } if amount < 0. => Some(amount),
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        hits.len(),
        2,
        "Twisted Stroke must land weapon crit and crystal bonus impacts: {hits:?}"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_amael_c_elbow_drop_bounce() {
    let actual = checked_replay("aral_cast_amael_c_elbow_drop_bounce");
    let bounces = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target && packet.opcode == Opcode::AutoActorBounce
        })
        .count();
    assert_eq!(bounces, 1, "Elbow Drop must bounce target once via 0x0402");
    let followup = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(AMAEL_FOLLOWUP_BUFF),
                    }
        })
        .count();
    assert_eq!(
        followup, 1,
        "Elbow Drop must apply follow-up buff 1371 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_alpha_c_termination_protocol() {
    let actual = checked_replay("aral_cast_alpha_c_termination_protocol");
    for def in [
        ALPHA_TERMINATION_CHARGE_BUFF,
        ALPHA_TERMINATION_BARRIER_BUFF,
    ] {
        let count = actual
            .iter()
            .filter(|packet| {
                packet.actor == ActorRoleOnWire::Subject
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(count, 1, "Termination Protocol must apply buff {def} once");
    }
}

#[tokio::test]
async fn micro_trace_aral_cast_ylva_c_binding_mine() {
    let actual = checked_replay("aral_cast_ylva_c_binding_mine");
    let mines = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: YLVA_BINDING_MINE_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(mines, 1, "Binding Mine must spawn one template 437 mine");
}

#[tokio::test]
async fn micro_trace_rise_solo_inara_a_dance_of_leaves() {
    let actual = checked_replay("rise_solo_inara_a_dance_of_leaves");
    let hits: Vec<f32> = actual
        .iter()
        .filter_map(|packet| {
            (packet.actor == ActorRoleOnWire::Target)
                .then_some(packet.detail)
                .and_then(|detail| match detail {
                    PacketDetail::HealthImpact { amount, .. } if amount < 0. => Some(amount),
                    _ => None,
                })
        })
        .collect();
    assert_eq!(
        hits.len(),
        2,
        "Rise Inara A with bonus WP must land both weapon and crystal hits: {hits:?}"
    );
    let slows = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(INARA_DANCE_SLOW_BUFF),
                    }
        })
        .count();
    assert_eq!(slows, 1, "Dance of Leaves must apply slow buff 1161 once");
}

#[tokio::test]
async fn micro_trace_aral_cast_varya_b_arc_recursion() {
    let actual = checked_replay("aral_cast_varya_b_arc_recursion");
    let arc_charge = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_ARC_CHARGE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        arc_charge, 1,
        "Arc Recursion must grant charge buff 977 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_varya_c_anvils_hammer() {
    let actual = checked_replay("aral_cast_varya_c_anvils_hammer");
    let stops = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::StopActor
        })
        .count();
    assert_eq!(
        stops, 1,
        "moving Anvil's Hammer cast must stop the walk once"
    );
    for role in [ActorRoleOnWire::Target, ActorRoleOnWire::Target2] {
        let warnings = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(VARYA_STORM_WARNING_BUFF),
                        }
            })
            .count();
        assert_eq!(
            warnings, 1,
            "{role:?} must receive Anvil's Hammer warning 982 once"
        );
    }
}

#[tokio::test]
async fn micro_trace_aral_cast_lyra_c_arcane_passage() {
    let actual = checked_replay("aral_cast_lyra_c_arcane_passage");
    let portals = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: LYRA_PORTAL_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        portals, 2,
        "Arcane Passage must spawn both portal endpoints (270)"
    );
    let teleports = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::TeleportTo
        })
        .count();
    assert_eq!(
        teleports, 1,
        "Arcane Passage must teleport Lyra through the portal once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_alpha_a_prime_directive() {
    let actual = checked_replay("aral_cast_alpha_a_prime_directive");
    let scans = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(ALPHA_PRIME_DIRECTIVE_SCAN_BUFF),
                    }
        })
        .count();
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(ALPHA_PRIME_DIRECTIVE_SCAN_BUFF),
                    }
        })
        .count();
    let thrusters = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(ALPHA_THRUSTER_PFX_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (scans, cancels, thrusters),
        (1, 1, 1),
        "Prime Directive must grant scan 692, cancel it on lock, and apply thruster 693 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_reim_c_valkyrie() {
    let actual = checked_replay("aral_cast_reim_c_valkyrie");
    let warnings = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: REIM_VALKYRIE_WARNING_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        warnings, 1,
        "Valkyrie must spawn one warning entity (template 383)"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_caine_c_lock_and_load() {
    let actual = checked_replay("aral_cast_caine_c_lock_and_load");
    let shots = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::FirePointProjectile)
        .count();
    let stacks = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ModifyBuffStack
                && packet.detail == PacketDetail::BuffStack { count: 11 }
        })
        .count();
    assert_eq!(
        (shots, stacks),
        (1, 1),
        "Lock and Load must fire 1 bullet and decrement Double Bullets magazine to 11 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_dash_amael_b_point_dash() {
    let actual = checked_replay("aral_dash_amael_b_point_dash");
    let stops = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::StopActor
        })
        .count();
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(
        (stops, dashes),
        (1, 1),
        "moving Amael B must emit one StopActor and one AutoMoveTo dash"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_ringo_c_hellfire_brew() {
    let actual = checked_replay("aral_cast_ringo_c_hellfire_brew");
    let fireballs = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: RINGO_HELLFIRE_OPERAND,
                    }
        })
        .count();
    assert_eq!(
        fireballs, 1,
        "Hellfire Brew must launch one operand-94 fireball after channel"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_idris_b_chakram_boomerang() {
    let actual = checked_replay("aral_cast_idris_b_chakram_boomerang");
    let marks = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(IDRIS_CHAKRAM_HIT_BUFF),
                    }
        })
        .count();
    let refunds = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SecondaryResource
                            && value > 0.
                )
        })
        .count();
    assert_eq!(
        marks, 2,
        "Chakram boomerang must apply ChakramHit mark 830 on both outgoing and return hits"
    );
    assert!(
        refunds >= 2,
        "Chakram boomerang must refund stamina on both hits (got {refunds})"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_ylva_a_tether_mine() {
    let actual = checked_replay("aral_cast_ylva_a_tether_mine");
    for def in [YLVA_CHARGE_CONTROL_BUFF, YLVA_CHARGING_BUFF] {
        let count = actual
            .iter()
            .filter(|packet| {
                packet.actor == ActorRoleOnWire::Subject
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(count, 1, "Ylva A must apply charge buff {def} once");
    }
}

#[tokio::test]
async fn micro_trace_aral_cast_ylva_b_crimson_fang() {
    let actual = checked_replay("aral_cast_ylva_b_crimson_fang");
    let lunges = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    let hits = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount < 0.)
        })
        .count();
    assert_eq!(lunges, 1, "Crimson Fang must emit one AutoMoveTo lunge");
    assert!(hits >= 1, "Crimson Fang must damage target on landing");
}

#[tokio::test]
async fn micro_trace_aral_cast_inara_b_banishing_kick() {
    let actual = checked_replay("aral_cast_inara_b_banishing_kick");
    let bounces = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target && packet.opcode == Opcode::AutoActorBounce
        })
        .count();
    let marks = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(INARA_BANISH_MARK_BUFF),
                    }
        })
        .count();
    let backsteps = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(
        (bounces, marks, backsteps),
        (1, 1, 1),
        "Banishing Kick must bounce target, apply mark 1162, and backstep Inara once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_inara_c_spirit_walk() {
    let actual = checked_replay("aral_cast_inara_c_spirit_walk");
    for def in [INARA_RALLY_RECAST_BUFF, INARA_RALLY_BUFF] {
        let count = actual
            .iter()
            .filter(|packet| {
                packet.actor == ActorRoleOnWire::Subject
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(count, 1, "Inara C must apply buff {def} once");
    }
}

#[tokio::test]
async fn micro_trace_aral_item_activate_scout_trap() {
    let actual = checked_replay("aral_item_activate_scout_trap");
    let traps = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: SCOUT_TRAP_TEMPLATE,
                    }
        })
        .count();
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    assert_eq!(
        (traps, consumes),
        (1, 1),
        "Scout Trap activation must spawn template 388 and consume the item once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_flare() {
    let actual = checked_replay("aral_item_activate_flare");
    let flares = actual
        .iter()
        .filter(|packet| packet.opcode == Opcode::FirePointProjectile)
        .count();
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    assert_eq!(
        (flares, consumes),
        (1, 1),
        "Flare activation must fire one point projectile and consume the item once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_ardan_a_vanguard() {
    let actual = checked_replay("rise_solo_ardan_a_vanguard");
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(dashes, 1, "Vanguard onto distant ally must dash once");
    for def in [ARDAN_VANGUARD_SPEED_BUFF, ARDAN_VANGUARD_BARRIER_BUFF] {
        let count = actual
            .iter()
            .filter(|packet| {
                packet.actor == ActorRoleOnWire::Ally
                    && packet.opcode == Opcode::ApplyBuffCompact
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(count, 1, "Vanguard must grant ally buff {def} once");
    }
}

#[tokio::test]
async fn micro_trace_aral_cast_glaive_c_bloodsong() {
    let actual = checked_replay("aral_cast_glaive_c_bloodsong");
    for role in [ActorRoleOnWire::Target, ActorRoleOnWire::Target2] {
        let hits = actual
            .iter()
            .filter(|packet| {
                packet.actor == role
                    && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount < 0.)
            })
            .count();
        assert_eq!(
            hits, 3,
            "Bloodsong must cleave {role:?} across all 3 swings"
        );
    }
    let clears = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ModifyBuffStack
                && packet.detail == PacketDetail::BuffStack { count: 0 }
        })
        .count();
    assert_eq!(clears, 1, "Bloodsong must reset stacks to 0 once");
}

#[tokio::test]
async fn micro_trace_aral_cast_varya_b_arc_dash() {
    let actual = checked_replay("aral_cast_varya_b_arc_dash");
    let cancelled_double = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_DOUBLE_DASH_BUFF),
                    }
        })
        .count();
    let quick_spear = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_QUICK_SPEAR_BUFF),
                    }
        })
        .count();
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(
        (cancelled_double, quick_spear, dashes),
        (1, 1, 1),
        "Arc Recursion dash must cancel DoubleDash (974), grant QuickSpear (968), and dash once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_amael_a_super_punch_release() {
    let actual = checked_replay("aral_cast_amael_a_super_punch_release");
    for def in [AMAEL_CHARGE_CONTROL_BUFF, AMAEL_CHARGED_BUFF] {
        let cancels = actual
            .iter()
            .filter(|packet| {
                packet.actor == ActorRoleOnWire::Subject
                    && packet.opcode == Opcode::CancelBuff
                    && packet.detail
                        == PacketDetail::Buff {
                            definition: Some(def),
                        }
            })
            .count();
        assert_eq!(
            cancels, 1,
            "Super Punch release must cancel charge buff {def} once"
        );
    }
    let bounces = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target && packet.opcode == Opcode::AutoActorBounce
        })
        .count();
    assert_eq!(bounces, 1, "Super Punch release must bounce target once");
}

#[tokio::test]
async fn micro_trace_aral_cast_inara_c_spirit_walk_dash() {
    let actual = checked_replay("aral_cast_inara_c_spirit_walk_dash");
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(INARA_RALLY_BUFF),
                    }
        })
        .count();
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    assert_eq!(
        (cancels, dashes),
        (1, 1),
        "Spirit Walk dash must cancel Rally (1165) and emit one AutoMoveTo"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_scout_cam() {
    let actual = checked_replay("aral_item_activate_scout_cam");
    let totems = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: VISION_TOTEM_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        totems, 1,
        "Scout Cam activation must spawn one VisionTotem (template 392)"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_halcyon_chargers() {
    let actual = checked_replay("aral_item_activate_halcyon_chargers");
    let sprints = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(HALCYON_CHARGERS_BUFF),
                    }
        })
        .count();
    assert_eq!(
        sprints, 1,
        "Halcyon Chargers activation must apply sprint buff 281 once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_gold_treant_kill() {
    let actual = checked_replay("rise_solo_gold_treant_kill");
    let gold_bounty = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 220.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    let recovery = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(TREANT_RECOVERY_BUFF),
                    }
        })
        .count();
    let death_reveal = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(DEATH_REVEAL_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (death_reveal, gold_bounty, recovery),
        (1, 1, 1),
        "Gold Treant kill must reveal corpse (61), pay exact +220 gold, and apply recovery buff 220 once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_hero_kill_first_blood() {
    let actual = checked_replay("rise_solo_hero_kill_first_blood");
    let first_blood = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 375.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        first_blood, 1,
        "Solo Rise First Blood must award exact +375 gold once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_item_buy_sprint_boots() {
    let actual = checked_replay("rise_solo_item_buy_sprint_boots");
    let sprint = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SPRINT_BOOTS_BUFF),
                    }
        })
        .count();
    let attr_deltas = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ModifyActorAttribute
        })
        .count();
    assert_eq!(
        (sprint, attr_deltas),
        (1, 0),
        "Solo Rise Sprint Boots must grant bucket-0 buff 274 once with zero 0x041C deltas"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_turret_shot_hero_ramp() {
    let actual = checked_replay("rise_solo_turret_shot_hero_ramp");
    let shots = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: RISE_TURRET_PROJECTILE_OPERAND,
                    }
        })
        .count();
    let ramps = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(TURRET_RAMP_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (shots, ramps),
        (1, 1),
        "Solo Rise turret shot must fire operand 113 and apply ramp buff 193 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_travel_boots() {
    let actual = checked_replay("aral_item_upgrade_travel_boots");
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SPRINT_BOOTS_BUFF),
                    }
        })
        .count();
    let travel = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && matches!(
                    packet.detail,
                    PacketDetail::Buff {
                        definition: Some(TRAVEL_BOOTS_BUFF | TRAVEL_PASSIVE_BUFF)
                    }
                )
        })
        .count();
    assert_eq!(
        (cancels, travel),
        (1, 2),
        "Travel Boots upgrade must cancel buff 274 once and apply buffs 275 and 273"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_varya_a_quick_spear() {
    let actual = checked_replay("aral_cast_varya_a_quick_spear");
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_QUICK_SPEAR_BUFF),
                    }
        })
        .count();
    let impacts = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_A_IMPACT_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (cancels, impacts),
        (1, 1),
        "Quick Spear must cancel QuickSpearAvailable (968) and land Impact (966) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_lyra_a_sigil_detonate() {
    let actual = checked_replay("aral_cast_lyra_a_sigil_detonate");
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LYRA_SIGIL_RECAST_BUFF),
                    }
        })
        .count();
    let burst_buff = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Ally
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LYRA_SIGIL_BURST_BUFF),
                    }
        })
        .count();
    let enemy_hits = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount < 0.)
        })
        .count();
    assert_eq!(
        (cancels, burst_buff, enemy_hits),
        (1, 1, 1),
        "Imperial Sigil detonate must cancel 716, grant ally burst buff 713, and damage target once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_ylva_b_shattered_fang() {
    let actual = checked_replay("aral_cast_ylva_b_shattered_fang");
    let traps = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: YLVA_SHATTERED_FANG_TRAP_TEMPLATE,
                    }
        })
        .count();
    let adrenaline = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(YLVA_ADRENALINE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (traps, adrenaline),
        (2, 1),
        "Shattered Fang must spawn two template-438 traps and grant Adrenaline (1050) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_glaive_a_afterburn_punt() {
    let actual = checked_replay("aral_cast_glaive_a_afterburn_punt");
    let bloodsong = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(GLAIVE_BLOODSONG_STACK_BUFF),
                    }
        })
        .count();
    let clears = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ClearAbilityOverride
        })
        .count();
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(GLAIVE_AFTERBURN_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (bloodsong, cancels, clears),
        (1, 1, 4),
        "Afterburn punt must apply Bloodsong (411), cancel Afterburn (408), and clear 4 overrides"
    );
}

#[tokio::test]
async fn micro_trace_aral_perk_ringo_double_down() {
    let actual = checked_replay("aral_perk_ringo_double_down");
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(RINGO_DOUBLE_DOWN_BUFF),
                    }
        })
        .count();
    let clears = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ClearAbilityOverride
        })
        .count();
    let shots = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: RINGO_DOUBLE_DOWN_OPERAND,
                    }
        })
        .count();
    assert_eq!(
        (cancels, clears, shots),
        (1, 4, 1),
        "Double Down attack must cancel buff 379, clear 4 overrides, and fire operand-92 shot once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_crystal_treant_kill() {
    let actual = checked_replay("rise_solo_crystal_treant_kill");
    let orb_buff = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(CRYSTAL_TREANT_ORB_BUFF),
                    }
        })
        .count();
    let recovery_shot = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: TREANT_RECOVERY_ORB_OPERAND,
                    }
        })
        .count();
    let gold = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 80.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    let recovery_buff = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(TREANT_RECOVERY_BUFF),
                    }
        })
        .count();
    let death_reveal = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(DEATH_REVEAL_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (death_reveal, orb_buff, recovery_shot, gold, recovery_buff),
        (1, 1, 1, 1, 1),
        "Crystal Treant kill must reveal corpse (61), grant orb buff 1066, fire operand-46 shot, pay +80 gold, and land recovery buff 220"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_big_bear_kill() {
    let actual = checked_replay("rise_solo_big_bear_kill");
    let death_reveal = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(DEATH_REVEAL_BUFF),
                    }
        })
        .count();
    let gold = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 90.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        (death_reveal, gold),
        (1, 1),
        "Big Bear kill must reveal corpse (61) and award exact +90 gold once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_a_jawbreaker_punch3_stun() {
    let actual = checked_replay("rise_solo_tony_a_jawbreaker_punch3_stun");
    let stuns = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .count();
    let clears = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ClearAbilityOverride
        })
        .count();
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && matches!(
                    packet.detail,
                    PacketDetail::Buff {
                        definition: Some(TONY_CHARGED_ATTACK_3_BUFF | TONY_JAWBREAKER_ACTIVE_BUFF)
                    }
                )
        })
        .count();
    assert_eq!(
        (stuns, clears, cancels),
        (1, 6, 2),
        "Jawbreaker punch 3 must stun target once, clear 6 overrides, and cancel buffs 862 & 863"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_item_upgrade_blazing_salvo() {
    let actual = checked_replay("rise_solo_item_upgrade_blazing_salvo");
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: BLAZING_SALVO_ITEM_TEMPLATE,
                    }
        })
        .count();
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    assert_eq!(
        (consumes, grants),
        (1, 1),
        "Solo Rise Blazing Salvo upgrade must consume Swift Shooter and grant item 463 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_travel_boots() {
    let actual = checked_replay("aral_item_activate_travel_boots");
    let sprints = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(TRAVEL_BOOTS_SPRINT_BUFF),
                    }
        })
        .count();
    assert_eq!(
        sprints, 1,
        "Travel Boots activation must apply sprint buff 279 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_lance_a_impale_root() {
    let actual = checked_replay("aral_cast_lance_a_impale_root");
    let roots = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LANCE_IMPALE_ROOT_BUFF),
                    }
        })
        .count();
    let dashes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::AutoMoveTo
        })
        .count();
    let markers = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: LANCE_IMPALE_MARKER_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        (markers, dashes, roots),
        (1, 1, 1),
        "Lance Impale must spawn marker 387, dash once, and root the target with buff 748"
    );
}

#[tokio::test]
async fn micro_trace_aral_perk_varya_chain_lightning() {
    let actual = checked_replay("aral_perk_varya_chain_lightning");
    let marks = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_CHAIN_LIGHTNING_MARK_BUFF),
                    }
        })
        .count();
    let primes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffExtended
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_CHAIN_LIGHTNING_PRIME_BUFF),
                    }
        })
        .count();
    let strikes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffExtended
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_CHAIN_LIGHTNING_STRIKE_BUFF),
                    }
        })
        .count();
    assert!(
        marks >= 1 && primes >= 2 && strikes >= 1,
        "Varya Chain Lightning must emit mark 961, prime 962, and strike 963 on target (got marks={marks}, primes={primes}, strikes={strikes})"
    );
}

#[tokio::test]
async fn micro_trace_aral_perk_caine_out_of_ammo() {
    let actual = checked_replay("aral_perk_caine_out_of_ammo");
    let shots = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: CAINE_BULLET_OPERAND,
                    }
        })
        .count();
    let overrides = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::OverrideAbility
        })
        .count();
    let buffs = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && matches!(
                    packet.detail,
                    PacketDetail::Buff {
                        definition: Some(CAINE_OUT_OF_AMMO_BUFF | CAINE_RELOADING_BUFF)
                    }
                )
        })
        .count();
    assert_eq!(
        (shots, overrides, buffs),
        (1, 3, 2),
        "Caine final bullet must fire operand 193, install 3 NoAmmo overrides, and apply buffs 1208 & 1209"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_ylva_a_tether_release() {
    let actual = checked_replay("aral_cast_ylva_a_tether_release");
    let shots = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: YLVA_CHARGED_SHOT_OPERAND,
                    }
        })
        .count();
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && matches!(
                    packet.detail,
                    PacketDetail::Buff {
                        definition: Some(YLVA_CHARGE_CONTROL_BUFF | YLVA_CHARGED_BUFF)
                    }
                )
        })
        .count();
    let stuns = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (shots, cancels, stuns),
        (1, 2, 1),
        "Ylva charged Tether release must fire operand-192 shot, cancel 1047 & 1049, and stun target once"
    );
}

#[tokio::test]
async fn micro_trace_aral_perk_reim_frostguard_chill() {
    let actual = checked_replay("aral_perk_reim_frostguard_chill");
    let dots = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(REIM_FROSTGUARD_DOT_BUFF),
                    }
        })
        .count();
    let chills = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(REIM_CHILL_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (dots, chills),
        (1, 1),
        "Reim Frostguard basic attack must apply Frostguard DoT (657) and Chill (656) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_halcyon_chargers() {
    let actual = checked_replay("aral_item_upgrade_halcyon_chargers");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: HALCYON_CHARGERS_ITEM_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants),
        (2, 1),
        "Halcyon Chargers upgrade must consume both components and grant item 490 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_perk_glaive_bloodsong_stack() {
    let actual = checked_replay("aral_perk_glaive_bloodsong_stack");
    let stacks = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(GLAIVE_BLOODSONG_STACK_BUFF),
                    }
        })
        .count();
    assert_eq!(
        stacks, 1,
        "Glaive basic attack must grant Bloodsong stack buff 411 once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_base_shop_enter() {
    let actual = checked_replay("rise_solo_base_shop_enter");
    let access_from_keeper = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffExtended
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SHOP_ACCESS_BUFF),
                    }
                && packet.buff_source == Some(RISE_BLUE_BASE_SHOP_KEEPER)
        })
        .count();
    let icon_from_keeper = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SHOP_CAN_SHOP_ICON_BUFF),
                    }
                && packet.buff_source == Some(RISE_BLUE_BASE_SHOP_KEEPER)
        })
        .count();
    assert!(
        access_from_keeper >= 1 && icon_from_keeper == 1,
        "Solo Rise living base shop entry must emit 174 and compact 173 from keeper 6530 (got access={access_from_keeper}, icon={icon_from_keeper})"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_base_shop_exit() {
    let actual = checked_replay("rise_solo_base_shop_exit");
    let icon_cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SHOP_CAN_SHOP_ICON_BUFF),
                    }
        })
        .count();
    assert_eq!(
        icon_cancels, 1,
        "Solo Rise base shop exit must cancel icon 173 once and never cancel 174"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_minion_kill_gold() {
    let actual = checked_replay("rise_solo_minion_kill_gold");
    let death_reveal = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(DEATH_REVEAL_BUFF),
                    }
        })
        .count();
    let gold = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 35.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        (death_reveal, gold),
        (1, 1),
        "Solo Rise melee minion kill must reveal corpse (61) and pay exact +35 gold once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_small_bear_kill() {
    let actual = checked_replay("rise_solo_small_bear_kill");
    let death_reveal = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(DEATH_REVEAL_BUFF),
                    }
        })
        .count();
    let gold = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 25.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        (death_reveal, gold),
        (1, 1),
        "Solo Rise Small Bear kill must reveal corpse (61) and pay exact +25 gold once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_varya_b_second_dash() {
    let actual = checked_replay("aral_cast_varya_b_second_dash");
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_SECOND_DASH_BUFF),
                    }
        })
        .count();
    let quick_spear = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_QUICK_SPEAR_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (cancels, quick_spear),
        (1, 1),
        "Varya second Arc Recursion dash must cancel buff 978 and grant QuickSpearAvailable (968) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_lance_c_combat_roll_strike() {
    let actual = checked_replay("aral_cast_lance_c_combat_roll_strike");
    let hits = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LANCE_COMBAT_ROLL_HIT_BUFF),
                    }
        })
        .count();
    let cancels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::CancelBuff
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LANCE_COMBAT_ROLL_EMPOWER_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (hits, cancels),
        (1, 1),
        "Lance Combat Roll strike must apply hit buff 746 on target and cancel empower 739 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_alpha_reboot_complete() {
    let actual = checked_replay("aral_alpha_reboot_complete");
    let reboot_cd = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(ALPHA_REBOOT_COOLDOWN_BUFF),
                    }
        })
        .count();
    let cooldowns = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ModifyCooldown
        })
        .count();
    assert_eq!(
        (reboot_cd, cooldowns),
        (1, 3),
        "Alpha Reboot completion must emit 3 cooldown updates and Reboot Cooldown buff 684 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_reim_c_valkyrie_detonate() {
    let actual = checked_replay("aral_cast_reim_c_valkyrie_detonate");
    let slow_idx = actual
        .iter()
        .position(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(REIM_VALKYRIE_IMPACT_BUFF),
                    }
        })
        .expect("Reim Valkyrie center detonation must apply ReimCSlow (658)");
    let stun_idx = actual
        .iter()
        .position(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .expect("Reim Valkyrie center detonation must apply Stunned (22)");
    assert!(
        slow_idx < stun_idx,
        "ReimCSlow (658) must precede Stunned (22) on the same tick (slow={slow_idx}, stun={stun_idx})"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_frostburn() {
    let actual = checked_replay("aral_item_upgrade_frostburn");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: FROSTBURN_ITEM_TEMPLATE,
                    }
        })
        .count();
    let passive = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(FROSTBURN_PASSIVE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants, passive),
        (2, 1, 1),
        "Frostburn upgrade must consume both components, grant item 486, and apply passive buff 321 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_serpent_mask() {
    let actual = checked_replay("aral_item_upgrade_serpent_mask");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: SERPENT_MASK_ITEM_TEMPLATE,
                    }
        })
        .count();
    let passive = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SERPENT_MASK_PASSIVE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants, passive),
        (2, 1, 1),
        "Serpent Mask upgrade must consume both components, grant item 479, and apply passive buff 328 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_tyrants_monocle() {
    let actual = checked_replay("aral_item_upgrade_tyrants_monocle");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: TYRANTS_MONOCLE_ITEM_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants),
        (2, 1),
        "Tyrant's Monocle upgrade must consume both components and grant item 491 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_perk_ringo_twirling_silver_attack() {
    let actual = checked_replay("aral_perk_ringo_twirling_silver_attack");
    let shots = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: RINGO_TWIRLING_SILVER_OPERAND,
                    }
        })
        .count();
    let hits = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && matches!(packet.detail, PacketDetail::HealthImpact { amount, .. } if amount < 0.)
        })
        .count();
    assert!(
        shots == 1 && hits >= 2,
        "Ringo Twirling Silver attack must fire operand-91 shot once and land dual crystal+weapon impacts (shots={shots}, hits={hits})"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_breaking_point_stack() {
    let actual = checked_replay("aral_item_breaking_point_stack");
    let stack = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ModifyBuffStack
                && packet.detail == PacketDetail::BuffStack { count: 1 }
        })
        .count();
    assert!(
        stack >= 1,
        "Breaking Point attack must emit 0x0443 stack=1 with +5 WP"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_dragons_eye_stack() {
    let actual = checked_replay("aral_item_dragons_eye_stack");
    let stack = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ModifyBuffStack
                && packet.detail == PacketDetail::BuffStack { count: 1 }
        })
        .count();
    assert!(
        stack >= 1,
        "Dragon's Eye combat must emit 0x0443 stack=1 with +10 CP"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_fountain() {
    let actual = checked_replay("aral_item_upgrade_fountain");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: FOUNTAIN_ITEM_TEMPLATE,
                    }
        })
        .count();
    let passive = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LIFESPRING_PASSIVE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants, passive),
        (2, 1, 1),
        "Fountain upgrade must consume both components, grant 487, and reapply Lifespring passive 300"
    );
}

#[tokio::test]
async fn micro_trace_aral_scout_cam_destroy_gold() {
    let actual = checked_replay("aral_scout_cam_destroy_gold");
    let gold = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 5.0).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        gold, 1,
        "destroying an enemy Scout Cam must award +5 gold once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cast_reim_b_chill_winds_root() {
    let actual = checked_replay("aral_cast_reim_b_chill_winds_root");
    let roots = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(REIM_IMMOBILIZE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        roots, 1,
        "Reim Chill Winds on a chilled target must apply ReimImmobilize (654) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_vain_turret_destroy_team_gold() {
    let actual = checked_replay("aral_vain_turret_destroy_team_gold");
    let gold_awards = actual
        .iter()
        .filter(|packet| {
            matches!(
                packet.actor,
                ActorRoleOnWire::Subject | ActorRoleOnWire::Ally | ActorRoleOnWire::Ally2
            ) && matches!(
                packet.detail,
                PacketDetail::Resource { resource, value }
                    if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                        && (value - 100.0).abs() <= FLOAT_TOLERANCE
            )
        })
        .count();
    let decrements = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::NextTarget
                && packet.opcode == Opcode::DecrementBuffStack
        })
        .count();
    assert_eq!(
        (gold_awards, decrements),
        (3, 1),
        "Vain Turret destruction must pay +100g to all 3 allies and decrement Vain Crystal shield once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_war_treads() {
    let actual = checked_replay("aral_item_upgrade_war_treads");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: WAR_TREADS_ITEM_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants),
        (1, 1),
        "War Treads upgrade must consume Sprint Boots and grant item 497 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_cc_lance_b_gythian_wall_stun() {
    let actual = checked_replay("aral_cc_lance_b_gythian_wall_stun");
    let pending = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(LANCE_B_STUN_PENDING_BUFF),
                    }
        })
        .count();
    let stuns = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (pending, stuns),
        (1, 1),
        "Lance Gythian Wall into terrain must apply LanceBStunPending (750) and Stunned (22) once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_item_activate_flask() {
    let actual = checked_replay("rise_solo_item_activate_flask");
    let flask = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(HEALING_FLASK_BUFF),
                    }
        })
        .count();
    assert_eq!(flask, 1, "Solo Rise Healing Flask must apply buff 259 once");
}

#[tokio::test]
async fn micro_trace_rise_solo_item_buy_stormguard_banner() {
    let actual = checked_replay("rise_solo_item_buy_stormguard_banner");
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: STORMGUARD_BANNER_ITEM_TEMPLATE,
                    }
        })
        .count();
    let passive = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STORMGUARD_BANNER_EQUIPPED_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (grants, passive),
        (1, 1),
        "Solo Rise Stormguard Banner buy must grant item 513 and apply buff 333 once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_stormguard_banner_proc() {
    let actual = checked_replay("rise_solo_stormguard_banner_proc");
    let procs = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(STORMGUARD_BANNER_HIT_BUFF),
                    }
        })
        .count();
    assert_eq!(
        procs, 1,
        "Stormguard Banner strike on Big Bear must emit hit PFX buff 334 once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_baron_a_mortar_slow() {
    let actual = checked_replay("rise_solo_baron_a_mortar_slow");
    let slows = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffExtended
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(BARON_MORTAR_SLOW_BUFF),
                    }
        })
        .count();
    assert_eq!(
        slows, 1,
        "Baron Porcupine Mortar must apply extended BaronASlow (589) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_ability_learn_varya_c() {
    let actual = checked_replay("aral_ability_learn_varya_c");
    let passive = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(VARYA_C_PASSIVE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        passive, 1,
        "learning Varya C (Anvil's Hammer) must grant passive buff 960 once"
    );
}

#[tokio::test]
async fn micro_trace_aral_ability_learn_lyra_c() {
    let actual = checked_replay("aral_ability_learn_lyra_c");
    let range_bonus = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && matches!(
                    packet.detail,
                    PacketDetail::Attribute {
                        attr: 16,
                        layer: 1,
                        value,
                    } if (value - 0.5).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        range_bonus, 1,
        "learning Lyra C (Arcane Passage) must add +0.5 passive attack range once"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_level_up() {
    let actual = checked_replay("rise_solo_level_up");
    let levels = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.detail == PacketDetail::Level { delta: 1 }
        })
        .count();
    assert_eq!(
        levels, 1,
        "Solo Rise Tony XP grant must emit ActionLevelUp (delta=1) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_hero_kill_first_blood_assists() {
    let actual = checked_replay("aral_hero_kill_first_blood_assists");
    let assist_gold = actual
        .iter()
        .filter(|packet| {
            matches!(packet.actor, ActorRoleOnWire::Ally | ActorRoleOnWire::Ally2)
                && matches!(
                    packet.detail,
                    PacketDetail::Resource { resource, value }
                        if ActorResource::from_raw(resource) == ActorResource::SpendableGold
                            && (value - 93.75).abs() <= FLOAT_TOLERANCE
                )
        })
        .count();
    assert_eq!(
        assist_gold, 2,
        "First Blood with two allies assisting must pay +93.75g to both allies"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_hero_respawn() {
    let actual = checked_replay("rise_solo_hero_respawn");
    let sanctuary = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffExtended
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SANCTUARY_BUFF),
                    }
        })
        .count();
    assert_eq!(
        sanctuary, 1,
        "Solo Rise respawn must apply Sanctuary (251) after ActorRespawn"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_activate_flaregun() {
    let actual = checked_replay("aral_item_activate_flaregun");
    let spawns = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::EntitySpawn
                && packet.detail
                    == PacketDetail::EntitySpawn {
                        template: FLARE_GUN_TEMPLATE,
                    }
        })
        .count();
    assert_eq!(
        spawns, 1,
        "Flaregun activation must spawn FlareGun (389) without consuming the item"
    );
}

#[tokio::test]
async fn micro_trace_aral_turret_aggro_switch_hero() {
    let actual = checked_replay("aral_turret_aggro_switch_hero");
    let shots = actual
        .iter()
        .filter(|packet| {
            packet.opcode == Opcode::FireProjectile
                && packet.detail
                    == PacketDetail::Projectile {
                        operand: TURRET_PROJECTILE_OPERAND,
                    }
        })
        .count();
    let ramps = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(TURRET_RAMP_BUFF),
                    }
        })
        .count();
    assert!(
        shots >= 1 && ramps == 1,
        "turret aggro switch onto hero must fire operand-112 shot and ramp once (shots={shots}, ramps={ramps})"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_eve_of_harvest() {
    let actual = checked_replay("aral_item_upgrade_eve_of_harvest");
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: EVE_OF_HARVEST_ITEM_TEMPLATE,
                    }
        })
        .count();
    let vamp_buff = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffExtended
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(EVE_OF_HARVEST_VAMP_BUFF),
                    }
        })
        .count();
    let stack = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ModifyBuffStack
                && packet.detail == PacketDetail::BuffStack { count: 690 }
        })
        .count();
    assert_eq!(
        (grants, vamp_buff, stack),
        (1, 1, 1),
        "Eve of Harvest upgrade at level 9 must grant 511, apply extended buff 307, and set stack=690"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_slumbering_husk() {
    let actual = checked_replay("aral_item_upgrade_slumbering_husk");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: SLUMBERING_HUSK_ITEM_TEMPLATE,
                    }
        })
        .count();
    let passive = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SLUMBERING_HUSK_PASSIVE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants, passive),
        (2, 1, 1),
        "Slumbering Husk upgrade must consume both components, grant 525, and apply passive 314"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_upgrade_broken_myth() {
    let actual = checked_replay("aral_item_upgrade_broken_myth");
    let consumes = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject && packet.opcode == Opcode::ConsumeItem
        })
        .count();
    let grants = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ItemGrant
                && packet.detail
                    == PacketDetail::Item {
                        item_id: BROKEN_MYTH_ITEM_TEMPLATE,
                    }
        })
        .count();
    let pierce = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Subject
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(BROKEN_MYTH_PIERCE_BUFF),
                    }
        })
        .count();
    assert_eq!(
        (consumes, grants, pierce),
        (2, 1, 1),
        "Broken Myth upgrade must consume both components, grant 496, and apply pierce buff 320"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_bonesaw_shred() {
    let actual = checked_replay("aral_item_bonesaw_shred");
    let shreds = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(BONESAW_SHRED_BUFF),
                    }
        })
        .count();
    assert_eq!(
        shreds, 1,
        "Bonesaw basic attack must apply BonesawShred (265) once"
    );
}

#[tokio::test]
async fn micro_trace_aral_item_spellfire_mortal_wounds() {
    let actual = checked_replay("aral_item_spellfire_mortal_wounds");
    let burn_idx = actual
        .iter()
        .position(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(SPELLFIRE_BURN_BUFF),
                    }
        })
        .expect("Spellfire crystal ability hit must apply SpellfireBurn (324)");
    let wounds_idx = actual
        .iter()
        .position(|packet| {
            packet.actor == ActorRoleOnWire::Target
                && packet.opcode == Opcode::ApplyBuffCompact
                && packet.detail
                    == PacketDetail::Buff {
                        definition: Some(MORTAL_WOUNDS_BUFF),
                    }
        })
        .expect("Spellfire crystal ability hit must apply MortalWounds (29)");
    assert!(
        burn_idx < wounds_idx,
        "SpellfireBurn (324) must precede MortalWounds (29) (burn={burn_idx}, wounds={wounds_idx})"
    );
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_crystal_treant_finisher() {
    let packets = checked_replay("rise_solo_tony_crystal_treant_finisher");
    // c65272bb #35322..26 interrupt each treant controller slot in order.
    let interrupts: Vec<_> = packets
        .iter()
        .filter(|p| p.actor == ActorRoleOnWire::Target && p.opcode == Opcode::CancelAbility)
        .map(|p| &p.detail)
        .collect();
    assert_eq!(interrupts.len(), 5);
    for (reference, interrupt) in (0..5).zip(interrupts) {
        assert_eq!(
            interrupt,
            &PacketDetail::CancelAbility {
                reference,
                cancel_shared: 0,
                is_item: 0,
            }
        );
    }
    let stuns = packets
        .iter()
        .filter(|p| {
            p.actor == ActorRoleOnWire::Target
                && p.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
                && p.opcode == Opcode::ApplyBuffCompact
        })
        .count();
    assert_eq!(stuns, 1);
}

#[tokio::test]
async fn micro_trace_aral_twin_turret_unlock() {
    let packets = checked_replay("aral_twin_turret_unlock");
    for turret in [ActorRoleOnWire::NextTarget, ActorRoleOnWire::Target2] {
        assert_eq!(
            packets
                .iter()
                .filter(|p| p.actor == turret && p.opcode == Opcode::DecrementBuffStack)
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn micro_trace_aral_caine_missed_volley() {
    let packets = checked_replay("aral_caine_missed_volley");
    let rounds: Vec<_> = packets
        .iter()
        .filter_map(|p| match p.detail {
            PacketDetail::BuffStack { count } if p.actor == ActorRoleOnWire::Subject => Some(count),
            _ => None,
        })
        .collect();
    assert_eq!(rounds, [11, 10, 9]);
}

#[tokio::test]
async fn micro_trace_rejects_a_swapped_sequence() {
    let mut fixture = load("aral_item_buy_weapon_blade");
    let actual = replay(&fixture);
    check(&fixture, &actual).unwrap();
    fixture.expected_sequence.swap(1, 2);
    let diff = check(&fixture, &actual).unwrap_err();
    assert!(diff.contains("step 2 not found in causal order"), "{diff}");
    assert!(diff.contains("ActionModifyActorResource"), "{diff}");
}

#[tokio::test]
async fn micro_trace_rejects_a_forbidden_cancel() {
    let fixture = load("aral_hero_death_clear");
    let mut actual = replay(&fixture);
    check(&fixture, &actual).unwrap();
    actual.push(ActualPacket {
        opcode: Opcode::CancelBuff,
        actor: ActorRoleOnWire::Subject,
        detail: PacketDetail::Buff {
            definition: Some(HEALING_FLASK_BUFF),
        },
        buff_source: None,
        impact_source: None,
        item_instance: None,
        resource_flags: None,
        resource_mode: None,
        duration_bits: None,
        grant_stacks: None,
        grant_words: None,
        instance: None,
    });
    let diff = check(&fixture, &actual).unwrap_err();
    assert!(diff.contains("forbidden packet"), "{diff}");
    assert!(diff.contains("ActionCancelBuff"), "{diff}");
}

#[tokio::test]
async fn micro_trace_aral_karas_typhoon_extension() {
    let actual = checked_replay("aral_karas_typhoon_extension");
    const TYPHOON_BURST: u16 = 228;
    let bursts = actual
        .iter()
        .filter(|p| {
            p.detail
                == PacketDetail::Projectile {
                    operand: TYPHOON_BURST,
                }
        })
        .count();
    assert_eq!(bursts, 10);
}

#[tokio::test]
async fn micro_trace_aral_ylva_tether_then_fang() {
    let actual = checked_replay("aral_ylva_tether_then_fang");
    let mines = actual
        .iter()
        .filter(|p| {
            p.detail
                == PacketDetail::EntitySpawn {
                    template: YLVA_SHATTERED_FANG_TRAP_TEMPLATE,
                }
        })
        .count();
    assert_eq!(mines, 2);
}

#[tokio::test]
async fn micro_trace_rise_solo_alpha_overload_refresh() {
    let packets = checked_replay("rise_solo_alpha_overload_refresh");
    // Rise #10516: the reduced minion heal survives the normal self-heal threshold.
    let heals: Vec<_> = packets
        .iter()
        .filter_map(|packet| match packet.detail {
            PacketDetail::HealthImpact { amount, .. }
                if packet.actor == ActorRoleOnWire::Subject && amount > 0. =>
            {
                Some(amount)
            }
            _ => None,
        })
        .collect();
    assert_eq!(heals, [1.75]);
}

#[tokio::test]
async fn micro_trace_aral_rona_flask_then_sprint() {
    let packets = checked_replay("aral_rona_flask_then_sprint");
    // 8454884c #7237..7481. Sprint does not interrupt or scale the flask.
    let heals: Vec<_> = packets
        .iter()
        .filter_map(|packet| match packet.detail {
            PacketDetail::HealthImpact { amount, .. }
                if packet.actor == ActorRoleOnWire::Subject && amount > 0. =>
            {
                Some(amount)
            }
            _ => None,
        })
        .collect();
    assert_eq!(heals, [16.5; 6]);
}

#[tokio::test]
async fn micro_trace_aral_skye_double_interrupt() {
    let packets = checked_replay("aral_skye_double_interrupt");
    let victims: Vec<_> = packets
        .iter()
        .filter(|m| m.opcode == Opcode::CancelAbility)
        .map(|m| m.actor)
        .collect();
    assert_eq!(
        victims,
        [
            vec![ActorRoleOnWire::Target2; 17],
            vec![ActorRoleOnWire::Target; 13]
        ]
        .concat()
    );
}

#[tokio::test]
async fn micro_trace_aral_fish_food_karas() {
    let id = "aral_fish_food_karas";
    assert_stun_interrupts(id, 14);
    let fixture = load(id);
    let (mut replay, _) = run_action(&fixture);
    let slot = replay.client.room.lock().unwrap().scene_views[TEAMMATE_SEAT]
        .slot(replay.target)
        .unwrap();
    let karas = u32::from(wire_id(replay.target));
    let batch = replay.observer.as_mut().unwrap().drain();
    let mut sequence = Vec::new();
    for m in batch {
        match m.known_opcode() {
            Some(Opcode::MoveTo) => {
                let route = halcyon_protocol::MoveToBody::read_body(&m.body).unwrap();
                if route.selector == slot {
                    assert_eq!(
                        [route.x.to_bits(), route.y.to_bits()],
                        [0xc083_7235, 0xc016_163f]
                    );
                    sequence.push(Opcode::MoveTo);
                }
            }
            Some(Opcode::PlayTargetAbility) if word(&m.body, 0) == Some(karas) => {
                let play = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
                assert_eq!(
                    (play.target, play.selector),
                    (u32::from(wire_id(replay.ally)), 9)
                );
                sequence.push(Opcode::PlayTargetAbility);
            }
            Some(Opcode::MoveToCorrection) if word(&m.body, 0) == Some(karas) => {
                sequence.push(Opcode::MoveToCorrection)
            }
            Some(Opcode::ApplyBuffCompact)
                if word(&m.body, 0) == Some(karas)
                    && half(&m.body, BUFF_DEFINITION_OFFSET) == Some(STUNNED_BUFF) =>
            {
                assert_eq!(
                    word(&m.body, BUFF_SOURCE_OFFSET),
                    Some(u32::from(wire_id(replay.subject)))
                );
                sequence.push(Opcode::ApplyBuffCompact);
            }
            _ => {}
        }
    }
    assert_eq!(
        sequence,
        [
            Opcode::PlayTargetAbility,
            Opcode::MoveToCorrection,
            Opcode::MoveTo,
            Opcode::MoveToCorrection,
            Opcode::ApplyBuffCompact,
            Opcode::MoveToCorrection
        ]
    );
}

#[tokio::test]
async fn micro_trace_aral_bloodsong_interrupts_ringo_lance() {
    let packets = checked_replay("aral_bloodsong_interrupts_ringo_lance");
    let victims: Vec<_> = packets
        .iter()
        .filter(|p| p.opcode == Opcode::CancelAbility)
        .map(|p| p.actor)
        .collect();
    assert_eq!(
        victims,
        [
            [ActorRoleOnWire::Target; 13],
            [ActorRoleOnWire::Target2; 13]
        ]
        .concat()
    );
}

#[tokio::test]
async fn micro_trace_aral_idris_infused_current() {
    let fixture = load("aral_idris_infused_current");
    let (mut replay, start) = run_action(&fixture);
    let original: Vec<_> = replay
        .definitions
        .iter()
        .filter_map(|(&id, &def)| (def == 823).then_some(id))
        .collect();
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let receipt = &packets[..12];
    assert_eq!(fixture.expected_sequence.len(), receipt.len());
    for (expected, actual) in fixture.expected_sequence.iter().zip(receipt) {
        assert!(expected.accepts(*actual), "{actual:?}");
    }
    // The next tick includes independent stamina income and shop renewals.
    assert!(
        !packets[12..]
            .iter()
            .any(|p| p.actor == ActorRoleOnWire::Subject
                && (matches!(
                    p.opcode,
                    Opcode::ModifyActorAttribute | Opcode::ConsumeItem | Opcode::ItemGrant
                ) || matches!(
                    p.detail,
                    PacketDetail::Buff {
                        definition: Some(823 | 296)
                    }
                )))
    );
    assert_eq!(original, [receipt[3].instance.unwrap()]);
    assert_ne!(receipt[3].instance, receipt[8].instance);
    assert_eq!(
        [receipt[8].buff_source, receipt[11].buff_source],
        [Some(1500); 2]
    );
    assert_eq!(
        receipt
            .iter()
            .filter_map(|p| match p.detail {
                PacketDetail::Attribute { value, .. } => Some(value.to_bits()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [
            0xc234_0000,
            0xc073_3333,
            0x4234_0000,
            0x4073_3333,
            0x3ecc_cccd
        ]
    );
}

#[tokio::test]
async fn micro_trace_aral_ardan_war_treads_controllers() {
    assert_controller_receipt(
        "aral_ardan_war_treads_controllers",
        &[(275, 8475), (273, 2089)],
    );
}

#[tokio::test]
async fn micro_trace_aral_ringo_spent_foot_26513() {
    let id = "aral_ringo_spent_foot_26513";
    assert_upgrade_receipt(id);
    let receipt = replay_observer(id);
    let first = receipt.iter().position(|m| m.is(Opcode::BuyItem)).unwrap();
    assert_lucky_strike(receipt[first..first + 8].to_vec());
}

#[tokio::test]
async fn aral_varya_lance_overlap_86489() {
    let fixture = load("aral_varya_lance_overlap_86489");
    let packets = replay(&fixture);
    check(&fixture, &packets).unwrap();
    // Each death starts an uninterrupted payment group. Health impacts
    // between deaths may precede the next group.
    let starts: Vec<_> = packets
        .iter()
        .enumerate()
        .filter_map(|(i, p)| (p.opcode == Opcode::ActorDeath).then_some(i))
        .collect();
    assert_eq!(starts.len(), 3);
    for (start, (offset, count)) in starts.into_iter().zip([(0, 11), (11, 11), (22, 12)]) {
        for (i, expected) in fixture.expected_sequence[offset..offset + count]
            .iter()
            .enumerate()
        {
            let p = packets[start + i];
            assert!(expected.accepts(p), "{i}: {p:?}");
            if p.opcode == Opcode::ApplyBuffExtended {
                assert_eq!(
                    p.buff_source,
                    Some(u32::from(wire_id(TEAMMATE2_SEAT as u32 + 1)))
                );
            }
        }
    }
}

#[tokio::test]
async fn aral_blackfeather_rose_chain_17383() {
    let id = "aral_blackfeather_rose_chain_17383";
    let fixture = load(id);
    let (mut r, start) = run_action(&fixture);
    let source = u32::from(wire_id(r.subject));
    let target = u32::from(wire_id(r.target));
    let all = r.packets_since(start);
    let packets: Vec<_> = all
        .iter()
        .copied()
        .filter(|p| match (p.actor, p.detail) {
            (ActorRoleOnWire::Subject, PacketDetail::TargetPlay { target: victim, .. }) => {
                assert_eq!(victim, target);
                true
            }
            (ActorRoleOnWire::Subject, PacketDetail::PointPlay { .. }) => true,
            (
                ActorRoleOnWire::Subject,
                PacketDetail::Buff {
                    definition: Some(646 | 18 | 66),
                },
            ) => {
                assert_eq!(p.buff_source, Some(source));
                true
            }
            (ActorRoleOnWire::Target, PacketDetail::HealthImpact { .. }) => {
                p.impact_source == Some(source)
            }
            (ActorRoleOnWire::Subject, PacketDetail::HealthImpact { .. }) => {
                p.impact_source == Some(u32::MAX)
            }
            _ => false,
        })
        .collect();
    assert_eq!(packets.len(), 18);
    assert_eq!(packets.len(), fixture.expected_sequence.len());
    check(&fixture, &packets).unwrap();
    for (m, (instance, definition, duration_bits)) in rose_contact_grants(id, source, target)
        .iter()
        .zip([(5616, 645, 0x2e66), (5617, 641, 0x4700)])
    {
        assert!(m.is(Opcode::ApplyBuffCompact));
        let Fields::BuffApplication(grant) = m.fields().unwrap() else {
            panic!("expected compact grant")
        };
        let prefix = grant.prefix;
        assert_eq!(
            prefix,
            halcyon_protocol::BuffPrefix {
                source,
                target,
                instance,
                definition,
                duration_bits
            }
        );
    }
}

#[tokio::test]
async fn aral_8454_ardan_treads_81941() {
    let fixture = load("aral_8454_ardan_treads_81941");
    let packets = replay(&fixture);
    check(&fixture, &packets).unwrap();
    let handles: Vec<_> = fixture
        .expected_sequence
        .iter()
        .filter_map(|step| (step.opcode == Opcode::CancelBuff).then_some(step.capture_instance))
        .collect();
    assert_eq!(handles, [Some(8475), Some(2089)]);
    let controllers: Vec<_> = packets
        .iter()
        .filter(|p| p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::ApplyBuffCompact)
        .map(|p| {
            assert_eq!(p.buff_source, Some(1500));
            let PacketDetail::Buff {
                definition: Some(def),
            } = p.detail
            else {
                unreachable!()
            };
            def
        })
        .collect();
    // Three periodic shop aura pairs bracket the two purchases in the replay.
    assert_eq!(controllers, [341, 121, 254, 121, 254, 275, 273, 121, 254]);
    for opcode in [
        Opcode::CancelBuff,
        Opcode::ConsumeItem,
        Opcode::ItemGrant,
        Opcode::BuyItem,
    ] {
        assert_eq!(
            packets
                .iter()
                .filter(|p| p.actor == ActorRoleOnWire::Subject && p.opcode == opcode)
                .count(),
            fixture
                .expected_sequence
                .iter()
                .filter(|p| p.opcode == opcode)
                .count(),
            "{opcode:?}"
        );
    }
}

#[tokio::test]
async fn aral_amael_tank_vamp_24029() {
    let id = "aral_amael_tank_vamp_24029";
    let fixture = load(id);
    assert_eq!(fixture.expected_sequence.len(), 5);
    let sight = &fixture.expected_sequence[2];
    assert_eq!(
        (sight.capture_instance, sight.duration_bits),
        (Some(8076), Some(0x4066))
    );
    assert_contact(id);
}
