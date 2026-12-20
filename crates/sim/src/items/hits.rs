//! Equipment rules observe either a successful contact or the immutable
//! receipt of a landed hit. Inventory order cannot change responder order.
use super::actives::{PulseweaveBurst, level_lerp};
use super::passives::{
    Lifespring, adjust_bp_stacks, adjust_de_stacks, trigger_ironguard_contract_on_kill,
};
use crate::ecs::progression::{Contact, ImpactSpan, Receipt, Rule, Trigger};
use crate::{BasicItem, DamageOrigin, DamageSchool, ItemEvent, Kind, ProjectileId, Room};

const DEFENDER: &[Rule<Receipt>] = &[
    Rule::Item(BasicItem::SlumberingHusk, husk),
    Rule::Item(BasicItem::Pulseweave, pulseweave),
    Rule::Item(BasicItem::Warmail, warmail),
];
const ATTACKER: &[Rule<Receipt>] = &[
    Rule::Item(BasicItem::JourneyBoots, journey),
    Rule::Item(BasicItem::DragonsEye, dragons_eye),
    Rule::Item(BasicItem::BreakingPoint, breaking_point),
];
const ARAL_BASIC: &[Rule<Receipt>] = &[
    Rule::Item(BasicItem::Stormcrown, crown),
    Rule::Item(BasicItem::MinionsFoot, minions_foot),
];
const ABILITY_HERO: &[Rule<Contact>] = &[
    Rule::Item(BasicItem::Clockwork, clockwork),
    Rule::Item(BasicItem::Frostburn, frostburn),
];
const BURN: &[Rule<Contact>] = &[Rule::Item(BasicItem::Spellfire, super::spellfire::apply)];
const SPELL_VAMP: &[Rule<Receipt>] = &[Rule::Item(BasicItem::EveOfHarvest, eve)];

fn attack_source(room: &Room<'_>, contact: &Contact) -> Option<usize> {
    room.index(contact.src).filter(|&i| {
        let src = &room.entities[i];
        src.kind == Kind::Hero && src.team != room.entities[contact.target_idx].team
    })
}

fn burn(room: &mut Room<'_>, src: usize, contact: &Contact, output: &mut ImpactSpan<'_>) {
    if contact.effect.triggers(Trigger::Spellfire) {
        Rule::run(BURN, room, src, contact, output);
    }
}

/// 04 #76936..39. Protection denies the component, but 324/29 attach
/// before 206. No other on-damage rules observe a denied contact.
pub(crate) fn protected_structure(
    room: &mut Room<'_>,
    contact: &Contact,
    output: &mut ImpactSpan<'_>,
) {
    if room.is_aral_lane()
        && contact.origin == DamageOrigin::Ability
        && contact.amount > 0.
        && let Some(si) = attack_source(room, contact)
    {
        burn(room, si, contact, output);
    }
}

/// A live spell blocked by Shroud or the platform still reports the
/// attacker's current meter. No other landed-hit responder can run.
pub(crate) fn blocked(room: &Room<'_>, contact: &Contact, output: &mut ImpactSpan<'_>) {
    if room.is_aral_lane()
        && contact.is_spell_contact(room)
        && contact.amount > 0.
        && room.entities[contact.target_idx].kind == Kind::Hero
        && let Some(source) = attack_source(room, contact)
        && room.entities.hp(source) > 0.
    {
        super::vamp::blocked(room, source, contact.school, output.tail());
    }
}

pub(crate) fn landed(room: &mut Room<'_>, hit: &Receipt, output: &mut ImpactSpan<'_>) {
    let contact = &hit.contact;
    let Some(si) = attack_source(room, contact) else {
        return;
    };
    let tick = room.state.tick;
    let target_idx = contact.target_idx;
    let hp_loss = hit.hp_loss;
    if hit.kind == Kind::Hero {
        if (hp_loss > 0. && room.entities.item_runtime(target_idx).is_some())
            || Lifespring::item(&room.entities[target_idx]).is_some()
            || room.entities[target_idx].has_travel_boots()
            || room.entities[target_idx].has_item(BasicItem::SlumberingHusk)
        {
            let rt = room.entities.item_runtime_or_insert(target_idx);
            rt.last_hero_combat_tick = Some(tick);
            rt.last_enemy_hero_damage_taken_tick = Some(tick);
        }
        if hp_loss > 0. {
            Rule::run(DEFENDER, room, target_idx, hit, output);
        }
    }
    if hit.kind == Kind::Hero {
        if room.entities.item_runtime(si).is_some()
            || Lifespring::item(&room.entities[si]).is_some()
        {
            room.entities
                .item_runtime_or_insert(si)
                .last_hero_combat_tick = Some(tick);
        }
        Rule::run(ATTACKER, room, si, hit, output);
    }
    // 00 #74241..43 and #88169..71. Breaking Point publishes the stack
    // and WP delta before the absolute Serpent Mask capacity.
    let aral_vamp = if room.is_aral_lane() {
        super::vamp::aral_impact(room, si, hit, output.tail())
    } else {
        0.
    };
    if room.is_aral_lane() && contact.origin == DamageOrigin::BasicAttack && output.has_impact() {
        Rule::run(ARAL_BASIC, room, si, hit, output);
    }
    room.before_vamp(si, hit, output);
    if aral_vamp > 0. {
        room.heal_with_kind(
            contact.src,
            si,
            aral_vamp,
            crate::HealKind::Equipment(crate::EquipmentHeal::Vampirism),
            output.tail(),
        );
    }
    if contact.origin == DamageOrigin::Ability && contact.amount > 0. {
        if hit.kind == Kind::Hero {
            Rule::run(ABILITY_HERO, room, si, contact, output);
        }
        burn(room, si, contact, output);
        Rule::run(SPELL_VAMP, room, si, hit, output);
    }
    if matches!(hit.kind, Kind::Minion | Kind::Neutral) && hit.hp_after <= 0. && hp_loss > 0. {
        let rules = room.state.shop.effect_rules.passive;
        trigger_ironguard_contract_on_kill(room, si, target_idx, &rules, output.tail());
    }
}

/// Only vamp and a previously committed basic weapon can still fire.
/// The first lethal component owns damage and kill reactions.
pub(crate) fn finish_component(room: &mut Room<'_>, hit: &Receipt, output: &mut ImpactSpan<'_>) {
    let Some(source) = attack_source(room, &hit.contact) else {
        return;
    };
    let vamp = super::vamp::aral_impact(room, source, hit, output.tail());
    if hit.contact.origin == DamageOrigin::BasicAttack && room.entities.hp(source) > 0. {
        super::basic::resolve(room, source, hit.contact.target_idx, 0., output);
    }
    if vamp > 0. {
        room.heal_with_kind(
            hit.contact.src,
            source,
            vamp,
            crate::HealKind::Equipment(crate::EquipmentHeal::Vampirism),
            output.tail(),
        );
    }
}

fn crown(room: &mut Room<'_>, source: usize, hit: &Receipt, output: &mut ImpactSpan<'_>) {
    if hit.hp_loss > 0.
        && room.entities.hp(source) > 0.
        && matches!(
            hit.kind,
            Kind::Hero | Kind::Minion | Kind::Tower | Kind::Crystal
        )
    {
        room.stormguard_component(
            source,
            hit.contact.target_idx,
            BasicItem::Stormcrown,
            output,
        );
    }
}

/// b98d3255 #5312, #5378..79. 304 survives both windup and flight.
/// A second critical hit on the same actor cannot steal the first shot.
fn minions_foot(room: &mut Room<'_>, source: usize, hit: &Receipt, output: &mut ImpactSpan<'_>) {
    if hit.kind == Kind::Hero
        && hit.presentation.critical
        && let Some(rt) = room.entities.item_runtime_mut(source)
        && rt.minions_foot_pending == Some((hit.target, hit.projectile))
    {
        rt.minions_foot_pending = None;
        output.before(ItemEvent::MinionsFootConsumed {
            actor: hit.contact.src,
        });
    }
}

impl Room<'_> {
    /// A successful attack has already consumed its reservation. Only an
    /// unspent reservation for this exact attack returns to ready state.
    pub(crate) fn finish_basic_reservation(
        &mut self,
        source: u32,
        target: u32,
        shot: Option<ProjectileId>,
    ) {
        if self.is_aral_lane()
            && let Some(i) = self.index(source)
            && let Some(rt) = self.entities.item_runtime_mut(i)
            && rt.minions_foot_pending == Some((target, shot))
        {
            rt.minions_foot_pending = None;
            rt.minions_foot_ready = true;
        }
    }
}

fn husk(room: &mut Room<'_>, target_idx: usize, hit: &Receipt, _: &mut ImpactSpan<'_>) {
    let tick = room.state.tick;
    let rules = room.state.shop.effect_rules.passive;
    let hp_loss = hit.hp_loss;
    let target_vitals = room.entities.vitals(target_idx);
    let target_max_hp = target_vitals.max_hp;
    let target_hp = target_vitals.hp;
    let target_alive = target_hp > 0.;
    let rt = room.entities.item_runtime_or_insert(target_idx);
    let cutoff = tick.saturating_sub(rules.husk_burst_window);
    rt.slumbering_window_hits.retain(|&(t, _)| t >= cutoff);
    if let Some(last) = rt
        .slumbering_window_hits
        .last_mut()
        .filter(|(t, _)| *t == tick)
    {
        last.1 += hp_loss;
    } else {
        rt.slumbering_window_hits.push((tick, hp_loss));
    }
    let burst: f32 = rt.slumbering_window_hits.iter().map(|&(_, d)| d).sum();
    if target_alive && burst >= target_max_hp * rules.husk_threshold && tick >= rt.slumbering_ready
    {
        rt.slumbering_fortify_until = tick + rules.husk_fortify_duration;
        rt.slumbering_fortified = target_hp;
        rt.slumbering_ready = tick + rules.husk_lockout;
        rt.slumbering_window_hits.clear();
        room.entities.sync_shield_state(target_idx, tick);
    }
}

fn pulseweave(room: &mut Room<'_>, target_idx: usize, _: &Receipt, output: &mut ImpactSpan<'_>) {
    if room.entities.hp(target_idx) <= 0. {
        return;
    }
    let tick = room.state.tick;
    let rules = room.state.shop.effect_rules.passive;
    let rt = room.entities.item_runtime_or_insert(target_idx);
    let detonate_tick = tick + rules.pulseweave_trigger_time;
    if tick >= rt.pulseweave_ready && rt.pulseweave_burst.is_none() {
        rt.pulseweave_ready = tick + rules.pulseweave_cooldown;
        rt.pulseweave_burst = Some(PulseweaveBurst {
            detonate_tick,
            ms_bonus: rules.pulseweave_ms,
        });
    }
    let pulse_triggered = rt
        .pulseweave_burst
        .is_some_and(|b| b.detonate_tick == detonate_tick);
    if pulse_triggered
        && room.is_aral_lane()
        && let Some(event) = room.trigger_defense(target_idx, crate::DefensiveItem::Pulseweave)
    {
        output.before(event);
    }
}

fn warmail(room: &mut Room<'_>, target_idx: usize, hit: &Receipt, output: &mut ImpactSpan<'_>) {
    let tick = room.state.tick;
    // ARAL 00 #10597..10600 and 08 #15363..64. Warmail gives both
    // defenses there, but the catalog retaliation never fires.
    if room.is_aral_lane()
        || room.entities.hp(target_idx) <= 0.
        || hit.contact.origin == DamageOrigin::ItemProc
        || room
            .entities
            .item_runtime(target_idx)
            .is_some_and(|rt| tick < rt.warmail_ready)
    {
        return;
    }
    let Some(si) = room.index(hit.contact.src) else {
        return;
    };
    let rules = room.state.shop.effect_rules.passive;
    let target_team = hit.victim_team;
    let events = output.tail();
    let target_id = room.entities[target_idx].id;
    let target_level = room.entities.level(target_idx);
    let target_pierce = room.entities[target_idx].item_stats.shield_pierce;
    let attacker_max_hp = room.entities.max_hp(si);
    let attacker_shield = room.entities[si].stats.shield;
    let slice = level_lerp(
        rules.warmail_slice_low,
        rules.warmail_slice_high,
        target_level,
    );
    let raw = (attacker_max_hp * slice).min(rules.warmail_max);
    let dmg = crate::items::shop::mitigated(raw, attacker_shield, target_pierce);
    room.entities
        .item_runtime_or_insert(target_idx)
        .warmail_ready = tick + rules.warmail_cooldown;
    let before = room.entities.hp(si);
    room.hurt_item(
        target_id,
        target_team,
        si,
        dmg,
        DamageSchool::Crystal,
        events,
    );
    let dealt = (before - room.entities.hp(si)).max(0.);
    if dealt > 0. && room.entities.hp(target_idx) > 0. {
        room.heal_with_kind(
            target_id,
            target_idx,
            dealt * rules.warmail_vamp,
            crate::HealKind::Lifesteal,
            events,
        );
    }
}

fn journey(room: &mut Room<'_>, si: usize, _: &Receipt, _: &mut ImpactSpan<'_>) {
    let cap = room.state.tick + room.state.shop.effect_rules.active.journey_combat_cooldown;
    let ready = &mut room.entities[si].item_stats.sprint_ready;
    *ready = (*ready).min(cap);
}

fn dragons_eye(room: &mut Room<'_>, si: usize, hit: &Receipt, output: &mut ImpactSpan<'_>) {
    if hit.contact.origin == DamageOrigin::ItemProc || hit.contact.amount <= 0. {
        return;
    }
    let tick = room.state.tick;
    let rules = room.state.shop.effect_rules.passive;
    let gain_stack = {
        let rt = room.entities.item_runtime_or_insert(si);
        rt.de_last_damage_tick = tick;
        rt.de_stacks < rules.de_max_stacks
            && (rt.de_stacks == 0 || tick >= rt.de_last_stack_tick + rules.de_stack_interval)
    };
    if gain_stack {
        let new_stacks = room
            .entities
            .item_runtime(si)
            .map_or(1, |rt| rt.de_stacks + 1);
        room.entities.item_runtime_or_insert(si).de_last_stack_tick = tick;
        adjust_de_stacks(
            &mut room.entities,
            si,
            new_stacks,
            rules.de_cp_per_stack,
            output.tail(),
        );
    }
}

fn breaking_point(room: &mut Room<'_>, si: usize, hit: &Receipt, output: &mut ImpactSpan<'_>) {
    if hit.contact.school != DamageSchool::Weapon || hit.hp_loss <= 0. {
        return;
    }
    let tick = room.state.tick;
    let rules = room.state.shop.effect_rules.passive;
    let hp_loss = hit.hp_loss;
    let ranged = room.uses_ranged_basic(si);
    let step = if ranged {
        rules.bp_step_ranged
    } else {
        rules.bp_step_melee
    };
    let (mut stacks, mut accum) = {
        let rt = room.entities.item_runtime(si);
        (
            rt.map_or(0, |r| r.bp_stacks),
            rt.map_or(0., |r| r.bp_accum) + hp_loss,
        )
    };
    let mut gained = false;
    while stacks < rules.bp_max_stacks {
        let threshold = rules.bp_damage_to_stack + f32::from(stacks) * step;
        if accum + 1e-4 >= threshold {
            accum = (accum - threshold).max(0.);
            stacks += 1;
            gained = true;
        } else {
            break;
        }
    }
    {
        let rt = room.entities.item_runtime_or_insert(si);
        rt.bp_accum = accum;
        if gained {
            rt.bp_last_stack_tick = tick;
        }
    }
    if gained {
        adjust_bp_stacks(
            &mut room.entities,
            si,
            stacks,
            rules.bp_wp_per_stack,
            output.tail(),
        );
    }
}

fn eve(room: &mut Room<'_>, si: usize, hit: &Receipt, output: &mut ImpactSpan<'_>) {
    if room.is_aral_lane()
        || hit.hp_loss <= 0.
        || !matches!(
            hit.contact.school,
            DamageSchool::Crystal | DamageSchool::True
        )
    {
        return;
    }
    let rules = room.state.shop.effect_rules.passive;
    let hp_loss = hit.hp_loss;
    let src = hit.contact.src;
    let events = output.tail();
    let mut heal_amount = hp_loss * rules.eve_omni_vamp;
    if hit.kind == Kind::Hero {
        heal_amount += super::vamp::drain(
            room,
            si,
            BasicItem::EveOfHarvest,
            hp_loss,
            hit.target,
            events,
        );
    }
    if heal_amount > 0. {
        room.heal_with_kind(src, si, heal_amount, crate::HealKind::Lifesteal, events);
    }
}

fn clockwork(room: &mut Room<'_>, si: usize, _: &Contact, output: &mut ImpactSpan<'_>) {
    if room
        .entities
        .item_runtime(si)
        .is_none_or(|rt| room.state.tick >= rt.clockwork_ready)
    {
        room.trigger_clockwork(si, output);
    }
}

fn frostburn(room: &mut Room<'_>, _: usize, contact: &Contact, output: &mut ImpactSpan<'_>) {
    if let Some(slow) = room.attach_item_slow(
        contact.src,
        contact.target_idx,
        crate::ItemSlow::Frostburn,
        room.state.shop.effect_rules.passive.frostburn_slow,
    ) {
        output.before(slow);
    }
}
