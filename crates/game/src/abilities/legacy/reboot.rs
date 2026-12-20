use crate::abilities::{cooldowns, publish_visible};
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
        publish_visible(room, &[actor], &batch);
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
        halcyon_protocol::ActorUndeadBody { actor: wire }.encode(),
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
        if !(world.is_aral_lane() || world.is_5v5_enabled()) {
            return Vec::new();
        }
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
            opening.push(halcyon_protocol::ActorUndeadBody { actor: owner }.encode());
        }
        opening.push(restored_effect(owner, wire_instance, definition, remaining));
    }
}

pub(crate) fn publish(room: &mut Room, actor: u32, instance: u32, seconds: f32, hp: f32) {
    let Some(instance) = instance.checked_add(1499) else {
        return;
    };
    if is_alpha(room, actor) {
        publish_visible(
            room,
            &[actor],
            &recovery(u32::from(wire_id(actor)), instance, seconds, hp),
        );
    }
}

pub(crate) fn recordable(m: &Message) -> bool {
    use halcyon_protocol::Fields;
    const HERO_WIRE_ACTORS: std::ops::RangeInclusive<u32> = 1500..=1509;
    let hero = |actor| HERO_WIRE_ACTORS.contains(&actor);
    if m.is(crate::Opcode::ActorUndead) {
        return halcyon_protocol::ActorUndeadBody::read_exact(&m.body)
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
}
