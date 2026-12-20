//! Spellfire grants on eligible ability contacts, even on a protected
//! structure. Its pulses are distinct item impacts and cannot renew it.
use super::actives::SpellfireBurn;
use crate::ecs::progression::{Contact, ImpactSpan};
use crate::periodic::{Periodic, Tail};
use crate::{DamageSchool, Event, Kind, Room};

pub(super) fn apply(
    room: &mut Room<'_>,
    si: usize,
    contact: &Contact,
    output: &mut ImpactSpan<'_>,
) {
    let src = contact.src;
    let target_idx = contact.target_idx;
    let target_kind = room.entities[target_idx].kind;
    let aral = room.is_aral_lane();
    // 07 #46760 (turret) and #51114 (crystal) have the same grants as heroes.
    if !(matches!(target_kind, Kind::Hero | Kind::Neutral)
        || aral && matches!(target_kind, Kind::Tower | Kind::Crystal))
    {
        return;
    }
    let rules = room.state.shop.effect_rules.passive;
    let tick = room.state.tick;
    if aral
        && let Some(event) = room.aral_wound(
            src,
            target_idx,
            rules.spellfire_duration,
            super::wounds::Cause::Spellfire,
        )
    {
        output.before(event);
    }
    let raw_per_tick = rules.spellfire_pulse(room, si);
    let num_ticks = rules.spellfire_pulses();
    let interval = (rules.spellfire_duration / u64::from(num_ticks)).max(1);
    let pierce = room.entities[si].item_stats.shield_pierce;
    let team = room.entities[si].team;
    let t_rt = room.entities.item_runtime_or_insert(target_idx);
    if target_kind == Kind::Hero && !aral {
        t_rt.wound_from(src, tick + rules.spellfire_duration);
    }
    // In 01 #43172..43385 a second grant arrives 0.91s
    // after the first. The next pulse is still at 1.03s.
    let cadence = if let Some(mut active) = t_rt.spellfire_burn.filter(|b| aral && b.source == src)
    {
        active.cadence.refresh(tick, rules.spellfire_duration);
        active.cadence
    } else {
        let duration = if aral {
            rules.spellfire_duration
        } else {
            interval * u64::from(num_ticks)
        };
        Periodic::new(tick, interval, duration)
    };
    t_rt.spellfire_burn = Some(SpellfireBurn {
        source: src,
        team,
        raw_per_tick,
        shield_pierce: pierce,
        cadence,
    });
}

pub(super) fn advance(room: &mut Room<'_>, i: usize, events: &mut Vec<Event>) {
    let tick = room.state.tick;
    let rules = room.state.shop.effect_rules.passive;
    let grouped = room.is_aral_lane();
    let tail = if grouped {
        Tail::Prorate
    } else {
        Tail::FullOnly
    };
    while let Some(mut burn) = room
        .entities
        .item_runtime(i)
        .and_then(|rt| rt.spellfire_burn)
    {
        if room.entities.hp(i) <= 0. {
            room.entities.item_runtime_or_insert(i).spellfire_burn = None;
            break;
        }
        let Some(pulse) = burn.cadence.take_due(tick, tail) else {
            break;
        };
        // Commit the payment before any nested impact can replace this burn.
        room.entities.item_runtime_or_insert(i).spellfire_burn =
            burn.cadence.next_due(tail).map(|_| burn);
        // 01 #43348..43511: the same burn rises from 20.0625 to 26
        // raw on the infusion frame, before the #43680 refresh.
        let raw = if grouped && let Some(source) = room.index(burn.source) {
            rules.spellfire_pulse(room, source)
        } else {
            burn.raw_per_tick
        } * pulse.scale();
        let dmg =
            crate::items::shop::mitigated(raw, room.entities[i].stats.shield, burn.shield_pierce);
        let effect = if grouped {
            room.reim_fortified(burn.source, i, raw, events);
            crate::ImpactEffect::SpellfireBurn
        } else {
            crate::ImpactEffect::Standard
        };
        room.hurt_item_with_effect(
            burn.source,
            burn.team,
            i,
            dmg,
            (DamageSchool::Crystal, effect),
            events,
        );
    }
}
