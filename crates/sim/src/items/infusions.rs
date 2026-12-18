use super::shop::{BasicItem::*, Shop, seconds_to_ticks};
use crate::BasicItem;
use crate::Entity;
use crate::Event;
use crate::ItemEvent;
use crate::Room;
use crate::TICK_HZ;
use halcyon_data::items::{FullItem, ItemTuning};
use serde::Serialize;

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Rule {
    duration: u64,
    ranges: [[f32; 2]; 4],
}

impl Rule {
    pub(crate) const DEFAULTS: [Option<Self>; 2] = [
        Some(Self {
            duration: 150 * TICK_HZ,
            ranges: [[20., 40.], [0.15, 0.35], [10., 20.], [10., 20.]],
        }),
        Some(Self {
            duration: 150 * TICK_HZ,
            ranges: [[30., 60.], [0.075, 0.15], [10., 20.], [10., 20.]],
        }),
    ];

    pub(crate) fn load(row: &FullItem, kind: BasicItem) -> Option<Self> {
        use ItemTuning::*;
        let pairs = match kind {
            WeaponInfusion => [(WeaponMin, WeaponMax), (AttackSpeedMin, AttackSpeedMax)],
            CrystalInfusion => [(CrystalMin, CrystalMax), (CooldownMin, CooldownMax)],
            _ => return None,
        };
        let mut ranges = [[0.; 2]; 4];
        for (range, (lo, hi)) in ranges.iter_mut().zip([
            pairs[0],
            pairs[1],
            (ArmorMin, ArmorMax),
            (ShieldMin, ShieldMax),
        ]) {
            *range = [row.passive_value(lo.key())?, row.passive_value(hi.key())?];
            if !range.iter().all(|v| v.is_finite()) || range[0] < 0. || range[1] < range[0] {
                return None;
            }
        }
        Some(Self {
            duration: seconds_to_ticks(row.passive_value(Duration.key())?)?,
            ranges,
        })
    }
    // ff8a37e1 #13528..41 and b98d3255 #25783..94 separate the
    // level contribution, level-zero intercept and first step. Expiry
    // refunds the full level contribution then the intercept (#45009..18).
    fn emit_aral(self, actor: u32, active: Active, grant: bool, events: &mut Vec<Event>) {
        let level = f32::from(active.level.clamp(1, 12));
        let step = self.ranges.map(|[lo, hi]| (hi - lo) / 11.);
        let intercept = std::array::from_fn(|i| self.ranges[i][0] - step[i]);
        let mut emit = |values| {
            events.push(
                ItemEvent::InfusionModifiers {
                    actor,
                    effect: active.effect,
                    kind: active.kind,
                    refund: !grant,
                    values,
                }
                .into(),
            )
        };
        if grant {
            emit(step.map(|v| v * (level - 1.)));
            emit(intercept);
            emit(step);
        } else {
            emit(step.map(|v| -v * level));
            emit(intercept.map(|v| -v));
        }
    }

    fn change(self, hero: &mut Entity, kind: BasicItem, level: u8, sign: f32) -> [f32; 4] {
        let fraction = f32::from(level.clamp(1, 12) - 1) / 11.;
        let [power, speed, armor, shield] = self
            .ranges
            .map(|[lo, hi]| (lo + fraction * (hi - lo)) * sign);
        if kind == WeaponInfusion {
            hero.stats.weapon += power;
            hero.item_stats.bonus_weapon += power;
            hero.item_stats.attack_speed += speed;
        } else {
            hero.item_stats.crystal += power;
            hero.item_stats.cooldown += speed;
        }
        hero.stats.armor += armor;
        hero.stats.shield += shield;
        [power, speed, armor, shield]
    }
}

fn emit_infusion_deltas(
    actor: u32,
    kind: BasicItem,
    deltas: [f32; 4],
    effect: Option<u32>,
    events: &mut Vec<Event>,
) {
    if let Some(effect) = effect {
        events.push(
            ItemEvent::InfusionModifiers {
                actor,
                effect,
                kind,
                refund: false,
                values: deltas,
            }
            .into(),
        );
        return;
    }
    let [power, speed, armor, shield] = deltas;
    let pairs = if kind == WeaponInfusion {
        [
            (crate::NativeItemStat::WeaponPower, power),
            (crate::NativeItemStat::AttackSpeed, speed),
            (crate::NativeItemStat::Armor, armor),
            (crate::NativeItemStat::Shield, shield),
        ]
    } else {
        [
            (crate::NativeItemStat::CrystalPower, power),
            (crate::NativeItemStat::CooldownSpeed, speed),
            (crate::NativeItemStat::Armor, armor),
            (crate::NativeItemStat::Shield, shield),
        ]
    };
    for (stat, delta) in pairs {
        if delta.abs() > 1e-4 {
            events.push(
                crate::CombatEvent::DynamicStatDelta {
                    actor,
                    source: actor,
                    stat,
                    delta,
                }
                .into(),
            );
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Active {
    kind: BasicItem,
    level: u8,
    until: u64,
    effect: u32,
}
impl Shop {
    fn infusion(&self, kind: BasicItem) -> Option<Rule> {
        self.infusions[match kind {
            WeaponInfusion => 0,
            CrystalInfusion => 1,
            _ => return None,
        }]
    }
}
pub(crate) fn active_defenses(hero: &Entity, shop: &Shop) -> (f32, f32) {
    let Some(active) = hero.item_stats.infusion else {
        return (0.0, 0.0);
    };
    let Some(rule) = shop.infusion(active.kind) else {
        return (0.0, 0.0);
    };
    let fraction = f32::from(active.level.clamp(1, 12) - 1) / 11.0;
    let armor = rule.ranges[2][0] + fraction * (rule.ranges[2][1] - rule.ranges[2][0]);
    let shield = rule.ranges[3][0] + fraction * (rule.ranges[3][1] - rule.ranges[3][0]);
    (armor, shield)
}

pub(crate) fn needs_update(hero: &Entity, level: u8, tick: u64) -> bool {
    hero.item_stats
        .infusion
        .is_some_and(|active| active.until <= tick || active.level != level)
}

pub(crate) fn update(
    hero: &mut Entity,
    hero_level: u8,
    tick: u64,
    shop: &Shop,
    aral: bool,
    events: &mut Vec<Event>,
) {
    let Some(active) = hero.item_stats.infusion else {
        return;
    };
    if active.until > tick && active.level == hero_level {
        return;
    }
    let rule = shop.infusion(active.kind).expect("active rule");
    let removed = rule.change(hero, active.kind, active.level, -1.);
    hero.item_stats.infusion = if active.until > tick {
        let added = rule.change(hero, active.kind, hero_level, 1.);
        let net = [
            added[0] + removed[0],
            added[1] + removed[1],
            added[2] + removed[2],
            added[3] + removed[3],
        ];
        emit_infusion_deltas(
            hero.id,
            active.kind,
            net,
            aral.then_some(active.effect),
            events,
        );
        events.push(
            ItemEvent::InfusionLevel {
                actor: hero.id,
                effect: active.effect,
                level: hero_level,
            }
            .into(),
        );
        Some(Active {
            level: hero_level,
            ..active
        })
    } else {
        if aral {
            rule.emit_aral(hero.id, active, false, events);
        } else {
            emit_infusion_deltas(hero.id, active.kind, removed, None, events);
        }
        None
    };
}
impl Room<'_> {
    pub(crate) fn consume_infusion(
        &mut self,
        index: usize,
        instance: u32,
    ) -> Result<(), &'static str> {
        let (pos, held) = self.entities[index]
            .inventory
            .iter()
            .copied()
            .enumerate()
            .find(|(_, item)| item.instance == instance)
            .ok_or("item not held")?;
        self.apply_infusion(index, held, Some(pos))
    }

    pub(super) fn apply_infusion(
        &mut self,
        index: usize,
        held: crate::HeldItem,
        slot: Option<usize>,
    ) -> Result<(), &'static str> {
        if crate::items::actives::is_item_silenced(
            self.entities.item_runtime(index),
            self.state.tick,
        ) {
            return Err("items silenced");
        }
        let hero_level = self.entities.level(index);
        let hero = &mut self.entities[index];
        let rule = self
            .state
            .shop
            .infusion(held.kind)
            .ok_or("infusion unavailable")?;
        let effect = self.state.next_id;
        let next = effect.checked_add(1).ok_or("effect instance limit")?;
        if let Some(pos) = slot {
            hero.consume_inventory_unit(pos)?;
        }
        self.state.next_id = next;
        let hero_id = hero.id;
        let removed_old = hero.item_stats.infusion.map(|old| {
            let d = self
                .state
                .shop
                .infusion(old.kind)
                .expect("active rule")
                .change(hero, old.kind, old.level, -1.);
            (old, d)
        });
        let added_new = rule.change(hero, held.kind, hero_level, 1.);
        let active = Active {
            effect,
            kind: held.kind,
            level: hero_level,
            until: self.state.tick.saturating_add(rule.duration),
        };
        let aral = matches!(self.state.layout, crate::ecs::rules::Layout::Aral { .. });
        if let Some((old, d)) = removed_old {
            if aral {
                self.state
                    .shop
                    .infusion(old.kind)
                    .expect("active rule")
                    .emit_aral(hero_id, old, false, &mut self.state.pending_item_events);
            } else {
                emit_infusion_deltas(
                    hero_id,
                    old.kind,
                    d,
                    None,
                    &mut self.state.pending_item_events,
                );
            }
        }
        if aral {
            rule.emit_aral(hero_id, active, true, &mut self.state.pending_item_events);
        } else {
            emit_infusion_deltas(
                hero_id,
                held.kind,
                added_new,
                None,
                &mut self.state.pending_item_events,
            );
        }
        self.state.pending_item_events.push(
            ItemEvent::InfusionApplied {
                actor: hero.id,
                item: held.instance,
                on_purchase: slot.is_none(),
                effect,
                kind: held.kind,
                level: hero_level,
                duration_ticks: rule.duration,
            }
            .into(),
        );
        if let Some(old) = hero
            .item_stats
            .infusion
            .filter(|old| old.until > self.state.tick)
        {
            self.state.pending_item_events.push(
                ItemEvent::InfusionReplaced {
                    actor: hero.id,
                    effect: old.effect,
                }
                .into(),
            );
        }
        hero.item_stats.infusion = Some(active);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::ItemEvent;

    use super::*;
    use crate::Command;
    use crate::World;
    #[test]
    fn purchase_consume_refresh_replace_level_and_expire() {
        let mut world = World::new(4, 2);
        world.entities.set_gold(0, 5000);
        let base = world.entities[0].stats.weapon;
        let armor = world.entities[0].stats.armor;
        let buy = |world: &mut World, item| world.purchase(1, item).unwrap().granted.instance;
        let consume = |instance| Command::ConsumeInfusion { instance };
        let red = buy(&mut world, WeaponInfusion);
        assert_eq!(world.entities[0].stats.weapon, base);
        assert!(world.command(2, consume(red)).is_err());
        world.command(1, consume(red)).unwrap();
        assert!(world.command(1, consume(red)).is_err());
        assert_eq!(world.entities[0].stats.weapon, base + 20.);
        world.tick = 100;
        let red = buy(&mut world, WeaponInfusion);
        world.command(1, consume(red)).unwrap();
        assert_eq!(world.entities[0].stats.weapon, base + 20.);
        assert_eq!(world.entities[0].item_stats.infusion.unwrap().until, 3100);
        let blue = buy(&mut world, CrystalInfusion);
        world.command(1, consume(blue)).unwrap();
        assert_eq!(world.entities[0].stats.weapon, base);
        assert_eq!(world.entities[0].item_stats.crystal, 30.);
        assert_eq!(world.entities[0].stats.armor, armor + 10.);
        let effect = world.entities[0].item_stats.infusion.unwrap().effect;
        world.entities.set_level(0, 12);
        let events = world.step();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Item(ItemEvent::InfusionApplied { .. })))
                .count(),
            3
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Item(ItemEvent::InfusionReplaced { .. })))
                .count(),
            2
        );
        assert!(events.contains(&Event::Item(ItemEvent::InfusionLevel {
            actor: 1,
            effect,
            level: 12
        })));
        assert!(
            !world
                .step()
                .iter()
                .any(|e| matches!(e, Event::Item(ItemEvent::InfusionLevel { .. })))
        );
        assert_eq!(world.entities[0].item_stats.crystal, 60.);
        assert_eq!(world.entities[0].stats.armor, armor + 20.);
        world.tick = 3099;
        world.step();
        assert_eq!(world.entities[0].item_stats.crystal, 0.);
        assert_eq!(world.entities[0].stats.armor, armor);
        assert!(world.entities[0].item_stats.infusion.is_none());
    }
}
