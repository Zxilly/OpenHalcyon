//! Peacemaker, ARAL captures 01 and 07. 0443 mutates the first live
//! 043F grant. At zero the client removes that grant and redirects all
//! three basic attacks to NoAmmo until the next grant.
use super::messages::wire_id;
use halcyon_data::{CaineBasicAttack, fnv1a_32_const};
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition as Def, BuffExtras, BuffMutation, BuffPrefix,
    BuffStack, ClearAbilityOverrideBody, CooldownMode, Message, ModifyCooldownBody,
    OverrideAbilityBody,
};
use halcyon_sim::{
    CAINE_FAST_CAST_TICKS, CAINE_RELOAD_TICKS, CaineAmmo, CainePerk, TICK_HZ, World,
};

const BASIC_ATTACK_KEYS: [CaineBasicAttack; 3] = [
    CaineBasicAttack::Normal,
    CaineBasicAttack::Alternate,
    CaineBasicAttack::Critical,
];
const TRIPLE_TAP: u32 = fnv1a_32_const("Ability__Caine__A");
const LAST_RITES: u32 = fnv1a_32_const("Ability__Caine__C");
const ONCE_MORE: u32 = fnv1a_32_const("Ability__Caine__B");

fn handle(id: u32) -> u32 {
    u32::from(wire_id(0)) + id
}

fn grant(actor: u32, id: u32, perk: CainePerk, rounds: u8, increment: bool) -> Message {
    let definition = match perk {
        CainePerk::Standard => Def::CaineAmmoPerk,
        CainePerk::DoubleBullets => Def::CaineAmmoPerkTalent,
    };
    // Only the B increment encodes positive infinity. Full reloads and
    // restored balances use the ordinary untimed -1 sentinel.
    let duration = if increment { f32::INFINITY } else { -1. };
    BuffApplication {
        prefix: BuffPrefix::timed_self(actor, handle(id), definition, duration),
        extras: Some(BuffExtras {
            stacks: u16::from(rounds),
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("Peacemaker ammunition grant")
}

/// Once More is the only observed ammunition grant whose duration is +inf.
/// Restrict the replay exception to that exact self-cast and rank range.
pub(crate) fn recordable_increment(b: BuffApplication<'_>) -> bool {
    let p = b.prefix;
    p.duration() == f32::INFINITY
        && p.source == p.target
        && (1500..=1509).contains(&p.target)
        && p.instance > 1509
        && b.extras.is_some_and(|e| {
            e.words == [0; 4]
                && match Def::from_raw(p.definition) {
                    Some(Def::CaineAmmoPerk) => (2..=6).contains(&e.stacks),
                    Some(Def::CaineAmmoPerkTalent) => matches!(e.stacks, 4 | 6 | 8 | 10 | 12),
                    _ => false,
                }
        })
}

fn cancel(actor: u32, id: u32) -> Message {
    BuffMutation {
        target: actor,
        instance: handle(id),
        change: BuffChange::Cancel,
        padding: &[],
    }
    .to_message()
    .expect("Peacemaker buff cancellation")
}

fn effect(actor: u32, id: u32, definition: Def, ticks: u64) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(
            actor,
            handle(id),
            definition,
            ticks as f32 / TICK_HZ as f32,
        ),
        extras: None,
        suffix: &[],
    }
    .to_message()
    .expect("Peacemaker timed effect")
}

fn attacks(out: &mut Vec<Message>, actor: u32, empty: bool) {
    out.extend(BASIC_ATTACK_KEYS.map(|key| {
        let key = key as u32;
        if empty {
            OverrideAbilityBody {
                actor,
                key,
                replacement: CaineBasicAttack::NoAmmo as u32,
                flag: 0,
            }
            .encode_padded()
        } else {
            ClearAbilityOverrideBody { actor, key }.encode_padded()
        }
    }));
}

pub(super) fn impact(source: u32, target: u32, effect: halcyon_sim::CaineImpact) -> Message {
    use halcyon_sim::CaineImpact;
    let actor = u32::from(wire_id(source));
    let (definition, id, duration) = match effect {
        CaineImpact::OnceMoreReduction { seconds } => {
            return ModifyCooldownBody::from_mode(actor, ONCE_MORE, -seconds, CooldownMode::Adjust)
                .encode_padded();
        }
        CaineImpact::Slow {
            instance, ticks, ..
        } => (Def::CaineASlow, instance, ticks as f32 / TICK_HZ as f32),
        CaineImpact::Passthrough { instance } => (Def::CaineCPassthroughPfx, instance, 0.1),
        CaineImpact::Explosion { instance } => (Def::CaineCDamage, instance, 0.1),
    };
    BuffApplication {
        prefix: BuffPrefix {
            target: u32::from(wire_id(target)),
            ..BuffPrefix::timed_self(actor, handle(id), definition, duration)
        },
        extras: None,
        suffix: &[],
    }
    .to_message()
    .expect("Caine impact")
}

fn controller(actor: u32, instance: u32) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(actor, instance, Def::CaineCKillMarkerController, -1.),
        extras: Some(BuffExtras {
            stacks: 1,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("Last Rites marker controller")
}

fn start_reload(
    out: &mut Vec<Message>,
    actor: u32,
    control: u32,
    empty: Option<(u32, u32)>,
    opening: bool,
) {
    let timer = effect(actor, control, Def::CaineAmmoControl, CAINE_RELOAD_TICKS);
    if opening {
        out.push(timer.clone());
    }
    if let Some((empty, speed)) = empty {
        out.push(effect(
            actor,
            empty,
            Def::CaineOutOfAmmo,
            CAINE_RELOAD_TICKS,
        ));
        attacks(out, actor, true);
        out.push(effect(
            actor,
            speed,
            Def::CaineSpeedBoost,
            CAINE_RELOAD_TICKS,
        ));
    }
    if !opening {
        out.push(timer);
    }
}

pub(crate) fn append(out: &mut Vec<Message>, id: u32, change: CaineAmmo) {
    let actor = u32::from(wire_id(id));
    match change {
        CaineAmmo::Controller { instance } => out.push(controller(actor, handle(instance))),
        CaineAmmo::BeginReload {
            opening,
            replaced,
            control,
            empty,
            speed,
        } => {
            if let Some(old) = replaced {
                out.push(cancel(actor, old));
            }
            start_reload(out, actor, control, Some((empty, speed)), opening);
        }
        CaineAmmo::Load {
            perk,
            instance,
            opening,
            clear_empty,
        } => {
            if opening {
                attacks(out, actor, false);
            }
            out.push(grant(actor, instance, perk, perk.capacity(), false));
            if clear_empty && !opening {
                attacks(out, actor, false);
            }
        }
        CaineAmmo::Fire {
            instance,
            remaining,
            control,
            empty,
        } => {
            out.push(
                BuffStack {
                    target: actor,
                    instance: handle(instance),
                    count: u32::from(remaining),
                    suffix: &[],
                }
                .to_message()
                .expect("Peacemaker rounds left"),
            );
            start_reload(out, actor, control, empty, false);
        }
        CaineAmmo::OnceMore {
            perk,
            instance,
            rounds,
            clear_empty,
            fast_cast,
            reset_c,
        } => {
            out.push(grant(actor, instance, perk, rounds, true));
            if let Some(empty) = clear_empty {
                out.push(cancel(actor, empty));
                attacks(out, actor, false);
            }
            let reset = |key| {
                ModifyCooldownBody::from_mode(actor, key, 0., CooldownMode::Set).encode_padded()
            };
            out.push(reset(TRIPLE_TAP));
            out.push(effect(
                actor,
                fast_cast,
                Def::CaineBFastCast,
                CAINE_FAST_CAST_TICKS,
            ));
            if reset_c {
                out.push(reset(LAST_RITES));
            }
        }
    }
}

pub(super) fn append_snapshot(out: &mut Vec<Message>, world: &World, id: u32) {
    let Some(clip) = world.caine_magazine(id) else {
        return;
    };
    let actor = u32::from(wire_id(id));
    let instance = if world.is_aral_lane() {
        // The ARAL scene declares the marker before the first simulation tick.
        crate::modes::scene::spawn_stage::periodic_instance(Def::CaineCKillMarkerController, id)
    } else {
        handle(clip.controller)
    };
    out.push(controller(actor, instance));
    if clip.remaining > 0 {
        out.push(grant(
            actor,
            clip.instance,
            clip.perk,
            clip.remaining,
            false,
        ));
    }
    for (timer, definition) in [
        (clip.empty, Def::CaineOutOfAmmo),
        (clip.speed, Def::CaineSpeedBoost),
        (clip.control, Def::CaineAmmoControl),
        (clip.fast_cast, Def::CaineBFastCast),
    ] {
        if let Some(active) = timer.filter(|active| active.until > world.tick) {
            out.push(effect(
                actor,
                active.instance,
                definition,
                active.until - world.tick,
            ));
            if definition == Def::CaineOutOfAmmo {
                attacks(out, actor, true);
            }
        }
    }
}

fn marker_message(marker: halcyon_sim::CaineMarker, instance: u32, def: Def) -> Message {
    let source = u32::from(wire_id(marker.source));
    BuffApplication {
        prefix: BuffPrefix {
            target: u32::from(wire_id(marker.target)),
            ..BuffPrefix::timed_self(source, handle(instance), def, -1.)
        },
        extras: None,
        suffix: &[],
    }
    .to_message()
    .expect("Last Rites marker")
}

/// The persistent marker attaches to a declared opponent at unlock. Defer
/// health-dependent changes while that opponent is hidden. A newly attached
/// receiver needs the current indicator, never the old cancellation.
fn sync_markers(
    view: &mut super::slots::tower_aggro::View,
    markers: &[halcyon_sim::CaineMarker],
    visible: impl Fn(u32) -> bool,
    out: &mut Vec<Message>,
) {
    for &marker in markers {
        if !view.knows(marker.source) || !view.knows(marker.target) {
            continue;
        }
        let known = &mut view.caine_markers;
        let current = match known
            .iter()
            .position(|m| m.source == marker.source && m.target == marker.target)
        {
            Some(i) if known[i].instance == marker.instance => &mut known[i],
            index => {
                if let Some(i) = index {
                    known.swap_remove(i);
                }
                out.push(marker_message(
                    marker,
                    marker.instance,
                    Def::CaineCKillMarker,
                ));
                known.push(halcyon_sim::CaineMarker {
                    indicator: None,
                    ..marker
                });
                known.last_mut().unwrap()
            }
        };
        if current.indicator == marker.indicator || !visible(marker.target) {
            continue;
        }
        if let Some(old) = current.indicator {
            out.push(cancel(u32::from(wire_id(marker.target)), old));
        }
        if let Some(id) = marker.indicator {
            out.push(marker_message(marker, id, Def::CaineCKillMarkerPfx));
        }
        current.indicator = marker.indicator;
    }
}

pub(crate) fn collect_markers(room: &mut crate::Room, frames: &mut [super::SeatTickFrame]) {
    let mut markers = vec![];
    for hero in room
        .world
        .entities
        .iter()
        .take_while(|e| e.kind == halcyon_sim::Kind::Hero)
    {
        if hero.type_id == halcyon_data::EntityTemplate::Caine.as_raw() {
            markers.extend_from_slice(room.world.caine_markers(hero.id));
        }
    }
    if markers.is_empty() {
        return;
    }
    for (i, ((seat, view), frame)) in room
        .seats
        .iter()
        .zip(&mut room.scene_views)
        .zip(frames)
        .enumerate()
    {
        if seat.gameplay_peer().is_none() || !seat.scene_events_ready() {
            continue;
        }
        let team = usize::from(room.world.entities[i].team);
        sync_markers(
            view,
            &markers,
            |target| room.visible[team].contains(&target),
            &mut frame.phase4_impacts_health,
        );
    }
    room.project_observer_scenes(|view| {
        let mut batch = Vec::new();
        sync_markers(view, &markers, |_| true, &mut batch);
        (!batch.is_empty()).then_some(batch)
    });
}

#[cfg(test)]
mod tests;
