//! Reap, ARAL 06. 043E adds a single soul to the original 043F
//! controller. Only 0443 clears it. The four-second empowered grant
//! expires separately, and death ends it without a timeout.
use super::messages::wire_id;
use crate::modes::scene::hero_passives;
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition as Def, BuffMutation, BuffPrefix, HealthImpactType,
    Message,
};
use halcyon_sim::{REAP_TICKS, Reap, TICK_HZ, World};

fn handle(id: u32) -> u32 {
    u32::from(wire_id(0)) + id
}

fn grant(actor: u32, instance: u32, definition: Def, seconds: f32) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(actor, handle(instance), definition, seconds),
        extras: None,
        suffix: &[],
    }
    .to_message()
    .expect("Reap grant")
}

fn empower(actor: u32, instance: u32, ticks: u64) -> Message {
    grant(
        actor,
        instance,
        Def::BaptistePerkEmpowered,
        ticks as f32 / TICK_HZ as f32,
    )
}

pub(crate) fn fragment(app: &BuffApplication<'_>) -> bool {
    app.extras.is_none()
        && app.prefix.target == app.prefix.source
        && app.prefix.definition == Def::BaptistePerkSoulStacks.as_raw()
        && app.prefix.duration_bits == BuffApplication::INFINITE_DURATION_BITS
}

pub(super) fn append(out: &mut Vec<Message>, id: u32, change: Reap) {
    let actor = u32::from(wire_id(id));
    match change {
        Reap::Fragment { instance, heal } => {
            out.push(grant(actor, instance, Def::BaptistePerkSoulStacks, -1.));
            out.push(Message::health_impact(
                actor,
                actor,
                heal,
                super::messages::STANDARD_PRESENTATION,
                HealthImpactType::Weapon.raw(),
                0,
            ));
        }
        Reap::Empowered { instance } => out.push(empower(actor, instance, REAP_TICKS)),
        Reap::Expired { .. } | Reap::Death => {
            if let Reap::Expired { instance } = change {
                out.push(
                    BuffMutation {
                        target: actor,
                        instance: handle(instance),
                        change: BuffChange::Timeout,
                        padding: &[],
                    }
                    .to_message()
                    .expect("Reap timeout"),
                );
            }
            out.push(hero_passives::controller_stack(
                id,
                Def::BaptistePerkSoulStacks,
                0,
            ));
        }
    }
}

pub(super) fn empowered_at_release(
    world: &World,
    source: u32,
    attack: &halcyon_sim::Event,
    frame: &[halcyon_sim::Event],
) -> bool {
    use halcyon_sim::{CombatEvent, Event};
    // A melee hit can collect soul four during the very same tick. Check
    // transitions after this release before reading the post-tick state.
    for event in frame
        .iter()
        .skip_while(|e| !std::ptr::eq(*e, attack))
        .skip(1)
    {
        if let Event::Combat(CombatEvent::BaptisteReap { actor, change }) = *event
            && actor == source
        {
            match change {
                Reap::Empowered { .. } => return false,
                Reap::Expired { .. } => return true,
                _ => {}
            }
        }
    }
    world.reap_empowerment(source).is_some()
}

pub(super) fn snapshot(out: &mut Vec<Message>, world: &World, id: u32) {
    if let Some((instance, until)) = world.reap_empowerment(id) {
        out.push(empower(
            u32::from(wire_id(id)),
            instance,
            until - world.tick,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::aral::fixtures;
    use halcyon_protocol::Opcode;

    #[test]
    fn the_reaper_original_meter_heals_fourteen_windows_and_last_death() {
        let mut rows =
            fixtures::indexed(include_str!("../modes/aral/fixtures/reap.tsv")).peekable();
        let mut grants = 0;
        let mut count = 0;
        let mut cycles = 0;
        let mut expired = 0;
        let mut active = None;
        let mut processed = 0;
        let mut serial = 0;
        let mut handles = std::collections::BTreeMap::new();
        let mut next = || {
            serial += 1;
            serial
        };
        while let Some((_, packet, expected)) = rows.peek() {
            let mut got = Vec::new();
            if expected.is(Opcode::ApplyBuffCompact) {
                // Actor 1500 gains levels in #8961, #13935 and #20923.
                let level = 4 + [8961, 13935, 20923]
                    .into_iter()
                    .filter(|n| n < packet)
                    .count();
                let heal = (20. + 6. * (level - 1) as f32) * 0.45;
                append(
                    &mut got,
                    1,
                    Reap::Fragment {
                        instance: next(),
                        heal,
                    },
                );
                grants += 1;
                if active.is_none() {
                    count += 1;
                    if count == 4 {
                        let instance = next();
                        append(&mut got, 1, Reap::Empowered { instance });
                        cycles += 1;
                        active = Some(instance);
                    }
                }
            } else {
                let instance = active.take().expect("a reset ends an active empowerment");
                let change = if *packet == 22579 {
                    Reap::Death
                } else {
                    expired += 1;
                    Reap::Expired { instance }
                };
                append(&mut got, 1, change);
                count = 0;
            }
            for mut message in got {
                let (_, n, mut original) = rows.next().unwrap();
                message.pad_transport_body();
                // Only actor-local allocation differs. Timeout must refer to
                // its own grant, and every reset must address the opening meter.
                if message.is(Opcode::ApplyBuffCompact) {
                    let sample = u32::from_be_bytes(original.body[10..14].try_into().unwrap());
                    let generated = u32::from_be_bytes(message.body[10..14].try_into().unwrap());
                    assert!(handles.insert(sample, generated).is_none());
                    original.body[10..14].copy_from_slice(&generated.to_be_bytes());
                } else if message.is(Opcode::TimeoutBuff) {
                    let id = original.buff_mutation().unwrap().instance;
                    original.body[4..8].copy_from_slice(&handles[&id].to_be_bytes());
                } else if message.is(Opcode::ModifyBuffStack) {
                    assert_eq!(original.buff_stack().unwrap().instance, 2086);
                    let meter = hero_passives::controller_stack(1, Def::BaptistePerkSoulStacks, 0);
                    original.body[4..8].copy_from_slice(&meter.body[4..8]);
                }
                assert_eq!(message, original, "06 #{n}");
                processed += 1;
            }
        }
        assert_eq!((grants, cycles, expired, processed), (110, 14, 13, 261));
        assert_eq!(active, None);
    }
}
