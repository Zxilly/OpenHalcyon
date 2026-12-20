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
    fn steps(self) -> [f32; 4] {
        self.ranges.map(|[lo, hi]| (hi - lo) / 11.)
    }

    // ff8a37e1 #13528..41 and b98d3255 #25783..94 separate the
    // level contribution, level-zero intercept and first step. Expiry
    // refunds the full level contribution then the intercept (#45009..18).
    fn emit_aral(
        self,
        actor: u32,
        active: Active,
        grant: bool,
        mut shield: f32,
        events: &mut Vec<Event>,
    ) -> f32 {
        let level = f32::from(active.level.clamp(1, 12));
        let step = self.steps();
        let intercept = std::array::from_fn(|i| self.ranges[i][0] - step[i]);
        let mut emit = |values: [f32; 4]| {
            // 04 #91692..91700. Three rounded additions yield just under
            // 20 shield. The distinction is visible in Vanguard #93526.
            shield += values[3];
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
        shield
    }

    fn change(self, hero: &mut Entity, kind: BasicItem, level: u8, sign: f32) -> [f32; 4] {
        let fraction = f32::from(level.clamp(1, 12) - 1) / 11.;
        let values = self
            .ranges
            .map(|[lo, hi]| (lo + fraction * (hi - lo)) * sign);
        Self::apply_delta(hero, kind, values);
        values
    }

    fn apply_delta(hero: &mut Entity, kind: BasicItem, values: [f32; 4]) {
        let [power, speed, armor, shield] = values;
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
    }
}

fn emit_infusion_deltas(actor: u32, kind: BasicItem, deltas: [f32; 4], events: &mut Vec<Event>) {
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
    #[serde(skip_serializing_if = "Option::is_none")]
    aral_shield: Option<f32>,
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
    let shield = active
        .aral_shield
        .unwrap_or_else(|| rule.ranges[3][0] + fraction * (rule.ranges[3][1] - rule.ranges[3][0]));
    (armor, shield)
}

pub(crate) fn needs_update(hero: &Entity, level: u8, tick: u64, aral: bool) -> bool {
    // ARAL 04 #48404, #56473, #64131..36: leveling alone does not
    // strengthen an infusion. Ringo refreshes it at level 11. After
    // reaching 12 (#64315) his Vanguard damage (#66395) and the refund
    // (#72859..67) both still use the level 11 shield contribution.
    hero.item_stats
        .infusion
        .is_some_and(|active| active.until <= tick || !aral && active.level != level)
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
    if active.until > tick && (aral || active.level == hero_level) {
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
        emit_infusion_deltas(hero.id, active.kind, net, events);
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
            rule.emit_aral(
                hero.id,
                active,
                false,
                active.aral_shield.unwrap_or(0.),
                events,
            );
        } else {
            emit_infusion_deltas(hero.id, active.kind, removed, events);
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
        let aral = matches!(self.state.layout, crate::ecs::rules::Layout::Aral { .. });
        let until = self.state.tick.saturating_add(rule.duration);
        let refresh = hero
            .item_stats
            .infusion
            .filter(|old| aral && old.kind == held.kind && old.until > self.state.tick);
        let application = ItemEvent::InfusionApplied {
            actor: hero_id,
            item: held.instance,
            on_purchase: slot.is_none(),
            effect,
            refresh_of: refresh.map(|old| old.effect),
            kind: held.kind,
            level: hero_level,
            duration_ticks: rule.duration,
        };
        if let Some(mut old) = refresh {
            // 04 #64131..36: 043E allocates another declaration, while
            // 0443 and the four increments still address #48404. At the
            // same level (#90578) the declaration alone renews the timer.
            let events = &mut self.state.pending_item_events;
            events.push(application.into());
            if old.level != hero_level {
                let levels = f32::from(hero_level) - f32::from(old.level);
                let values = rule.steps().map(|step| step * levels);
                Rule::apply_delta(hero, held.kind, values);
                *old.aral_shield.get_or_insert(0.) += values[3];
                events.push(
                    ItemEvent::InfusionModifiers {
                        actor: hero_id,
                        effect: old.effect,
                        kind: held.kind,
                        refund: false,
                        values,
                    }
                    .into(),
                );
                events.push(
                    ItemEvent::InfusionLevel {
                        actor: hero_id,
                        effect: old.effect,
                        level: hero_level,
                    }
                    .into(),
                );
            }
            hero.item_stats.infusion = Some(Active {
                until,
                level: hero_level,
                ..old
            });
            self.refresh_aral_shield(index);
            return Ok(());
        }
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
        let mut active = Active {
            effect,
            kind: held.kind,
            level: hero_level,
            until,
            aral_shield: None,
        };
        if let Some((old, d)) = removed_old {
            if !aral {
                emit_infusion_deltas(hero_id, old.kind, d, &mut self.state.pending_item_events);
            } else if old.until <= self.state.tick {
                self.state
                    .shop
                    .infusion(old.kind)
                    .expect("active rule")
                    .emit_aral(
                        hero_id,
                        old,
                        false,
                        old.aral_shield.unwrap_or(0.),
                        &mut self.state.pending_item_events,
                    );
            }
        }
        if aral {
            let previous = hero
                .item_stats
                .infusion
                .filter(|old| old.until > self.state.tick)
                .and_then(|old| old.aral_shield)
                .unwrap_or(0.);
            active.aral_shield = Some(rule.emit_aral(
                hero_id,
                active,
                true,
                previous,
                &mut self.state.pending_item_events,
            ));
        } else {
            emit_infusion_deltas(
                hero_id,
                held.kind,
                added_new,
                &mut self.state.pending_item_events,
            );
        }
        self.state.pending_item_events.push(application.into());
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
            // 04 #72845..67 grants weapon before cancelling crystal and
            // removing both of its accumulated modifier groups.
            if aral {
                active.aral_shield = Some(
                    self.state
                        .shop
                        .infusion(old.kind)
                        .expect("active rule")
                        .emit_aral(
                            hero_id,
                            old,
                            false,
                            active.aral_shield.unwrap_or(0.),
                            &mut self.state.pending_item_events,
                        ),
                );
            }
        }
        hero.item_stats.infusion = Some(active);
        self.refresh_aral_shield(index);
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
    fn aral_shield_keeps_the_template_component_across_level_upgrade_sale_and_expiry() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::new(4, 6);
        world.use_six_human_roster().unwrap();
        world.select_hero(0, "Varya", data).unwrap();
        world.use_aral_lane().unwrap();
        world.shop.enable_all_store_for_test();
        world.entities.set_gold(0, 10_000);
        let check = |w: &World, level: u8, bonus: f32| {
            assert_eq!(w.entities.level(0), level);
            let base = 3.182_f32.mul_add(f32::from(level - 1), 20.);
            assert_eq!(w.entities[0].stats.shield, base + bonus);
            let layers = w.hero_stat_layers(0);
            assert_eq!((layers.shield, layers.shield_bonus), (base, bonus));
        };
        check(&world, 4, 0.);
        world.purchase(1, LightShield).unwrap();
        check(&world, 4, 25.);
        for level in 4..11 {
            let xp = world.native_xp_required(level).unwrap();
            world.award_mode_pace(0, xp);
            check(&world, level + 1, 25.);
        }
        let item = world.purchase(1, KineticShield).unwrap().granted;
        check(&world, 11, 55.);
        world.sell_item(1, item.instance).unwrap();
        check(&world, 11, 0.);
        let xp = world.native_xp_required(11).unwrap();
        world.award_mode_pace(0, xp);
        let potion = world.purchase(1, CrystalInfusion).unwrap().granted;
        world.consume_infusion(0, potion.instance).unwrap();
        // 04 #91692, #91696, #91700. Same level and infusion scale.
        check(&world, 12, 10. + 9.090_909 + 0.909_090_94);
        let active = world.entities[0].item_stats.infusion.unwrap();
        world.tick = active.until - 1;
        world.step();
        check(&world, 12, 0.);
    }

    #[test]
    fn aral_renewal_extends_the_initial_effect_without_stacking_or_automatic_growth() {
        let mut world = World::new(4, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.entities.set_gold(0, 5000);
        let use_crystal = |world: &mut World| {
            let instance = world.purchase(1, CrystalInfusion).unwrap().granted.instance;
            world
                .command(1, Command::ConsumeInfusion { instance })
                .unwrap();
            world.step()
        };
        world.entities.set_level(0, 10);
        use_crystal(&mut world);
        let original = world.entities[0].item_stats.infusion.unwrap();
        let bonus = world.entities[0].item_stats.crystal;
        world.entities.set_level(0, 11);
        world.step();
        assert_eq!(world.entities[0].item_stats.crystal, bonus);
        world.tick = 107 * TICK_HZ;
        use_crystal(&mut world);
        let stronger = world.entities[0].item_stats.infusion.unwrap();
        assert_eq!((stronger.level, stronger.effect), (11, original.effect));
        assert_eq!(stronger.until, 257 * TICK_HZ);
        let bonus = world.entities[0].item_stats.crystal;
        assert!((bonus - (30. + 300. / 11.)).abs() < 1e-5);
        world.tick = original.until;
        world.step();
        assert_eq!(world.entities[0].item_stats.crystal, bonus);
        let refresh = use_crystal(&mut world);
        assert!(!refresh.iter().any(|event| matches!(
            event,
            Event::Item(
                ItemEvent::InfusionModifiers { .. }
                    | ItemEvent::InfusionReplaced { .. }
                    | ItemEvent::InfusionLevel { .. }
            )
        )));
        let renewed = world.entities[0].item_stats.infusion.unwrap();
        assert_eq!(renewed.effect, original.effect);
        assert!(renewed.until > stronger.until);
        assert_eq!(world.entities[0].item_stats.crystal, bonus);
        world.tick = renewed.until - 1;
        let refunds = world
            .step()
            .into_iter()
            .filter_map(|event| match event {
                Event::Item(ItemEvent::InfusionModifiers {
                    effect,
                    refund: true,
                    ..
                }) => Some(effect),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(refunds, [original.effect; 2]);
        assert!(world.entities[0].item_stats.infusion.is_none());
        assert!(world.entities[0].item_stats.crystal.abs() < 1e-5);
    }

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
