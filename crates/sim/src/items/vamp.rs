//! Serpent Mask and Eve of Harvest have separate damage budgets. ARAL
//! declares the configured maximum, then sends the current integer count.
use super::actives::{ItemRuntimeState, level_lerp};
use super::passives::PassiveRules;
use crate::ecs::progression::Receipt;
use crate::{BasicItem, DamageOrigin, DamageSchool, Event, ItemEvent, Kind, Room, TICK_HZ};
use halcyon_data::EntityTemplate;
use serde::Serialize;

#[cfg(test)]
mod tests;

const ITEMS: [BasicItem; 2] = [BasicItem::SerpentMask, BasicItem::EveOfHarvest];

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(super) struct Clock {
    next: u64,
    opening: Option<Opening>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
struct Opening {
    tick: u64,
    balance: f32,
    missing: f32,
}

struct Rule {
    min: f32,
    max: f32,
    ticks: u64,
    rate: f32,
}

impl Rule {
    fn get(r: &PassiveRules, kind: BasicItem) -> Option<Self> {
        match kind {
            BasicItem::SerpentMask => Some(Self {
                min: r.serpent_cap_min,
                max: r.serpent_cap_max,
                ticks: r.serpent_recharge_ticks,
                rate: r.serpent_vamp,
            }),
            BasicItem::EveOfHarvest => Some(Self {
                min: r.eve_cap_min,
                max: r.eve_cap_max,
                ticks: r.eve_recharge_ticks,
                rate: r.eve_vamp,
            }),
            _ => None,
        }
    }

    fn cap(&self, level: u8) -> f32 {
        level_lerp(self.min, self.max, level)
    }
}

struct Pool<'a> {
    value: &'a mut f32,
    initialized: &'a mut bool,
    clock: &'a mut Option<Clock>,
}

fn pool(rt: &mut ItemRuntimeState, kind: BasicItem) -> Pool<'_> {
    match kind {
        BasicItem::SerpentMask => Pool {
            value: &mut rt.serpent_pool,
            initialized: &mut rt.serpent_initialized,
            clock: &mut rt.serpent_clock,
        },
        BasicItem::EveOfHarvest => Pool {
            value: &mut rt.eve_pool,
            initialized: &mut rt.eve_initialized,
            clock: &mut rt.eve_clock,
        },
        _ => unreachable!("capacity item"),
    }
}

impl Room<'_> {
    pub fn vamp_maximum(&self, kind: BasicItem) -> Option<u16> {
        Rule::get(&self.state.shop.effect_rules.passive, kind).map(|r| r.max as u16)
    }

    pub fn vamp_capacity(&self, actor: u32, kind: BasicItem) -> Option<u16> {
        let rt = self.entities.item_runtime(self.index(actor)?)?;
        match kind {
            BasicItem::SerpentMask if rt.serpent_clock.is_some() => Some(rt.serpent_pool as u16),
            BasicItem::EveOfHarvest if rt.eve_clock.is_some() => Some(rt.eve_pool as u16),
            _ => None,
        }
    }
}

pub(super) fn sync(room: &mut Room<'_>, index: usize) {
    let aral = room.is_aral_lane();
    let level = room.entities.level(index);
    for kind in ITEMS {
        let held = room.entities[index].has_item(kind);
        if !held && room.entities.item_runtime(index).is_none() {
            continue;
        }
        let p = pool(room.entities.item_runtime_or_insert(index), kind);
        if !held {
            if p.clock.take().is_some() {
                *p.value = 0.;
                *p.initialized = false;
            }
        } else if !*p.initialized {
            let rule = Rule::get(&room.state.shop.effect_rules.passive, kind).unwrap();
            *p.initialized = true;
            let cap = rule.cap(level);
            *p.value = if aral { cap.floor() } else { cap };
            *p.clock = aral.then_some(Clock {
                next: room.state.tick + TICK_HZ,
                opening: None,
            });
        }
    }
}

fn publish(
    events: &mut Vec<Event>,
    actor: u32,
    kind: BasicItem,
    count: u16,
    impact_target: Option<u32>,
) {
    events.push(
        ItemEvent::EquipmentCapacity {
            actor,
            kind,
            count,
            impact_target,
        }
        .into(),
    );
}

pub(super) fn advance(room: &mut Room<'_>, index: usize, events: &mut Vec<Event>) {
    let tick = room.state.tick;
    for kind in ITEMS {
        if !room.entities[index].has_item(kind) {
            continue;
        }
        let rule = Rule::get(&room.state.shop.effect_rules.passive, kind).unwrap();
        let cap = rule.cap(room.entities.level(index));
        let id = room.entities[index].id;
        let p = pool(room.entities.item_runtime_or_insert(index), kind);
        let rate = cap / rule.ticks.max(1) as f32;
        if let Some(clock) = p.clock {
            if tick >= clock.next {
                // Seven original purchases. Capacity recovers in 1 s pulses,
                // including a repeated full count before the first hit.
                let pulses = 1 + (tick - clock.next) / TICK_HZ;
                clock.next += pulses * TICK_HZ;
                let step = (rate * TICK_HZ as f32).floor();
                *p.value = (*p.value + step * pulses as f32).min(cap.floor());
                publish(events, id, kind, *p.value as u16, None);
            }
        } else if !*p.initialized {
            *p.initialized = true;
            *p.value = cap;
        } else if *p.value < cap {
            *p.value = (*p.value + rate).min(cap);
        }
    }
}

fn meter(actor: &crate::ecs::world::Entity, school: DamageSchool) -> Option<BasicItem> {
    let kind = match school {
        DamageSchool::Weapon => BasicItem::SerpentMask,
        DamageSchool::Crystal => BasicItem::EveOfHarvest,
        DamageSchool::True => return None,
    };
    actor.has_item(kind).then_some(kind)
}

/// 00 #83062..72 and #84987..91. A second, blocked hero repeats
/// the post-hit balance. Draining zero would restore the opening one.
/// 04 #98956..64 publishes only for the matching school.
pub(super) fn blocked(
    room: &Room<'_>,
    index: usize,
    school: DamageSchool,
    events: &mut Vec<Event>,
) {
    let actor = &room.entities[index];
    if let Some(kind) = meter(actor, school)
        && let Some(count) = room.vamp_capacity(actor.id, kind)
    {
        publish(events, actor.id, kind, count, None);
    }
}

/// The base Vampirism rate applies once to each component, including
/// abilities and item damage. Only damage of the corresponding school
/// against a hero also spends a rechargeable pool.
pub(super) fn aral_impact(
    room: &mut Room<'_>,
    index: usize,
    damage: &Receipt,
    events: &mut Vec<Event>,
) -> f32 {
    let eligible = damage.vampirism_base();
    if eligible <= 0.
        || room.entities.hp(index) <= 0.
        || !matches!(damage.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
    {
        return 0.;
    }
    let actor = &room.entities[index];
    let attack_rate = actor.item_stats.attack_vamp();
    let eve = actor.has_item(BasicItem::EveOfHarvest);
    let mut base = attack_rate;
    if eve {
        base = base.max(room.state.shop.effect_rules.passive.eve_omni_vamp);
    }
    if base <= 0. {
        return 0.;
    }

    // Glaive already combines Bloodsong with the equipped rate on these
    // hits. Preserve the pre-hit stack count used by that handler.
    if actor.type_id == EntityTemplate::Glaive.as_raw()
        && damage.contact.origin != DamageOrigin::ItemProc
    {
        base -= attack_rate;
    }
    let mut amount = eligible * base;
    if damage.kind == Kind::Hero
        && let Some(kind) = meter(actor, damage.contact.school)
    {
        // 00 #88336..38 spends all six points of Eve under a
        // barrier, even though only one HP contributes to base vamp.
        amount += drain(
            room,
            index,
            kind,
            damage.damage_before_hp_cap(),
            damage.target,
            events,
        );
    }
    amount
}

pub(super) fn drain(
    room: &mut Room<'_>,
    index: usize,
    kind: BasicItem,
    damage: f32,
    target: u32,
    events: &mut Vec<Event>,
) -> f32 {
    let tick = room.state.tick;
    let rules = &room.state.shop.effect_rules.passive;
    let rule = Rule::get(rules, kind).unwrap();
    let id = room.entities[index].id;
    let missing = room.entities.max_hp(index) - room.entities.hp(index);
    let cap = rule.cap(room.entities.level(index));
    let p = pool(room.entities.item_runtime_or_insert(index), kind);
    if !*p.initialized {
        *p.value = cap;
        *p.initialized = true;
    }
    if let Some(clock) = p.clock {
        // 02 #26452..64 shares the opening balance. In 00 #76627..34
        // the first heal reaches full HP but both hits use the same deficit.
        let opening = clock.opening.filter(|s| s.tick == tick).unwrap_or(Opening {
            tick,
            balance: *p.value,
            missing: missing.max(0.),
        });
        clock.opening = Some(opening);
        // 02 #26615..17 and #27600..02. Only the extra heal spends the
        // meter. Each update is absolute and the last one wins.
        let needed = opening.missing / rule.rate.max(f32::EPSILON);
        let drained = damage.min(opening.balance).min(needed);
        *p.value = opening.balance - drained.floor();
        publish(events, id, kind, *p.value as u16, Some(target));
        drained * rule.rate
    } else {
        let drained = damage.min((*p.value).max(0.));
        *p.value -= drained;
        drained * rule.rate
    }
}
