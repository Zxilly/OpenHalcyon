use super::shop::{BasicItem::*, Shop, mitigated, seconds_to_ticks};
use crate::CombatEvent;
use crate::Command;
use crate::Entity;
use crate::Event;
use crate::ItemStats;
use crate::Kind;
use crate::NativeItemStat;
use crate::Room;
use crate::TICK_HZ;
use crate::ecs::progression::ImpactSpan;
use crate::ecs::rules::Layout;
use crate::ecs::score::DamageSchool;
use crate::{AttackItem, AttackItemChange, AttackItemState, BasicItem, ItemEvent};
use halcyon_data::EntityTemplate;
use halcyon_data::items::{ItemCatalog, ItemTuning};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct Rules {
    interval: u64,
    bow_base: f32,
    bow_ratio: f32,
    bow_pierce: f32,
    current: f32,
    book: f32,
    needle: f32,
    mask: f32,
    melee_heal: f32,
    ranged_heal: f32,
}
impl Default for Rules {
    fn default() -> Self {
        Self {
            interval: 6 * TICK_HZ,
            bow_base: 100.,
            bow_ratio: 1.,
            bow_pierce: 0.3,
            current: 0.5,
            book: 0.05,
            needle: 0.1,
            mask: 0.15,
            melee_heal: 30.,
            ranged_heal: 10.,
        }
    }
}
impl Rules {
    pub(crate) fn load(catalog: Option<&ItemCatalog>) -> Self {
        let Some(catalog) = catalog else {
            return Self::default();
        };
        let value = |item: BasicItem, key: ItemTuning| {
            catalog
                .item(item.definition().name)
                .and_then(|r| r.passive_value(key.key()))
                .filter(|v| v.is_finite() && *v >= 0.)
                .unwrap_or_default()
        };
        use ItemTuning::*;
        Self {
            interval: seconds_to_ticks(value(TensionBow, ProcTime)).unwrap_or(0),
            bow_base: value(TensionBow, Damage),
            bow_ratio: value(TensionBow, BonusWeaponRatio),
            bow_pierce: value(TensionBow, ArmorPen).min(1.),
            current: value(AlternatingCurrent, Ratio),
            book: value(BookOfEulogies, Vamp),
            needle: value(BarbedNeedle, Vamp),
            mask: value(SerpentMask, OmniVamp),
            melee_heal: value(BookOfEulogies, HealMelee),
            ranged_heal: value(BookOfEulogies, HealRanged),
        }
    }
}

#[derive(Default, Clone, Copy, Debug, Serialize)]
pub(crate) struct Equipped {
    bow: bool,
    bow_ready: u64,
    current: bool,
    alternate: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_instance: Option<u32>,
    vamp: f32,
    book: bool,
    // Rebuilt from the inventory. Adding a cached dispatch bit must not
    // change the serialized simulation state of an unequipped actor.
    #[serde(skip)]
    on_hit: bool,
}

impl ItemStats {
    pub(crate) fn attack_vamp(&self) -> f32 {
        self.attack_passives.vamp
    }

    pub(crate) fn has_attack_passives(&self) -> bool {
        let p = &self.attack_passives;
        p.bow || p.current || p.book || p.on_hit
    }
}
pub(crate) fn refresh(hero: &mut Entity, shop: &Shop) {
    let rules = &shop.attacks;
    let mut pierce = 0.0_f32;
    let prev = hero.item_stats.attack_passives;
    let mut equipped = Equipped {
        bow_ready: prev.bow_ready,
        ..Default::default()
    };
    for item in &hero.inventory {
        let candidate = if item.kind == TensionBow {
            rules.bow_pierce
        } else {
            shop.offers[item.kind as usize]
                .bonuses
                .iter()
                .filter(|(s, _)| *s == NativeItemStat::ArmorPierce)
                .map(|(_, v)| *v)
                .sum()
        };
        pierce = pierce.max(candidate);
        match item.kind {
            // The first attack can land before either participant has a
            // runtime row. In particular a freshly bought Banner must proc
            // against an untouched neutral, not only against equipped heroes.
            StormguardBanner | Stormcrown | Bonesaw | Spellsword | TornadoTrigger | Aftershock => {
                equipped.on_hit = true;
            }
            TensionBow => equipped.bow = true,
            AlternatingCurrent => {
                equipped.current = true;
                equipped.alternate = prev.alternate;
                equipped.current_instance = prev.current_instance;
            }
            BookOfEulogies | BarbedNeedle | SerpentMask | PoisonedShiv => {
                equipped.book = true;
                equipped.vamp = equipped.vamp.max(match item.kind {
                    BookOfEulogies => rules.book,
                    BarbedNeedle | PoisonedShiv => rules.needle,
                    _ => rules.mask,
                });
            }
            _ => {}
        }
    }
    hero.item_stats.armor_pierce = pierce;
    hero.item_stats.attack_passives = equipped;
}

impl Room<'_> {
    pub fn aral_attack_items(
        &self,
        actor: u32,
    ) -> impl Iterator<Item = AttackItemChange> + Clone + '_ {
        self.index(actor).into_iter().flat_map(move |i| {
            let rt = self.entities.item_runtime(i);
            let tick = self.state.tick;
            let stormcrown = rt.filter(|rt| rt.stormguard_ready > tick).and_then(|rt| {
                Some(AttackItemChange {
                    actor,
                    item: AttackItem::Stormcrown,
                    instance: rt.stormcrown_effect?,
                    state: AttackItemState::Cooldown {
                        remaining_ticks: rt.stormguard_ready - tick,
                    },
                })
            });
            let aftershock = rt.and_then(|rt| {
                let instance = rt.aftershock_effect?;
                let state = if rt.aftershock_armed_until > tick {
                    AttackItemState::Armed
                } else if rt.aftershock_ready > tick {
                    AttackItemState::Cooldown {
                        remaining_ticks: rt.aftershock_ready - tick,
                    }
                } else {
                    return None;
                };
                Some(AttackItemChange {
                    actor,
                    item: AttackItem::Aftershock,
                    instance,
                    state,
                })
            });
            [
                (
                    AttackItem::AlternatingCurrent,
                    self.entities[i].item_stats.attack_passives.current_instance,
                ),
                (AttackItem::PoisonedShiv, rt.and_then(|rt| rt.shiv_effect)),
            ]
            .into_iter()
            .filter_map(move |(item, instance)| {
                Some(AttackItemChange {
                    actor,
                    item,
                    instance: instance?,
                    state: AttackItemState::Armed,
                })
            })
            .chain(aftershock)
            .chain(stormcrown)
        })
    }

    /// Both variants spend their shared cooldown before the child hit.
    /// In ARAL #69946..51 the true hit and its heal precede 334, then
    /// the regular attack pays its lifesteal.
    pub(super) fn stormguard_component(
        &mut self,
        index: usize,
        target: usize,
        item: BasicItem,
        output: &mut ImpactSpan<'_>,
    ) {
        let tick = self.state.tick;
        if self.entities.hp(target) <= 0.
            || self
                .entities
                .item_runtime(index)
                .is_some_and(|rt| tick < rt.stormguard_ready)
        {
            return;
        }
        let rules = self.state.shop.effect_rules.passive;
        let owner = &self.entities[index];
        let (actor, team) = (owner.id, owner.team);
        let victim = self.entities[target].id;
        let victim_kind = self.entities[target].kind;
        let level = f32::from(self.entities.level(index).clamp(1, 12) - 1);
        let (base, per_lvl, cd) = if item == BasicItem::Stormcrown {
            (
                rules.stormcrown_base,
                rules.stormcrown_per_level,
                rules.stormcrown_cooldown,
            )
        } else {
            (
                rules.stormguard_base,
                rules.stormguard_per_level,
                rules.stormguard_cooldown,
            )
        };
        let mult = if victim_kind == Kind::Neutral {
            1.
        } else {
            rules.stormcrown_non_jungle_mult
        };
        let dmg = (base + level * per_lvl) * mult;

        let marker = if self.is_aral_lane() && victim_kind != Kind::Neutral {
            let instance = self.state.next_id;
            let Some(next) = instance.checked_add(1) else {
                return;
            };
            self.state.next_id = next;
            let change = AttackItemChange {
                actor,
                item: AttackItem::Stormcrown,
                instance,
                state: AttackItemState::Cooldown {
                    remaining_ticks: cd,
                },
            };
            output.before(ItemEvent::AttackItem {
                change,
                camera: None,
            });
            self.entities
                .item_runtime_or_insert(index)
                .stormcrown_effect = Some(instance);
            ItemEvent::AttackItem {
                change: AttackItemChange {
                    state: AttackItemState::Spent {
                        target: victim,
                        hit_effect: Some(instance),
                    },
                    ..change
                },
                camera: None,
            }
        } else {
            ItemEvent::ItemCooldownUpdated {
                actor,
                key: super::actives::STORMGUARD_COOLDOWN_KEY,
                remaining_seconds: cd as f32 / TICK_HZ as f32,
            }
        };
        self.entities.item_runtime_or_insert(index).stormguard_ready = tick + cd;
        self.hurt_attached_item(
            actor,
            team,
            target,
            dmg,
            (DamageSchool::True, crate::ImpactEffect::StormguardHit),
            output,
        );
        output.tail().push(marker.into());
    }

    /// ARAL 08 #34007..39. A cast that deals an immediate basic hit
    /// grants 272 before the hit. The grant has no client-side timer.
    pub(crate) fn arm_aral_aftershock(&mut self, index: usize) {
        if !self.is_aral_lane()
            || self.entities.hp(index) <= 0.
            || !self.entities[index].has_item(Aftershock)
            || self.entities.item_runtime(index).is_some_and(|rt| {
                self.state.tick < rt.aftershock_ready || self.state.tick < rt.aftershock_armed_until
            })
        {
            return;
        }
        let instance = self.state.next_id;
        let Some(next) = instance.checked_add(1) else {
            return;
        };
        self.state.next_id = next;
        let rt = self.entities.item_runtime_or_insert(index);
        rt.aftershock_armed_until = u64::MAX;
        rt.aftershock_effect = Some(instance);
        self.state.pending_item_events.push(
            ItemEvent::AttackItem {
                change: AttackItemChange {
                    actor: self.entities[index].id,
                    item: AttackItem::Aftershock,
                    instance,
                    state: AttackItemState::Armed,
                },
                camera: None,
            }
            .into(),
        );
    }

    fn aftershock(
        &mut self,
        index: usize,
        target: usize,
        start: usize,
        output: &mut ImpactSpan<'_>,
    ) {
        let impacted = output.has_impact();
        let tick = self.state.tick;
        let Some(rt) = self.entities.item_runtime(index) else {
            return;
        };
        if tick >= rt.aftershock_armed_until
            || tick < rt.aftershock_ready
            || self.entities.hp(target) <= 0.
            || !self.entities[index].has_item(Aftershock)
        {
            return;
        }
        let actor = self.entities[index].id;
        let team = self.entities[index].team;
        let victim = self.entities[target].id;
        let rules = self.state.shop.effect_rules.passive;
        let aral = self.is_aral_lane();
        let pending = if aral {
            if self.entities[target].team == team || !impacted {
                return;
            }
            let Some(instance) = rt.aftershock_effect else {
                return;
            };
            let hit = self.state.next_id;
            let Some(next) = hit.checked_add(1) else {
                return;
            };
            self.state.next_id = next;
            let change = AttackItemChange {
                actor,
                instance,
                item: AttackItem::Aftershock,
                state: AttackItemState::Cooldown {
                    remaining_ticks: rules.aftershock_cooldown,
                },
            };
            // ARAL 08 #41589..96. Both sets are visible to an opposing
            // seat. The weapon hit, bonus and cancellation fall between.
            output.before_action(
                start,
                ItemEvent::AttackItem {
                    change,
                    camera: None,
                },
            );
            Some((change, hit))
        } else {
            None
        };
        let events = output.tail();
        let mut raw = self.entities.max_hp(target) * rules.aftershock_pct_max_hp;
        if self.entities[target].kind != Kind::Hero {
            raw = raw.min(rules.aftershock_non_hero_cap);
        }
        let shield = self.entities[target].stats.shield;
        let pierce = self.entities[index].item_stats.shield_pierce;
        let rt = self.entities.item_runtime_or_insert(index);
        rt.aftershock_armed_until = 0;
        rt.aftershock_ready = tick + rules.aftershock_cooldown;
        let before = self.entities.hp(target);
        let effect = if aral {
            crate::ImpactEffect::Aftershock
        } else {
            crate::ImpactEffect::Standard
        };
        self.hurt_item_with_effect(
            actor,
            team,
            target,
            mitigated(raw, shield, pierce),
            (DamageSchool::Crystal, effect),
            events,
        );
        let dealt = (before - self.entities.hp(target)).max(0.);
        if dealt > 0. {
            // ARAL 08 #33527..29 and #34032..34. Both 118.477
            // crystal hits restore exactly 29.61925 to Blackfeather.
            const ARAL_VAMP: f32 = 0.25;
            let vamp = if aral {
                ARAL_VAMP
            } else {
                rules.aftershock_vamp
            };
            self.heal_with_kind(
                actor,
                index,
                dealt * vamp,
                crate::HealKind::Lifesteal,
                events,
            );
        }
        if let Some((change, hit)) = pending {
            let spent = AttackItemChange {
                state: AttackItemState::Spent {
                    target: victim,
                    hit_effect: Some(hit),
                },
                ..change
            };
            for change in [spent, change] {
                events.push(
                    ItemEvent::AttackItem {
                        change,
                        camera: None,
                    }
                    .into(),
                );
            }
        }
    }

    pub(super) fn clear_attack_items(&mut self, index: usize) {
        if !self.is_aral_lane() {
            return;
        }
        self.entities[index]
            .item_stats
            .attack_passives
            .current_instance = None;
        if let Some(rt) = self.entities.item_runtime_mut(index) {
            rt.shiv_hits = 0;
            rt.shiv_effect = None;
        }
    }

    pub(super) fn shiv_payload(
        &mut self,
        index: usize,
        target: usize,
        spent: bool,
        output: &mut ImpactSpan<'_>,
    ) {
        let actor = self.entities[index].id;
        let target = self.entities[target].id;
        let (instance, state) = if spent {
            let Some(instance) = self
                .entities
                .item_runtime_or_insert(index)
                .shiv_effect
                .take()
            else {
                return;
            };
            (
                instance,
                AttackItemState::Spent {
                    target,
                    hit_effect: None,
                },
            )
        } else {
            let instance = self.state.next_id;
            let Some(next) = instance.checked_add(1) else {
                return;
            };
            self.state.next_id = next;
            self.entities.item_runtime_or_insert(index).shiv_effect = Some(instance);
            (instance, AttackItemState::Armed)
        };
        // 04 #91438..39 and #91476..80. The first hit arms 310
        // immediately after weapon damage. Its matching cancellation
        // follows 29, including both recovery changes when present.
        output.after(ItemEvent::AttackItem {
            change: AttackItemChange {
                actor,
                item: AttackItem::PoisonedShiv,
                instance,
                state,
            },
            camera: None,
        });
    }

    /// Every one of the 50 ARAL 00 chain primaries after the purchase
    /// advances the attack counter. Secondary beams do not count.
    pub(crate) fn aral_current_chain(
        &mut self,
        index: usize,
        target: u32,
        events: &mut Vec<Event>,
    ) {
        if self.is_aral_lane() && self.entities[index].item_stats.attack_passives.current {
            self.aral_current_contact(index, target, self.index(target), events);
        }
    }

    fn aral_current_contact(
        &mut self,
        index: usize,
        target: u32,
        victim: Option<usize>,
        events: &mut Vec<Event>,
    ) {
        let team = self.entities[index].team;
        if self.entities.hp(index) <= 0.
            || victim.is_some_and(|i| {
                let e = &self.entities[i];
                e.team == team || self.entities.hp(i) > 0. && self.structure_protected(e)
            })
        {
            return;
        }
        let Some(change) = self.alternating_current(index, target) else {
            return;
        };
        // ARAL 00 #94717, #96118 and #98578. A chain can land after
        // the primary's death. It still spends 297 and presents 298.
        if matches!(change.state, AttackItemState::Spent { .. })
            && let Some(i) = victim
            && self.entities.hp(i) > 0.
        {
            let hero = &self.entities[index];
            let amount = mitigated(
                self.state.shop.attacks.current * hero.item_stats.crystal,
                self.entities[i].stats.shield,
                hero.item_stats.shield_pierce,
            );
            if amount > 0. {
                self.hurt_item_with_effect(
                    change.actor,
                    team,
                    i,
                    amount,
                    (
                        DamageSchool::Crystal,
                        crate::ImpactEffect::AlternatingCurrent,
                    ),
                    events,
                );
            }
        }
        events.push(
            ItemEvent::AttackItem {
                change,
                camera: None,
            }
            .into(),
        );
    }

    /// First impact grants a permanent 297. The next removes that exact ID
    /// after showing 298 on the recipient, including a one-HP camera hit.
    pub(super) fn alternating_current(
        &mut self,
        index: usize,
        target: u32,
    ) -> Option<AttackItemChange> {
        if !self.is_aral_lane() || !self.entities[index].item_stats.attack_passives.current {
            return None;
        }
        let id = self.state.next_id;
        self.state.next_id = id.checked_add(1)?;
        let active = &mut self.entities[index]
            .item_stats
            .attack_passives
            .current_instance;
        let (instance, state) = if let Some(armed) = active.take() {
            (
                armed,
                AttackItemState::Spent {
                    target,
                    hit_effect: Some(id),
                },
            )
        } else {
            *active = Some(id);
            (id, AttackItemState::Armed)
        };
        Some(AttackItemChange {
            actor: self.entities[index].id,
            item: AttackItem::AlternatingCurrent,
            instance,
            state,
        })
    }

    fn book_last_hit_amount(&self, attacker: usize) -> f32 {
        let rules = &self.state.shop.attacks;
        if !self.entities[attacker].item_stats.attack_passives.book {
            0.
        } else if self.uses_ranged_basic(attacker) {
            rules.ranged_heal
        } else {
            rules.melee_heal
        }
    }

    /// ARAL 01 #10552, 02 #12154, 04 #91473. The flat Book heal has its own
    /// source and precedes the killing strike and its percentage vamp.
    pub(crate) fn heal_aral_book_last_hit(&mut self, attacker: usize, events: &mut Vec<Event>) {
        let amount = self.book_last_hit_amount(attacker);
        if amount > 0. {
            self.heal_with_kind(
                self.entities[attacker].id,
                attacker,
                amount,
                crate::HealKind::Equipment(crate::EquipmentHeal::LastHit),
                events,
            );
        }
    }

    fn retarget_idris_after_last_hit(&mut self, i: usize, victim: usize, events: &mut Vec<Event>) {
        let hero = &self.entities[i];
        if !matches!(self.layout, Layout::Aral { .. })
            || hero.bot
            || hero.type_id != EntityTemplate::Idris.as_raw()
            || self.entities.attack_target(i) != Some(self.entities[victim].id)
            || !EntityTemplate::from_raw(self.entities[victim].type_id)
                .is_some_and(EntityTemplate::is_aral_lane_minion)
        {
            return;
        }
        let hero_pos = self.entities.position(i);
        // The original priority between competing targets is unknown.
        let mut candidates = self.entities.iter().enumerate().filter(|&(oi, other)| {
            self.entities.hp(oi) > 0.
                && other.team != hero.team
                && hero_pos.dist(self.entities.position(oi)) <= hero.stats.range
                && self.visible_index(hero.team, oi)
                && self.combat_clear(hero.kind, hero_pos, other.kind, self.entities.position(oi))
        });
        let Some((_, next)) = candidates.next() else {
            return;
        };
        if candidates.next().is_some()
            || !(next.kind == Kind::Hero
                || EntityTemplate::from_raw(next.type_id)
                    .is_some_and(EntityTemplate::is_aral_lane_minion))
        {
            return;
        }
        let (actor, target) = (hero.id, next.id);
        self.entities.set_order(i, Command::Attack(target));
        self.entities.combat_clock_mut(i).winding = None;
        events.push(
            CombatEvent::BasicTargetChanged {
                actor,
                target: Some(target),
            }
            .into(),
        );
    }

    #[cfg(test)]
    pub(crate) fn basic_hit(
        &mut self,
        source: u32,
        team: u8,
        target: usize,
        damage: f32,
        school: DamageSchool,
        events: &mut Vec<Event>,
    ) {
        self.basic_hit_with_critical(source, team, target, damage, (school, false), events);
    }

    pub(crate) fn basic_hit_with_critical<'e>(
        &mut self,
        source: u32,
        team: u8,
        target: usize,
        damage: f32,
        attack: impl Into<crate::ecs::progression::AttackDamage>,
        events: &'e mut Vec<Event>,
    ) -> ImpactSpan<'e> {
        let attack = attack.into();
        if self.entities.hp(target) <= 0. {
            return ImpactSpan::new(events);
        }
        let victim = &self.entities[target];
        let kind = victim.kind;
        let living_mob_or_hero = matches!(kind, Kind::Hero | Kind::Neutral | Kind::Minion);
        let owner = self.index(source).filter(|&i| {
            self.entities[i].kind == Kind::Hero
                && self.entities.hp(i) > 0.
                && matches!(
                    kind,
                    Kind::Hero
                        | Kind::Neutral
                        | Kind::Minion
                        | Kind::Tower
                        | Kind::Armory
                        | Kind::Crystal
                )
        });
        let Some(i) = owner else {
            return self.hurt_basic_with_critical(source, team, target, damage, attack, events);
        };
        let armor = crate::items::actives::armor_with_shred(
            victim,
            self.entities.item_runtime(target),
            self.state.tick,
        );
        let shield = victim.stats.shield;
        let target_id = victim.id;
        let aral = self.is_aral_lane();
        let heal = if !aral && matches!(kind, Kind::Neutral | Kind::Minion) {
            self.book_last_hit_amount(i)
        } else {
            0.
        };
        let hero = &mut self.entities[i];
        let r = self.state.shop.attacks;
        let passive = &mut hero.item_stats.attack_passives;
        let bonus_weapon = if living_mob_or_hero
            && passive.bow
            && r.interval > 0
            && self.state.tick >= passive.bow_ready
        {
            passive.bow_ready = self.state.tick + r.interval;
            mitigated(
                r.bow_base + r.bow_ratio * hero.item_stats.bonus_weapon,
                armor,
                hero.item_stats.armor_pierce,
            )
        } else {
            0.
        };
        let crystal = if !aral && living_mob_or_hero && passive.current {
            passive.alternate = !passive.alternate;
            if passive.alternate {
                0.
            } else {
                mitigated(
                    r.current * hero.item_stats.crystal,
                    shield,
                    hero.item_stats.shield_pierce,
                )
            }
        } else {
            0.
        };
        let bloodsong = hero.type_id == halcyon_data::EntityTemplate::Glaive.as_raw();
        let vamp = if aral { 0. } else { passive.vamp };
        let start = events.len();
        // ARAL 00 #37264..67. The bonus crystal hit precedes the
        // marker/cancellation pair and the normal weapon component.
        if aral && passive.current {
            self.aral_current_contact(i, target_id, Some(target), events);
        }
        // Legacy basic vamp measures the net health change, including any
        // Julia's Gift paid inside mitigation. ARAL samples each receipt
        // separately in vamp::aral_impact.
        let hp = self.entities.hp(target);
        let mut impact =
            self.hurt_basic_with_critical(source, team, target, damage, attack, events);
        let primary_weapon_loss = if matches!(attack.school, DamageSchool::Weapon) {
            (hp - self.entities.hp(target)).max(0.)
        } else {
            0.
        };
        let serpent_extra =
            super::basic::resolve(self, i, target, primary_weapon_loss, &mut impact);
        self.aftershock(i, target, start, &mut impact);
        let events = impact.tail();
        let mut weapon_loss = primary_weapon_loss;
        if bonus_weapon > 0. && self.entities.hp(target) > 0. {
            let before = self.entities.hp(target);
            self.hurt_item(
                source,
                team,
                target,
                bonus_weapon,
                DamageSchool::Weapon,
                events,
            );
            weapon_loss += (before - self.entities.hp(target)).max(0.);
        }
        if crystal > 0. && self.entities.hp(target) > 0. {
            self.hurt_item(source, team, target, crystal, DamageSchool::Crystal, events);
        }
        if self.entities.hp(target) <= 0. && kind == Kind::Minion {
            self.retarget_idris_after_last_hit(i, target, events);
        }
        let restoration = if living_mob_or_hero {
            // Bloodsong combines the passive and item rates for the primary hit.
            (if bloodsong {
                weapon_loss - primary_weapon_loss
            } else {
                weapon_loss
            }) * vamp
                + serpent_extra
                + if self.entities.hp(target) <= 0. {
                    heal
                } else {
                    0.
                }
        } else {
            0.
        };
        if restoration > 0. {
            let kind = if bloodsong && heal > 0. && self.entities.hp(target) <= 0. {
                crate::HealKind::Item
            } else {
                crate::HealKind::Lifesteal
            };
            self.heal_with_kind(source, i, restoration, kind, events);
        }
        impact
    }
}

#[cfg(test)]
mod tests {
    use crate::CombatEvent;

    use super::*;
    use crate::World;
    fn encounter() -> World {
        let mut w = World::new(3, 2);
        w.use_catalog_store(halcyon_data::items::StoreSettings::Five);
        w.entities.set_gold(0, 25000);
        {
            let mut v = w.entities.vitals(1);
            v.hp = 5000.;
            v.max_hp = 5000.;
            w.entities.set_vitals(1, v);
        }
        w.entities[1].stats.armor = 0.;
        w.entities[1].stats.shield = 0.;
        w
    }
    fn rise_banner_encounter(hero: Option<&str>) -> (World, u32) {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(28, 10, data).unwrap();
        if let Some(hero) = hero {
            world.select_hero(0, hero, data).unwrap();
        }
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        world.set_external_bot_driver(true);
        world.purchase(1, StormguardBanner).unwrap();
        let neutral = world.spawn_with_stats(
            2,
            Kind::Neutral,
            world.stats[5],
            world.entities.position(0),
            false,
        );
        world.tick = 15 * TICK_HZ;
        (world, neutral)
    }

    fn neutral_hits(
        events: &[Event],
        neutral: u32,
    ) -> impl Iterator<Item = (crate::ImpactEffect, f32)> {
        events.iter().filter_map(move |event| match *event {
            Event::Combat(CombatEvent::Damage {
                source: 1,
                target,
                effect,
                amount,
                ..
            }) if target == neutral => Some((effect, amount)),
            _ => None,
        })
    }

    #[test]
    fn rise_banner_stays_ready_until_a_jungle_contact() {
        let (mut world, neutral) = rise_banner_encounter(Some("Inara"));
        let mut events = Vec::new();
        for kind in [Kind::Hero, Kind::Minion, Kind::Tower] {
            world.entities[5].kind = kind;
            world.basic_hit(1, 0, 5, 80., DamageSchool::Weapon, &mut events);
            assert_eq!(world.hero_item_wire_slots(0)[2].cooldown_remaining, 0.);
        }
        assert!(!events.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::Damage {
                effect: crate::ImpactEffect::StormguardHit,
                ..
            }) | Event::Item(ItemEvent::ItemCooldownUpdated {
                key: super::super::actives::STORMGUARD_COOLDOWN_KEY,
                ..
            })
        )));
        let victim = world.index(neutral).unwrap();
        world.entities.set_hp(victim, 1000.);
        world.basic_hit(1, 0, victim, 80., DamageSchool::Weapon, &mut events);
        assert!(
            neutral_hits(&events, neutral)
                .any(|hit| hit == (crate::ImpactEffect::StormguardHit, 250.))
        );
        assert_eq!(world.hero_item_wire_slots(0)[2].cooldown_remaining, 6.);
    }

    #[test]
    fn rise_first_basic_on_untouched_neutral_triggers_banner_without_prior_combat() {
        let (mut world, neutral) = rise_banner_encounter(None);
        let victim = world.index(neutral).unwrap();
        assert!(world.entities.item_runtime(0).is_none());
        assert!(world.entities.item_runtime(victim).is_none());
        world.command(1, Command::Attack(neutral)).unwrap();
        for _ in 0..2 * TICK_HZ {
            let events = world.step();
            let mut hits = neutral_hits(&events, neutral);
            if let Some((first, _)) = hits.next() {
                assert_eq!(first, crate::ImpactEffect::Standard);
                assert_eq!(
                    hits.next(),
                    Some((crate::ImpactEffect::StormguardHit, 250.))
                );
                return;
            }
        }
        panic!("no basic strike against the neutral");
    }

    #[test]
    fn rise_jawbreaker_third_hit_precedes_a_ready_stormguard_banner() {
        use crate::{AbilitySlot, CastTarget, ImpactEffect};
        // Solo c65272bb at 75.251 s: the third punch against neutral 9205
        // and the Banner hit share a tick. Their 041E words are 000f, 0001.
        let (mut world, neutral) = rise_banner_encounter(Some("Tony"));
        let victim = world.index(neutral).unwrap();
        world.entities.set_max_hp(victim, 4000.);
        world.entities.set_hp(victim, 4000.);
        world.entities.set_ability_ranks(0, [1, 0, 0]);
        world.entities.item_runtime_or_insert(0).stormguard_ready = world.tick + 6 * TICK_HZ;
        world
            .kit_execute_release(0, AbilitySlot::A, 1, CastTarget::SelfCast, &mut Vec::new())
            .unwrap();
        world.command(1, Command::Attack(neutral)).unwrap();
        let mut punches = 0;
        for _ in 0..4 * TICK_HZ {
            let events = world.step();
            let mut hits = neutral_hits(&events, neutral);
            if let Some((first, _)) = hits.next() {
                punches += 1;
                if punches == 3 {
                    assert_eq!(first, ImpactEffect::TonyFinalPunch);
                    assert_eq!(hits.next(), Some((ImpactEffect::StormguardHit, 250.)));
                    assert_eq!(hits.next(), None);
                    return;
                }
                assert_eq!(first, ImpactEffect::Standard);
                assert_eq!(hits.next(), None);
                if punches == 2 {
                    // Arrange the passive to come off cooldown before punch three.
                    world.entities.item_runtime_or_insert(0).stormguard_ready = world.tick + 1;
                }
            }
        }
        panic!("only {punches} punches against the neutral");
    }

    #[test]
    fn idris_basic_last_hit_transfers_only_an_unambiguous_current_lock() {
        for (extra, current, expected) in [
            (false, true, true),
            (true, true, false),
            (false, false, false),
        ] {
            let mut world = World::new(11, 6);
            world.use_six_human_roster().unwrap();
            world.use_aral_lane().unwrap();
            world.tick = 15 * TICK_HZ;
            world.spawn_aral_wave(&mut Vec::new());
            let victim = world
                .entities
                .iter()
                .position(|e| e.kind == Kind::Minion && e.team == 1)
                .unwrap();
            let id = world.entities[victim].id;
            let point = world.entities.position(0);
            world.entities[0].type_id = EntityTemplate::Idris.as_raw();
            world.entities.set_position(victim, point);
            world.entities.set_position(1, point);
            if extra {
                world.entities.set_position(3, point);
            }
            if current {
                world.command(1, Command::Attack(id)).unwrap();
            }
            let mut events = Vec::new();
            world.basic_hit(1, 0, victim, 100000., DamageSchool::Weapon, &mut events);
            assert!(world.entities.hp(victim) <= 0.);
            assert_eq!(
                events.contains(&Event::Combat(CombatEvent::BasicTargetChanged {
                    actor: 1,
                    target: Some(2)
                })),
                expected
            );
            assert_eq!(world.entities.attack_target(0) == Some(2), expected);
        }
    }

    #[test]
    fn aral_aftershock_cast_binds_the_same_grant_to_blackfeathers_ability_hit() {
        use crate::{AbilitySlot, CastTarget, ImpactEffect, Position};
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(280, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Blackfeather", data).unwrap();
        w.use_aral_lane().unwrap();
        w.entities.set_gold(0, 50_000);
        w.purchase(1, Aftershock).unwrap();
        let pos = w.entities.position(0);
        w.entities.set_position(
            1,
            Position {
                x: pos.x + 1.,
                y: pos.y,
            },
        );
        w.entities.set_max_hp(1, 2000.);
        w.entities.set_hp(1, 2000.);
        w.entities[1].stats.shield = 0.;
        w.entities.set_ability_ranks(0, [1, 0, 0]);
        let cast = |target| Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Entity(target),
        };
        assert!(w.command(1, cast(1)).is_err());
        assert_eq!(w.aral_attack_items(1).count(), 0);
        w.command(1, cast(2)).unwrap();
        let mut out = Vec::new();
        for _ in 0..TICK_HZ {
            out.extend(w.step());
            if out.iter().any(|event| {
                matches!(
                    event,
                    Event::Combat(CombatEvent::Damage {
                        effect: ImpactEffect::Aftershock,
                        ..
                    })
                )
            }) {
                break;
            }
        }
        let rows: Vec<_> = out
            .iter()
            .filter_map(|ev| match *ev {
                Event::Item(ItemEvent::AttackItem { change, .. })
                    if change.item == AttackItem::Aftershock =>
                {
                    Some(change)
                }
                _ => None,
            })
            .collect();
        assert_eq!(rows.len(), 4, "{out:?}");
        assert!(
            rows.iter()
                .all(|r| r.actor == 1 && r.instance == rows[0].instance)
        );
        assert_eq!(rows[0].state, AttackItemState::Armed);
        assert_eq!(
            rows[1].state,
            AttackItemState::Cooldown {
                remaining_ticks: TICK_HZ
            }
        );
        assert!(matches!(
            rows[2].state,
            AttackItemState::Spent {
                target: 2,
                hit_effect: Some(_)
            }
        ));
        assert_eq!(rows[1], rows[3]);
        assert!(out.iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::Damage {
                effect: ImpactEffect::Aftershock,
                source: 1,
                target: 2,
                amount: 200.,
                ..
            })
        )));
        w.arm_aral_aftershock(0);
        assert!(matches!(
            w.aral_attack_items(1).next().unwrap().state,
            AttackItemState::Cooldown { .. }
        ));
    }

    #[test]
    fn aral_aftershock_limits_non_heroes_and_rearms_after_cooldown_or_sale() {
        let mut w = World::new(63, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.use_aral_lane().unwrap();
        w.entities.set_gold(0, 50_000);
        let item = w.purchase(1, Aftershock).unwrap().granted;
        w.arm_aral_aftershock(0);
        let first = w.aral_attack_items(1).next().unwrap();
        w.tick += 6 * TICK_HZ;
        w.arm_aral_aftershock(0);
        assert_eq!(w.aral_attack_items(1).next(), Some(first));
        w.entities.set_hp(0, 100.);
        w.entities[1].kind = Kind::Crystal;
        w.entities[1].stats.shield = 0.;
        w.entities.set_max_hp(1, 5000.);
        w.entities.set_hp(1, 5000.);
        let mut events = Vec::new();
        w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut events);
        assert_eq!(w.entities.hp(1), 4690.);
        assert_eq!(w.entities.hp(0), 175.);
        let changes: Vec<_> = events
            .iter()
            .filter(|ev| {
                matches!(
                    ev,
                    Event::Item(ItemEvent::AttackItem { .. })
                        | Event::Combat(CombatEvent::Damage { .. } | CombatEvent::Heal { .. })
                )
            })
            .collect();
        assert!(
            matches!(changes.as_slice(),[
            Event::Item(ItemEvent::AttackItem{change:before,..}),
            Event::Combat(CombatEvent::Damage{amount:10.,..}),
            Event::Combat(CombatEvent::Damage{effect:crate::ImpactEffect::Aftershock,amount:300.,..}),
            Event::Combat(CombatEvent::Heal{amount:75.,..}),
            Event::Item(ItemEvent::AttackItem{change:AttackItemChange{state:AttackItemState::Spent{..},..},..}),
            Event::Item(ItemEvent::AttackItem{change:after,..}),
        ] if before==after && before.instance==first.instance),
            "{changes:?}"
        );
        w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut events);
        assert_eq!(w.entities.hp(1), 4680.);
        w.tick += TICK_HZ / 2;
        assert_eq!(
            w.aral_attack_items(1).next().unwrap().state,
            AttackItemState::Cooldown {
                remaining_ticks: TICK_HZ - TICK_HZ / 2
            }
        );
        w.tick += TICK_HZ;
        assert_eq!(w.aral_attack_items(1).count(), 0);
        w.arm_aral_aftershock(0);
        assert_ne!(
            w.aral_attack_items(1).next().unwrap().instance,
            first.instance
        );
        w.sell_item(1, item.instance).unwrap();
        w.arm_aral_aftershock(0);
        assert_eq!(w.aral_attack_items(1).count(), 0);
        w.purchase(1, Aftershock).unwrap();
        w.arm_aral_aftershock(0);
        crate::items::actives::clear_ephemeral_on_death(&mut w, 0, &mut events);
        assert_eq!(w.aral_attack_items(1).count(), 0);
    }

    #[test]
    fn aral_varya_counts_chain_primary_even_after_lethal_basic_but_not_secondary() {
        use crate::{ImpactEffect, Position};
        for lethal in [false, true] {
            let data = halcyon_data::GameData::builtin();
            let mut w = World::from_data(264, 6, data).unwrap();
            w.use_six_human_roster().unwrap();
            w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            w.select_hero(0, "Varya", data).unwrap();
            w.use_aral_lane().unwrap();
            w.entities.set_gold(0, 50_000);
            w.purchase(1, AlternatingCurrent).unwrap();
            w.entities[0].item_stats.crystal = 100.;
            for (i, x) in [(0, 0.), (1, 2.), (3, 3.)] {
                w.entities.set_position(i, Position { x, y: 4. });
                w.entities[i].stats.shield = 0.;
                w.entities[i].stats.armor = 0.;
            }
            if lethal {
                w.entities.set_hp(1, 1.);
            }
            w.command(1, Command::Attack(2)).unwrap();
            let mut events = Vec::new();
            for _ in 0..2 * TICK_HZ {
                let frame = w.step();
                let contact = frame.iter().any(|event| {
                    matches!(
                        event,
                        Event::Combat(CombatEvent::Damage {
                            source: 1,
                            effect: ImpactEffect::VaryaChainSecondary,
                            ..
                        })
                    )
                });
                events.extend(frame);
                if contact {
                    break;
                }
            }
            let grants: Vec<_> = events
                .iter()
                .enumerate()
                .filter_map(|(at, event)| match *event {
                    Event::Item(ItemEvent::AttackItem { change, .. })
                        if change.item == AttackItem::AlternatingCurrent =>
                    {
                        Some((at, change))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(grants.len(), 2, "{lethal} {events:?}");
            assert_eq!(grants[0].1.state, AttackItemState::Armed);
            assert_eq!(grants[0].1.instance, grants[1].1.instance);
            assert!(matches!(
                grants[1].1.state,
                AttackItemState::Spent {
                    target: 2,
                    hit_effect: Some(_)
                }
            ));
            let damage: Vec<_> = events
                .iter()
                .enumerate()
                .filter_map(|(at, event)| match *event {
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target,
                        amount,
                        effect,
                        ..
                    }) => Some((at, target, amount, effect)),
                    _ => None,
                })
                .collect();
            assert_eq!(damage[0].1, 2);
            assert_eq!(damage.last().unwrap().3, ImpactEffect::VaryaChainSecondary);
            assert!(damage.last().unwrap().0 > grants[1].0);
            if lethal {
                assert_eq!(damage.len(), 2);
            } else {
                assert_eq!(damage[1].3, ImpactEffect::VaryaChainPrimary);
                assert_eq!(
                    (damage[2].2, damage[2].3),
                    (50., ImpactEffect::AlternatingCurrent)
                );
                assert!(damage[2].0 < grants[1].0 && grants[1].0 < damage[3].0);
                assert_eq!((damage[3].1, damage[3].2), (2, 1.));
            }
        }
    }

    #[test]
    fn aral_current_switches_targets_and_fires_before_the_normal_weapon_component() {
        let mut w = World::new(62, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.use_aral_lane().unwrap();
        w.entities.set_gold(0, 50_000);
        let current = w.purchase(1, AlternatingCurrent).unwrap().granted;
        w.entities[0].item_stats.crystal = 100.;
        w.entities[1].kind = Kind::Minion;
        w.entities[3].kind = Kind::Crystal;
        w.entities[3].stats.shield = 0.;
        let mut events = vec![];
        w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut events);
        let armed = w.aral_attack_items(1).next().unwrap();
        assert_eq!(armed.state, AttackItemState::Armed);
        assert!(events.windows(2).any(|pair|matches!(pair,
            [Event::Item(ItemEvent::AttackItem{change,..}), Event::Combat(CombatEvent::Damage{target:2,..})]
                if *change==armed)));
        let before = w.entities.hp(3);
        events.clear();
        w.basic_hit(1, 0, 3, 10., DamageSchool::Weapon, &mut events);
        assert_eq!(w.entities.hp(3), before - 60.);
        let hits: Vec<_> = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Event::Item(ItemEvent::AttackItem { .. })
                        | Event::Combat(CombatEvent::Damage { target: 4, .. })
                )
            })
            .collect();
        assert!(
            matches!(hits.as_slice(),[
            Event::Combat(CombatEvent::Damage{effect:crate::ImpactEffect::AlternatingCurrent,..}),
            Event::Item(ItemEvent::AttackItem{change:AttackItemChange{
                actor:1,instance,state:AttackItemState::Spent{target:4,hit_effect:Some(_)},..
            },..}),
            Event::Combat(CombatEvent::Damage{amount:10.,..})
        ] if *instance == armed.instance),
            "{hits:?}"
        );
        assert_eq!(w.aral_attack_items(1).count(), 0);
        w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut events);
        let next = w.aral_attack_items(1).next().unwrap();
        assert_ne!(armed.instance, next.instance);
        w.sell_item(1, current.instance).unwrap();
        assert_eq!(w.aral_attack_items(1).count(), 0);
        w.purchase(1, AlternatingCurrent).unwrap();
        w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut events);
        assert_eq!(w.aral_attack_items(1).count(), 1);
        crate::items::actives::clear_ephemeral_on_death(&mut w, 0, &mut events);
        assert_eq!(w.aral_attack_items(1).count(), 0);
    }

    #[test]
    fn bow_current_and_vamp_follow_landed_damage_and_ownership() {
        let mut w = encounter();
        w.purchase(1, TensionBow).unwrap();
        w.purchase(1, AlternatingCurrent).unwrap();
        w.purchase(1, BarbedNeedle).unwrap();
        w.purchase(1, BookOfEulogies).unwrap();
        w.entities.set_hp(0, 100.);
        let mut events = vec![];
        w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut events);
        assert_eq!(w.entities.hp(1), 5000. - 165.);
        assert!((w.entities.hp(0) - 116.5).abs() < 0.001);
        assert_eq!(w.entities[0].item_stats.armor_pierce, 0.3);
        w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut events);
        assert_eq!(w.entities.hp(1), 4835. - 32.5);
        assert!((w.entities.hp(0) - 117.5).abs() < 0.001);
        w.tick = 6 * TICK_HZ;
        let barrier_until = w.tick + 20;
        let s = w.entities.status_mut(1);
        s.barrier_until = barrier_until;
        s.barrier = 500.;
        w.entities.sync_shield_state(1, w.tick);
        w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut events);
        assert_eq!(w.entities.hp(1), 4802.5);
        assert_eq!(w.entities.hp(0), 117.5);
    }

    #[test]
    fn sale_removes_bow_and_overkill_restores_only_actual_loss_plus_book_heal() {
        let mut w = encounter();
        let bow = w.purchase(1, TensionBow).unwrap().granted;
        w.purchase(1, BarbedNeedle).unwrap();
        w.sell_item(1, bow.instance).unwrap();
        assert_eq!(w.entities[0].item_stats.armor_pierce, 0.);
        let monster =
            w.spawn_with_stats(1, Kind::Minion, w.stats[4], w.entities.position(0), false);
        let j = w.index(monster).unwrap();
        w.entities.set_hp(j, 5.);
        w.entities.set_hp(0, 100.);
        w.entities[0].stats.range = 6.;
        let mut events = vec![];
        w.basic_hit(1, 0, j, 1000., DamageSchool::Weapon, &mut events);
        assert!(events.iter().any(
            |e| matches!(e,Event::Combat(CombatEvent::Heal{source:1,target:1,amount,..}) if (*amount-10.5).abs()<0.001)
        ));
        let count = events.len();
        w.basic_hit(1, 0, j, 1000., DamageSchool::Weapon, &mut events);
        assert_eq!(events.len(), count);
    }

    #[test]
    fn ranged_projectile_applies_equipment_only_on_impact() {
        for bot in [false, true] {
            let mut w = encounter();
            w.purchase(1, AlternatingCurrent).unwrap();
            w.entities[0].bot = bot;
            w.entities[0].stats.range = 6.;
            let mut pos = w.entities.position(0);
            pos.x += 3.;
            w.entities.set_position(1, pos);
            w.entities.set_order(0, Command::Attack(2));
            w.entities[0].item_stats.attack_passives.alternate = true;
            let clock = w.entities.combat_clock_mut(0);
            clock.winding = Some((0, 2));
            clock.next_attack = 0;
            let mut fired = false;
            let mut proc = false;
            for _ in 0..20 {
                let events = w.step();
                if events.iter().any(|e| {
                    matches!(
                        e,
                        Event::Combat(CombatEvent::Attack {
                            source: 1,
                            target: 2,
                            ..
                        })
                    )
                }) {
                    fired = true;
                    assert!(!proc);
                }
                proc|=events.iter().any(|e|matches!(e,Event::Combat(CombatEvent::Damage{source:1,target:2,amount,..}) if (*amount-22.5).abs()<0.001));
                if proc {
                    break;
                }
            }
            assert!(fired && proc, "bot={bot}");
        }
    }
}
