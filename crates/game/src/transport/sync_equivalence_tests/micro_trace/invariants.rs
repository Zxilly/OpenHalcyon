//! Additional checks on contiguous receipts, exact timing, sources and handle identity.
//! Every path also runs the captured sequence matcher, after any required actor filtering.
use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::transport::micro_trace_tests) enum Invariant {
    AttackOpening,
    CamBounty,
    Cart(u64),
    Contact,
    ControllerReceipt(Vec<(u16, u32)>),
    FlaskGroup,
    FollowUp,
    OpposingIncome,
    OpposingSeries,
    Payments(u64),
    PublicShop(u32),
    RankUp,
    RecoveryPair,
    Reentry,
    RespawnPulses,
    RespawnPulsesFrom(u32),
    Scout,
    SelfRelease,
    SharedWave,
    SkillSpend,
    SoloContact,
    StructureBounty(bool),
    StunInterrupts(usize),
    TraceGroup,
    TwinSpear,
    UpgradeReceipt,
    WalkingCast,
    Wounded,
}
pub(in crate::transport::micro_trace_tests) fn verify(id: &str, invariant: Option<Invariant>) {
    let Some(invariant) = invariant else {
        return assert_micro_trace(id);
    };
    match invariant {
        Invariant::AttackOpening => assert_attack_opening(id),
        Invariant::CamBounty => assert_cam_bounty(id),
        Invariant::Cart(value) => assert_cart(id, value),
        Invariant::Contact => assert_contact(id),
        Invariant::ControllerReceipt(value) => assert_controller_receipt(id, &value),
        Invariant::FlaskGroup => assert_flask_group(id),
        Invariant::FollowUp => assert_follow_up(id),
        Invariant::OpposingIncome => assert_opposing_income(id),
        Invariant::OpposingSeries => assert_opposing_series(id),
        Invariant::Payments(value) => check_income(&load(id), value),
        Invariant::PublicShop(value) => assert_public_shop(id, value),
        Invariant::RankUp => assert_rank_up(id),
        Invariant::RecoveryPair => assert_recovery_pair(id),
        Invariant::Reentry => assert_reentry(id),
        Invariant::RespawnPulses => assert_respawn_pulses(id),
        Invariant::RespawnPulsesFrom(value) => assert_respawn_pulses_from(id, value),
        Invariant::Scout => assert_scout(id),
        Invariant::SelfRelease => assert_self_release(id),
        Invariant::SharedWave => assert_shared_wave(id),
        Invariant::SkillSpend => assert_skill_spend(id),
        Invariant::SoloContact => assert_solo_contact(id),
        Invariant::StructureBounty(value) => assert_structure_bounty(id, value),
        Invariant::StunInterrupts(value) => assert_stun_interrupts(id, value),
        Invariant::TraceGroup => assert_trace_group(id),
        Invariant::TwinSpear => assert_twin_spear(id),
        Invariant::UpgradeReceipt => assert_upgrade_receipt(id),
        Invariant::WalkingCast => assert_walking_cast(id),
        Invariant::Wounded => assert_wounded(id),
    }
}
fn assert_structure_bounty(id: &str, amplified: bool) {
    let packets = checked_replay(id);
    // Only an amplified tower reverses both additive layers on destruction.
    // Check the complete list, including its absence on unamplified kills.
    let reversals: Vec<_> = packets
        .iter()
        .filter(|p| p.actor == ActorRoleOnWire::Target)
        .filter_map(|p| match p.detail {
            PacketDetail::Attribute {
                attr: attr @ (13 | 14),
                layer,
                value,
            } => Some((attr, layer, value.to_bits())),
            _ => None,
        })
        .collect();
    if amplified {
        assert_eq!(
            reversals,
            [
                (13, 1, (-0.625f32).to_bits()),
                (14, 1, (-0.625f32).to_bits())
            ]
        );
    } else {
        assert!(reversals.is_empty());
    }
}

fn assert_stun_interrupts(id: &str, count: usize) {
    let packets = checked_replay(id);
    let target: Vec<_> = packets
        .iter()
        .filter(|p| p.actor == ActorRoleOnWire::Target)
        .collect();
    let stun = target
        .iter()
        .position(|p| {
            p.opcode == Opcode::ApplyBuffCompact
                && p.detail
                    == PacketDetail::Buff {
                        definition: Some(STUNNED_BUFF),
                    }
        })
        .unwrap();
    assert_eq!(target[stun + 1].opcode, Opcode::MoveToCorrection);
    assert_eq!(
        target
            .iter()
            .filter(|p| p.opcode == Opcode::CancelAbility)
            .count(),
        count
    );
    assert!(
        target[stun + 2..stun + 2 + count]
            .iter()
            .all(|p| p.opcode == Opcode::CancelAbility)
    );
}

fn assert_respawn_pulses(id: &str) {
    assert_respawn_pulses_from(id, 1);
}

fn assert_respawn_pulses_from(id: &str, source: u32) {
    let packets = checked_replay(id);
    check_respawn_pulses(&packets, source);
}

fn assert_public_shop(id: &str, icon: u32) {
    let fixture = load(id);
    let grant = &fixture.expected_sequence[3];
    assert_eq!(
        (grant.opcode, grant.capture_instance, grant.duration_bits),
        (Opcode::ApplyBuffCompact, Some(icon), Some(0xbc00))
    );
    let packets = checked_replay(id);
    check_respawn_pulses(&packets, 1);
    let icons: Vec<_> = packets
        .iter()
        .filter(|p| {
            p.actor == ActorRoleOnWire::Subject
                && p.opcode == Opcode::ApplyBuffCompact
                && p.detail
                    == PacketDetail::Buff {
                        definition: Some(173),
                    }
        })
        .collect();
    assert_eq!(icons.len(), 1);
    let handle = icons[0].instance.unwrap();
    assert_eq!(
        (icons[0].duration_bits, icons[0].buff_source),
        (Some(0xbc00), Some(u32::from(wire_id(1))))
    );
    assert!(!packets.iter().any(
        |p| matches!(p.opcode, Opcode::CancelBuff | Opcode::TimeoutBuff)
            && p.instance == Some(handle)
    ));
}

fn check_respawn_pulses(packets: &[ActualPacket], source: u32) {
    let start = packets
        .iter()
        .position(|p| p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::ActorRespawn)
        .unwrap();
    let pulses: Vec<_> = packets[start..]
        .iter()
        .filter(|p| {
            p.actor == ActorRoleOnWire::Subject
                && p.opcode == Opcode::ApplyBuffCompact
                && p.detail
                    == PacketDetail::Buff {
                        definition: Some(253),
                    }
        })
        .collect();
    assert_eq!(pulses.len(), 7);
    for pulse in pulses {
        assert_eq!(
            (pulse.buff_source, pulse.duration_bits),
            (Some(u32::from(wire_id(source))), Some(0x4500))
        );
    }
}

fn assert_reentry(id: &str) {
    let states: Vec<_> = checked_replay(id)
        .into_iter()
        .filter(|p| p.actor == ActorRoleOnWire::Target && p.opcode == Opcode::ModifyVisibility)
        .map(|p| p.detail)
        .collect();
    assert_eq!(
        states,
        [1, 0, 1].map(|state| PacketDetail::Visibility { state })
    );
}

fn assert_shared_wave(id: &str) {
    let fixture = load(id);
    let packets = replay(&fixture);
    check(&fixture, &packets).unwrap();
    let start = packets
        .iter()
        .position(|p| p.actor == ActorRoleOnWire::Target && p.opcode == Opcode::ActorDeath)
        .unwrap();
    let payout = &packets[start..];
    let mut handles = Vec::new();
    for (index, expected) in fixture.expected_sequence.iter().enumerate() {
        let actual = payout[index];
        assert!(
            expected.accepts(actual),
            "{id} payout step {index}: {actual:?}"
        );
        if actual.opcode == Opcode::ApplyBuffExtended {
            let seat =
                if fixture.pre_state.lane_allies.len() == 2 && !fixture.pre_state.prior_last_hit {
                    TEAMMATE2_SEAT
                } else {
                    TEAMMATE_SEAT
                };
            assert_eq!(
                actual.buff_source,
                Some(u32::from(wire_id(seat as u32 + 1)))
            );
            handles.push(actual.instance.unwrap());
        }
    }
    assert_eq!(handles.len(), 2);
    assert_ne!(handles[0], handles[1]);
}

fn assert_upgrade_receipt(id: &str) {
    let fixture = load(id);
    let packets = replay(&fixture);
    check(&fixture, &packets).unwrap();
    let subject: Vec<_> = packets
        .iter()
        .filter(|p| p.actor == ActorRoleOnWire::Subject)
        .collect();
    for (index, expected) in fixture.expected_sequence.iter().enumerate() {
        let actual = subject[index];
        assert!(
            expected.accepts(*actual),
            "{id} receipt step {index}: {actual:?}"
        );
        if actual.opcode == Opcode::ApplyBuffCompact {
            assert_eq!(actual.buff_source, Some(1500));
        }
    }
}

fn assert_cast_stop(fixture: &MicroTraceFixture, replay: &Replay, start: usize) {
    let [x, z] = fixture.pre_state.position.unwrap();
    let subject = u32::from(wire_id(replay.subject));
    let stops: Vec<_> = replay.client.history[start..]
        .iter()
        .flat_map(|(_, batch)| batch)
        .filter(|m| m.is(Opcode::StopActor))
        .map(|m| halcyon_protocol::StopActorBody::read_exact_or_padded(&m.body).unwrap())
        .filter(|stop| stop.actor == subject)
        .collect();
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0].flag, 0);
    assert_eq!(
        stops[0].values.map(f32::to_bits),
        [x, fixture.pre_state.stop_height.unwrap(), z].map(f32::to_bits)
    );
}

fn assert_trace_group(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    if fixture.pre_state.stop_height.is_some() {
        assert_cast_stop(&fixture, &replay, start);
    }
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let expected = &fixture.expected_sequence;
    let start = packets
        .iter()
        .position(|p| expected[0].accepts(*p))
        .unwrap();
    for (index, step) in expected.iter().enumerate() {
        let packet = packets[start + index];
        assert!(step.accepts(packet), "{id} step {index}: {packet:?}");
        if matches!(
            packet.opcode,
            Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended
        ) {
            let source = if packet.actor == ActorRoleOnWire::Target {
                replay.target
            } else {
                replay.subject
            };
            assert_eq!(packet.buff_source, Some(u32::from(wire_id(source))));
        }
    }
    for opcode in [Opcode::PlayPointAbility, Opcode::LevelUp] {
        assert_eq!(
            packets
                .iter()
                .filter(|p| p.actor == ActorRoleOnWire::Subject && p.opcode == opcode)
                .count(),
            expected.iter().filter(|p| p.opcode == opcode).count()
        );
    }
}

fn assert_flask_group(id: &str) {
    let fixture = load(id);
    let packets = replay(&fixture);
    check(&fixture, &packets).unwrap();
    let relevant: Vec<_> = packets
        .iter()
        .filter(|p| {
            if p.actor != ActorRoleOnWire::Subject {
                return false;
            }
            match p.detail {
                PacketDetail::Buff {
                    definition: Some(HEALING_FLASK_BUFF),
                } => true,
                PacketDetail::Resource { resource, value } => {
                    resource == ActorResource::Barrier.raw() && value > 0.
                }
                _ => matches!(p.opcode, Opcode::ItemActivated | Opcode::HealthImpact),
            }
        })
        .collect();
    assert_eq!(fixture.expected_sequence.len(), 7);
    assert_eq!(relevant.len(), 7);
    assert_eq!(relevant[1].buff_source, Some(1500));
    for (step, p) in fixture.expected_sequence.iter().zip(relevant) {
        assert!(step.accepts(*p));
    }
}

fn assert_rank_up(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let mut ranks = fixture.pre_state.prior_ranks.unwrap();
    let MicroAction::GrantXp {
        learn: Some(slot), ..
    } = fixture.action
    else {
        unreachable!()
    };
    ranks[slot as usize] += 1;
    let room = replay.client.room.lock().unwrap();
    assert_eq!(
        room.world.entities.ability_ranks(replay.subject_seat),
        ranks
    );
    assert_eq!(
        room.world.entities.level(replay.subject_seat),
        fixture.level + 1
    );
    let group: Vec<_> = packets
        .iter()
        .filter(|p| {
            p.actor == ActorRoleOnWire::Subject
                && fixture
                    .expected_sequence
                    .iter()
                    .any(|e| e.opcode == p.opcode)
        })
        .collect();
    assert_eq!(
        group.len(),
        fixture.expected_sequence.len(),
        "{id}: {group:?}"
    );
    for (p, expected) in group.into_iter().zip(&fixture.expected_sequence) {
        assert!(expected.accepts(*p), "{id}: {p:?}");
    }
}

fn assert_controller_receipt(id: &str, reused: &[(u16, u32)]) {
    let fixture = load(id);
    assert!(fixture.wire_instances);
    let packets = replay(&fixture);
    check(&fixture, &packets).unwrap();
    let subject: Vec<_> = packets
        .iter()
        .filter(|p| p.actor == ActorRoleOnWire::Subject)
        .collect();
    let receipt = &subject[..fixture.expected_sequence.len()];
    for (step, actual) in fixture.expected_sequence.iter().zip(receipt) {
        assert!(step.accepts(**actual), "{id} {actual:?}");
        if actual.opcode == Opcode::ApplyBuffCompact {
            assert_eq!(actual.buff_source, Some(1500));
        }
    }
    for &(definition, capture) in reused {
        let bound: Vec<_> = fixture
            .expected_sequence
            .iter()
            .zip(receipt)
            .filter(|(step, _)| step.capture_instance == Some(capture))
            .map(|(_, p)| p.instance.unwrap())
            .collect();
        let [wire, regrant] = bound.as_slice() else {
            panic!("{id} {definition}/{capture}: {bound:?}")
        };
        assert_eq!(wire, regrant);
        let uses: Vec<_> = subject
            .iter()
            .filter(|p| p.instance == Some(*wire))
            .map(|p| {
                assert!(matches!(p.detail,PacketDetail::Buff{definition:Some(d)} if d==definition));
                p.opcode
            })
            .collect();
        assert_eq!(uses, [Opcode::CancelBuff, Opcode::ApplyBuffCompact]);
    }
}

fn assert_skill_spend(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let slots = match &fixture.action {
        MicroAction::OpeningRanks { slots } => slots.as_slice(),
        MicroAction::LearnAbility { slot } => std::slice::from_ref(slot),
        _ => unreachable!(),
    };
    let mut ranks = fixture.pre_state.prior_ranks.unwrap_or_default();
    // Check both the recording viewer's stream and the caster's individual
    // command replies. Repeated grants of one operand must occupy distinct ticks.
    let actor = u32::from(wire_id(replay.subject));
    let grants: Vec<_> = packets
        .iter()
        .enumerate()
        .filter(|(_, p)| p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::GrantAbility)
        .collect();
    assert_eq!(grants.len(), slots.len());
    let commands = &replay.client.history[start..];
    assert_eq!(commands.len(), slots.len());
    for (index, (&slot, (_, batch))) in slots.iter().zip(commands).enumerate() {
        let (at, grant) = grants[index];
        let expected = fixture.expected_sequence[index];
        assert!(expected.accepts(*grant), "{id}: {grant:?}");
        let PacketConstraint::AbilityGrant { slot: operand } = expected.matcher else {
            unreachable!()
        };
        let replies: Vec<_> = batch
            .iter()
            .filter(|m| m.is(Opcode::GrantAbility) && word(&m.body, 0) == Some(actor))
            .collect();
        assert_eq!(replies, [&Message::ability_learned(actor, operand)]);
        if fixture.subject_hero == "Lyra" && slot == 2 {
            assert!(fixture.expected_sequence[index + 1].accepts(packets[at + 1]));
            let passive = AttributeChange {
                actor,
                source: u32::MAX,
                value: 0.5,
                index: NativeItemStat::AttackRange.wire_index(),
                layer: 1,
                set_mode: 0,
            }
            .message();
            let i = batch.iter().position(|m| m == replies[0]).unwrap();
            assert_eq!(batch[i + 1], passive);
        }
        ranks[usize::from(slot)] += 1;
    }
    let room = replay.client.room.lock().unwrap();
    let e = &room.world.entities;
    let seat = replay.subject_seat;
    assert_eq!(e.level(seat), fixture.level);
    assert_eq!(e.ability_ranks(seat), ranks);
    assert_eq!(
        e.skill_points(seat),
        fixture.level - ranks.iter().sum::<u8>()
    );
}

fn check_income(fixture: &MicroTraceFixture, count: u64) {
    let id = &fixture.id;
    let (mut replay, start) = run_action(fixture);
    let payments: Vec<_> = replay.client.history[start..]
        .iter()
        .filter_map(|(t, b)| {
            let actor = u32::from(wire_id(replay.subject));
            for change in b
                .iter()
                .filter_map(AttributeChange::read)
                .filter(|a| a.actor == actor)
            {
                assert_eq!(
                    (change.source, change.index, change.layer, change.set_mode),
                    (u32::MAX, 39, 0, 1)
                );
            }
            b.iter()
                .any(|m| {
                    ResourceChange::read(m).is_some_and(|r| {
                        r.actor == actor && r.resource() == ActorResource::SpendableGold
                    })
                })
                .then_some(*t)
        })
        .collect();
    let first = 40 * TICK_HZ;
    let period = if fixture.subject_hero == "Varya" {
        TICK_HZ / 10
    } else {
        TICK_HZ
    };
    assert_eq!(fixture.step_ticks, (count - 1) * period + 1);
    assert_eq!(
        payments,
        (0..count)
            .map(|index| first + index * period)
            .collect::<Vec<_>>()
    );
    let packets = replay.packets_since(start);
    check(fixture, &packets).unwrap();
    let income: Vec<_> = packets
        .iter()
        .filter(|m| {
            m.actor == ActorRoleOnWire::Subject
                && matches!(
                    m.opcode,
                    Opcode::ModifyActorResource | Opcode::LevelUp | Opcode::ModifyActorAttribute
                )
        })
        .collect();
    assert_eq!(
        income.len(),
        fixture.expected_sequence.len(),
        "{id} {income:?}"
    );
    for (p, expected) in income.into_iter().zip(&fixture.expected_sequence) {
        assert!(expected.accepts(*p), "{id} {p:?}");
    }
}

fn assert_attack_opening(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let plays: Vec<_> = packets
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::PlayTargetAbility
        })
        .collect();
    assert_eq!(plays.len(), 1, "{id}");
    let (at, play) = plays[0];
    let PacketDetail::TargetPlay { target, .. } = play.detail else {
        unreachable!()
    };
    assert_eq!(target, u32::from(wire_id(replay.target)));
    let release = &packets[at..at + fixture.expected_sequence.len()];
    for (expected, packet) in fixture.expected_sequence.iter().zip(release) {
        assert!(expected.accepts(*packet), "{id}: {packet:?}");
    }
    if fixture.pre_state.world_template.is_some() {
        let grants: Vec<_> = packets
            .iter()
            .filter(|p| {
                p.actor == ActorRoleOnWire::Subject
                    && matches!(
                        p.detail,
                        PacketDetail::Buff {
                            definition: Some(61 | 66)
                        }
                    )
            })
            .collect();
        let expected = fixture
            .expected_sequence
            .iter()
            .filter(|p| p.opcode == Opcode::ApplyBuffCompact)
            .count();
        assert_eq!(grants.len(), expected, "{id}");
        for grant in &grants {
            assert_eq!(grant.buff_source, Some(u32::from(wire_id(replay.subject))));
            assert!(grant.instance.unwrap() > 0);
        }
        if grants.len() == 1 {
            assert_eq!(
                grants[0].detail,
                PacketDetail::Buff {
                    definition: Some(61)
                }
            );
            return;
        }
    }
    let [sight, team] = &release[release.len() - 2..] else {
        unreachable!()
    };
    for grant in [sight, team] {
        assert_eq!(grant.buff_source, Some(u32::from(wire_id(replay.subject))));
    }
    assert_ne!(sight.instance.unwrap(), team.instance.unwrap());
}

fn assert_cam_bounty(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let rewards: Vec<_> = packets.iter().filter(|p| match p.actor {
        ActorRoleOnWire::Target => matches!(p.opcode, Opcode::ActorDeath | Opcode::ApplyBuffCompact),
        ActorRoleOnWire::Subject => matches!(p.detail, PacketDetail::Resource{resource,..} if resource==ActorResource::SpendableGold.raw()),
        _ => false,
    }).collect();
    assert_eq!(rewards.len(), 3, "{id}: {rewards:?}");
    assert_eq!(
        rewards[1].buff_source,
        Some(u32::from(wire_id(replay.target)))
    );
    for (expected, packet) in fixture.expected_sequence.iter().zip(rewards) {
        assert!(expected.accepts(*packet), "{id}: {packet:?}");
    }
}

fn assert_opposing_income(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    assert_eq!(replay.client.history[start..].len(), 1);
    assert_eq!(replay.client.history[start].0, 40 * TICK_HZ);
    check_opposing_receipts(&fixture, packets);
}

fn assert_opposing_series(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let first = 40 * TICK_HZ;
    let seats = [replay.target, replay.subject].map(|actor| u32::from(wire_id(actor)));
    let history = &replay.client.history[start..];
    assert_eq!(history.len() as u64, TICK_HZ + 1);
    for (index, (tick, messages)) in history.iter().enumerate() {
        assert_eq!(*tick, first + index as u64);
        let paid: Vec<_> = messages
            .iter()
            .filter_map(ResourceChange::read)
            .filter(|r| seats.contains(&r.actor) && r.resource() == ActorResource::SpendableGold)
            .map(|r| r.actor)
            .collect();
        if *tick == first || *tick == first + TICK_HZ {
            assert_eq!(paid, seats, "{id} at {tick}");
        } else {
            assert!(paid.is_empty(), "{id} at {tick}");
        }
    }
    check_opposing_receipts(&fixture, replay.packets_since(start));
}

fn check_opposing_receipts(fixture: &MicroTraceFixture, packets: Vec<ActualPacket>) {
    let id = &fixture.id;
    let receipts: Vec<_> = packets
        .into_iter()
        .filter(|p| {
            matches!(p.actor, ActorRoleOnWire::Subject | ActorRoleOnWire::Target)
                && matches!(
                    p.opcode,
                    Opcode::ModifyActorResource | Opcode::ModifyActorAttribute | Opcode::LevelUp
                )
        })
        .collect();
    check(fixture, &receipts).unwrap();
    assert_eq!(
        receipts.len(),
        fixture.expected_sequence.len(),
        "{id}: {receipts:?}"
    );
    for (actual, expected) in receipts.into_iter().zip(&fixture.expected_sequence) {
        assert!(expected.accepts(actual), "{id}: {actual:?}");
    }
}

fn assert_scout(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let actions: Vec<_> = packets
        .iter()
        .filter(|p| {
            matches!(p.opcode, Opcode::ItemActivated | Opcode::EntitySpawn)
                || p.actor == ActorRoleOnWire::Target && p.opcode == Opcode::ApplyBuffCompact
        })
        .collect();
    assert_eq!(actions.len(), 3, "{id} {actions:?}");
    assert_eq!(fixture.expected_sequence.len(), 3);
    for (expected, actual) in fixture.expected_sequence.iter().zip(&actions) {
        assert!(expected.accepts(**actual), "{id} {actual:?}");
    }
    assert_eq!(
        actions[2].buff_source,
        Some(u32::from(wire_id(replay.subject)))
    );
    let device = u32::from(wire_id(replay.target));
    let spawns: Vec<_> = replay.client.history[start..]
        .iter()
        .flat_map(|(_, b)| b)
        .filter(|m| m.is(Opcode::EntitySpawn))
        .map(|m| EntitySpawnBody::read_padded(&m.body).unwrap().0)
        .filter(|spawn| spawn.actor == device)
        .collect();
    assert_eq!(spawns.len(), 1);
    let [x, _, z] = spawns[0].position;
    assert_eq!(
        actions[0].detail,
        PacketDetail::Coordinates {
            bits: [x.to_bits(), z.to_bits()]
        }
    );
}

fn assert_recovery_pair(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let paid: Vec<_> = packets
        .iter()
        .filter(|p| p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::ModifyActorResource)
        .collect();
    assert_eq!(paid.len(), 8, "{id} {paid:?}");
    assert_eq!(fixture.expected_sequence.len(), 8);
    for (expected, p) in fixture.expected_sequence.iter().zip(paid) {
        assert!(expected.accepts(*p), "{id} {p:?}");
    }
    let interval = if fixture.subject_hero == "Varya" {
        TICK_HZ / 10
    } else {
        TICK_HZ
    };
    let actor = u32::from(wire_id(replay.subject));
    let ticks: Vec<_> = replay.client.history[start..]
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(ResourceChange::read)
                .filter(move |r| r.actor == actor)
                .map(move |_| *t)
        })
        .collect();
    let first = 40 * TICK_HZ;
    assert_eq!(ticks, [[first; 4], [first + interval; 4]].concat());
}

fn assert_walking_cast(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    assert_cast_stop(&fixture, &replay, start);
    let subject = u32::from(wire_id(replay.subject));
    let plays: Vec<_> = packets
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::PlayPointAbility
        })
        .collect();
    assert_eq!(plays.len(), 1);
    let at = plays[0].0;
    let chain = &packets[at - 2..=at + 2];
    assert_eq!(fixture.expected_sequence.len(), chain.len());
    for (step, p) in fixture.expected_sequence.iter().zip(chain) {
        assert!(step.accepts(*p), "{id} {p:?}");
    }
    assert_eq!(chain[4].buff_source, Some(subject));
}

fn assert_cart(id: &str, purchases: u64) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let packets = replay.packets_since(start);
    check(&fixture, &packets).unwrap();
    let actor = u32::from(wire_id(replay.subject));
    let ticks: Vec<_> = replay.client.history[start..]
        .iter()
        .flat_map(|(tick, b)| {
            b.iter()
                .filter(move |m| m.is(Opcode::BuyItem) && m.body.starts_with(&actor.to_be_bytes()))
                .map(move |_| *tick)
        })
        .collect();
    assert_eq!(
        ticks,
        (0..purchases)
            .map(|i| ticks[0] + i * TICK_HZ)
            .collect::<Vec<_>>()
    );
    let receipt: Vec<_> = packets
        .iter()
        .filter(|p| {
            if p.actor != ActorRoleOnWire::Subject {
                return false;
            }
            match p.detail {
                PacketDetail::Resource { resource, value } => {
                    resource == ActorResource::SpendableGold.raw() && value < 0.
                }
                PacketDetail::Buff { definition: Some(def) } => {
                    fixture.expected_sequence.iter().any(|e| {
                        matches!(e.matcher, PacketConstraint::Buff { definition } if definition == def)
                    })
                }
                _ => matches!(
                    p.opcode,
                    Opcode::BuyItem | Opcode::ItemGrant | Opcode::ConsumeItem | Opcode::ModifyActorAttribute
                ),
            }
        })
        .collect();
    assert_eq!(receipt.len(), fixture.expected_sequence.len(), "{id}");
    for (expected, p) in fixture.expected_sequence.iter().zip(receipt) {
        assert!(expected.accepts(*p), "{id} {p:?}");
        if p.opcode == Opcode::ApplyBuffCompact {
            assert_eq!(p.buff_source, Some(actor));
        }
    }
}

fn assert_solo_contact(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let source = u32::from(wire_id(replay.subject));
    let target = u32::from(wire_id(replay.target));
    let received = replay.packets_since(start);
    if fixture.pre_state.world_template.is_some() {
        let first = fixture.expected_sequence[0].opcode;
        let at = received
            .iter()
            .position(|p| p.actor == ActorRoleOnWire::Subject && p.opcode == first)
            .unwrap_or_else(|| panic!("{id}: {received:?}"));
        let count = 3 + usize::from(first == Opcode::StopActor);
        for (expected, actual) in fixture
            .expected_sequence
            .iter()
            .zip(&received[at..at + count])
        {
            assert!(
                expected.accepts(*actual),
                "{id}: {:?}",
                &received[at..at + count]
            );
        }
    }
    let packets: Vec<_> = received
        .into_iter()
        .filter(|p| match (p.actor, p.detail) {
            (ActorRoleOnWire::Subject, _)
                if p.opcode == Opcode::StopActor && fixture.pre_state.world_template.is_some() =>
            {
                true
            }
            (ActorRoleOnWire::Subject, PacketDetail::TargetPlay { target: victim, .. }) => {
                assert_eq!(victim, target);
                true
            }
            (
                ActorRoleOnWire::Subject,
                PacketDetail::Buff {
                    definition: Some(61 | 66 | 605),
                },
            ) => {
                assert_eq!(p.buff_source, Some(source));
                assert!(p.instance.unwrap() > 0);
                true
            }
            (
                ActorRoleOnWire::Target,
                PacketDetail::Buff {
                    definition: Some(826),
                },
            ) => {
                assert_eq!(p.buff_source, Some(target));
                true
            }
            (ActorRoleOnWire::Target, PacketDetail::HealthImpact { .. }) => {
                assert_eq!(p.impact_source, Some(source));
                true
            }
            _ => false,
        })
        .collect();
    check(&fixture, &packets).unwrap();
    assert_eq!(
        packets.len(),
        fixture.expected_sequence.len(),
        "{id}: {packets:?}"
    );
}

fn assert_contact(id: &str) {
    let fixture = load(id);
    let (mut replay, start) = run_action(&fixture);
    let source = u32::from(wire_id(replay.subject));
    let target = u32::from(wire_id(replay.target));
    let packets: Vec<_> = replay
        .packets_since(start)
        .into_iter()
        .filter(|p| match (p.actor, p.detail) {
            (ActorRoleOnWire::Subject, PacketDetail::TargetPlay { target: victim, .. }) => {
                assert_eq!(victim, target);
                true
            }
            (ActorRoleOnWire::Subject, PacketDetail::Coordinates { .. }) => true,
            (
                ActorRoleOnWire::Subject,
                PacketDetail::Buff {
                    definition: Some(61 | 66),
                },
            ) => {
                assert_eq!(p.buff_source, Some(source));
                assert!(p.instance.unwrap() > 0);
                true
            }
            // As in actor_role(), separate outgoing hits and vamp from
            // return fire by the other lane units in this wave.
            (ActorRoleOnWire::Target, PacketDetail::HealthImpact { .. }) => {
                p.impact_source == Some(source)
            }
            (ActorRoleOnWire::Subject, PacketDetail::HealthImpact { amount, .. })
                if amount > 0. || p.impact_source == Some(u32::MAX) =>
            {
                assert_eq!(p.impact_source, Some(u32::MAX));
                true
            }
            _ => false,
        })
        .collect();
    check(&fixture, &packets).unwrap();
    assert_eq!(
        packets.len(),
        fixture.expected_sequence.len(),
        "{id}: {packets:?}"
    );
}

fn assert_wounded(id: &str) {
    let f = load(id);
    let (mut replay, start) = run_action(&f);
    let source = u32::from(wire_id(replay.subject));
    let p: Vec<_> = replay
        .packets_since(start)
        .into_iter()
        .filter(|p| {
            p.actor == ActorRoleOnWire::Subject
                && match p.detail {
                    PacketDetail::Buff {
                        definition: Some(HEALING_FLASK_BUFF),
                    } => {
                        assert_eq!(p.buff_source, Some(source));
                        true
                    }
                    PacketDetail::Resource { resource, .. } => {
                        resource == ActorResource::Barrier.raw()
                    }
                    PacketDetail::HealthImpact { .. } => p.impact_source == Some(source),
                    _ => p.opcode == Opcode::ItemActivated,
                }
        })
        .collect();
    check(&f, &p).unwrap();
    assert_eq!(p.len(), 4);
}

fn assert_twin_spear(id: &str) {
    let fixture = load(id);
    assert_eq!(fixture.expected_sequence.len(), 9);
    assert_trace_group(id);
}

fn assert_self_release(id: &str) {
    let fixture = load(id);
    let (mut r, start) = run_action(&fixture);
    let source = u32::from(wire_id(r.subject));
    let packets = r.packets_since(start);
    check(&fixture, &packets).unwrap();
    let plays: Vec<_> = packets
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.actor == ActorRoleOnWire::Subject && p.opcode == Opcode::PlayTargetAbility
        })
        .collect();
    assert_eq!(plays.len(), 1, "{id}");
    let (at, play) = plays[0];
    assert!(matches!(
        play.detail,
        PacketDetail::TargetPlay {
            target: u32::MAX,
            ..
        }
    ));
    let receipt = &packets[at - 1..at - 1 + fixture.expected_sequence.len()];
    for (step, p) in fixture.expected_sequence.iter().zip(receipt) {
        assert!(step.accepts(*p), "{id}: {p:?}");
        if p.opcode == Opcode::ApplyBuffCompact {
            assert_eq!(p.buff_source, Some(source));
            assert!(p.instance.unwrap() > 0);
        }
    }
}

fn assert_follow_up(id: &str) {
    let fixture = load(id);
    let (mut r, start) = run_action(&fixture);
    let source = u32::from(wire_id(r.subject));
    let victim = u32::from(wire_id(r.target));
    let packets = r.packets_since(start);
    let mut hands = Vec::new();
    let mut handles = std::collections::BTreeSet::new();
    let mut actions = Vec::new();
    for p in packets {
        if p.actor != ActorRoleOnWire::Subject {
            continue;
        }
        match p.detail {
            PacketDetail::TargetPlay { selector, target } => {
                assert_eq!(target, victim);
                hands.push(selector);
            }
            PacketDetail::Coordinates { .. } => {}
            PacketDetail::Buff {
                definition: Some(61 | 66),
            } => {
                assert_eq!(p.buff_source, Some(source));
                let instance = p.instance.unwrap();
                assert!(instance > 0 && handles.insert(instance));
            }
            _ => continue,
        }
        actions.push(p);
    }
    assert_eq!(hands.len(), 2);
    assert_ne!(hands[0], hands[1]);
    assert_eq!(actions.len(), fixture.expected_sequence.len(), "{id}");
    check(&fixture, &actions).unwrap();
}

#[path = "regressions.rs"]
mod regressions;
