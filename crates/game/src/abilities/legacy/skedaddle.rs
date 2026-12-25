use crate::abilities::deliver_registered;
use crate::replication::{Batch, messages::wire_id};
use crate::{Message, Room};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{
    BuffApplication, BuffDefinition, BuffPrefix, CooldownMode, Flyout, FlyoutText,
};
use halcyon_sim::Event;
use halcyon_sim::HeroAbilityEvent;

const BUCKSHOT_BONANZA: u32 = 0x35421f5b;
const SELF_CLEANSE: u16 = BuffDefinition::GwenSelfCleanse.as_raw();
const ACTIVE_SPEED: u16 = BuffDefinition::GwenBActiveSpeed.as_raw();

/// Skedaddle's action speed is client-owned. Rejoining restores only the
/// remaining speed grant, without replaying the cleanse or talent reset.
pub(in crate::abilities) struct Speed {
    pub(in crate::abilities) instance: u32,
    pub(in crate::abilities) until: u64,
    enemy_only: Option<u8>,
}

impl Speed {
    pub(in crate::abilities) fn resume(
        &self,
        source: u32,
        tick: u64,
        viewer_team: Option<u8>,
    ) -> Option<Message> {
        if tick >= self.until
            || matches!((self.enemy_only, viewer_team), (Some(a), Some(b)) if a != b)
        {
            return None;
        }
        let actor = u32::from(wire_id(source));
        crate::abilities::hero_wire::packets::apply_buff(
            actor,
            actor,
            self.instance,
            BuffDefinition::GwenBActiveSpeed,
            (self.until - tick) as f32 / halcyon_sim::TICK_HZ as f32,
        )
    }
}

pub(crate) fn publish(room: &mut Room, event: &Event, events: &[Event]) {
    let Event::HeroAbility(HeroAbilityEvent::Skedaddle {
        source,
        immunity_instance,
        speed_instance,
        immunity_seconds,
        speed_seconds,
        talent_reset,
    }) = *event
    else {
        return;
    };
    let Some(hero) = room
        .world
        .entities
        .iter_views()
        .find(|actor| actor.id == source && actor.type_id == EntityTemplate::Gwen.as_raw())
    else {
        return;
    };
    let team = hero.team;
    let enemy = 1 - team;
    let Some(batch) = observed_batch(
        source,
        immunity_instance,
        speed_instance,
        immunity_seconds,
        speed_seconds,
        talent_reset,
    ) else {
        return;
    };
    let aral = room.legacy_aral();
    if hero.hp() > 0. {
        room.ability_wire.skedaddle.insert(
            source,
            Speed {
                instance: speed_instance + u32::from(wire_id(0)),
                until: room.world.tick
                    + crate::abilities::hero_wire::seconds_to_ticks(speed_seconds),
                enemy_only: aral.then_some(enemy),
            },
        );
    }
    let legacy_batch: Batch;
    let observed = if aral {
        let payment = super::energy::before_play(events, source, halcyon_sim::AbilitySlot::B);
        legacy_batch = payment.iter().cloned().chain(batch).collect();
        deliver_registered(room, source, enemy, None, &legacy_batch);
        if let Some(payment) = payment {
            deliver_payment(room, source, team, payment);
        }
        legacy_batch.as_slice()
    } else {
        // The catalog carries the existing release notice and B cooldown in modern rooms.
        let effects = &batch[1..];
        crate::abilities::publish_projected_to_seats(room, &[source], effects, |_| None);
        effects
    };
    room.project_observer_views(|view, _| view.knows(source).then(|| observed.to_vec()));
}

/// The buff pair is only for enemies, but the caster's own team also needs the
/// energy debit. No other record tells it that the cast was paid for.
fn deliver_payment(room: &mut Room, source: u32, team: u8, payment: Message) {
    let frames = vec![payment];
    let mut shared = None;
    for (index, seat) in room.seats.iter().enumerate() {
        if room.world.entities.view(index).team == team
            && room.scene_views[index].knows(source)
            && seat.scene_events_ready()
            && let Some(peer) = seat.gameplay_peer()
        {
            room.scene_views[index]
                .mirror
                .observe_batch(&frames, room.world.tick);
            peer.send(crate::transport::Delivery::Team(
                shared
                    .get_or_insert_with(|| crate::transport::TeamBatch::new(frames.clone()))
                    .clone(),
            ));
        }
    }
}

fn observed_batch(
    source: u32,
    immunity_instance: u32,
    speed_instance: u32,
    immunity_seconds: f32,
    speed_seconds: f32,
    talent_reset: bool,
) -> Option<Batch> {
    let actor = u32::from(wire_id(source));
    let buff = |instance: u32, definition, duration_bits| {
        BuffApplication {
            prefix: BuffPrefix {
                target: actor,
                source: actor,
                duration_bits,
                instance: instance.checked_add(u32::from(wire_id(0)))?,
                definition,
            },
            extras: None,
            suffix: &[0; 6],
        }
        .to_message()
        .ok()
    };
    // ARM fixture lengths and binary16 values are established for the delivered rule table.
    if immunity_seconds != 0.5 || speed_seconds != 2.2 {
        return None;
    }
    let mut batch = vec![
        Message::ability_target_used(actor, u32::MAX, 2),
        buff(immunity_instance, SELF_CLEANSE, 0x3800)?,
        Flyout::status(actor, FlyoutText::Cleansed).to_message(),
        buff(speed_instance, ACTIVE_SPEED, 0x4066)?,
    ];
    if talent_reset {
        batch.push(Message::cooldown_adjustment(
            actor,
            BUCKSHOT_BONANZA,
            0.,
            CooldownMode::Set,
        ));
    }
    Some(batch)
}

pub(crate) fn recordable(m: &Message) -> bool {
    match m.fields() {
        Ok(halcyon_protocol::Fields::BuffApplication(buff)) => {
            matches!(
                buff.prefix,
                BuffPrefix { target: 1500..=1509, source, duration_bits: 0x3800, instance: 1500.., definition: SELF_CLEANSE }
                | BuffPrefix { target: 1500..=1509, source, duration_bits: 0x4066, instance: 1500.., definition: ACTIVE_SPEED } if source == buff.prefix.target
            ) && buff.extras.is_none()
                && buff.suffix == [0; 6]
        }
        Ok(halcyon_protocol::Fields::CooldownValue { .. }) => {
            matches!(
                halcyon_protocol::ModifyCooldownBody::read_exact(&m.body),
                Ok(body)
                    if (1500..=1509).contains(&body.owner)
                        && body.key == BUCKSHOT_BONANZA
                        && body.value.to_bits() == 0.0f32.to_bits()
                        && body.cooldown_mode() == Some(CooldownMode::Set)
            )
        }
        _ => m.flyout().is_some_and(|flyout| {
            flyout.text() == Some(FlyoutText::Cleansed)
                && (1500..=1509).contains(&flyout.actor)
                && flyout.parameter == Flyout::NO_PARAMETER
                && flyout.padding.is_none()
        }),
    }
}

#[cfg(test)]
mod tests {
    use halcyon_sim::HeroAbilityEvent;

    use super::*;

    #[test]
    fn all_eight_native_cleanses_use_the_original_selector_and_no_parameter() {
        use crate::modes::aral::fixtures;
        let mut count = 0;
        for row in fixtures::flyouts().filter(|r| r.text.is_some_and(|text| &text[8..12] == "000d"))
        {
            let source = row.actor - u32::from(wire_id(0));
            let mut flyout = observed_batch(source, 700, 701, 0.5, 2.2, false)
                .unwrap()
                .remove(2);
            flyout.pad_transport_body();
            assert_eq!(
                flyout.body,
                fixtures::bytes(row.text.unwrap()),
                "{}",
                row.line
            );
            count += 1;
        }
        assert_eq!(count, 8);
    }

    #[test]
    fn skedaddle_opened_cast_has_cleanse_then_speed_and_optional_talent_reset() {
        let messages = observed_batch(1, 700, 701, 0.5, 2.2, true).unwrap();
        assert_eq!(
            messages
                .iter()
                .map(|m| m.known_opcode().unwrap())
                .collect::<Vec<_>>(),
            [
                crate::Opcode::PlayTargetAbility,
                crate::Opcode::ApplyBuffCompact,
                crate::Opcode::ShowFlyoutText,
                crate::Opcode::ApplyBuffCompact,
                crate::Opcode::ModifyCooldown
            ]
        );
        assert_eq!(messages[0], Message::ability_target_used(1500, u32::MAX, 2));
        assert_eq!(
            messages[2].flyout(),
            Some(Flyout::status(1500, FlyoutText::Cleansed))
        );
        assert_eq!(
            messages[4],
            Message::cooldown_adjustment(1500, BUCKSHOT_BONANZA, 0., CooldownMode::Set)
        );
        assert!(messages[1..].iter().all(recordable));
        let normal = observed_batch(1, 700, 701, 0.5, 2.2, false).unwrap();
        assert_eq!(normal, messages[..4]);
        assert!(observed_batch(1, 700, 701, 0.5, 3., false).is_none());
    }
    #[tokio::test]
    async fn skedaddle_reaches_only_visible_declared_enemy_seats() {
        use crate::abilities::tests::aral_streams;

        let (_rooms, shared, caster, mut streams) = aral_streams(EntityTemplate::Gwen);
        let mut room = shared.lock().unwrap();
        for i in [0, 1, 2] {
            room.scene_views[i].declarations(std::slice::from_ref(&caster));
        }
        let enemy = usize::from(room.world.entities[2].team);
        let event = Event::HeroAbility(HeroAbilityEvent::Skedaddle {
            source: 1,
            immunity_instance: 700,
            speed_instance: 701,
            immunity_seconds: 0.5,
            speed_seconds: 2.2,
            talent_reset: true,
        });
        crate::abilities::publish_before_impacts(&mut room, std::slice::from_ref(&event));
        assert!(streams.iter_mut().all(|rx| rx.try_recv().is_err()));
        room.visible[enemy].insert(1);
        crate::abilities::publish_before_impacts(&mut room, &[event]);
        let records = streams[2].try_recv().unwrap().into_records();
        assert_eq!(
            records,
            observed_batch(1, 700, 701, 0.5, 2.2, true).unwrap()
        );
        assert!(streams.iter_mut().all(|rx| rx.try_recv().is_err()));

        let speed = &room.ability_wire.skedaddle[&1];
        let tick = room.world.tick + halcyon_sim::TICK_HZ;
        let sent = room.scene_views[2].mirror.get(1).unwrap();
        assert!(
            room.ability_wire
                .skedaddle_on_reveal(1, sent, tick, enemy as u8)
                .is_none()
        );
        let restored = speed.resume(1, tick, Some(enemy as u8)).unwrap();
        let halcyon_protocol::Fields::BuffApplication(grant) = restored.fields().unwrap() else {
            panic!("missing Skedaddle speed grant");
        };
        assert_eq!(
            grant.prefix,
            BuffPrefix::timed_self(
                wire_id(1).into(),
                701 + u32::from(wire_id(0)),
                BuffDefinition::GwenBActiveSpeed,
                1.2,
            )
        );
        assert_eq!(speed.resume(1, tick, None), Some(restored));
        assert!(
            speed
                .resume(1, tick, Some(room.world.entities[0].team))
                .is_none()
        );
        assert!(speed.resume(1, speed.until, None).is_none());
    }

    #[tokio::test]
    async fn skedaddle_payment_reaches_the_casters_team_without_the_enemy_buffs() {
        use crate::abilities::{legacy::energy, tests::aral_streams};

        let (_rooms, shared, caster, mut streams) = aral_streams(EntityTemplate::Gwen);
        let mut room = shared.lock().unwrap();
        for i in [0, 1, 2] {
            room.scene_views[i].declarations(std::slice::from_ref(&caster));
        }
        let enemy = usize::from(room.world.entities[2].team);
        room.visible[enemy].insert(1);
        let release = halcyon_sim::CombatEvent::CastReleased {
            source: 1,
            slot: halcyon_sim::AbilitySlot::B,
            target: halcyon_sim::CastTarget::SelfCast,
            energy_spent: Some(50.),
        };
        let skedaddle = HeroAbilityEvent::Skedaddle {
            source: 1,
            immunity_instance: 700,
            speed_instance: 701,
            immunity_seconds: 0.5,
            speed_seconds: 2.2,
            talent_reset: false,
        };
        let events = [release.into(), Event::HeroAbility(skedaddle)];
        crate::abilities::publish_before_impacts(&mut room, &events);
        let payment = energy::payment(1, 50.);
        for seat in [0, 1] {
            let records = streams[seat].try_recv().unwrap().into_records();
            assert_eq!(records, std::slice::from_ref(&payment), "seat {seat}");
        }
        let mut expected = vec![payment];
        expected.extend(observed_batch(1, 700, 701, 0.5, 2.2, false).unwrap());
        assert_eq!(streams[2].try_recv().unwrap().into_records(), expected);
        assert!(streams.iter_mut().all(|rx| rx.try_recv().is_err()));
    }
}
