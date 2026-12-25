//! Peacemaker, ARAL captures 01 and 07. 0443 mutates the first live
//! 043F grant. At zero the client removes that grant and redirects all
//! three basic attacks to NoAmmo until the next grant.
use super::messages::{HeroSnapshot, wire_id};
use super::slots::tower_aggro::{HeroWitnesses, View, hero_index};
use crate::abilities::cooldowns::SHARED_ATTACK_KEY;
use halcyon_data::{CaineBasicAttack, fnv1a_32_const};
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition as Def, BuffExtras, BuffMutation, BuffPrefix,
    BuffStack, ClearAbilityOverrideBody, CooldownMode, Fields, Message, ModifyCooldownBody,
    OverrideAbilityBody,
};
use halcyon_sim::{
    CAINE_FAST_CAST_TICKS, CAINE_RELOAD_TICKS, CaineAmmo, CaineMagazine, CainePerk, TICK_HZ, World,
};

const BASIC_ATTACK_KEYS: [CaineBasicAttack; 3] = [
    CaineBasicAttack::Normal,
    CaineBasicAttack::Alternate,
    CaineBasicAttack::Critical,
];
const TRIPLE_TAP: u32 = fnv1a_32_const("Ability__Caine__A");
const LAST_RITES: u32 = fnv1a_32_const("Ability__Caine__C");
const ONCE_MORE: u32 = fnv1a_32_const("Ability__Caine__B");
/// Internal instance namespace for full-clip reveal grants that repair an
/// already-live anchor after a hidden reload. Keeping them disjoint from
/// simulation handles (`handle(id)`) ensures `wire_buffs` allocates a fresh
/// wire handle (matching retail `8033dd36` `#4589/#4879/#6568/#8246`) while
/// subsequent `0x0443` shots still mutate the original live anchor.
const REVEAL_RELOAD_INSTANCE_BASE: u32 = 0x7200_0000;
const REVEAL_RELOAD_TICK_MASK: u32 = 0x00ff_ffff;

fn handle(id: u32) -> u32 {
    u32::from(wire_id(0)) + id
}

fn reveal_reload_instance(tick: u64) -> u32 {
    REVEAL_RELOAD_INSTANCE_BASE | ((tick as u32) & REVEAL_RELOAD_TICK_MASK)
}

fn grant_instance(
    actor: u32,
    wire_instance: u32,
    perk: CainePerk,
    rounds: u8,
    increment: bool,
) -> Message {
    let definition = match perk {
        CainePerk::Standard => Def::CaineAmmoPerk,
        CainePerk::DoubleBullets => Def::CaineAmmoPerkTalent,
    };
    // Only the B increment encodes positive infinity. Full reloads and
    // restored balances use the ordinary untimed -1 sentinel.
    let duration = if increment { f32::INFINITY } else { -1. };
    BuffApplication {
        prefix: BuffPrefix::timed_self(actor, wire_instance, definition, duration),
        extras: Some(BuffExtras {
            stacks: u16::from(rounds),
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("Peacemaker ammunition grant")
}

fn grant(actor: u32, id: u32, perk: CainePerk, rounds: u8, increment: bool) -> Message {
    grant_instance(actor, handle(id), perk, rounds, increment)
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Ammo {
    balance: Option<Balance>,
    empty: Option<u32>,
}

#[derive(Clone, Copy)]
struct Balance {
    instance: u32,
    perk: CainePerk,
    rounds: u8,
}

// 01: the opening 1208 precedes three NoAmmo overrides. They persist
// beyond its two-second timer until the receiver actually sees 041B.
pub(crate) fn observe_empty(view: &mut View, message: &Message) {
    let Ok(Fields::BuffApplication(app)) = message.fields() else {
        return;
    };
    let p = app.prefix;
    let offset = u32::from(wire_id(0));
    if p.definition == Def::CaineOutOfAmmo.as_raw()
        && p.target == p.source
        && let Some(id) = p.target.checked_sub(offset)
        && view.knows(id)
        && let Some(index) = hero_index(id)
        && let Some(empty) = p.instance.checked_sub(offset)
    {
        view.caine_ammo[index].empty = Some(empty);
    }
}

impl Ammo {
    fn unlock(&mut self, actor: u32, out: &mut Vec<Message>) {
        if self.empty.take().is_some() {
            attacks(out, actor, false);
        }
    }
}

/// Only an absolute balance in this actor's own declaration seeds a new
/// scene. A subsequent reload on a nonempty clip has a fresh id but does
/// not change the handle used for the next 0443.
pub(super) fn restore(view: &mut View, declared: &HeroWitnesses<bool>, message: &Message) {
    let Ok(Fields::BuffApplication(app)) = message.fields() else {
        return;
    };
    let p = app.prefix;
    let perk = match Def::from_raw(p.definition) {
        Some(Def::CaineAmmoPerk) => CainePerk::Standard,
        Some(Def::CaineAmmoPerkTalent) => CainePerk::DoubleBullets,
        _ => return,
    };
    let offset = u32::from(wire_id(0));
    if p.target == p.source
        && p.duration() == -1.
        && let Some(index) = p.target.checked_sub(offset).and_then(hero_index)
        && declared[index]
        && let Some(instance) = p.instance.checked_sub(offset).filter(|&id| id > 0)
        && let Some(extras) = app.extras
        && extras.words == [0; 4]
        && (1..=u16::from(perk.capacity())).contains(&extras.stacks)
    {
        view.caine_ammo[index].balance = Some(Balance {
            instance,
            perk,
            rounds: extras.stacks as u8,
        });
    }
}

fn stack(actor: u32, instance: u32, rounds: u8) -> Message {
    BuffStack {
        target: actor,
        instance: handle(instance),
        count: u32::from(rounds),
        suffix: &[],
    }
    .to_message()
    .expect("Peacemaker rounds left")
}

/// A clip can be loaded, spent or replaced entirely outside team sight.
/// Repair the balance once on reveal, without replaying ability effects.
pub(super) fn reveal(
    view: &mut View,
    id: u32,
    clip: CaineMagazine,
    tick: u64,
    out: &mut Vec<Message>,
) {
    let Some(index) = hero_index(id).filter(|_| view.knows(id)) else {
        return;
    };
    let ammo = &mut view.caine_ammo[index];
    let actor = u32::from(wire_id(id));
    if clip.remaining > 0 {
        ammo.unlock(actor, out);
    } else if let Some(empty) = clip
        .empty
        .filter(|e| e.until > tick && ammo.empty != Some(e.instance))
    {
        out.push(effect(
            actor,
            empty.instance,
            Def::CaineOutOfAmmo,
            empty.until - tick,
        ));
        attacks(out, actor, true);
        ammo.empty = Some(empty.instance);
    }
    let seen = &mut ammo.balance;
    if let Some(old) = seen.take() {
        if old.instance == clip.instance {
            if old.rounds != clip.remaining {
                if clip.remaining == clip.perk.capacity() {
                    out.push(grant_instance(
                        actor,
                        reveal_reload_instance(tick),
                        clip.perk,
                        clip.remaining,
                        false,
                    ));
                } else {
                    out.push(stack(actor, old.instance, clip.remaining));
                }
            }
            *seen = (clip.remaining > 0).then_some(Balance {
                instance: clip.instance,
                perk: clip.perk,
                rounds: clip.remaining,
            });
            return;
        }
        out.push(cancel(actor, old.instance));
    }
    if clip.remaining > 0 {
        out.push(grant(
            actor,
            clip.instance,
            clip.perk,
            clip.remaining,
            false,
        ));
        *seen = Some(Balance {
            instance: clip.instance,
            perk: clip.perk,
            rounds: clip.remaining,
        });
    }
}

/// A declaration already includes the post-tick magazine and live buffs.
/// Keep the shared timer, but never cancel a handle this seat did not see.
pub(super) fn for_seat(change: CaineAmmo, newly_declared: bool) -> Option<CaineAmmo> {
    if !newly_declared {
        return Some(change);
    }
    match change {
        CaineAmmo::TripleTapFinished {
            attack_recovery, ..
        } => Some(CaineAmmo::TripleTapFinished {
            cancel_fast_cast: None,
            attack_recovery,
        }),
        _ => None,
    }
}

/// A shot can itself be the first sight of Caine. Its absolute remaining
/// count gives the pre-shot balance even if several shots share a tick.
pub(crate) fn deliver(
    view: &mut View,
    world: &World,
    id: u32,
    mut change: CaineAmmo,
    out: &mut Vec<Message>,
) {
    let Some(index) = hero_index(id).filter(|_| view.knows(id)) else {
        return;
    };
    let actor = u32::from(wire_id(id));
    let ammo = &mut view.caine_ammo[index];
    if matches!(change, CaineAmmo::Fire { .. }) {
        ammo.unlock(actor, out);
    }
    let seen = &mut ammo.balance;
    let clip = world.caine_magazine(id);
    match &mut change {
        CaineAmmo::Controller { .. } if world.is_aral_lane() => return,
        CaineAmmo::Controller { .. } | CaineAmmo::TripleTapFinished { .. } => {}
        CaineAmmo::BeginReload {
            replaced, empty, ..
        } => {
            *replaced = seen.take().map(|old| old.instance);
            ammo.empty = Some(*empty);
        }
        CaineAmmo::Fire {
            instance,
            remaining,
            empty,
            ..
        } => {
            let perk = if let Some(old) = seen.filter(|old| old.instance == *instance) {
                old.perk
            } else {
                let Some(clip) =
                    clip.filter(|c| c.instance == *instance && *remaining < c.perk.capacity())
                else {
                    return;
                };
                if let Some(old) = seen.take() {
                    out.push(cancel(actor, old.instance));
                }
                out.push(grant(actor, *instance, clip.perk, *remaining + 1, false));
                clip.perk
            };
            *seen = (*remaining > 0).then_some(Balance {
                instance: *instance,
                perk,
                rounds: *remaining,
            });
            ammo.empty = empty.map(|(empty, _)| empty);
        }
        CaineAmmo::Load {
            instance,
            perk,
            opening,
            clear_empty,
        } => {
            *clear_empty = ammo.empty.take().is_some();
            *opening &= *clear_empty;
            let anchor = clip.map_or(*instance, |c| c.instance);
            if seen.is_none_or(|old| old.instance != anchor) {
                if let Some(old) = seen.take() {
                    out.push(cancel(actor, old.instance));
                }
                *instance = anchor;
            }
            *seen = Some(Balance {
                instance: anchor,
                perk: *perk,
                rounds: perk.capacity(),
            });
        }
        CaineAmmo::OnceMore {
            instance,
            perk,
            rounds,
            clear_empty,
            ..
        } => {
            if ammo.empty != *clear_empty {
                if ammo.empty.is_some() {
                    attacks(out, actor, false);
                }
                *clear_empty = None;
            }
            ammo.empty = None;
            let anchor = clip.map_or(*instance, |c| c.instance);
            if let Some(old) = seen.as_mut().filter(|old| old.instance == anchor) {
                old.rounds = (old.rounds + *rounds).min(perk.capacity());
            } else {
                if let Some(old) = seen.take() {
                    out.push(cancel(actor, old.instance));
                }
                let balance = clip.map_or(*rounds, |c| c.remaining);
                *seen = Some(Balance {
                    instance: anchor,
                    perk: *perk,
                    rounds: balance,
                });
                if anchor != *instance {
                    // The increment would create the wrong handle without
                    // the hidden first grant. Restore the absolute balance.
                    let restored = grant(actor, anchor, *perk, balance, false);
                    let first = out.len();
                    append(out, id, change);
                    out[first] = restored;
                    return;
                }
            }
        }
    }
    append(out, id, change);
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
            out.push(stack(actor, instance, remaining));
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
        CaineAmmo::TripleTapFinished {
            cancel_fast_cast,
            attack_recovery,
        } => {
            if let Some(fast_cast) = cancel_fast_cast {
                out.push(cancel(actor, fast_cast));
            }
            out.push(
                ModifyCooldownBody::from_mode(
                    actor,
                    SHARED_ATTACK_KEY,
                    attack_recovery,
                    CooldownMode::Set,
                )
                .encode_padded(),
            );
        }
    }
}

pub(super) fn append_snapshot(
    out: &mut Vec<Message>,
    world: &World,
    id: u32,
    target: &HeroSnapshot,
) {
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
    // A fresh connection has no ammunition history in fog. A seek must
    // retain the last delivered handle even if the clip changed offscreen.
    match target {
        HeroSnapshot::MaskedAralClient => return,
        HeroSnapshot::MaskedAralRecording(previous) => {
            if let Some(balance) = previous.balance {
                out.push(grant(
                    actor,
                    balance.instance,
                    balance.perk,
                    balance.rounds,
                    false,
                ));
            }
            if previous.empty.is_some() {
                attacks(out, actor, true);
            }
            return;
        }
        HeroSnapshot::Client(_) | HeroSnapshot::Recording => {}
    }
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
