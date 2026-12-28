//! Rank parameters for modeled releases whose damage block has a single verified role.
use halcyon_data::{
    AbilityParameter, DamageOperand, EntityTemplate, GameData, ModeledTalent, TalentParameter,
    combat_content::Ability,
};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
#[serde(bound(serialize = "[f32; N]: Serialize"))]
pub(crate) struct Damage<const N: usize> {
    ranks: [f32; N],
    crystal: f32,
    weapon: f32,
}
impl<const N: usize> Damage<N> {
    pub(crate) fn named(a: &Ability, operand: DamageOperand) -> Result<Self, String> {
        let label = operand.as_str();
        let block = a
            .damage(label)
            .ok_or_else(|| format!("missing or ambiguous {} damage {label}", a.ability_id))?;
        Ok(Self {
            ranks: block
                .ranks
                .as_slice()
                .try_into()
                .map_err(|_| format!("invalid damage rank table {}", a.ability_id))?,
            crystal: block.cp_ratio,
            weapon: block.wp_ratio,
        })
    }
    pub fn at(&self, rank: usize, crystal: f32, weapon: f32) -> f32 {
        self.ranks[rank] + self.crystal * crystal + self.weapon * weapon
    }
}
pub(crate) fn ranks<const N: usize>(
    a: &Ability,
    parameter: AbilityParameter,
) -> Result<[f32; N], String> {
    let key = parameter.as_str();
    a.variable(key)
        .and_then(|v| v.ranks.as_deref())
        .and_then(|r| r.try_into().ok())
        .ok_or_else(|| format!("invalid {}.{key} ranks", a.ability_id))
}
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Achilles {
    pub damage: Damage<5>,
    pub duration: [f32; 5],
    pub slow: [f32; 5],
}
impl Achilles {
    pub fn load(data: &GameData) -> Result<Option<Self>, String> {
        let Some(a) = data.ability("Ringo", "Ability__Ringo__A") else {
            return Ok(None);
        };
        Ok(Some(Self {
            damage: Damage::named(a, DamageOperand::Damage)?,
            duration: ranks(a, AbilityParameter::SlowDuration)?,
            slow: ranks(a, AbilityParameter::SlowStrength)?,
        }))
    }
}
#[derive(Clone, Debug, Serialize)]
pub(crate) struct ChakramRanks {
    pub damage: Damage<5>,
    pub stamina_from_hero: [f32; 5],
}
impl ChakramRanks {
    pub fn load(data: &GameData) -> Result<Option<Self>, String> {
        let Some(a) = data.ability("Idris", "Ability__Idris__B") else {
            return Ok(None);
        };
        Ok(Some(Self {
            damage: Damage::named(a, DamageOperand::DamageOnPassthrough)?,
            stamina_from_hero: ranks(a, AbilityParameter::StaminaFromHeroImpacts)?,
        }))
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct LongShot {
    pub damage: f32,
    pub range: f32,
    pub cooldown: f32,
}
impl crate::Room<'_> {
    /// Resolve the published talent identifier for `(type_id, wire_slot)`.
    ///
    /// Standard heroes map `0 => Rare, 1 => Epic, 2 => Legendary`; Idris (`273`)
    /// uses the reversed client CFF0 slot order `0 => Legendary, 1 => Epic, 2 => Rare`.
    pub fn hero_talent_id(
        type_id: u16,
        wire_slot: u8,
        data: Option<&GameData>,
    ) -> Option<&'static str> {
        let rarity = if halcyon_data::hero_talent_slot_is_reversed(type_id) {
            match wire_slot {
                0 => crate::heroes::talents::TalentRarity::Legendary,
                1 => crate::heroes::talents::TalentRarity::Epic,
                2 => crate::heroes::talents::TalentRarity::Rare,
                _ => return None,
            }
        } else {
            match wire_slot {
                0 => crate::heroes::talents::TalentRarity::Rare,
                1 => crate::heroes::talents::TalentRarity::Epic,
                2 => crate::heroes::talents::TalentRarity::Legendary,
                _ => return None,
            }
        };
        crate::heroes::talents::find_hero_talent_by_rarity(type_id, rarity, data)
    }

    /// Compute net passive stat adjustments for `(talent_id, level)` from `sim`'s talent model.
    pub fn talent_passive_bonuses(
        &self,
        talent_id: &str,
        level: std::num::NonZeroU8,
    ) -> crate::TalentStatBonus {
        let active = crate::heroes::talents::ActiveTalentState {
            id: talent_id.to_string(),
            level,
        };
        crate::heroes::talents::talent_passive_stats(
            &active,
            0.0,
            0.0,
            self.abilities.hero_kits.as_ref().map(|k| &k.talents),
        )
    }

    /// Applies a trusted seat's already authenticated, named talent. Numeric wire slots
    /// do not identify a talent by themselves. Callers should clear on unequip.
    pub fn set_named_talent(
        &mut self,
        actor: u32,
        equipped: Option<(&str, std::num::NonZeroU8)>,
        data: &GameData,
    ) -> Result<(), &'static str> {
        if !matches!(
            self.layout,
            crate::ecs::rules::Layout::Aral { .. }
                | crate::ecs::rules::Layout::Blitz { .. }
                | crate::ecs::rules::Layout::SoloMid { .. }
        ) {
            return Err("talents unavailable for mode");
        }
        let i = self.index(actor).ok_or("unknown actor")?;
        if self.entities[i].kind != crate::Kind::Hero {
            return Err("not a hero");
        }
        let type_id = self.entities[i].type_id;
        let crystal = self.entities[i].item_stats.crystal;
        let weapon = self.entities[i].stats.weapon;
        let Some((id, level)) = equipped else {
            self.entities.set_long_shot(i, None);
            self.entities.set_mobile_bulwark(i, None);
            self.entities.set_speed_loader(i, None);
            if let Some(k) = self.entities.hero_kit_mut(i) {
                k.talent = None;
                if k.is_inert_default() {
                    self.entities.clear_hero_kit(i);
                }
            }
            return Ok(());
        };
        let spec = crate::heroes::talents::find_talent(id).ok_or("unknown talent")?;
        if let crate::heroes::talents::TalentSpecial::Modeled(modeled) = spec.special {
            let talent = data.talent_definition(id).ok_or("unknown talent")?;
            let template = modeled.hero().as_raw();
            if template != type_id
                || talent.hero.as_deref().and_then(|name| data.type_id(name)) != Some(template)
            {
                return Err("unsupported talent for hero");
            }
            let value = |label: TalentParameter| {
                talent
                    .modifier(label.as_str())
                    .and_then(|m| m.value_at(level, crystal, weapon))
                    .ok_or("unsupported talent modifier")
            };
            match modeled {
                ModeledTalent::LongShot => {
                    self.entities.set_long_shot(
                        i,
                        Some(LongShot {
                            range: value(TalentParameter::BonusRange)?,
                            damage: value(TalentParameter::DamageModifier)?,
                            cooldown: value(TalentParameter::CooldownModifier)?,
                        }),
                    );
                    self.entities.set_mobile_bulwark(i, None);
                    self.entities.set_speed_loader(i, None);
                }
                ModeledTalent::MobileBulwark => {
                    let bonus = value(TalentParameter::BonusDuration)?;
                    if bonus < 0. {
                        return Err("unsupported talent duration");
                    }
                    self.entities.set_mobile_bulwark(i, Some(bonus));
                    self.entities.set_long_shot(i, None);
                    self.entities.set_speed_loader(i, None);
                }
                ModeledTalent::SpeedLoader => {
                    self.entities.set_speed_loader(i, Some(level));
                    self.entities.set_long_shot(i, None);
                    self.entities.set_mobile_bulwark(i, None);
                }
            }
            let st = self.entities.hero_kit_or_insert(i);
            st.talent = Some(crate::heroes::talents::ActiveTalentState {
                id: id.to_string(),
                level,
            });
            return Ok(());
        }

        if let Some(expected_hero) = spec.hero_id {
            let matches_data = data
                .type_id(expected_hero)
                .is_some_and(|tid| tid == type_id);
            let matches_kit = crate::heroes::kits::kit_spec_by_hero_id(expected_hero)
                .is_some_and(|ks| ks.type_id == type_id);
            let matches_template = EntityTemplate::from_raw(type_id)
                .is_some_and(|t| format!("{t:?}").eq_ignore_ascii_case(expected_hero));
            if !matches_data && !matches_kit && !matches_template {
                return Err("unsupported talent for hero");
            }
        }
        self.entities.set_long_shot(i, None);
        self.entities.set_mobile_bulwark(i, None);
        self.entities.set_speed_loader(i, None);
        let st = self.entities.hero_kit_or_insert(i);
        st.talent = Some(crate::heroes::talents::ActiveTalentState {
            id: spec.id.to_string(),
            level,
        });
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct TwirlingSilver {
    pub damage: Damage<5>,
    pub duration: [f32; 5],
    pub attack_speed: [f32; 5],
    pub move_speed: [f32; 5],
}
impl TwirlingSilver {
    pub fn load(data: &GameData) -> Result<Option<Self>, String> {
        let Some(a) = data.ability("Ringo", "Ability__Ringo__B") else {
            return Ok(None);
        };
        Ok(Some(Self {
            damage: Damage::named(a, DamageOperand::BonusCrystalDamage)?,
            duration: ranks(a, AbilityParameter::SpeedBuffDuration)?,
            attack_speed: ranks(a, AbilityParameter::BonusAttackSpeedStrength)?,
            move_speed: ranks(a, AbilityParameter::BonusMoveSpeedStrength)?,
        }))
    }
}
#[derive(Clone, Debug, Serialize)]
pub(crate) struct LorelaiRanks {
    pub impact: Damage<5>,
    pub per_second: Damage<5>,
    pub stun: [f32; 5],
    pub hp_to_stun: [f32; 5],
    pub stun_cap: [f32; 5],
    pub empowered_stun: [f32; 5],
    pub snap_delay: [f32; 5],
    pub splash_delay: [f32; 5],
    pub empowered_delay: [f32; 5],
    pub slow: [f32; 5],
    pub hp_to_slow: [f32; 5],
    pub slow_cap: [f32; 5],
    pub speed: [f32; 5],
    pub barrier: [f32; 3],
    pub empowered_barrier: [f32; 3],
    pub hp_to_barrier: [f32; 3],
    pub crystal_to_barrier: f32,
    pub crystal_to_empowered_barrier: f32,
    pub duration: [f32; 3],
    pub empowered_duration: [f32; 3],
}
impl LorelaiRanks {
    pub fn load(data: &GameData) -> Result<Option<Self>, String> {
        let Some(a) = data.ability("Lorelai", "Ability__Lorelai__A") else {
            return Ok(None);
        };
        let b = data
            .ability("Lorelai", "Ability__Lorelai__B")
            .ok_or("missing Lorelai B")?;
        let c = data
            .ability("Lorelai", "Ability__Lorelai__C")
            .ok_or("missing Lorelai C")?;
        Ok(Some(Self {
            impact: Damage::named(a, DamageOperand::LorelaiImpactDamage)?,
            per_second: Damage::named(a, DamageOperand::LorelaiDamagePerSecond)?,
            stun: ranks(a, AbilityParameter::AreaStunDuration)?,
            hp_to_stun: ranks(a, AbilityParameter::StunDurationRatio)?,
            stun_cap: ranks(a, AbilityParameter::StunDurationCap)?,
            empowered_stun: ranks(a, AbilityParameter::EmpoweredStunMultiplier)?,
            snap_delay: ranks(a, AbilityParameter::RegularDelayTime)?,
            splash_delay: ranks(b, AbilityParameter::ShotSpeed)?,
            empowered_delay: ranks(b, AbilityParameter::EmpoweredShotSpeed)?,
            slow: ranks(b, AbilityParameter::Slow)?,
            hp_to_slow: ranks(b, AbilityParameter::SlowRatio)?,
            slow_cap: ranks(b, AbilityParameter::SlowCap)?,
            speed: ranks(b, AbilityParameter::SpeedBoost)?,
            barrier: ranks(c, AbilityParameter::BarrierAmount)?,
            empowered_barrier: ranks(c, AbilityParameter::EmpoweredBarrierAmount)?,
            hp_to_barrier: ranks(c, AbilityParameter::BarrierRatio)?,
            crystal_to_barrier: c
                .variable(AbilityParameter::BarrierAmount.as_str())
                .unwrap()
                .cp_ratio,
            crystal_to_empowered_barrier: c
                .variable(AbilityParameter::EmpoweredBarrierAmount.as_str())
                .unwrap()
                .cp_ratio,
            duration: ranks(c, AbilityParameter::Duration)?,
            empowered_duration: ranks(c, AbilityParameter::EmpoweredDuration)?,
        }))
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Hellfire {
    pub impact: Damage<3>,
    pub burn: Damage<3>,
    pub radius: [f32; 3],
    pub burn_radius: [f32; 3],
    pub duration: [f32; 3],
}
impl Hellfire {
    pub fn load(data: &GameData) -> Result<Option<Self>, String> {
        let Some(c) = data.ability("Ringo", "Ability__Ringo__C") else {
            return Ok(None);
        };
        let frequency: [f32; 3] = ranks(c, AbilityParameter::TicksPerSecond)?;
        if frequency != [1.; 3] {
            return Err("unsupported Hellfire tick frequency".into());
        }
        Ok(Some(Self {
            impact: Damage::named(c, DamageOperand::ImpactDamage)?,
            burn: Damage::named(c, DamageOperand::BurnDamagePerSecond)?,
            radius: ranks(c, AbilityParameter::ImpactSplashRadius)?,
            burn_radius: ranks(c, AbilityParameter::BurnRadius)?,
            duration: ranks(c, AbilityParameter::BurnDuration)?,
        }))
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct OtherSpells {
    pub gift: Damage<5>,
    pub agent: Damage<5>,
    pub self_agent: Damage<5>,
    pub agent_duration: [f32; 5],
    pub sigil_dps: Damage<5>,
    pub sigil_radius: [f32; 5],
    pub saw_dps: Damage<5>,
    pub saw_duration: [f32; 5],
    pub saw_ticks: [f32; 5],
    pub saw_slow: [f32; 5],
    pub saw_slow_duration: [f32; 5],
    pub saw_minion_reduction: [f32; 5],
    pub shin: Damage<3>,
    pub karas: Damage<5>,
}
impl<const N: usize> Damage<N> {
    pub(crate) fn variable(a: &Ability, key: AbilityParameter) -> Result<Self, String> {
        let ranks = ranks(a, key)?;
        let v = a.variable(key.as_str()).expect("rank table already found");
        Ok(Self {
            ranks,
            crystal: v.cp_ratio,
            weapon: v.wp_ratio,
        })
    }
}
impl OtherSpells {
    pub fn load(data: &GameData) -> Result<Option<Self>, String> {
        if data.combat_content().heroes().len() == 0 {
            return Ok(None);
        }
        let get = |h: &str, id: &str| {
            data.ability(h, id)
                .ok_or_else(|| format!("missing ability {id}"))
        };
        let gift = get("Adagio", "Ability__Adagio__A")?;
        let agent = get("Adagio", "Ability__Adagio__B")?;
        let sigil = get("Lyra", "Ability__Lyra__A")?;
        let saw = get("SAW", "Ability__SAW__B")?;
        let saw_ticks = ranks(saw, AbilityParameter::TicksDuringChannel)?;
        if saw_ticks
            .iter()
            .any(|&x| !(1. ..=255.).contains(&x) || x.fract() != 0.)
        {
            return Err("invalid SAW channel pulse count".into());
        }
        let shin = get("Shin", "Ability__Shin__C")?;
        let wind = get("Karas", "Ability__Karas__B")?;
        Ok(Some(Self {
            gift: Damage::variable(gift, AbilityParameter::BurstHealStrength)?,
            agent: Damage::variable(agent, AbilityParameter::BaseBonusDamage)?,
            self_agent: Damage::variable(agent, AbilityParameter::SelfBonusDamage)?,
            agent_duration: ranks(agent, AbilityParameter::StackDuration)?,
            sigil_dps: Damage::variable(sigil, AbilityParameter::SigilDamagePerSecond)?,
            sigil_radius: ranks(sigil, AbilityParameter::Radius)?,
            saw_dps: Damage::variable(saw, AbilityParameter::SuppressingFireDamagePerSecond)?,
            saw_duration: ranks(saw, AbilityParameter::ChannelDuration)?,
            saw_ticks,
            saw_slow: ranks(saw, AbilityParameter::SlowStrength)?,
            saw_slow_duration: ranks(saw, AbilityParameter::SlowDuration)?,
            saw_minion_reduction: ranks(saw, AbilityParameter::MinionDamageReduction)?,
            shin: Damage::named(shin, DamageOperand::Damage)?,
            karas: Damage::named(wind, DamageOperand::UppercaseDamage)?,
        }))
    }
}
#[derive(Clone, Debug, Serialize)]
pub(crate) struct WinterSpire {
    pub first: Damage<5>,
    pub shatter: Damage<5>,
    pub radius: [f32; 5],
    pub first_delay: [f32; 5],
    pub shatter_delay: [f32; 5],
}
impl WinterSpire {
    pub fn load(data: &GameData) -> Result<Option<Self>, String> {
        let Some(a) = data.ability("Reim", "Ability__Reim__A") else {
            return Ok(None);
        };
        Ok(Some(Self {
            first: Damage::named(a, DamageOperand::DamageFirstHit)?,
            shatter: Damage::named(a, DamageOperand::DamageSecondHit)?,
            radius: ranks(a, AbilityParameter::Radius)?,
            first_delay: ranks(a, AbilityParameter::FirstHitDelay)?,
            shatter_delay: ranks(a, AbilityParameter::SecondHitDelay)?,
        }))
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct ChillWinds {
    pub damage: Damage<5>,
    pub radius: [f32; 5],
    pub root_seconds: [f32; 5],
}
impl ChillWinds {
    pub fn load(data: &GameData) -> Result<Option<Self>, String> {
        let Some(b) = data.ability("Reim", "Ability__Reim__B") else {
            return Ok(None);
        };
        Ok(Some(Self {
            damage: Damage::named(b, DamageOperand::Damage)?,
            radius: ranks(b, AbilityParameter::Range)?,
            root_seconds: ranks(b, AbilityParameter::RootDuration)?,
        }))
    }
}

#[cfg(test)]
mod tests {
    use crate::{CombatEvent, HeroAbilityEvent, ProgressionEvent};

    use super::*;
    use crate::{AbilitySlot, CastTarget, Command, Event, Position, World};
    use std::num::NonZeroU8;
    fn original() -> &'static GameData {
        GameData::builtin()
    }
    fn room(data: &GameData, hero: &str) -> World {
        let mut w = World::from_data(42, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.select_hero(0, hero, data).unwrap();
        w.use_aral_lane().unwrap();
        w.entities.set_position(0, Position { x: 0., y: 0. });
        w.entities.set_position(1, Position { x: 10., y: 0. });
        w
    }
    #[test]
    fn kestrel_glimmershot_hits_the_first_actor_and_splashes_only_behind_it() {
        kestrel_glimmershot_impacts(None, 1);
    }

    #[test]
    fn kestrel_glimmer_volley_applies_both_complete_arrows_for_one_charge() {
        kestrel_glimmershot_impacts(Some("Talent_Kestrel_GlimmerVolley"), 2);
    }

    fn kestrel_glimmershot_impacts(talent: Option<&str>, arrows: usize) {
        let mut w = room(original(), "Kestrel");
        w.set_named_talent(1, talent.map(|name| (name, NonZeroU8::MIN)), original())
            .unwrap();
        w.entities.set_skill_points(0, 1);
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        w.entities.set_position(1, Position { x: 5., y: 0. });
        let primary = w.spawn(1, crate::Kind::Minion, 4, Position { x: 3., y: 0. }, false);
        let off_axis = w.spawn(1, crate::Kind::Minion, 4, Position { x: 4., y: 1.8 }, false);
        let beyond_splash = w.spawn(1, crate::Kind::Minion, 4, Position { x: 7., y: 0. }, false);
        let ammo = w.kit_ammo_charges(0, AbilitySlot::A);
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 9., y: 0. }),
            },
        )
        .unwrap();
        w.tick = 10;
        let mut events = Vec::new();
        w.advance_cast(0, &mut events);
        assert_eq!(w.kit_ammo_charges(0, AbilitySlot::A), ammo - 1);
        assert!(events.iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::ProjectileSpawned {
                source: 1,
                slot: Some(AbilitySlot::A),
                origin_actor: None,
                def_override: None,
                kind: crate::ProjectileLaunchKind::Directed { .. },
                ..
            })
        )));
        // Advance the flying Glimmershot projectile until impact.
        for _ in 0..4 {
            events.extend(w.step());
        }
        assert!(events.iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::ProjectileEnded { source: 1, .. })
        )));
        let impacts: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target,
                    presentation: Some(presentation),
                    ..
                }) => Some((*target, presentation.school)),
                _ => None,
            })
            .collect();
        assert_eq!(
            impacts,
            [
                (primary, crate::DamageSchool::Weapon),
                (primary, crate::DamageSchool::Crystal),
                (2, crate::DamageSchool::Crystal),
            ]
            .repeat(arrows),
            "off-axis actor {off_axis} and distant actor {beyond_splash} must not be hit"
        );
    }

    #[test]
    fn named_talents_follow_the_selected_hero_and_clear_without_leaking_modifiers() {
        let d = original();
        let mut w = room(d, "Ringo");
        let level = NonZeroU8::new(1).unwrap();
        let shot = Some((ModeledTalent::LongShot.as_str(), level));
        let mobile = Some((ModeledTalent::MobileBulwark.as_str(), level));
        w.set_named_talent(1, shot, d).unwrap();
        assert!(w.set_named_talent(1, mobile, d).is_err());
        assert!(
            w.set_named_talent(1, Some(("extension/unknown", level)), d)
                .is_err()
        );
        assert!(w.entities.long_shot(0).is_some());
        assert!(w.entities.mobile_bulwark(0).is_none());
        w.select_hero(0, "Lyra", d).unwrap();
        assert!(w.entities.long_shot(0).is_none());
        w.set_named_talent(1, mobile, d).unwrap();
        assert!(w.set_named_talent(1, shot, d).is_err());
        assert_eq!(w.entities.mobile_bulwark(0), Some(1.4));
        w.set_named_talent(1, None, d).unwrap();
        assert!(w.entities.mobile_bulwark(0).is_none());
        w.set_named_talent(1, mobile, d).unwrap();
        w.select_hero(0, "Ringo", d).unwrap();
        assert!(w.entities.mobile_bulwark(0).is_none());
        assert!(w.entities.long_shot(0).is_none());
        w.set_named_talent(1, shot, d).unwrap();
        w.set_named_talent(1, None, d).unwrap();
        assert!(w.entities.long_shot(0).is_none());
    }

    #[test]
    fn catherine_pursuit_resets_the_basic_and_empowers_exactly_one_melee_hit() {
        let data = original();
        let mut w = room(data, "Catherine");
        w.entities.set_skill_points(0, 1);
        w.entities[0].item_stats.crystal = 40.;
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        let range = w.entities[0].stats.range;
        w.entities.set_position(
            1,
            Position {
                x: range + 0.8,
                y: 0.,
            },
        );
        w.entities[1].stats.shield = 0.;
        w.entities.set_energy(0, 29.);
        let cast = Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::SelfCast,
        };
        assert!(w.command(1, cast).is_err());
        w.entities.set_energy(0, 100.);
        assert!(
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Entity(2)
                }
            )
            .is_err()
        );
        assert_eq!(w.decide(0), cast);
        w.entities.combat_clock_mut(0).next_attack = 900;
        w.command(1, cast).unwrap();
        w.tick = 1;
        w.advance_cast(0, &mut Vec::new());
        assert_eq!(w.entities.energy(0), 70.);
        assert_eq!(w.entities.cooldown(0)[0], 321);
        assert_eq!(w.entities.combat_clock(0).next_attack, 1);
        let origin = w.entities.position(0);
        w.command(1, Command::Attack(2)).unwrap();
        // Sprint 10 fires Pursuit's empowered melee immediately on the first tick from `origin`
        // (using Pursuit's bonus reach without stepping forward); damage lands 2 ticks later.
        let mut first = w.step();
        assert_eq!(w.entities.position(0), origin);
        for _ in 0..3 {
            first.extend(w.step());
        }
        assert!(first.iter().any(
            |event| matches!(event,Event::Combat(CombatEvent::Damage{source:1,target:2,amount,..}) if *amount==75.)
        ));
        assert_eq!(w.entities.status(1).stun.until(), 16);
        assert_eq!(
            w.entities
                .status(0)
                .captain_effects
                .read()
                .pursuit
                .unwrap()
                .armed_until,
            0
        );
        w.entities.set_position(1, origin);
        let next: Vec<_> = (0..30).flat_map(|_| w.step()).collect();
        assert!(next.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::Attack {
                source: 1,
                target: 2,
                ..
            })
        )));
        assert!(!next.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::Damage {
                source: 1,
                amount,
                ..
            }) if *amount==75.
        )));
    }

    #[test]
    fn yates_overwhelm_checks_energy_then_hits_at_the_moving_caster_after_charge() {
        let data = original();
        let mut w = room(data, "Yates");
        w.entities.set_position(0, Position::default());
        w.entities.set_position(1, Position { x: 3.5, y: 0. });
        w.entities.set_energy(0, 59.);
        w.entities.set_skill_points(0, 1);
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        let cast = Command::Cast {
            slot: AbilitySlot::B,
            target: CastTarget::SelfCast,
        };
        assert!(w.command(1, cast).is_err());
        w.entities.set_energy(0, 100.);
        w.entities[0].item_stats.crystal = 40.;
        assert!(
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Entity(2)
                }
            )
            .is_err()
        );
        assert_eq!(w.decide(0), cast);
        w.command(1, cast).unwrap();
        let mut events = Vec::new();
        w.tick = 1;
        w.advance_cast(0, &mut events);
        assert_eq!(w.entities.energy(0), 40.);
        assert_eq!(w.entities.cooldown(0)[1], 321);
        w.entities.set_energy(0, 100.);
        assert!(w.command(1, cast).is_err());
        let old_hp = w.entities.hp(1);
        w.entities[1].stats.shield = 0.;
        w.entities.set_position(0, Position { x: 10., y: 0. });
        w.entities.set_position(1, Position { x: 13.5, y: 0. });
        w.entities.set_position(2, w.entities.position(0));
        w.entities.set_position(3, Position { x: 13.51, y: 0. });
        w.tick = 30;
        w.advance_overwhelm(0, &mut events);
        assert_eq!(w.entities.hp(1), old_hp);
        w.tick = 31;
        w.advance_overwhelm(0, &mut events);
        assert_eq!(w.entities.hp(1), old_hp - 110.);
        assert_eq!(w.entities.status(1).stun.until(), 47);
        assert_eq!(w.entities.status(2).stun.until(), 0);
        assert_eq!(w.entities.status(3).stun.until(), 0);
        w.advance_overwhelm(0, &mut events);
        assert_eq!(w.entities.hp(1), old_hp - 110.);
    }

    #[test]
    fn chill_winds_roots_movement_only_and_matches_observed_lane_damage() {
        let data = original();
        let mut w = room(data, "Reim");
        w.select_hero(1, "Ringo", data).unwrap();
        let victim_pos = Position { x: 3., y: 0. };
        w.entities.set_position(1, victim_pos);
        w.entities[1].stats.shield = 0.;
        w.entities[0].item_stats.crystal = 41.25;
        w.entities.set_level(0, 4);
        w.entities.set_skill_points(0, 3);
        w.entities.set_position(0, Position::default());
        w.walk(0, Position { x: 1., y: 0. }, &mut Vec::new());
        let origin = w.entities.position(0);
        for _ in 0..2 {
            w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        }
        let minion = w.spawn(1, crate::Kind::Minion, 4, victim_pos, false);
        let mi = w.index(minion).unwrap();
        w.entities[mi].stats.shield = 0.;
        let cast = Command::Cast {
            slot: AbilitySlot::B,
            target: CastTarget::SelfCast,
        };
        assert_eq!(w.decide(0), cast);
        let energy = w.entities.energy(0);
        w.command(1, cast).unwrap();
        w.tick = 1;
        let mut events = Vec::new();
        w.advance_cast(0, &mut events);
        assert!(
            events.contains(&Event::HeroAbility(HeroAbilityEvent::ChillWinds {
                source: 1,
                position: origin,
                heading: Some(0.)
            }))
        );
        assert_eq!(w.entities.energy(0), energy - 65.);
        assert_eq!(w.entities.cooldown(0)[1], 231);
        for (id, expected) in [(2, 124.75), (minion, 62.375)] {
            assert!(events.iter().any(|e|matches!(e,Event::Combat(CombatEvent::Damage{target,amount,effect:crate::ImpactEffect::ChillWinds,..}) if *target==id && *amount==expected)));
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e,Event::HeroAbility(HeroAbilityEvent::ChillWindsRoot{target,..}) if *target==id))
            );
        }
        w.command(2, Command::Learn(AbilitySlot::A)).unwrap();
        w.command(
            2,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Entity(1),
            },
        )
        .unwrap();
        w.tick = 20;
        w.walk(1, Position { x: 5., y: 0. }, &mut events);
        assert_eq!(w.entities.position(1), victim_pos);
        w.tick = 21;
        w.walk(1, Position { x: 5., y: 0. }, &mut events);
        assert_ne!(w.entities.position(1), victim_pos);
    }

    #[test]
    fn winter_spire_bot_and_player_use_the_same_two_ranked_area_hits() {
        let data = original();
        let mut w = room(data, "Reim");
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        let p = Position { x: 4., y: 0. };
        w.entities.set_position(1, p);
        w.entities[1].stats.shield = 0.;
        let minion = w.spawn(1, crate::Kind::Minion, 4, p, false);
        let mi = w.index(minion).unwrap();
        w.entities[mi].stats.shield = 0.;
        w.entities[0].item_stats.crystal = 25.;
        let bot_order = w.decide(0);
        assert_eq!(
            bot_order,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(p)
            }
        );
        w.command(1, bot_order).unwrap();
        w.tick = 2;
        let mut events = Vec::new();
        w.advance_cast(0, &mut events);
        assert!(events.contains(&Event::Combat(CombatEvent::Cast {
            source: 1,
            slot: AbilitySlot::A,
            target: CastTarget::Point(p),
            projectiles: Vec::new()
        })));
        for (tick, hero_dmg, minion_dmg) in
            [(9, 0., 0.), (10, 80., 40.), (29, 0., 0.), (30, 120., 60.)]
        {
            w.tick = tick;
            events.clear();
            w.advance_spell_family::<crate::combat::SpellEffect>(&mut events);
            let hits = |id| {
                events
                    .iter()
                    .filter_map(|e| {
                        if let Event::Combat(CombatEvent::Damage { target, amount, .. }) = e
                            && *target == id
                        {
                            Some(*amount)
                        } else {
                            None
                        }
                    })
                    .sum::<f32>()
            };
            assert_eq!((hits(2), hits(minion)), (hero_dmg, minion_dmg));
        }
        assert_eq!(w.entities.cooldown(0)[0], 82);
    }
    #[test]
    fn waterwall_reads_rank_crystal_and_bonus_hp_without_unlearned_splash() {
        let data = original();
        let mut w = room(data, "Lorelai");
        w.entities.set_level(0, 6);
        *w.entities.bonus_hp_mut(0) = 200.;
        w.entities[0].item_stats.crystal = 25.;
        w.entities.set_position(2, w.entities.position(0));
        w.command(1, Command::Learn(AbilitySlot::C)).unwrap();
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Entity(3),
            },
        )
        .unwrap();
        w.tick = 1;
        w.advance_cast(0, &mut Vec::new());
        assert_eq!(w.entities.status(2).barrier, 555.);
        assert_eq!(w.entities.status(2).barrier_until, 81);
        assert!(
            w.entities
                .spells::<crate::heroes::native::lorelai::Water>()
                .next()
                .is_none()
        );
    }
    #[test]
    fn hellfire_impact_pierces_shield_and_four_burns_follow_the_target() {
        let data = original();
        let mut w = room(data, "Ringo");
        w.entities.set_level(0, 6);
        w.command(1, Command::Learn(AbilitySlot::C)).unwrap();
        w.entities[1].stats.shield = 100.;
        let mut v1 = w.entities.vitals(1);
        v1.max_hp = 3000.;
        v1.hp = 3000.;
        w.entities.set_vitals(1, v1);
        w.entities.set_position(3, w.entities.position(1));
        w.entities[3].stats.shield = 100.;
        let mut v3 = w.entities.vitals(3);
        v3.max_hp = 3000.;
        v3.hp = 3000.;
        w.entities.set_vitals(3, v3);
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Entity(2),
            },
        )
        .unwrap();
        // Use the running cast, homing projectile and periodic effect
        // schedulers. A single distance-at-release timer cannot exercise
        // the impact and the following area pulses.
        let events = (0..8 * crate::TICK_HZ)
            .flat_map(|_| w.step())
            .collect::<Vec<_>>();
        for target in [2, 4] {
            let hits: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: id,
                        amount,
                        ..
                    }) if *id == target => Some(*amount),
                    _ => None,
                })
                .collect();
            assert_eq!(hits, [250., 55., 55., 55., 55.]);
        }
    }

    #[test]
    fn recorded_aral_lane_rewards_use_mode_multiplier_before_splitting() {
        let data = original();
        let mut w = room(data, "Ringo");
        for (template, gold, xp) in [
            (halcyon_data::EntityTemplate::RangedMinion, 70, 12.),
            (halcyon_data::EntityTemplate::LeadMinion, 160, 24.),
            (halcyon_data::EntityTemplate::TankMinion, 70, 12.),
        ] {
            let unit = data
                .units
                .iter()
                .find(|u| data.type_id(&u.name) == Some(template.as_raw()))
                .unwrap();
            let stats = crate::ecs::world::Stats::load(template.as_raw(), unit, data);
            let id = w.spawn_with_stats(1, crate::Kind::Minion, stats, Position::default(), false);
            let idx = w.index(id).unwrap();
            let mut events = Vec::new();
            w.hurt(
                1,
                0,
                idx,
                10000.,
                crate::ecs::score::DamageSchool::True,
                &mut events,
            );
            assert!(
                events.contains(&Event::Progression(ProgressionEvent::GoldAward {
                    id: 1,
                    amount: gold,
                    reward: crate::RewardSource::LaneLastHit
                }))
            );
            assert!(
                events.contains(&Event::Progression(ProgressionEvent::XpGain {
                    id: 1,
                    amount: xp,
                    reward: crate::RewardSource::Bounty
                }))
            );
        }
    }

    #[test]
    fn named_ringo_talent_changes_an_actual_targeted_release() {
        let data = original();
        let mut w = room(data, "Ringo");
        let t = CastTarget::Entity(2);
        let cast = Command::Cast {
            slot: AbilitySlot::A,
            target: t,
        };
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        assert_eq!(w.command(1, cast), Err("cast out of range"));
        let lvl = NonZeroU8::new(4).unwrap();
        w.set_named_talent(1, Some(("Talent_Ringo_LongShot", lvl)), data)
            .unwrap();
        w.entities[0].item_stats.crystal = 20.;
        w.entities[1].stats.shield = 0.;
        let hp = w.entities.hp(1);
        let energy = w.entities.energy(0);
        w.command(1, cast).unwrap();
        assert_eq!(w.entities.energy(0), energy - 40.);
        let events = w.step();
        assert!(events.iter().any(
            |event| matches!(event, Event::Combat(CombatEvent::CastStarted {
            source: 1, slot: AbilitySlot::A, target, energy_spent: Some(40.), ..
        }) if *target == t)
        ));
        assert!(events.contains(&Event::Combat(CombatEvent::CastReleased {
            source: 1,
            slot: AbilitySlot::A,
            target: t,
            energy_spent: None,
        })));
        let projectile = events
            .iter()
            .find_map(|event| match event {
                Event::Combat(CombatEvent::ProjectileSpawned {
                    projectile,
                    source: 1,
                    slot: Some(AbilitySlot::A),
                    def_override: Some(crate::ProjectileDefinition::RingoAchilles),
                    kind: crate::ProjectileLaunchKind::Tracked { target: 2 },
                    ..
                }) => Some(*projectile),
                _ => None,
            })
            .expect("targeted shot at release");
        assert_eq!(w.entities.hp(1), hp);
        assert_eq!(
            w.entities.cooldown(0)[0],
            w.tick + (180_f32 * 1.29).ceil() as u64
        );
        // Check the contact event. The eighth map tick can restore missing
        // HP, so a later aggregate balance does not measure this attack.
        let mut contacts = Vec::new();
        for _ in 0..9 {
            for event in w.step() {
                if let Event::Combat(CombatEvent::Damage {
                    projectile: Some(id),
                    source: 1,
                    target: 2,
                    effect: crate::ImpactEffect::RingoAchillesShot,
                    amount,
                    ..
                }) = event
                {
                    assert_eq!(id, projectile);
                    contacts.push(amount);
                }
            }
        }
        assert_eq!(contacts.len(), 1);
        assert_eq!(w.entities.energy(0), energy - 40.);
        assert!(
            (contacts[0] - (80. + 1.25 * 20.) * 1.09).abs() < 0.001,
            "{contacts:?}"
        );
        w.set_named_talent(1, None, data).unwrap();
        let deadline = w.entities.status(1).attack_reveal_until[0];
        assert!(deadline > w.tick && deadline < 500);
        w.entities.set_position(1, Position { x: 19.5, y: 0. });
        w.tick = deadline - 1;
        assert!(w.visible_index(0, 1));
        w.tick = deadline;
        assert!(!w.visible_index(0, 1));
        w.entities.set_position(1, Position { x: 10., y: 0. });
        w.tick = 500;
        assert_eq!(w.command(1, cast), Err("cast out of range"));
        w.entities.set_position(1, Position { x: 19.3, y: 0. });
        assert!(w.visible_index(0, 1));
        w.entities.set_position(1, Position { x: 19.5, y: 0. });
        assert!(!w.visible_index(0, 1));
        w.entities.set_hp(0, 100.);
        w.entities.set_energy(0, 100.);
        // At level four the two ARAL map pulses precede the 1 Hz base
        // update. The 35% ARAL bonus applies only to the energy rate.
        let mut hp = 100.;
        let mut energy = 100.;
        let energy_rate = (2.2 + 3. * 0.15) * 1.35;
        for age in 1..=crate::TICK_HZ {
            let events = w.step();
            let delta = match age {
                8 | 18 => Some((w.entities.max_hp(0) - hp) * 0.02),
                20 => Some(3.15 + 3. * 0.23),
                _ => None,
            };
            hp += delta.unwrap_or_default();
            if age == crate::TICK_HZ {
                energy += energy_rate;
            }
            assert_eq!(w.entities.hp(0), hp, "HP after {age} ticks");
            assert_eq!(w.entities.energy(0), energy, "energy after {age} ticks");
            let restored = events.iter().filter_map(|event| match event {
                Event::Progression(ProgressionEvent::HealthRegenerated { id: 1, delta }) => {
                    Some(*delta)
                }
                _ => None,
            });
            assert!(restored.eq(delta), "HP updates after {age} ticks");
            let mana = events.iter().filter_map(|event| match event {
                Event::Progression(ProgressionEvent::EnergyRestored {
                    id: 1,
                    amount,
                    energy,
                }) => Some((*amount, *energy)),
                _ => None,
            });
            assert!(mana.eq((age == crate::TICK_HZ).then_some((energy_rate, energy))));
        }
    }

    #[test]
    fn chakram_is_interruptible_until_launch_but_returns_to_a_fallen_owner() {
        for interrupt in [true, false] {
            let mut w = room(original(), "Idris");
            w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(Position { x: 4., y: 0. }),
                },
            )
            .unwrap();
            w.tick = 4;
            let mut events = vec![];
            w.advance_cast(0, &mut events);
            let mut advance = |world: &mut World, ticks: u64| {
                for _ in 0..ticks {
                    world.tick += 1;
                    world.advance_spell_family::<crate::heroes::native::chakram::Chakram>(
                        &mut events,
                    );
                }
            };
            if interrupt {
                // #8866..8901. A rejected cast would not have paid 30.
                advance(&mut w, 4);
                let until = w.tick + 3;
                w.entities.status_mut(0).stun.set_unattributed(until);
            } else {
                advance(&mut w, 7);
                w.entities.set_hp(0, 0.);
                advance(&mut w, 2);
                w.entities.set_position(0, Position { x: 55., y: 0. });
            }
            advance(&mut w, 45);
            let catches: Vec<_> = events
                .iter()
                .filter_map(|evt| match evt {
                    Event::HeroAbility(crate::HeroAbilityEvent::ChakramCatch {
                        position, ..
                    }) => Some(*position),
                    _ => None,
                })
                .collect();
            assert_eq!(
                events.iter().any(|evt| matches!(
                    evt,
                    Event::HeroAbility(crate::HeroAbilityEvent::ChakramLaunch { .. })
                )),
                !interrupt
            );
            assert_eq!(
                catches,
                if interrupt {
                    vec![]
                } else {
                    vec![Position::default()]
                }
            );
            assert_eq!(w.kit_resource_value(0), 70.);
        }
    }

    #[test]
    fn chakram_can_pass_its_owner_and_hit_a_third_time_during_dont_catch() {
        let mut w = room(original(), "Idris");
        w.entities.set_position(1, Position { x: 1., y: 0. });
        w.entities.set_position(3, Position { x: -5., y: 0. });
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Point(Position { x: 2., y: 0. }),
            },
        )
        .unwrap();
        w.tick = 4;
        let mut events = vec![];
        w.advance_cast(0, &mut events);
        w.entities.hero_kit_or_insert(0).timers[crate::heroes::native::chakram::DONT_CATCH] = 55;
        for _ in 0..85 {
            w.tick += 1;
            w.advance_spell_family::<crate::heroes::native::chakram::Chakram>(&mut events);
        }
        let damage: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target,
                    effect: crate::ImpactEffect::IdrisChakram,
                    ..
                }) => Some(*target),
                _ => None,
            })
            .collect();
        assert!(
            damage.iter().filter(|&&id| id == 2).count() >= 3,
            "{damage:?}"
        );
        assert_eq!(damage.iter().filter(|&&id| id == 4).count(), 2);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event,
                    Event::HeroAbility(crate::HeroAbilityEvent::ChakramCatch { .. })
                ))
                .count(),
            1
        );
        assert_eq!(w.kit_resource_value(0), 100.);
    }

    #[test]
    fn supplemented_chakram_refunds_each_hero_impact_and_debits_stamina_at_release() {
        let data = original();
        let mut w = room(data, "Idris");
        let e0 = &w.entities[0];
        let home = w.layout.home(e0.id, e0.team, e0.kind);
        w.entities.set_position(0, home);
        let grant = w
            .purchase(1, crate::BasicItem::WeaponInfusion)
            .unwrap()
            .granted;
        w.command(
            1,
            Command::ConsumeInfusion {
                instance: grant.instance,
            },
        )
        .unwrap();
        w.entities.set_position(0, Position::default());
        w.entities.set_position(1, Position { x: 3., y: 0. });
        w.entities[1].stats.shield = 0.;
        w.entities[0].item_stats.crystal = 25.;
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Point(Position { x: 7., y: 0. }),
            },
        )
        .unwrap();
        w.tick = 4;
        w.advance_cast(0, &mut Vec::new());
        assert_eq!(w.kit_resource_value(0), 70.);
        assert_eq!(w.entities.cooldown(0)[1], 174);
        let mut events = Vec::new();
        for _ in 0..42 {
            w.tick += 1;
            w.advance_spell_family::<crate::heroes::native::chakram::Chakram>(&mut events);
        }
        let hits: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target: 2,
                    amount,
                    ..
                }) => Some(*amount),
                _ => None,
            })
            .collect();
        let level_four_infusion = 20. + 20. * 3. / 11.;
        let expected = 85. + 0.8 * level_four_infusion;
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|hit| (hit - expected).abs() < 0.001));
        assert_eq!(w.kit_resource_value(0), 90.);
    }

    #[test]
    fn hero_talent_id_handles_idris_reversed_slots_and_standard_heroes() {
        assert_eq!(
            World::hero_talent_id(EntityTemplate::Idris.as_raw(), 0, None),
            Some("Talent_Idris_ShimmerHeal")
        );
        assert_eq!(
            World::hero_talent_id(EntityTemplate::Idris.as_raw(), 1, None),
            Some("Talent_Idris_ChaChaChakram")
        );
        assert_eq!(
            World::hero_talent_id(EntityTemplate::Idris.as_raw(), 2, None),
            Some("Talent_Idris_PathOfTheSeeker")
        );
        assert_eq!(
            World::hero_talent_id(EntityTemplate::Amael.as_raw(), 0, None),
            Some("Talent_Amael_TalentA")
        );
        assert_eq!(
            World::hero_talent_id(EntityTemplate::Amael.as_raw(), 1, None),
            Some("Talent_Amael_TalentB")
        );
        assert_eq!(
            World::hero_talent_id(EntityTemplate::Amael.as_raw(), 2, None),
            Some("Talent_Amael_TalentC")
        );
    }
}
