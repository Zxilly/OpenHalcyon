//! Ordinary-attack responders run once, after the primary receipt and
//! before the optional follow-up weapon and crystal components. This is
//! also where callbacks that count lethal attacks see the victim's kind.
use super::actives::{trigger_contract_on_hero_basic, trigger_slow_on_basic};
use crate::ecs::progression::{ImpactSpan, Rule};
use crate::{BasicItem, Kind, Room};

pub(super) struct BasicHit {
    pub target_idx: usize,
    pub victim_kind: Kind,
}

const RESPONDERS: &[Rule<BasicHit>] = &[
    Rule::Item(BasicItem::Spellsword, spellsword),
    Rule::Item(BasicItem::TornadoTrigger, tornado),
    Rule::Item(BasicItem::PoisonedShiv, shiv),
    Rule::FirstItem(
        &[BasicItem::Shiversteel, BasicItem::DragonbloodContract],
        trigger_slow_on_basic,
    ),
    Rule::FirstItem(
        &[BasicItem::RooksDecree, BasicItem::ProtectorContract],
        trigger_contract_on_hero_basic,
    ),
    Rule::Item(BasicItem::Bonesaw, super::bonesaw::on_hit),
    Rule::FirstItem(
        &[BasicItem::Stormcrown, BasicItem::StormguardBanner],
        stormguard,
    ),
];

/// Returns the Serpent Mask bonus for the attacker's combined restoration.
pub(super) fn resolve(
    room: &mut Room<'_>,
    attacker_idx: usize,
    target_idx: usize,
    primary_weapon_loss: f32,
    output: &mut ImpactSpan<'_>,
) -> f32 {
    let victim_kind = room.entities[target_idx].kind;
    let hit = BasicHit {
        target_idx,
        victim_kind,
    };
    Rule::run(RESPONDERS, room, attacker_idx, &hit, output);
    if !room.is_aral_lane()
        && victim_kind == Kind::Hero
        && primary_weapon_loss > 0.
        && room.entities[attacker_idx].has_item(BasicItem::SerpentMask)
    {
        return super::vamp::drain(
            room,
            attacker_idx,
            BasicItem::SerpentMask,
            primary_weapon_loss,
            room.entities[target_idx].id,
            output.tail(),
        );
    }
    0.
}

fn spellsword(
    room: &mut Room<'_>,
    attacker_idx: usize,
    hit: &BasicHit,
    output: &mut ImpactSpan<'_>,
) {
    let rules = room.state.shop.effect_rules.passive;
    let gain = if hit.victim_kind == Kind::Hero {
        rules.spellsword_hero_energy
    } else {
        rules.spellsword_non_hero_energy
    };
    let restored = room.restore_energy(attacker_idx, gain);
    output.tail().extend(restored);
}

fn tornado(room: &mut Room<'_>, attacker_idx: usize, _: &BasicHit, _: &mut ImpactSpan<'_>) {
    let tick = room.state.tick;
    let rules = room.state.shop.effect_rules.passive;
    let rt = room.entities.item_runtime_or_insert(attacker_idx);
    rt.tornado_ms_bonus = rules.tornado_ms;
    rt.tornado_ms_until = rt.tornado_ms_until.max(tick + rules.tornado_duration);
}

fn shiv(room: &mut Room<'_>, attacker_idx: usize, hit: &BasicHit, output: &mut ImpactSpan<'_>) {
    let BasicHit {
        target_idx,
        victim_kind,
    } = *hit;
    let tick = room.state.tick;
    let rules = room.state.shop.effect_rules.passive;
    let src_id = room.entities[attacker_idx].id;
    // ARAL 04 #91436..93332. Eight consecutive second hits, counting
    // lane minions and lethal attacks across different targets.
    let aral = room.is_aral_lane();
    let counts_for_shiv = if aral {
        matches!(
            victim_kind,
            Kind::Hero | Kind::Neutral | Kind::Minion | Kind::Tower | Kind::Crystal
        )
    } else {
        room.entities.hp(target_idx) > 0. && matches!(victim_kind, Kind::Hero | Kind::Neutral)
    };
    if !counts_for_shiv {
        return;
    }
    let proc_now = {
        let rt = room.entities.item_runtime_or_insert(attacker_idx);
        rt.shiv_hits = rt.shiv_hits.saturating_add(1);
        if rt.shiv_hits >= rules.shiv_hits_to_proc {
            rt.shiv_hits = 0;
            true
        } else {
            false
        }
    };
    if aral {
        if proc_now
            && let Some(wound) = room.aral_wound(
                src_id,
                target_idx,
                rules.shiv_mortal_duration,
                super::wounds::Cause::PoisonedShiv,
            )
        {
            output.after(wound);
        }
        room.shiv_payload(attacker_idx, target_idx, proc_now, output);
    } else if proc_now && victim_kind == Kind::Hero {
        let t_rt = room.entities.item_runtime_or_insert(target_idx);
        t_rt.wound_from(src_id, tick + rules.shiv_mortal_duration);
    }
}

fn stormguard(
    room: &mut Room<'_>,
    attacker_idx: usize,
    item: BasicItem,
    hit: &BasicHit,
    output: &mut ImpactSpan<'_>,
) {
    // Only Stormcrown has DAMAGE_HEROES. Rise c65272bb #7677..8976
    // keeps Banner ready through five hero hits, and #13252..15417
    // through lane hits. ARAL resolves Crown on the primary contact.
    if hit.victim_kind == Kind::Neutral || (item == BasicItem::Stormcrown && !room.is_aral_lane()) {
        room.stormguard_component(attacker_idx, hit.target_idx, item, output);
    }
}
