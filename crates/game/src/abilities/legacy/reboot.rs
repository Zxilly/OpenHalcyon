use crate::abilities::{cooldowns, publish_projected_to_seats};
use crate::replication::{Batch, messages::wire_id};
use crate::{Message, Room};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{
    ActorResource, BuffApplication, BuffChange, BuffDefinition, BuffExtras, BuffMutation,
    BuffPrefix, CooldownMode, HeroSpawnBody, InitCooldownBody, Opcode, ResourceChange,
};
use halcyon_sim::{AlphaRebootTimer, Kind, World};

#[repr(u32)]
enum AlphaCooldown {
    PrimeDirective = 0xb5dc2aea,
    CoreCharge = 0xb4dc2957,
    Reboot = cooldowns::ALPHA_REBOOT_KEY,
}

fn recovery(actor: u32, instance: u32, seconds: f32, hp: f32) -> Batch {
    let absolute_resource = |resource: ActorResource, value| {
        ResourceChange {
            actor,
            value,
            index: resource.raw(),
            set_mode: 1,
            flags: [1, 0],
        }
        .message()
    };
    let mut batch = vec![
        absolute_resource(ActorResource::Hp, hp),
        absolute_resource(ActorResource::SecondaryResource, 0.),
    ];
    for (key, value) in [
        (AlphaCooldown::PrimeDirective, 0.),
        (AlphaCooldown::CoreCharge, 0.),
    ] {
        batch.push(Message::cooldown_adjustment(
            actor,
            key as u32,
            value,
            CooldownMode::Set,
        ));
    }
    append_cooldown(&mut batch, actor, instance, seconds);
    batch.push(
        BuffMutation {
            target: actor,
            instance,
            change: BuffChange::Duration(seconds),
            padding: &[],
        }
        .to_message()
        .expect("fixed cooldown duration"),
    );
    batch
}

fn append_cooldown(batch: &mut Batch, actor: u32, instance: u32, seconds: f32) {
    batch.push(Message::cooldown_adjustment(
        actor,
        AlphaCooldown::Reboot as u32,
        seconds,
        CooldownMode::Set,
    ));
    batch.push(
        BuffApplication {
            prefix: BuffPrefix::timed_self(
                actor,
                instance,
                BuffDefinition::RebootCooldown,
                seconds,
            ),
            extras: None,
            suffix: &[],
        }
        .to_message()
        .expect("fixed cooldown application"),
    );
}

/// c65272bb #14431..14434 (one-based). A destroyed reboot does
/// not recover health or clear the two active ability cooldowns.
pub(crate) fn append_failed(batch: &mut Batch, actor: u32, instance: u32, seconds: f32) {
    let Some(instance) = instance.checked_add(u32::from(wire_id(0))) else {
        return;
    };
    let actor = u32::from(wire_id(actor));
    append_cooldown(batch, actor, instance, seconds);
    batch.push(
        ResourceChange {
            actor,
            value: 0.,
            index: ActorResource::SecondaryResource.raw(),
            set_mode: 1,
            flags: [1, 0],
        }
        .message(),
    );
}

fn is_alpha(room: &Room, actor: u32) -> bool {
    actor
        .checked_sub(1)
        .and_then(|i| room.world.entities.get(i as usize))
        .is_some_and(|e| {
            e.id == actor && e.kind == Kind::Hero && e.type_id == EntityTemplate::Alpha.as_raw()
        })
}

/// Both transitions refer only to Alpha's registered actor, including on
/// observers without a native scene. Seats retain their team visibility gate.
fn publish_transition(room: &mut Room, actor: u32, batch: &[Message]) {
    publish_projected_to_seats(room, &[actor], batch, |_| None);
    let tick = room.world.tick;
    room.project_observer_views(|view, _| {
        view.knows(actor).then(|| {
            for grant in batch.iter().filter(|m| m.is(Opcode::ApplyBuffCompact)) {
                view.mirror.observe_sent(grant, tick);
            }
            batch.to_vec()
        })
    });
}

pub(crate) fn start(room: &mut Room, actor: u32, instance: u32) {
    if is_alpha(room, actor)
        && let Some(mut batch) = start_messages(actor, instance)
    {
        if room.legacy_aral() {
            crate::abilities::hero_wire::alpha::end_overload(
                &mut room.ability_wire,
                actor,
                &mut batch,
            );
        }
        publish_transition(room, actor, &batch);
    }
}

pub(crate) fn start_messages(actor: u32, instance: u32) -> Option<Batch> {
    let instance = instance.checked_add(1499)?;
    let wire = u32::from(wire_id(actor));
    let effect = BuffApplication {
        prefix: BuffPrefix::timed_self(wire, instance, BuffDefinition::Rebooting, 3.5),
        extras: None,
        suffix: &[],
    }
    .to_message()
    .expect("fixed reboot effect");
    Some(vec![
        halcyon_protocol::ActorUndeadBody { actor: wire }.encode_padded(),
        effect,
    ])
}

/// c65272bb #15482, #15898 and the following seven checkpoints. The
/// registration keeps full seconds, while 043F truncates its binary16 timer.
/// Rejoining must not repeat a recovery's heal, resource reset or A/B resets.
fn restored_effect(owner: u32, instance: u32, definition: BuffDefinition, seconds: f32) -> Message {
    let mut prefix = BuffPrefix::timed_self(owner, instance, definition, seconds);
    prefix.duration_bits = BuffPrefix::truncated_duration_bits(seconds);
    BuffApplication {
        prefix,
        extras: Some(BuffExtras {
            stacks: 1,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("fixed reboot snapshot")
}

#[derive(Clone, Copy)]
pub(crate) struct Resume {
    owner: u32,
    timer: AlphaRebootTimer,
}

impl Resume {
    pub(crate) fn capture(world: &World, viewer_team: Option<u8>) -> Vec<Self> {
        // Only ARAL masks opposing timers. Elsewhere the HeroSpawn check in
        // append mirrors live delivery to seats that know the actor.
        let viewer_team = viewer_team.filter(|_| world.is_aral_lane());
        world
            .entities
            .iter()
            .enumerate()
            .filter_map(|(index, hero)| {
                if hero.type_id != EntityTemplate::Alpha.as_raw()
                    || hero.kind != Kind::Hero
                    || viewer_team.is_some_and(|team| {
                        hero.team != team
                            && (world.entities.hp(index) <= 0. || !world.visible_index(team, index))
                    })
                {
                    return None;
                }
                Some(Self {
                    owner: u32::from(wire_id(hero.id)),
                    timer: world.alpha_reboot_timer(hero.id)?,
                })
            })
            .collect()
    }

    /// A reconnect can follow an entire reboot missed during the disconnect.
    /// Replace the old self effect, keeping registrations in native order.
    pub(crate) fn append(self, opening: &mut Batch) {
        let Self { owner, timer } = self;
        let Some(spawn) = opening.iter().position(|m| {
            m.is(Opcode::HeroSpawn)
                && HeroSpawnBody::read_summary_prefix(&m.body).is_ok_and(|body| {
                    body.actor == owner
                        && body.template == u32::from(EntityTemplate::Alpha.as_raw())
                })
        }) else {
            return;
        };
        let (instance, definition, remaining) = match timer {
            AlphaRebootTimer::Rebooting {
                instance,
                remaining,
            } => (instance, BuffDefinition::Rebooting, remaining),
            AlphaRebootTimer::Recharging {
                instance,
                remaining,
            } => (instance, BuffDefinition::RebootCooldown, remaining),
        };
        let Some(wire_instance) = instance.checked_add(u32::from(wire_id(0))) else {
            return;
        };
        if definition == BuffDefinition::RebootCooldown {
            let row = cooldowns::alpha_reboot_timer(owner, remaining);
            if let Some((message, mut init)) = opening.iter_mut().find_map(|m| {
                if !m.is(Opcode::InitCooldown) {
                    return None;
                }
                let init = InitCooldownBody::read_exact_or_padded(&m.body).ok()?;
                (init.owner == owner && init.key == row.key).then_some((m, init))
            }) {
                init.value = row.value;
                init.flags[0] = row.flags[0];
                *message = init.encode();
            } else {
                opening.insert(spawn + 1, row.encode());
            }
        }
        opening.retain(|m| match m.known_opcode() {
            Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
                !matches!(m.fields(), Ok(halcyon_protocol::Fields::BuffApplication(b))
                    if b.prefix.target == owner && b.prefix.source == owner
                        && matches!(BuffDefinition::from_raw(b.prefix.definition),
                            Some(BuffDefinition::Rebooting | BuffDefinition::RebootCooldown)))
            }
            Some(Opcode::ActorUndead) => {
                !halcyon_protocol::ActorUndeadBody::read_exact_or_padded(&m.body)
                    .is_ok_and(|v| v.actor == owner)
            }
            Some(Opcode::ModifyCooldown) => {
                !halcyon_protocol::ModifyCooldownBody::read_exact_or_padded(&m.body).is_ok_and(
                    |v| {
                        v.owner == owner
                            && v.key == cooldowns::ALPHA_REBOOT_KEY
                            && v.cooldown_mode() == Some(CooldownMode::Set)
                    },
                )
            }
            _ => true,
        });
        if definition == BuffDefinition::Rebooting {
            opening.push(halcyon_protocol::ActorUndeadBody { actor: owner }.encode_padded());
        }
        opening.push(restored_effect(owner, wire_instance, definition, remaining));
    }
}

pub(crate) fn recovery_messages(actor: u32, instance: u32, seconds: f32, hp: f32) -> Option<Batch> {
    let instance = instance.checked_add(1499)?;
    Some(recovery(u32::from(wire_id(actor)), instance, seconds, hp))
}

/// Inserts a `RebootRecovered` batch into `phase4` immediately after the
/// `prior_impacts`-th `0x041E HealthImpact` on Alpha and before any later
/// same-tick impacts or HP regeneration deltas, matching exact simulation order.
pub(crate) fn place_recovery(phase4: &mut Batch, msgs: &[Message], prior_impacts: usize) -> bool {
    let Some(first) = msgs.first().and_then(ResourceChange::read) else {
        return false;
    };
    if first.resource() != ActorResource::Hp || first.set_mode != 1 {
        return false;
    }
    let has_cooldown_buff = msgs.iter().any(|m| {
        matches!(
            m.fields(),
            Ok(halcyon_protocol::Fields::BuffApplication(b))
                if b.prefix.target == first.actor
                    && b.prefix.definition == BuffDefinition::RebootCooldown.as_raw()
        )
    });
    if !has_cooldown_buff {
        return false;
    }
    let actor = first.actor;
    let is_actor_impact = |m: &Message| {
        m.is(Opcode::HealthImpact)
            && halcyon_protocol::ImpactBody::read_body(&m.body).is_ok_and(|imp| imp.target == actor)
    };
    let is_actor_hp_change = |m: &Message| {
        is_actor_impact(m)
            || ResourceChange::read(m)
                .is_some_and(|rc| rc.actor == actor && rc.resource() == ActorResource::Hp)
    };
    let insert_at = if prior_impacts == 0 {
        phase4
            .iter()
            .position(is_actor_hp_change)
            .unwrap_or(phase4.len())
    } else {
        let mut seen = 0usize;
        phase4
            .iter()
            .position(|m| {
                if is_actor_impact(m) {
                    seen += 1;
                    seen == prior_impacts
                } else {
                    false
                }
            })
            .map_or(phase4.len(), |pos| pos + 1)
    };
    phase4.splice(insert_at..insert_at, msgs.iter().cloned());
    true
}

/// Inserts a `RebootStarted` (`[ActorUndead, Rebooting(683)]`) batch into
/// `phase4` immediately after the `prior_hits`-th negative `0x041E HealthImpact`
/// on Alpha so any subsequent same-tick damage hits the new reboot health pool
/// instead of being dropped by the native client's 0-HP guard.
pub(crate) fn place_start(phase4: &mut Batch, msgs: &[Message], prior_hits: usize) -> bool {
    let Some(first) = msgs.first().filter(|m| m.is(Opcode::ActorUndead)) else {
        return false;
    };
    let Ok(undead) = halcyon_protocol::ActorUndeadBody::read_exact_or_padded(&first.body) else {
        return false;
    };
    let actor = undead.actor;
    let is_negative_hit = |m: &Message| {
        m.is(Opcode::HealthImpact)
            && halcyon_protocol::ImpactBody::read_body(&m.body)
                .is_ok_and(|imp| imp.target == actor && imp.operand < 0.0)
    };
    let insert_at = if prior_hits == 0 {
        phase4
            .iter()
            .position(is_negative_hit)
            .unwrap_or(phase4.len())
    } else {
        let mut seen = 0usize;
        phase4
            .iter()
            .position(|m| {
                if is_negative_hit(m) {
                    seen += 1;
                    seen == prior_hits
                } else {
                    false
                }
            })
            .map_or(phase4.len(), |pos| pos + 1)
    };
    phase4.splice(insert_at..insert_at, msgs.iter().cloned());
    true
}

pub(crate) fn publish(room: &mut Room, actor: u32, instance: u32, seconds: f32, hp: f32) {
    let Some(batch) = recovery_messages(actor, instance, seconds, hp) else {
        return;
    };
    if is_alpha(room, actor) {
        publish_transition(room, actor, &batch);
    }
}

pub(crate) fn recordable(m: &Message) -> bool {
    use halcyon_protocol::Fields;
    const HERO_WIRE_ACTORS: std::ops::RangeInclusive<u32> = 1500..=1509;
    let hero = |actor| HERO_WIRE_ACTORS.contains(&actor);
    if m.is(crate::Opcode::ActorUndead) {
        return halcyon_protocol::ActorUndeadBody::read_exact_or_padded(&m.body)
            .is_ok_and(|body| hero(body.actor));
    }
    let recharge = |duration| matches!(duration, 65. | 75. | 85.);
    if let Some(mutation) = m.buff_mutation() {
        return matches!(mutation.change, BuffChange::Duration(seconds) if recharge(seconds))
            && hero(mutation.target)
            && mutation.instance > 1505
            && mutation.padding.is_empty();
    }
    match m.fields() {
        Ok(Fields::BuffApplication(b)) => {
            hero(b.prefix.target)
                && b.prefix.source == b.prefix.target
                && b.prefix.instance > 1505
                && b.extras.is_none()
                && b.suffix.is_empty()
                && ((b.prefix.definition == BuffDefinition::RebootCooldown as u16
                    && recharge(b.prefix.duration()))
                    || (b.prefix.definition == BuffDefinition::Rebooting as u16
                        && b.prefix.duration() == 3.5))
        }
        Ok(Fields::CooldownValue {
            owner,
            key,
            value,
            mode,
            remaining,
        }) if hero(owner) && remaining.is_empty() && mode == CooldownMode::Set as u8 => {
            (key == AlphaCooldown::Reboot as u32 && recharge(value))
                || (matches!(key, k if k == AlphaCooldown::PrimeDirective as u32 || k == AlphaCooldown::CoreCharge as u32)
                    && value == 0.)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol_invariants_tests::{confirm_solo_roster, drain};
    use crate::transport::recording::keyframe::Snapshot;

    fn check_snapshots(room: &mut Room, opening: &Batch, actor: u32, definition: BuffDefinition) {
        let world = &room.world;
        let team = world.entities[0].team;
        let owner = u32::from(wire_id(actor));
        let timer = world.alpha_reboot_timer(actor).unwrap();
        let (instance, remaining) = match timer {
            AlphaRebootTimer::Rebooting {
                instance,
                remaining,
            }
            | AlphaRebootTimer::Recharging {
                instance,
                remaining,
            } => (instance, remaining),
        };
        let expected = BuffPrefix {
            duration_bits: BuffPrefix::truncated_duration_bits(remaining),
            ..BuffPrefix::timed_self(
                owner,
                instance + u32::from(wire_id(0)),
                definition,
                remaining,
            )
        };
        let mut spectator = room.spawn_view(None);
        for resume in Resume::capture(world, None) {
            resume.append(&mut spectator);
        }
        let seek = Snapshot::capture(room, 0, world.tick).render_timeline(&[(0, opening.clone())]);
        let mut reconnect = crate::modes::scene::solo_opening(room, 0).unwrap();
        room.ability_wire
            .append_reconnect_frames(&room.world, team, &mut reconnect);
        for (route, batch) in [
            ("reconnect", reconnect),
            ("spectator", spectator),
            ("seek", seek),
        ] {
            let effects: Vec<_> = batch
                .iter()
                .filter_map(|m| {
                    let halcyon_protocol::Fields::BuffApplication(b) = m.fields().ok()? else {
                        return None;
                    };
                    (b.prefix.target == owner
                        && matches!(
                            BuffDefinition::from_raw(b.prefix.definition),
                            Some(BuffDefinition::Rebooting | BuffDefinition::RebootCooldown)
                        ))
                    .then_some(b.prefix)
                })
                .collect();
            assert_eq!(effects, [expected], "{route}");
        }
    }

    fn check_live_cooldown(room: &mut Room, actor: u32, live: &[Message]) {
        let owner = u32::from(wire_id(actor));
        let effects = |batch: &[Message]| {
            batch
                .iter()
                .filter_map(|m| match m.fields().ok()? {
                    halcyon_protocol::Fields::BuffApplication(b)
                        if b.prefix.target == owner
                            && b.prefix.definition == BuffDefinition::RebootCooldown.as_raw() =>
                    {
                        Some(b.prefix)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let applied = effects(live);
        assert_eq!(applied.len(), 1);
        let team = room.world.entities[0].team;
        let mut restored = crate::modes::scene::solo_opening(room, 0).unwrap();
        room.ability_wire
            .append_reconnect_frames(&room.world, team, &mut restored);
        assert_eq!(effects(&restored), applied);
        let timers: Vec<_> = restored
            .iter()
            .filter(|m| m.is(Opcode::InitCooldown))
            .filter_map(|m| InitCooldownBody::read_exact_or_padded(&m.body).ok())
            .filter(|row| row.owner == owner && row.key == cooldowns::ALPHA_REBOOT_KEY)
            .map(|row| row.value)
            .collect();
        assert_eq!(timers, [applied[0].duration()]);
    }

    #[tokio::test]
    async fn blitz_snapshots_restore_both_reboot_phases_after_missed_transitions() {
        let (_rooms, _, shared, mut rx, opening) =
            confirm_solo_roster("blitz_bots_solo", Some(&["Alpha"]), None, None);
        let mut room = shared.lock().unwrap();
        room.world.tick = 60 * halcyon_sim::TICK_HZ;
        room.world.apply_true_damage(1, 50000.);
        room.world.tick += 4;
        check_snapshots(&mut room, &opening, 1, BuffDefinition::Rebooting);
        let death = room.world.apply_true_damage(1, 50000.);
        room.replicate(&death);
        let live = drain(&mut rx);
        let killed = live.iter().position(|m| m.is(Opcode::ActorDeath)).unwrap();
        check_live_cooldown(&mut room, 1, &live[killed + 1..]);
        room.world.tick += 7;
        check_snapshots(&mut room, &opening, 1, BuffDefinition::RebootCooldown);
    }

    #[tokio::test]
    async fn blitz_rejoin_keeps_a_declared_opponents_recovery_in_fog() {
        let (_rooms, _, shared, mut rx, _) = confirm_solo_roster(
            "blitz_bots_solo",
            Some(&["Baron", "Idris", "Sanfeng", "Alpha"]),
            None,
            None,
        );
        let mut room = shared.lock().unwrap();
        let team = room.world.entities[0].team;
        let actor = room.world.entities[3].id;
        assert_ne!(team, room.world.entities[3].team);
        assert!(room.scene_views[0].knows(actor));
        room.world.tick = 60 * halcyon_sim::TICK_HZ;
        room.world.apply_true_damage(actor, 50000.);
        room.world.tick += 7 * halcyon_sim::TICK_HZ / 2 - 1;
        room.tick();
        assert!(!room.world.visible_index(team, 3));
        check_live_cooldown(&mut room, actor, &drain(&mut rx));
    }

    #[tokio::test]
    async fn solo_rise_snapshots_restore_a_hidden_then_dead_opposing_alpha() {
        let (_rooms, _, shared, _rx, opening) = confirm_solo_roster(
            "5v5_bots_solo",
            Some(&["Baron", "Idris", "Sanfeng", "Ringo", "Ardan", "Alpha"]),
            None,
            None,
        );
        let mut room = shared.lock().unwrap();
        room.world.tick = 60 * halcyon_sim::TICK_HZ;
        let actor = room.world.entities[5].id;
        assert_ne!(room.world.entities[0].team, room.world.entities[5].team);
        room.world.apply_true_damage(actor, 50000.);
        room.world.tick += 4;
        assert!(!room.world.visible_index(room.world.entities[0].team, 5));
        check_snapshots(&mut room, &opening, actor, BuffDefinition::Rebooting);
        room.world.apply_true_damage(actor, 50000.);
        // A Rise seek only declares a dead hero after the recorder saw the death.
        let death = Message::actor_death(u32::from(wire_id(actor)), u32::from(wire_id(1)));
        let tick = room.world.tick;
        room.scene_views[0].mirror.observe_sent(&death, tick);
        room.world.tick += 7;
        assert_eq!(room.world.entities.hp(5), 0.);
        check_snapshots(&mut room, &opening, actor, BuffDefinition::RebootCooldown);
    }

    #[test]
    fn all_eight_solo_reboot_checkpoints_keep_one_registration_and_one_truncated_timer() {
        let original =
            crate::modes::aral::fixtures::packets(include_str!("reboot/checkpoints.tsv"));
        assert_eq!(original.len(), 16);
        let owner = 1520;
        let hero =
            HeroSpawnBody::new(EntityTemplate::Alpha.as_raw().into(), 0, owner, 1, 16).encode();
        for pair in original.as_chunks::<2>().0 {
            let row = InitCooldownBody::read_exact(&pair[0].body).unwrap();
            let timer = Resume {
                owner,
                timer: AlphaRebootTimer::Recharging {
                    instance: 10202 - u32::from(wire_id(0)),
                    remaining: row.value,
                },
            };
            let mut absent = vec![];
            timer.append(&mut absent);
            assert!(absent.is_empty());
            let mut fresh = vec![hero.clone()];
            timer.append(&mut fresh);
            assert_eq!(&fresh[1..], pair);
            let mut previous = vec![
                hero.clone(),
                cooldowns::alpha_reboot_timer(owner, 0.).encode(),
            ];
            append_cooldown(&mut previous, owner, 10202, 85.);
            timer.append(&mut previous);
            timer.append(&mut previous);
            assert_eq!(previous, fresh);
        }
    }

    #[test]
    fn local_reboot_registration_admits_only_the_native_timer_shape() {
        use crate::transport::recording::is_recordable_message;
        let init = cooldowns::alpha_reboot_timer(1501, 81.45);
        assert!(is_recordable_message(init.encode()));
        for invalid in [
            InitCooldownBody {
                value: f32::NAN,
                ..init
            },
            InitCooldownBody {
                value: -0.1,
                ..init
            },
            InitCooldownBody { value: 86., ..init },
            InitCooldownBody { value: 0., ..init },
            InitCooldownBody {
                flags: [1, 1, 1, 1, 0, 0],
                ..init
            },
            InitCooldownBody {
                config_value: 1.,
                ..init
            },
        ] {
            assert!(!is_recordable_message(invalid.encode()), "{invalid:?}");
        }
    }

    #[test]
    fn failed_reboot_starts_the_passive_before_clearing_resource_three() {
        // c65272bb #14432..14434. Preserve the recorded scene handle;
        // simulation hero two is remapped to the original actor for comparison.
        let mut batch = Vec::new();
        append_failed(&mut batch, 2, 0x27da - u32::from(wire_id(0)), 85.);
        let expected = crate::modes::aral::fixtures::packets(
            "0428\t000005f0cd8619d842aa00000100\n043e\t000005f0000005f05550000027da02ac000000000000\n041d\t000005f000000000030101000000",
        );
        assert_eq!(batch.len(), expected.len());
        for (mut actual, mut recorded) in batch.into_iter().zip(expected) {
            actual.pad_transport_body();
            for word in recorded.body.as_chunks_mut::<4>().0.iter_mut().take(2) {
                if *word == 1520u32.to_be_bytes() {
                    word.copy_from_slice(&1501u32.to_be_bytes());
                }
            }
            assert_eq!(actual, recorded);
        }
    }
    #[test]
    fn cooldown_update_names_the_same_instance_as_the_preceding_application() {
        let batch = recovery(1501, 15302, 75., 1560.);
        assert!(batch[2..].iter().all(recordable));
        let application = match batch[5].fields().unwrap() {
            halcyon_protocol::Fields::BuffApplication(application) => application,
            other => panic!("{other:?}"),
        };
        assert_eq!(application.prefix.duration_bits, 0x54b0);
        assert_eq!(
            (application.prefix.definition, application.prefix.instance),
            (684, 15302)
        );
        assert_eq!(
            batch[6].buff_mutation(),
            Some(BuffMutation {
                target: 1501,
                instance: 15302,
                change: BuffChange::Duration(75.),
                padding: &[]
            })
        );
        assert_eq!(
            batch[4],
            Message::cooldown_adjustment(1501, 0xcd8619d8, 75., CooldownMode::Set)
        );
    }

    #[test]
    fn actor_undead_frames_use_blowfish_aligned_eight_byte_wire_width() {
        let live = start_messages(1, 500).unwrap();
        assert!(live[0].is(Opcode::ActorUndead));
        assert_eq!(
            live[0].body.len(),
            halcyon_protocol::ActorUndeadBody::PADDED_LEN
        );
        assert!(recordable(&live[0]));

        let owner = 1500;
        let hero =
            HeroSpawnBody::new(EntityTemplate::Alpha.as_raw().into(), 0, owner, 1, 16).encode();
        let mut opening = vec![hero];
        Resume {
            owner,
            timer: AlphaRebootTimer::Rebooting {
                instance: 500,
                remaining: 2.5,
            },
        }
        .append(&mut opening);
        let undead = opening
            .iter()
            .find(|m| m.is(Opcode::ActorUndead))
            .expect("rebooting snapshot includes ActorUndead");
        assert_eq!(
            undead.body.len(),
            halcyon_protocol::ActorUndeadBody::PADDED_LEN
        );
        assert_eq!(
            halcyon_protocol::ActorUndeadBody::read_padded_zero(&undead.body).ok(),
            Some(halcyon_protocol::ActorUndeadBody { actor: owner })
        );
    }

    #[test]
    fn place_recovery_precedes_same_tick_hp_regen_and_impacts() {
        let regen = ResourceChange {
            actor: 1503,
            value: 5.54,
            index: ActorResource::Hp.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message();
        let gold = ResourceChange {
            actor: 1503,
            value: 3.0,
            index: ActorResource::SpendableGold.raw(),
            set_mode: 0,
            flags: [0, 0],
        }
        .message();
        let mut phase4 = vec![gold, regen];
        let rec = recovery_messages(4, 100, 68.0, 682.736).unwrap();
        assert!(place_recovery(&mut phase4, &rec, 0));
        let set_pos = phase4
            .iter()
            .position(|m| {
                ResourceChange::read(m).is_some_and(|rc| {
                    rc.actor == 1503 && rc.resource() == ActorResource::Hp && rc.set_mode == 1
                })
            })
            .unwrap();
        let delta_pos = phase4
            .iter()
            .position(|m| {
                ResourceChange::read(m).is_some_and(|rc| {
                    rc.actor == 1503 && rc.resource() == ActorResource::Hp && rc.set_mode == 0
                })
            })
            .unwrap();
        assert!(
            set_pos < delta_pos,
            "RebootRecovered SET HP must precede same-tick HP regen delta"
        );

        // A pre-recovery impact in the same tick must precede RebootRecovered's SET HP.
        let prior_hit = Message::health_impact(1503, 1504, -75.8214, 5, 0, 0);
        let regen2 = ResourceChange {
            actor: 1503,
            value: 5.54,
            index: ActorResource::Hp.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message();
        let mut phase4_with_hit = vec![prior_hit, regen2];
        assert!(place_recovery(&mut phase4_with_hit, &rec, 1));
        assert!(phase4_with_hit[0].is(Opcode::HealthImpact));
        assert!(
            ResourceChange::read(&phase4_with_hit[1]).is_some_and(|rc| rc.set_mode == 1),
            "RebootRecovered SET HP must follow pre-recovery HealthImpact"
        );
        assert!(
            ResourceChange::read(phase4_with_hit.last().unwrap())
                .is_some_and(|rc| rc.set_mode == 0),
            "Post-recovery HP regen delta must follow RebootRecovered"
        );
    }

    #[test]
    fn place_start_splits_same_tick_lethal_and_post_reboot_impacts() {
        let hit1 = Message::health_impact(1509, 1500, -150.0, 5, 0, 0);
        let hit2 = Message::health_impact(1509, 1501, -80.0, 5, 0, 0);
        let mut phase4 = vec![hit1, hit2];
        let start = start_messages(10, 500).unwrap();
        assert!(place_start(&mut phase4, &start, 1));
        assert_eq!(phase4.len(), 4);
        assert!(phase4[0].is(Opcode::HealthImpact));
        assert!(phase4[1].is(Opcode::ActorUndead));
        assert!(phase4[2].is(Opcode::ApplyBuffCompact));
        assert!(phase4[3].is(Opcode::HealthImpact));
    }
}
