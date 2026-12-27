//! A small authored ability set. Official 4.13 deltas supply the named rank
//! tables. Optional client tables supply Ringo cast costs, cooldowns and target ranges.
//! Windups and skill effects remain independently modeled.

use crate::{CombatEvent, HeroAbilityEvent};
mod attempt;
pub(crate) use attempt::Attempt;
pub(crate) mod casting;
mod lyra;
pub(crate) mod native_combat;
pub(crate) mod native_learn;
pub(crate) mod persistent_spells;
mod projectile;
pub(crate) mod shot;
use shot::HeroWindup;
mod status;
pub(crate) use status::Status;
pub(crate) use status::Transition as ControlTransition;
#[cfg(test)]
mod status_tests;
use projectile::{Flight, TargetedProjectile};

#[cfg(test)]
use crate::Command;
use crate::Entity;
use crate::Event;
use crate::ImpactEffect;
use crate::Kind;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::ecs::rules::Layout;
use crate::ecs::score::DamageSchool;
use halcyon_data::EntityTemplate;
use halcyon_data::GameData;
use serde::Deserialize;
use serde::Serialize;
/// Official CE 4.13.4 linear cooldown reduction (`0xc6d900` / `0xd60720`):
/// Subtract the reduction from the base. Rounding the multiplier first
/// shifts 27 of 43 recorded 0428 durations by one float unit.
pub(crate) fn apply_linear_cdr(base: f32, cdr: f32) -> f32 {
    (base - base * cdr.clamp(0.0, 0.35)).max(0.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AbilitySlot {
    A,
    B,
    C,
}
impl AbilitySlot {
    pub(crate) fn idx(self) -> usize {
        self as usize
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum CastTarget {
    SelfCast,
    Entity(u32),
    Point(Position),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Skill {
    Achilles,
    Twirl,
    Hellfire,
    Gift,
    Agent,
    Sigil,
    Suppress,
    Wind,
    Strike,
    Chakram,
    Bulwark,
    Stormguard,
    BlastTremor,
    WolfMaw,
    IronMandate,
    Pursuit,
    Overwhelm,
    ChillWinds,
    WinterSpire,
    FishFood,
    Splashdown,
    Waterwall,
    Verse,
    Skedaddle,
    SuperKick,
}
fn skill(hero: u16, slot: AbilitySlot) -> Option<Skill> {
    use AbilitySlot::*;
    use Skill::*;
    Some(match (EntityTemplate::from_raw(hero)?, slot) {
        (EntityTemplate::Idris, B) => Chakram,
        (EntityTemplate::Gwen, B) => Skedaddle,
        (EntityTemplate::Amael, C) => SuperKick,
        (EntityTemplate::Catherine, B) => Stormguard,
        (EntityTemplate::Catherine, C) => BlastTremor,
        (EntityTemplate::Catherine, A) => Pursuit,
        (EntityTemplate::Yates, A) => WolfMaw,
        (EntityTemplate::Yates, C) => IronMandate,
        (EntityTemplate::Yates, B) => Overwhelm,
        (EntityTemplate::Reim, A) => WinterSpire,
        (EntityTemplate::Reim, B) => ChillWinds,
        (EntityTemplate::Lorelai, A) => FishFood,
        (EntityTemplate::Lorelai, B) => Splashdown,
        (EntityTemplate::Lorelai, C) => Waterwall,
        (EntityTemplate::Ringo, A) => Achilles,
        (EntityTemplate::Ringo, B) => Twirl,
        (EntityTemplate::Ringo, C) => Hellfire,
        (EntityTemplate::Adagio, C) => Verse,
        (EntityTemplate::Adagio, A) => Gift,
        (EntityTemplate::Adagio, B) => Agent,
        (EntityTemplate::Lyra, B) => Bulwark,
        (EntityTemplate::Lyra, A) => Sigil,
        (EntityTemplate::Saw, B) => Suppress,
        (EntityTemplate::Karas, B) => Wind,
        (EntityTemplate::Shin, C) => Strike,
        _ => return None,
    })
}
#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct Cast {
    pub(crate) slot: AbilitySlot,
    #[serde(skip_serializing_if = "Option::is_none")]
    storm_until: Option<u64>,
    target: CastTarget,
    pub(crate) release: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) verse: Option<crate::heroes::native::verse::Channel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) hero_kit_rank: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) startup_slow: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    variant: Option<casting::KitVariant>,
}
/// These controllers are only armed by Catherine and Yates. Lane units keep a single empty
/// slot. The serialized fields stay in their original order for replay checkpoints.
#[derive(Clone, Debug, Default)]
pub(crate) struct CaptainEffects(Option<Box<CaptainState>>);

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub(crate) struct CaptainState {
    pub(crate) stormguard: Option<crate::heroes::native::catherine::Bubble>,
    pub(crate) flail: Option<crate::heroes::native::yates::Shot>,
    pub(crate) overwhelm: Option<crate::heroes::native::overwhelm::Charge>,
    pub(crate) pursuit: Option<crate::heroes::native::pursuit::PursuitAttack>,
}

impl CaptainEffects {
    pub(crate) fn read(&self) -> &CaptainState {
        static EMPTY: CaptainState = CaptainState {
            stormguard: None,
            flail: None,
            overwhelm: None,
            pursuit: None,
        };
        self.0.as_deref().unwrap_or(&EMPTY)
    }

    pub(crate) fn active_mut(&mut self) -> Option<&mut CaptainState> {
        self.0.as_deref_mut()
    }

    pub(crate) fn arm(&mut self) -> &mut CaptainState {
        self.0.get_or_insert_with(Default::default)
    }
}

impl Serialize for CaptainEffects {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.read().serialize(serializer)
    }
}

/// Measured `0x043E ApplyBuffCompact` `Buff_Revealed` (`id=61`) wire duration (`f16 0x4066 ≈ 2.2s`).
pub const ATTACK_REVEAL_DURATION_BITS: u16 = 0x4066;
/// Official attack-reveal duration at `20 Hz`: `44` ticks (`2.2s`, matching `0x4066`).
pub const ATTACK_REVEAL_TICKS: u64 = 44;

#[derive(Clone, Debug, Serialize)]
#[serde(bound(serialize = "[f32; N]: Serialize"))]
struct CastRanks<const N: usize> {
    range: [f32; N],
    energy: [f32; N],
    seconds: [f32; N],
}

impl<const N: usize> CastRanks<N> {
    fn at(&self, rank: usize, windup: u64) -> (f32, f32, u64, f32) {
        (
            self.range[rank],
            self.energy[rank],
            windup,
            self.seconds[rank],
        )
    }

    fn load(&mut self, data: &GameData, ability: &str, targeted: bool) -> Result<(), String> {
        let read = |parameter: halcyon_data::AbilityParameter, defaults: [f32; N]| {
            let name = parameter.as_str();
            let Some(values) = data.ability_ranks("Ringo", ability, name) else {
                return Ok(defaults);
            };
            if values.len() != N || values.iter().any(|v| !v.is_finite() || *v < 0.) {
                return Err(format!("invalid {ability} {name} rank table"));
            }
            let mut ranks = defaults;
            ranks.copy_from_slice(values);
            Ok(ranks)
        };
        use halcyon_data::AbilityParameter;
        self.energy = read(AbilityParameter::EnergyCost, self.energy)?;
        self.seconds = read(AbilityParameter::Cooldown, self.seconds)?;
        if targeted {
            self.range = read(AbilityParameter::Range, self.range)?;
        }
        Ok(())
    }
}

#[derive(Clone, Default, Debug, Serialize)]
struct ExtraCast {
    range: Option<Vec<f32>>,
    cost: Option<Vec<f32>>,
    cooldown: Option<Vec<f32>>,
}
impl ExtraCast {
    fn read(
        data: &GameData,
        hero: &str,
        id: &str,
        rank_count: usize,
        alt: bool,
    ) -> Result<Self, String> {
        let values = |name: &str| -> Result<Option<Vec<f32>>, String> {
            let Some(v) = data.ability_ranks(hero, id, name) else {
                return Ok(None);
            };
            if v.len() != rank_count || v.iter().any(|x| !x.is_finite() || *x < 0.) {
                return Err(format!("invalid {id}.{name} ranks"));
            }
            Ok(Some(v.to_vec()))
        };
        Ok(Self {
            range: values(halcyon_data::AbilityParameter::Range.as_str())?,
            cost: values(if alt {
                "Alt Energy Cost"
            } else {
                halcyon_data::AbilityParameter::EnergyCost.as_str()
            })?,
            cooldown: values(halcyon_data::AbilityParameter::Cooldown.as_str())?,
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub(crate) struct LevelScaledDamage {
    base_damage: f32,
    damage_per_level: f32,
    crystal_ratio: f32,
}

impl LevelScaledDamage {
    const VIOLA: Self = Self {
        base_damage: 70.,
        damage_per_level: 5.5,
        crystal_ratio: 0.4,
    };

    fn is_default_viola(&self) -> bool {
        *self == Self::VIOLA
    }

    pub(crate) fn at(self, level: u8, crystal: f32) -> f32 {
        self.base_damage
            + self.damage_per_level * f32::from(level.saturating_sub(1))
            + self.crystal_ratio * crystal
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
struct CrystalBasicAttacks {
    celeste: LevelScaledDamage,
    ishtar: LevelScaledDamage,
    karas: LevelScaledDamage,
    malene: LevelScaledDamage,
    varya: LevelScaledDamage,
}

impl CrystalBasicAttacks {
    const OFFICIAL: Self = Self {
        celeste: LevelScaledDamage {
            base_damage: 75.,
            damage_per_level: 50. / 11.,
            crystal_ratio: 0.75,
        },
        ishtar: LevelScaledDamage {
            base_damage: 75.,
            damage_per_level: 8.,
            crystal_ratio: 0.28,
        },
        karas: LevelScaledDamage {
            base_damage: 70.,
            damage_per_level: 6.,
            crystal_ratio: 0.6,
        },
        malene: LevelScaledDamage {
            base_damage: 70.,
            damage_per_level: 6.,
            crystal_ratio: 0.5,
        },
        varya: LevelScaledDamage {
            base_damage: 70.,
            damage_per_level: 4.,
            crystal_ratio: 0.25,
        },
    };

    fn is_official(&self) -> bool {
        *self == Self::OFFICIAL
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct AbilityBook {
    extra_casts: [ExtraCast; Skill::Waterwall as usize + 1],
    pub(crate) sigil: Option<crate::heroes::native::sigil::Rules>,
    pub(crate) twister: Option<crate::heroes::native::twister::Rules>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) verse: Option<crate::heroes::native::verse::Rules>,
    pub(crate) fire: Option<crate::heroes::native::arcane_fire::Rules>,
    pub(crate) bulwark: Option<crate::heroes::native::bulwark::Rules>,
    pub(crate) stormguard: Option<crate::heroes::native::catherine::Stormguard>,
    pub(crate) tremor: Option<crate::heroes::native::catherine::Tremor>,
    pub(crate) flail: Option<crate::heroes::native::yates::Flail>,
    pub(crate) leap: Option<crate::heroes::native::yates::Leap>,
    pub(crate) pursuit: Option<crate::heroes::native::pursuit::Pursuit>,
    pub(crate) overwhelm: Option<crate::heroes::native::overwhelm::Overwhelm>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) super_kick: Option<crate::heroes::native::amael::Rules>,
    chill_winds: Option<crate::combat::native_combat::ChillWinds>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) skedaddle: Option<crate::heroes::native::skedaddle::Rules>,
    winter_spire: Option<crate::combat::native_combat::WinterSpire>,
    other: Option<crate::combat::native_combat::OtherSpells>,
    pub(crate) lorelai: Option<crate::combat::native_combat::LorelaiRanks>,
    pub(crate) ringo_b: Option<crate::combat::native_combat::TwirlingSilver>,
    ringo_c: Option<crate::combat::native_combat::Hellfire>,
    ringo_a: Option<crate::combat::native_combat::Achilles>,
    pub(crate) idris_b: Option<crate::combat::native_combat::ChakramRanks>,
    achilles: CastRanks<5>,
    twirl: CastRanks<5>,
    hellfire: CastRanks<3>,
    gift_cd: [f32; 5],
    gift_hp: f32,
    empower: [f32; 5],
    sigil_heal: [f32; 5],
    sigil_cd: [f32; 5],
    sigil_hp: f32,
    suppress_dps: [f32; 5],
    suppress_cd: [f32; 5],
    wind_dmg: [f32; 5],
    strike_dmg: f32,
    strike_hits: u8,
    chakram_weapon_ratio: f32,
    // Preserve the existing state digest schema for the canonical rules.
    #[serde(skip_serializing_if = "LevelScaledDamage::is_default_viola")]
    pub(crate) viola_basic_attack: LevelScaledDamage,
    #[serde(skip_serializing_if = "CrystalBasicAttacks::is_official")]
    crystal_basic_attacks: CrystalBasicAttacks,
    pub(crate) karas_basic_crystal_ratio: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) hero_kits: Option<crate::heroes::engine::HeroKitBook>,
}
impl Default for AbilityBook {
    fn default() -> Self {
        Self {
            extra_casts: Default::default(),
            sigil: None,
            twister: None,
            verse: None,
            fire: None,
            bulwark: None,
            stormguard: None,
            tremor: None,
            flail: None,
            leap: None,
            pursuit: None,
            overwhelm: None,
            super_kick: None,
            chill_winds: None,
            skedaddle: None,
            winter_spire: None,
            other: None,
            lorelai: None,
            ringo_b: None,
            ringo_c: None,
            ringo_a: None,
            idris_b: None,
            achilles: CastRanks {
                range: [7.; 5],
                energy: [20.; 5],
                seconds: [6.; 5],
            },
            twirl: CastRanks {
                range: [0.; 5],
                energy: [18.; 5],
                seconds: [9.; 5],
            },
            hellfire: CastRanks {
                range: [12.; 3],
                energy: [45.; 3],
                seconds: [28.; 3],
            },
            gift_cd: [12., 11., 10., 9., 8.],
            gift_hp: 0.09,
            empower: [5., 5., 5., 5., 7.],
            sigil_heal: [25., 35., 45., 55., 75.],
            sigil_cd: [14., 13., 12., 11., 10.],
            sigil_hp: 0.15,
            suppress_dps: [140., 175., 210., 245., 315.],
            suppress_cd: [15., 15., 15., 15., 13.],
            wind_dmg: [100., 120., 140., 160., 200.],
            strike_dmg: 200.,
            strike_hits: 3,
            chakram_weapon_ratio: 0.8,
            viola_basic_attack: LevelScaledDamage::VIOLA,
            crystal_basic_attacks: CrystalBasicAttacks::OFFICIAL,
            karas_basic_crystal_ratio: 0.6,
            hero_kits: None,
        }
    }
}
impl AbilityBook {
    pub(crate) fn crystal_basic_attack(&self, type_id: u16) -> Option<LevelScaledDamage> {
        let attacks = self.crystal_basic_attacks;
        match EntityTemplate::from_raw(type_id) {
            Some(EntityTemplate::Celeste) => Some(attacks.celeste),
            Some(EntityTemplate::Ishtar) => Some(attacks.ishtar),
            Some(EntityTemplate::Lyra) => Some(lyra::LIGHT),
            Some(EntityTemplate::Karas) => Some(LevelScaledDamage {
                crystal_ratio: self.karas_basic_crystal_ratio,
                ..attacks.karas
            }),
            Some(EntityTemplate::Malene) => Some(attacks.malene),
            Some(EntityTemplate::Varya) => Some(attacks.varya),
            Some(EntityTemplate::Viola) => Some(self.viola_basic_attack),
            _ => None,
        }
    }

    pub(crate) fn from_data(data: &GameData) -> Result<Self, String> {
        let changes = data.official_rules["patch_413_ability_deltas"]["changes"]
            .as_array()
            .ok_or("missing patch 4.13 changes")?;
        let field = |hero: &str, key: &str| {
            changes
                .iter()
                .find(|v| v["hero"] == hero && v.get(key).is_some())
                .and_then(|v| v.get(key))
                .ok_or_else(|| format!("missing 4.13 field {hero}.{key}"))
        };
        let five = |hero: &str, key: &str| -> Result<[f32; 5], String> {
            serde_json::from_value(field(hero, key)?.clone())
                .map_err(|e| format!("{hero}.{key}: {e}"))
        };
        let num = |hero: &str, key: &str| {
            field(hero, key)?
                .as_f64()
                .map(|v| v as f32)
                .ok_or_else(|| format!("invalid {hero}.{key}"))
        };
        let Self {
            mut achilles,
            mut twirl,
            mut hellfire,
            ..
        } = Self::default();
        achilles.load(data, "Ability__Ringo__A", true)?;
        twirl.load(data, "Ability__Ringo__B", false)?;
        hellfire.load(data, "Ability__Ringo__C", true)?;
        let mut extra_casts: [ExtraCast; Skill::Waterwall as usize + 1] = Default::default();
        for (skill, hero, slot, ranks) in [
            (Skill::Chakram, "Idris", "B", 5),
            (Skill::WinterSpire, "Reim", "A", 5),
            (Skill::Bulwark, "Lyra", "B", 5),
            (Skill::Stormguard, "Catherine", "B", 5),
            (Skill::BlastTremor, "Catherine", "C", 3),
            (Skill::WolfMaw, "Yates", "A", 5),
            (Skill::IronMandate, "Yates", "C", 3),
            (Skill::Pursuit, "Catherine", "A", 5),
            (Skill::Overwhelm, "Yates", "B", 5),
            (Skill::ChillWinds, "Reim", "B", 5),
            (Skill::FishFood, "Lorelai", "A", 5),
            (Skill::Splashdown, "Lorelai", "B", 5),
            (Skill::Waterwall, "Lorelai", "C", 3),
            (Skill::Gift, "Adagio", "A", 5),
            (Skill::Agent, "Adagio", "B", 5),
            (Skill::Sigil, "Lyra", "A", 5),
            (Skill::Suppress, "SAW", "B", 5),
            (Skill::Wind, "Karas", "B", 5),
            (Skill::Strike, "Shin", "C", 3),
        ] {
            extra_casts[skill as usize] = ExtraCast::read(
                data,
                hero,
                &format!("Ability__{hero}__{slot}"),
                ranks,
                skill == Skill::Chakram,
            )?;
        }
        Ok(Self {
            extra_casts,
            sigil: crate::heroes::native::sigil::Rules::load(data)?,
            twister: crate::heroes::native::twister::Rules::load(data)?,
            verse: crate::heroes::native::verse::Rules::load(data)?,
            fire: crate::heroes::native::arcane_fire::Rules::load(data)?,
            bulwark: crate::heroes::native::bulwark::Rules::load(data)?,
            stormguard: crate::heroes::native::catherine::Stormguard::load(data)?,
            tremor: crate::heroes::native::catherine::Tremor::load(data)?,
            flail: crate::heroes::native::yates::Flail::load(data)?,
            leap: crate::heroes::native::yates::Leap::load(data)?,
            pursuit: crate::heroes::native::pursuit::Pursuit::load(data)?,
            overwhelm: crate::heroes::native::overwhelm::Overwhelm::load(data)?,
            super_kick: crate::heroes::native::amael::Rules::load(data)?,
            chill_winds: crate::combat::native_combat::ChillWinds::load(data)?,
            skedaddle: crate::heroes::native::skedaddle::Rules::load(data)?,
            winter_spire: crate::combat::native_combat::WinterSpire::load(data)?,
            other: crate::combat::native_combat::OtherSpells::load(data)?,
            lorelai: crate::combat::native_combat::LorelaiRanks::load(data)?,
            ringo_b: crate::combat::native_combat::TwirlingSilver::load(data)?,
            ringo_c: crate::combat::native_combat::Hellfire::load(data)?,
            ringo_a: crate::combat::native_combat::Achilles::load(data)?,
            idris_b: crate::combat::native_combat::ChakramRanks::load(data)?,
            achilles,
            twirl,
            hellfire,
            chakram_weapon_ratio: num("Idris", "B_weapon_ratio")?,
            viola_basic_attack: data
                .official_rules
                .get("viola_basic_attack")
                .map(LevelScaledDamage::deserialize)
                .transpose()
                .map_err(|error| error.to_string())?
                .unwrap_or(LevelScaledDamage::VIOLA),
            crystal_basic_attacks: data
                .official_rules
                .get("crystal_basic_attacks")
                .map(CrystalBasicAttacks::deserialize)
                .transpose()
                .map_err(|error| error.to_string())?
                .unwrap_or(CrystalBasicAttacks::OFFICIAL),
            karas_basic_crystal_ratio: num("Karas", "basic_crystal_ratio").unwrap_or(0.6),
            gift_cd: five("Adagio", "cooldown_s")?,
            gift_hp: num("Adagio", "burst_heal_health_ratio")?,
            empower: five("Adagio", "empowered_attacks")?,
            sigil_heal: five("Lyra", "A_heal_per_second")?,
            sigil_cd: five("Lyra", "A_cooldown_s")?,
            sigil_hp: num("Lyra", "A_hot_health_ratio")?,
            suppress_dps: five("SAW", "B_dps")?,
            suppress_cd: five("SAW", "B_cooldown_s")?,
            wind_dmg: five("Karas", "B_damage")?,
            strike_dmg: num("Shin", "C_damage_per_hit")?,
            strike_hits: field("Shin", "C_hits")?
                .as_u64()
                .and_then(|n| n.try_into().ok())
                .ok_or("invalid Shin.C_hits")?,
            hero_kits: crate::heroes::engine::HeroKitBook::load(data)?,
        })
    }
}
#[derive(Clone, Copy, Debug)]
struct Rules {
    range: f32,
    cost: f32,
    windup: u64,
    cooldown_seconds: f32,
}
impl Room<'_> {
    /// Active native Arcane Fire contacts (caster, victim) for replication.
    /// Use the applied pulses, which already account for terrain and immunity.
    pub fn arcane_fire_contacts(&self) -> Vec<(u32, u32)> {
        let heroes = || self.entities.iter().take_while(|e| e.kind == Kind::Hero);
        let mut contacts = Vec::new();
        for caster in
            heroes().filter(|e| e.type_id == halcyon_data::EntityTemplate::Adagio.as_raw())
        {
            for hero in heroes() {
                if hero.team != caster.team && self.has_arcane_fire(hero.id, caster.id) {
                    contacts.push((caster.id, hero.id));
                }
            }
        }
        contacts
    }

    /// Merciless Pursuit's movement window is independent of the armed hit.
    pub fn pursuit_speed(&self, actor: u32) -> Option<f32> {
        let index = self.index(actor)?;
        // Blitz runs Catherine's kit. Its A writes an action speed boost
        // independently of the native Pursuit attack and its stun window.
        if matches!(self.layout, Layout::Blitz { .. })
            && self.entities[index].type_id == halcyon_data::EntityTemplate::Catherine.as_raw()
        {
            let boost = self.kit_bonus_stats(index).action_speed;
            if boost > 0. {
                return Some(boost);
            }
        }
        self.entities
            .status(index)
            .captain_effects
            .read()
            .pursuit
            .filter(|p| self.tick < p.speed_until)
            .map(|p| p.speed)
    }

    pub(crate) fn native_crystal(&self, caster: usize) -> f32 {
        let cp = self.entities[caster].item_stats.crystal;
        if !self.is_aral_lane() {
            return cp;
        }
        let bonus = self.kit_bonus_stats(caster);
        cp * (1. + bonus.crystal_pct) + bonus.crystal_flat
    }

    pub(crate) fn yates_is_leaping(&self, i: usize) -> bool {
        self.entities[i].type_id == EntityTemplate::Yates.as_raw()
            && self
                .entities
                .cast(i)
                .is_some_and(|c| c.slot == AbilitySlot::C)
    }
    fn rules(&self, s: Skill, rank: usize) -> Rules {
        let (range, cost, windup, seconds) = match s {
            Skill::SuperKick => self.abilities.super_kick.as_ref().unwrap().cast(rank),
            Skill::WinterSpire => (0., 0., 2, 0.),
            Skill::Bulwark => (
                0.,
                0.,
                self.abilities.bulwark.as_ref().unwrap().windup(rank),
                0.,
            ),
            Skill::Stormguard => (0., 0., 1, 0.),
            Skill::BlastTremor => (
                0.,
                0.,
                self.abilities.tremor.as_ref().unwrap().windup(rank),
                0.,
            ),
            Skill::WolfMaw => (0., 0., 1, 0.),
            Skill::IronMandate => (
                0.,
                0.,
                self.abilities.leap.as_ref().unwrap().windup(rank),
                0.,
            ),
            Skill::Pursuit | Skill::Overwhelm | Skill::ChillWinds => (0., 0., 1, 0.),
            Skill::Chakram => (8.5, 10., 4, 8.),
            Skill::FishFood => (
                if rank == 4 { 9.5 } else { 8. },
                60. + 10. * rank as f32,
                1,
                12. - 0.5 * rank as f32,
            ),
            Skill::Splashdown => (
                10.5,
                [50., 60., 70., 80., 40.][rank],
                1,
                8. - 0.5 * rank as f32,
            ),
            Skill::Waterwall => (10., 100. + 25. * rank as f32, 1, 90. - 15. * rank as f32),
            Skill::Achilles => self.abilities.achilles.at(rank, 4),
            Skill::Twirl => self.abilities.twirl.at(rank, 1),
            Skill::Hellfire => self.abilities.hellfire.at(rank, 22),
            Skill::Verse => self.abilities.verse.as_ref().unwrap().cast(rank),
            Skill::Skedaddle => self.abilities.skedaddle.as_ref().unwrap().cast(rank),
            Skill::Gift => (7., 26., 4, self.abilities.gift_cd[rank]),
            Skill::Agent => (7., 24., 3, 10.),
            Skill::Sigil if self.abilities.sigil.is_some() => (
                0.,
                0.,
                self.abilities.sigil.as_ref().unwrap().startup(rank),
                0.,
            ),
            Skill::Sigil => (8., 30., 5, self.abilities.sigil_cd[rank]),
            Skill::Suppress => (8., 30., 6, self.abilities.suppress_cd[rank]),
            Skill::Wind => (7., 24., 5, 8.),
            Skill::Strike => (7., 36., 7, 20.),
        };
        let extra = self.abilities.extra_casts.get(s as usize);
        let seconds = extra
            .and_then(|r| r.cooldown.as_ref())
            .map_or(seconds, |r| r[rank]);
        Rules {
            range: extra
                .and_then(|r| r.range.as_ref())
                .map_or(range, |r| r[rank]),
            cost: extra
                .and_then(|r| r.cost.as_ref())
                .map_or(cost, |r| r[rank]),
            windup,
            cooldown_seconds: seconds,
        }
    }
    fn apply_kit_talent_to_skill_rules(
        &self,
        i: usize,
        s: Skill,
        slot: AbilitySlot,
        mut r: Rules,
    ) -> Rules {
        if !self.hero_kit_enabled() {
            return r;
        }
        let e = &self.entities[i];
        let Some(t) = self.entities.hero_kit(i).and_then(|k| k.talent.as_ref()) else {
            return r;
        };
        let loaded = self.abilities.hero_kits.as_ref().map(|b| &b.talents);
        let cp = e.item_stats.crystal;
        let wp = e.stats.weapon;
        let skip_range = s == Skill::Achilles && self.entities.long_shot(i).is_some();
        let skip_cd = (s == Skill::Achilles && self.entities.long_shot(i).is_some())
            || (s == Skill::Chakram && self.entities.speed_loader(i).is_some());
        if !skip_range {
            r.range = (r.range
                + crate::heroes::talents::talent_bonus_range(t, slot, cp, wp, loaded))
            .max(0.0);
        }
        if !skip_cd {
            r.cooldown_seconds = crate::heroes::talents::apply_cooldown_modifier(
                t,
                slot,
                r.cooldown_seconds,
                cp,
                wp,
                loaded,
            );
        }
        let base_windup = r.windup as f32 / TICK_HZ as f32;
        let adj_windup =
            crate::heroes::talents::talent_startup_seconds(t, slot, base_windup, cp, wp, loaded);
        r.windup = (adj_windup * TICK_HZ as f32).round() as u64;
        r
    }

    pub(crate) fn has_modeled_skill(&self, hero: u16, slot: AbilitySlot) -> bool {
        self.modeled_skill(hero, slot).is_some()
    }
    /// The ARAL recordings include 27 third points at level four, four
    /// fourth points at level six, and 20 overdrives at level eight.
    /// c65272bb grants eight second points at level two. Both native
    /// abilities and kit abilities use the same rank gate.
    pub(crate) fn basic_rank_level(&self, rank: u8) -> u8 {
        if self.is_aral_lane() || self.is_5v5_enabled() {
            (2 * rank).max(1)
        } else {
            1 + 2 * rank
        }
    }

    pub(crate) fn can_learn(&self, i: usize, slot: AbilitySlot) -> bool {
        let e = &self.entities[i];
        let prog = self.entities.progression(i);
        if self.modeled_skill(e.type_id, slot).is_some()
            || native_learn::native_learn_operand(e.type_id, slot).is_some()
        {
            let rank = prog.ability_ranks[slot.idx()];
            let needed = if slot == AbilitySlot::C {
                6 + 3 * rank
            } else {
                self.basic_rank_level(rank)
            };
            return prog.skill_points > 0
                && rank < if slot == AbilitySlot::C { 3 } else { 5 }
                && prog.level >= needed;
        }
        self.kit_can_learn(i, slot)
    }
    pub(crate) fn learn(&mut self, i: usize, slot: AbilitySlot) -> Result<(), &'static str> {
        if !self.can_learn(i, slot) {
            return Err("rank unavailable");
        }
        let mut prog = self.entities.progression(i);
        prog.skill_points -= 1;
        prog.ability_ranks[slot.idx()] += 1;
        self.entities.set_progression_accounted(
            i,
            prog,
            crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
        );
        if slot == AbilitySlot::B
            && prog.ability_ranks[slot.idx()] == 1
            && self.entities[i].type_id == halcyon_data::EntityTemplate::Gwen.as_raw()
        {
            self.learn_skedaddle(i);
        }
        Ok(())
    }
    pub(crate) fn chill_winds_radius(&self, i: usize) -> Option<f32> {
        let rank = self.entities.ability_ranks(i)[AbilitySlot::B.idx()].checked_sub(1)?;
        self.abilities
            .chill_winds
            .as_ref()?
            .radius
            .get(usize::from(rank))
            .copied()
    }

    fn execute_legacy(
        &mut self,
        i: usize,
        c: Cast,
        s: Skill,
        r: usize,
        rule: Rules,
        events: &mut Vec<Event>,
    ) {
        let origin = self.entities.position(i);
        let e = &self.entities[i];
        let src = e.id;
        let team = e.team;
        let bonus_hp = self.entities.bonus_hp(i);
        let weapon = e.stats.weapon;
        let cp = if matches!(s, Skill::ChillWinds | Skill::WinterSpire) {
            self.native_crystal(i)
        } else {
            e.item_stats.crystal
        };
        let id = match c.target {
            CastTarget::SelfCast => src,
            CastTarget::Entity(t) => t,
            CastTarget::Point(_) => 0,
        };
        let aimed = self.index(id);
        let point = match c.target {
            CastTarget::Point(p) => p,
            _ => origin,
        };
        match s {
            Skill::SuperKick => {
                let target_idx = aimed.unwrap();
                let victim = self.entities.position(target_idx);
                let target_status = self.entities.status(target_idx);
                let kind = if target_status.stun.active(self.tick)
                    || target_status.root.active(self.tick)
                {
                    crate::heroes::native::amael::KickKind::ElbowDrop
                } else {
                    crate::heroes::native::amael::KickKind::SuperKick
                };
                let goal = crate::heroes::native::amael::lunge_goal(origin, victim);
                let rules = self.abilities.super_kick.as_ref().unwrap();
                let (raw, weapon_component) = match kind {
                    crate::heroes::native::amael::KickKind::ElbowDrop => {
                        (rules.aoe_damage.at(r, cp, weapon), 0.)
                    }
                    crate::heroes::native::amael::KickKind::SuperKick => {
                        // 8033dd36 #18260 and #35298: 300 reduced by shield
                        // alone. Only *bonus* weapon contributes to the WP hit.
                        let bonus = self.kit_bonus_stats(i);
                        let bonus_weapon = (e.item_stats.bonus_weapon
                            + bonus.weapon_flat
                            + weapon * bonus.weapon_pct)
                            .max(0.);
                        let crystal = cp * (1. + bonus.crystal_pct) + bonus.crystal_flat;
                        let base = rules.damage.at(r, crystal, 0.);
                        (base, rules.damage.at(r, crystal, bonus_weapon) - base)
                    }
                };
                let channel = self.tick.max(1);
                let channel_until = self.tick + 6;
                let status = self.entities.status_mut(i);
                status.channel = channel;
                status.channel_until = channel_until;
                let step = origin.dist(goal) / 6.;
                if step > 0. {
                    if kind == crate::heroes::native::amael::KickKind::SuperKick {
                        self.reveal_attacker_to_team(i, 1 - team);
                    }
                    events.push(
                        HeroAbilityEvent::AmaelLunge {
                            kind,
                            source: src,
                            target: id,
                            goal,
                            speed: step * TICK_HZ as f32,
                        }
                        .into(),
                    );
                }
                self.entities.spawn_spell(SpellEffect {
                    due: self.tick + 1,
                    src,
                    team,
                    area: Area::Kick(crate::heroes::native::amael::Flight {
                        target: id,
                        weapon_component,
                        range: rule.range,
                        goal,
                        step,
                        elapsed: 0,
                        kind,
                    }),
                    damage: raw,
                    heal: 0.,
                    channel,
                    critical: false,
                    projectile: None,
                    basic_projectile_release_tick: None,
                    nominal: None,
                    baron_splash: None,
                    trigger_kit_basic_hit: false,
                });
            }
            Skill::Verse => unreachable!("Verse releases its paid channel separately"),
            Skill::Skedaddle => self.release_skedaddle(i, r, events),
            Skill::Bulwark => self.create_bulwark(i, r, events),
            Skill::Stormguard => self.raise_stormguard(i, r),
            Skill::BlastTremor => {
                self.blast_tremor(i, r, point, events);
                if self.hero_kit_enabled() {
                    let mut ctx = crate::heroes::engine::HeroKitContext::new(self, events, i);
                    if ctx.talent_special()
                        == crate::heroes::talents::TalentSpecial::CatherineShockwaveKnockbackStun
                    {
                        let kb_dist = ctx.talent_mod("BOUNCE_DISTANCE").unwrap_or(6.0);
                        let kb_stun = ctx.talent_mod("BOUNCE_TIME").unwrap_or(0.5);
                        let aim = ctx.resolve_target_pos(c.target, rule.range);
                        let (ax, ay) = (
                            (aim.x - origin.x) / origin.dist(aim).max(1e-4),
                            (aim.y - origin.y) / origin.dist(aim).max(1e-4),
                        );
                        let cos_thresh = 45.0_f32.to_radians().cos();
                        for ej in ctx.enemies_in_radius(origin, rule.range, false) {
                            let ep = ctx.room.entities.position(ej);
                            let d = origin.dist(ep).max(1e-4);
                            if d > 0.6
                                && ((ep.x - origin.x) * ax + (ep.y - origin.y) * ay) / d
                                    < cos_thresh
                            {
                                continue;
                            }
                            ctx.room.entities.status_mut(ej).silence.clear();
                            if ctx.room.entities[ej].kind == Kind::Hero {
                                ctx.knockback(ej, origin, kb_dist, 0.0);
                                ctx.apply_stun(ej, kb_stun);
                            }
                        }
                    }
                }
            }
            Skill::WolfMaw => self.launch_flail(i, r, point),
            Skill::IronMandate => self.land_mandate(i, r, point, events),
            Skill::Pursuit => {
                let rules = self.abilities.pursuit.as_ref().unwrap();
                self.entities.status_mut(i).captain_effects.arm().pursuit =
                    Some(rules.arm(r, self.tick, cp));
                let tick = self.tick;
                self.entities.combat_clock_mut(i).force_ready(tick);
            }
            Skill::Overwhelm => {
                let rules = self.abilities.overwhelm.as_ref().unwrap();
                self.entities.status_mut(i).captain_effects.arm().overwhelm =
                    Some(rules.charge(r, self.tick, cp));
            }
            Skill::ChillWinds => {
                let dmg_mult = if self.hero_kit_enabled() {
                    crate::heroes::engine::HeroKitContext::new(self, events, i)
                        .talent_dmg_mult(c.slot)
                } else {
                    1.0
                };
                let b = self
                    .abilities
                    .chill_winds
                    .as_ref()
                    .expect("validated Chill Winds");
                let radius = b.radius[r];
                let damage = b.damage.at(r, cp, 0.) * dmg_mult;
                let duration = b.root_seconds[r];
                let end = self.tick + (duration * TICK_HZ as f32).round() as u64;
                events.push(
                    HeroAbilityEvent::ChillWinds {
                        source: src,
                        position: origin,
                        heading: self.entities.status(i).motion_heading,
                    }
                    .into(),
                );
                let pierce = self.entities[i].item_stats.shield_pierce;
                for j in 0..self.entities.len() {
                    let target = &self.entities[j];
                    let target_pos = self.entities.position(j);
                    if !matches!(target.kind, Kind::Hero | Kind::Minion)
                        || target.team == team
                        || self.entities.hp(j) <= 0.
                        || target_pos.dist(origin) > radius
                        || !self.state.layout.clear(origin, target_pos)
                    {
                        continue;
                    }
                    let target_kind = target.kind;
                    let target_shield = target.stats.shield;
                    let tick = self.state.tick;
                    let status = self.entities.status_mut(j);
                    let rooted = !status.blocks_movement_impairment(tick);
                    if rooted {
                        status.root.apply(src, end, tick);
                    } else {
                        self.blocked_debuff(j, team, events);
                    }
                    let raw = if target_kind == Kind::Minion {
                        damage * 0.5
                    } else {
                        damage
                    };
                    let applied = crate::items::shop::mitigated(raw, target_shield, pierce);
                    let effect = if self.is_aral_lane() {
                        self.reim_spell(src, j, raw, c.slot, events)
                    } else {
                        ImpactEffect::ChillWinds
                    };
                    self.hurt_with_effect(
                        src,
                        team,
                        j,
                        applied,
                        (DamageSchool::Crystal, effect),
                        events,
                    );
                    if rooted
                        && matches!(self.layout, Layout::Aral { .. })
                        && self.entities.hp(j) > 0.
                    {
                        let instance = self.next_id;
                        self.next_id += 1;
                        let target = self.entities[j].id;
                        events.push(
                            HeroAbilityEvent::ChillWindsRoot {
                                source: src,
                                target,
                                instance,
                                movement_instance: crate::ecs::world::sim_buff_instance(
                                    target,
                                    crate::SimBuffKind::Root,
                                ),
                                duration,
                            }
                            .into(),
                        );
                    }
                }
            }
            Skill::WinterSpire => {
                let (dmg_mult, creep_ratio) = if self.hero_kit_enabled() {
                    let ctx = crate::heroes::engine::HeroKitContext::new(self, events, i);
                    let m = ctx.talent_dmg_mult(c.slot);
                    let creep = (ctx.talent_special()
                        == crate::heroes::talents::TalentSpecial::ReimSpirePathDamage)
                        .then(|| ctx.talent_mod("IMPACT_TO_TRAVEL_DAMAGE").unwrap_or(0.35));
                    (m, creep)
                } else {
                    (1.0, None)
                };
                let state = &mut *self.state;
                let a = state
                    .abilities
                    .winter_spire
                    .as_ref()
                    .expect("validated learned Winter Spire");
                let first = state.tick
                    + ((a.first_delay[r] * TICK_HZ as f32).round() as u64)
                        .saturating_sub(rule.windup);
                let second = first + (a.shatter_delay[r] * TICK_HZ as f32).round() as u64;
                let first_dmg = a.first.at(r, cp, 0.) * dmg_mult;
                let shatter_dmg = a.shatter.at(r, cp, 0.) * dmg_mult;
                for (due, damage, phase) in [
                    (first, first_dmg, SpirePhase::Impact),
                    (
                        second,
                        shatter_dmg,
                        SpirePhase::Shatter {
                            formed: first,
                            origin,
                        },
                    ),
                ] {
                    self.entities.spawn_spell(SpellEffect {
                        due,
                        src,
                        team,
                        area: Area::WinterSpire(point, a.radius[r], phase),
                        damage,
                        heal: 0.,
                        channel: 0,
                        critical: false,
                        projectile: None,
                        basic_projectile_release_tick: None,
                        nominal: None,
                        baron_splash: None,
                        trigger_kit_basic_hit: false,
                    });
                }
                if let Some(creep) = creep_ratio {
                    let mut ctx = crate::heroes::engine::HeroKitContext::new(self, events, i);
                    let travel_dmg = shatter_dmg * creep;
                    let caster_team = ctx.caster_team();
                    let path_hits: Vec<usize> = ctx
                        .room
                        .entities
                        .iter()
                        .enumerate()
                        .filter_map(|(j, e)| {
                            (e.team != caster_team
                                && ctx.room.entities.hp(j) > 0.0
                                && matches!(e.kind, Kind::Hero | Kind::Neutral | Kind::Minion)
                                && line_distance(ctx.room.entities.position(j), origin, point)
                                    <= 1.8)
                                .then_some(j)
                        })
                        .collect();
                    for pj in path_hits {
                        ctx.deal_damage(pj, travel_dmg, DamageSchool::Crystal, 0.0, false);
                    }
                }
                if matches!(self.layout, Layout::Aral { .. }) {
                    let id = self.next_id;
                    self.next_id += 1;
                    events.push(
                        HeroAbilityEvent::WinterSpireProjectile {
                            source: src,
                            id,
                            point,
                        }
                        .into(),
                    );
                }
            }
            Skill::FishFood | Skill::Splashdown | Skill::Waterwall => {
                self.cast_water(i, c.slot, c.target, r, events);
            }
            Skill::Chakram => {
                let (dmg_mult, triple_ang) = if self.hero_kit_enabled() {
                    let ctx = crate::heroes::engine::HeroKitContext::new(self, events, i);
                    let m = ctx.talent_dmg_mult(c.slot);
                    let tri = (ctx.talent_special()
                        == crate::heroes::talents::TalentSpecial::IdrisTripleChakram)
                        .then(|| ctx.talent_mod("ANGLE_MODIFIER").unwrap_or(25.0));
                    (m, tri)
                } else {
                    (1.0, None)
                };
                let (damage, refund) = if let Some(ranks) = &self.abilities.idris_b {
                    // The tooltip specifies CBASE, CR and BWR (bonus weapon ratio).
                    let items = &self.entities[i].item_stats;
                    (
                        ranks.damage.at(r, items.crystal, items.bonus_weapon) * dmg_mult,
                        Some(ranks.stamina_from_hero[r]),
                    )
                } else {
                    (
                        weapon * self.abilities.chakram_weapon_ratio * dmg_mult,
                        None,
                    )
                };
                crate::heroes::native::chakram::throw(
                    self, events, i, point, damage, refund, triple_ang,
                );
            }
            Skill::Achilles => {
                let j = aimed.unwrap();
                let (raw, duration, factor) = match &self.abilities.ringo_a {
                    Some(a) => (
                        a.damage.at(r, self.entities[i].item_stats.crystal, 0.),
                        a.duration[r],
                        1. - a.slow[r],
                    ),
                    None => (65. + r as f32 * 30., 1.5, 0.7),
                };
                if !self
                    .entities
                    .status(j)
                    .blocks_movement_impairment(self.state.tick)
                {
                    let until = self.tick + (duration * TICK_HZ as f32).ceil() as u64;
                    let tick = self.tick;
                    let s = self.entities.status_mut(j);
                    s.slow_from(src, factor, until, tick);
                }
                let dmg = crate::items::shop::mitigated(
                    raw * self.entities.long_shot(i).map_or(1., |t| t.damage),
                    self.entities[j].stats.shield,
                    self.entities[i].item_stats.shield_pierce,
                );
                self.hurt(src, team, j, dmg, DamageSchool::Crystal, events);
            }
            Skill::Twirl => {
                let duration = self
                    .state
                    .abilities
                    .ringo_b
                    .as_ref()
                    .map_or(60, |b| (b.duration[r] * TICK_HZ as f32).ceil() as u64);
                let tick = self.state.tick;
                let twirl_rank = self.state.abilities.ringo_b.as_ref().map(|_| r);
                let s = self.entities.status_mut(i);
                s.haste_until = tick + duration;
                s.twirl_rank = twirl_rank;
                self.entities.combat_clock_mut(i).force_ready(tick);
            }
            Skill::Hellfire => {
                let dmg_mult = if self.hero_kit_enabled() {
                    crate::heroes::engine::HeroKitContext::new(self, events, i)
                        .talent_dmg_mult(c.slot)
                } else {
                    1.0
                };
                let projectile =
                    self.launch_ability_projectile(src, c.slot, CastTarget::Entity(id), events);
                let state = &mut *self.state;
                let j = aimed.unwrap();
                let travel =
                    (origin.dist(self.entities.position(j)) * TICK_HZ as f32 / 12.).ceil() as u64;
                if let Some(c) = &state.abilities.ringo_c {
                    let cp = self.entities[i].item_stats.crystal;
                    let impact = state.tick + travel;
                    let impact_dmg = c.impact.at(r, cp, 0.) * dmg_mult;
                    let base = SpellEffect {
                        due: impact,
                        src,
                        team,
                        area: Area::Hellfire(id, c.radius[r], true),
                        damage: impact_dmg,
                        heal: 0.,
                        channel: 0,
                        critical: false,
                        projectile: None,
                        basic_projectile_release_tick: None,
                        nominal: None,
                        baron_splash: None,
                        trigger_kit_basic_hit: false,
                    };
                    self.entities.spawn_spell(base.launched(projectile, id));
                    for second in 1..=c.duration[r] as u64 {
                        self.entities.spawn_spell(
                            SpellEffect {
                                due: impact + second * TICK_HZ,
                                area: Area::Hellfire(id, c.burn_radius[r], false),
                                damage: c.burn.at(r, cp, 0.) * dmg_mult,
                                ..base
                            }
                            .bonus_payload(projectile, id),
                        );
                    }
                    return;
                }
                let damage = (140. + r as f32 * 45.) * dmg_mult;
                self.entities.spawn_spell(
                    SpellEffect::impact(
                        self.tick + travel,
                        src,
                        team,
                        id,
                        damage,
                        DamageSchool::True,
                    )
                    .launched(projectile, id),
                );
                for n in 1..=3 {
                    self.entities.spawn_spell(
                        SpellEffect::impact(
                            self.tick + travel + n * TICK_HZ,
                            src,
                            team,
                            id,
                            damage * 0.16,
                            DamageSchool::True,
                        )
                        .bonus_payload(projectile, id),
                    );
                }
            }
            Skill::Gift if self.abilities.fire.is_some() => {
                let fort_info = if self.hero_kit_enabled() {
                    let ctx = crate::heroes::engine::HeroKitContext::new(self, events, i);
                    (ctx.talent_special()
                        == crate::heroes::talents::TalentSpecial::AdagioGiftFortified)
                        .then(|| ctx.talent_mod("HEAL_TO_FORTIFIED_RATIO").unwrap_or(0.8))
                } else {
                    None
                };
                let tj = aimed.unwrap();
                let hp_before = self.entities.hp(tj);
                self.gift_of_fire(i, tj, r, events);
                if let Some(ratio) = fort_info {
                    let burst = (self.entities.hp(tj) - hp_before).max(40.0 + 20.0 * r as f32);
                    crate::heroes::engine::HeroKitContext::new(self, events, i).grant_fortified(
                        tj,
                        burst * ratio,
                        3.0,
                    );
                }
            }
            Skill::Gift => {
                let j = aimed.unwrap();
                let (heal_mult, fort_info) = if self.hero_kit_enabled() {
                    let ctx = crate::heroes::engine::HeroKitContext::new(self, events, i);
                    let hm = ctx.talent_heal_mult(c.slot);
                    let fi = (ctx.talent_special()
                        == crate::heroes::talents::TalentSpecial::AdagioGiftFortified)
                        .then(|| ctx.talent_mod("HEAL_TO_FORTIFIED_RATIO").unwrap_or(0.8));
                    (hm, fi)
                } else {
                    (1.0, None)
                };
                let amt = (self
                    .abilities
                    .other
                    .as_ref()
                    .map_or(45. + 25. * r as f32, |o| o.gift.at(r, cp, 0.))
                    + bonus_hp * self.abilities.gift_hp)
                    * heal_mult;
                self.heal(src, j, amt, events);
                if let Some(ratio) = fort_info {
                    crate::heroes::engine::HeroKitContext::new(self, events, i).grant_fortified(
                        j,
                        amt * ratio,
                        3.0,
                    );
                }
            }
            Skill::Agent => {
                let target_idx = aimed.unwrap();
                if let Some(f) = &self.state.abilities.fire {
                    self.entities
                        .combat_clock_mut(i)
                        .force_ready(self.state.tick);
                    let s = self.entities.status_mut(target_idx);
                    s.agent_source = src;
                    s.agent_burn_bonus = f.agent.at(r, cp, 0.);
                }
                let empowered = self.state.abilities.empower[r] as u8;
                let target_id = self.entities[target_idx].id;
                let (empower_damage, agent_crystal_until) = if let Some(o) =
                    &self.state.abilities.other
                {
                    (
                        o.agent.at(r, cp, 0.)
                            + if target_id == src {
                                o.self_agent.at(r, cp, 0.)
                            } else {
                                0.
                            },
                        Some(
                            self.state.tick + (o.agent_duration[r] * TICK_HZ as f32).round() as u64,
                        ),
                    )
                } else {
                    (25. + r as f32 * 10., None)
                };
                let s = self.entities.status_mut(target_idx);
                s.empowered = empowered;
                s.empower_damage = empower_damage;
                if let Some(until) = agent_crystal_until {
                    s.agent_crystal_until = Some(until);
                }
            }
            Skill::Sigil if self.abilities.sigil.is_some() => {
                self.start_sigil(i, r, point);
            }
            Skill::Sigil => {
                let state = &mut *self.state;
                let bonus = bonus_hp;
                let heal = state.abilities.sigil_heal[r] + bonus * state.abilities.sigil_hp;
                for sec in 0..3 {
                    self.entities.spawn_spell(SpellEffect {
                        due: state.tick + 1 + sec * TICK_HZ,
                        src,
                        team,
                        area: Area::Circle(
                            point,
                            state
                                .abilities
                                .other
                                .as_ref()
                                .map_or(2.5, |o| o.sigil_radius[r]),
                        ),
                        damage: state
                            .abilities
                            .other
                            .as_ref()
                            .map_or(40. + 15. * r as f32, |o| o.sigil_dps.at(r, cp, 0.)),
                        heal,
                        channel: 0,
                        critical: false,
                        projectile: None,
                        basic_projectile_release_tick: None,
                        nominal: None,
                        baron_splash: None,
                        trigger_kit_basic_hit: false,
                    });
                }
            }
            Skill::Suppress | Skill::Strike => {
                let token = self.tick;
                self.entities.status_mut(i).channel = token;
                let mut area = Area::Line(origin, point, 1.4);
                let (hits, pulse, damage) = if s == Skill::Strike {
                    (
                        self.abilities.strike_hits,
                        5.,
                        self.abilities
                            .other
                            .as_ref()
                            .map_or(self.abilities.strike_dmg, |o| o.shin.at(r, cp, 0.)),
                    )
                } else if let Some(o) = &self.abilities.other {
                    let count = o.saw_ticks[r];
                    area = Area::Suppression {
                        from: origin,
                        to: point,
                        slow: 1. - o.saw_slow[r],
                        ticks: (o.saw_slow_duration[r] * TICK_HZ as f32).round() as u64,
                        minion_multiplier: 1. - o.saw_minion_reduction[r],
                    };
                    (
                        count as u8,
                        o.saw_duration[r] * TICK_HZ as f32 / count,
                        o.saw_dps.at(r, cp, 0.) * o.saw_duration[r] / count,
                    )
                } else {
                    (4, 10., self.abilities.suppress_dps[r] * 0.5)
                };
                self.entities.status_mut(i).channel_until =
                    self.tick + 1 + (f32::from(hits - 1) * pulse).round() as u64;
                let state = &mut *self.state;
                for n in 0..hits {
                    self.entities.spawn_spell(SpellEffect {
                        due: state.tick + 1 + (f32::from(n) * pulse).round() as u64,
                        src,
                        team,
                        area,
                        damage,
                        heal: 0.,
                        channel: token,
                        critical: false,
                        projectile: None,
                        basic_projectile_release_tick: None,
                        nominal: None,
                        baron_splash: None,
                        trigger_kit_basic_hit: false,
                    });
                }
            }
            Skill::Wind if self.abilities.twister.is_some() => {
                self.begin_twister(i, r, point);
                if self.hero_kit_enabled() {
                    let mut ctx = crate::heroes::engine::HeroKitContext::new(self, events, i);
                    if ctx.talent_special()
                        == crate::heroes::talents::TalentSpecial::KarasTwisterHeal
                    {
                        let per_hero = ctx.talent_mod("HEAL_ON_ATTACK").unwrap_or(125.0);
                        let heal_mult = ctx.talent_heal_mult(c.slot);
                        let caster_team = ctx.caster_team();
                        let heroes_hit = ctx
                            .room
                            .entities
                            .iter()
                            .enumerate()
                            .filter(|&(j, e)| {
                                e.team != caster_team
                                    && ctx.room.entities.hp(j) > 0.0
                                    && e.kind == Kind::Hero
                                    && line_distance(ctx.room.entities.position(j), origin, point)
                                        <= 2.2
                            })
                            .count();
                        if heroes_hit > 0 {
                            ctx.heal_unit(i, per_hero * (heroes_hit as f32) * heal_mult);
                        }
                    }
                }
            }
            Skill::Wind => {
                let dmg_mult = if self.hero_kit_enabled() {
                    crate::heroes::engine::HeroKitContext::new(self, events, i)
                        .talent_dmg_mult(c.slot)
                } else {
                    1.0
                };
                self.entities.spawn_spell(SpellEffect {
                    due: self.tick + 1,
                    src,
                    team,
                    area: Area::Circle(point, 2.),
                    damage: self
                        .state
                        .abilities
                        .other
                        .as_ref()
                        .map_or(self.state.abilities.wind_dmg[r], |o| o.karas.at(r, cp, 0.))
                        * dmg_mult,
                    heal: 0.,
                    channel: 0,
                    critical: false,
                    projectile: None,
                    basic_projectile_release_tick: None,
                    nominal: None,
                    baron_splash: None,
                    trigger_kit_basic_hit: false,
                });
                if self.hero_kit_enabled() {
                    let mut ctx = crate::heroes::engine::HeroKitContext::new(self, events, i);
                    if ctx.talent_special()
                        == crate::heroes::talents::TalentSpecial::KarasTwisterHeal
                    {
                        let per_hero = ctx.talent_mod("HEAL_ON_ATTACK").unwrap_or(125.0);
                        let heal_mult = ctx.talent_heal_mult(c.slot);
                        let hits = ctx
                            .enemies_in_radius(point, 2.0, true)
                            .into_iter()
                            .filter(|&j| ctx.room.entities[j].kind == Kind::Hero)
                            .count();
                        if hits > 0 {
                            ctx.heal_unit(i, per_hero * (hits as f32) * heal_mult);
                        }
                    }
                }
            }
        }
        if self.hero_kit_enabled()
            && let Some(spec) = crate::heroes::kits::kit_spec(self.entities[i].type_id)
            && let Some(on_cast) = spec.perk.on_ability_cast
        {
            let mut ctx = crate::heroes::engine::HeroKitContext::new(self, events, i);
            on_cast(&mut ctx, c.slot, (r as u8) + 1, c.target);
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize)]
enum SpirePhase {
    Impact,
    Shatter { formed: u64, origin: Position },
}

impl Room<'_> {
    /// The second hit owns the field between emergence and shatter.
    /// ARAL 01 #3666, #3736, #3923 (0.4 s flight, 1 s on the ground).
    pub(crate) fn active_spires(&self) -> impl Iterator<Item = crate::ActiveCombatChild> + '_ {
        self.entities
            .spells_with_handles::<SpellEffect>()
            .filter_map(move |(id, spell)| {
                let Area::WinterSpire(position, _, SpirePhase::Shatter { formed, origin }) =
                    spell.area
                else {
                    return None;
                };
                (formed <= self.tick && self.tick < spell.due).then(|| crate::ActiveCombatChild {
                    id: id.to_bits(),
                    owner: spell.src,
                    template: halcyon_data::CombatChildTemplate::ReimA,
                    armed_at: None,
                    portal_exit: None,
                    cast_origin: Some(origin),
                    motion_heading: None,
                    position,
                    remaining_seconds: (spell.due - self.tick) as f32 / TICK_HZ as f32,
                    active_phase: true,
                })
            })
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
enum Area {
    Kick(crate::heroes::native::amael::Flight),
    BasicTarget(u32, DamageSchool),
    LyraWindup(lyra::Windup),
    LyraImpact(u32, lyra::Missile),
    ItemTarget(u32, DamageSchool),
    RingoSplit(u32),
    Target(u32, DamageSchool),
    NpcWindup {
        target: u32,
        committed_lane_weapon: Option<f32>,
    },
    TargetedImpact {
        target: u32,
        strike: crate::heroes::engine::strike::Strike,
        effect: crate::ImpactEffect,
    },
    MeleeSwing {
        target: u32,
        school: DamageSchool,
        attack_passives: bool,
        bonus_crystal: f32,
        lifesteal: f32,
        played: Option<u64>,
    },
    HeroWindup(shot::Reservation),
    Hellfire(u32, f32, bool),
    WinterSpire(Position, f32, SpirePhase),
    Circle(Position, f32),
    Line(Position, Position, f32),
    Suppression {
        from: Position,
        to: Position,
        slow: f32,
        ticks: u64,
        minion_multiplier: f32,
    },
}
/// Snapshot when the basic is committed. An older shot already in flight
/// cannot consume a newly started charge or gain a stun during travel.
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct YlvaCharge {
    pub damage: f32,
    pub stun: f32,
    pub item_damage: f32,
}

#[derive(bevy_ecs::prelude::Component, Clone, Copy, Debug, Serialize)]
pub(crate) struct SpellEffect {
    due: u64,
    src: u32,
    team: u8,
    area: Area,
    #[serde(skip_serializing_if = "Option::is_none")]
    projectile: Option<TargetedProjectile>,
    damage: f32,
    heal: f32,
    channel: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    critical: bool,
    #[serde(skip)]
    basic_projectile_release_tick: Option<u64>,
    /// Keep the launch operand across both melee windup and projectile flight.
    #[serde(skip_serializing_if = "Option::is_none")]
    nominal: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    baron_splash: Option<f32>,
    #[serde(skip)]
    trigger_kit_basic_hit: bool,
}
impl SpellEffect {
    pub(crate) fn with_ylva_charge(mut self, position: Position, charge: YlvaCharge) -> Self {
        let speed = if charge.stun > 0. { 42. } else { 28. };
        self.projectile.as_mut().expect("committed basic").flight = Flight::Homing {
            position,
            step: speed / TICK_HZ as f32,
            charge: Some(charge),
        };
        self.due = self.basic_projectile_release_tick.expect("released basic") + 1;
        self
    }

    pub(crate) fn launched(mut self, id: crate::ProjectileId, target: u32) -> Self {
        self.projectile = Some(TargetedProjectile {
            id,
            target,
            npc_source_kind: None,
            flight: Flight::Scheduled,
        });
        self
    }

    pub(crate) fn bonus_payload(mut self, id: crate::ProjectileId, target: u32) -> Self {
        self.projectile = Some(TargetedProjectile {
            id,
            target,
            npc_source_kind: None,
            flight: Flight::Bonus,
        });
        self
    }

    pub(crate) fn with_attack_damage(mut self, critical: bool, nominal: Option<f32>) -> Self {
        self.critical = critical;
        self.nominal = nominal;
        self
    }

    pub(crate) fn with_basic_projectile_release(mut self, tick: u64) -> Self {
        self.basic_projectile_release_tick = Some(tick);
        self
    }

    pub(crate) fn with_baron_splash(mut self, splash: Option<f32>) -> Self {
        self.baron_splash = splash;
        self
    }

    pub(crate) fn with_kit_basic_hit(mut self) -> Self {
        self.trigger_kit_basic_hit = true;
        self
    }

    fn finish_basic_kit_hit(
        self,
        world: &mut Room<'_>,
        target: usize,
        live_on_arrival: bool,
        impact: crate::ecs::progression::ImpactSpan<'_>,
    ) {
        if self.trigger_kit_basic_hit
            && live_on_arrival
            && let Some(source) = world.index(self.src)
        {
            world.kit_on_basic_impact(source, target, self.damage, self.critical, impact);
        }
    }

    fn finish_baron_rocket(
        self,
        world: &mut Room<'_>,
        target: usize,
        live_on_arrival: bool,
        events: &mut Vec<Event>,
    ) {
        if let Some(splash) = self.baron_splash
            && live_on_arrival
            && let Some(source) = world.index(self.src)
        {
            let now_tick = world.tick;
            if let Some(k) = world.entities.hero_kit_mut(source) {
                k.timers[3] = now_tick;
            }
            let mut ctx = crate::heroes::engine::HeroKitContext::new(world, events, source);
            crate::heroes::kits::baron_rocket_splash(&mut ctx, target, splash);
        }
    }

    fn attack_damage(self, school: DamageSchool) -> crate::ecs::progression::AttackDamage {
        crate::ecs::progression::AttackDamage {
            school,
            effect: crate::ImpactEffect::Standard,
            critical: self.critical,
            npc_source_kind: self.projectile.and_then(|shot| shot.npc_source_kind),
            basic_projectile_release_tick: self.basic_projectile_release_tick,
            nominal: self.nominal,
            shot: None,
            on_contact: None,
        }
    }
    #[cfg(test)]
    pub(crate) fn melee_swing(self, attack_passives: bool, bonus_crystal: f32) -> Self {
        self.melee_swing_with_options(attack_passives, bonus_crystal, 0., None)
    }

    pub(crate) fn start_melee_swing(
        self,
        world: &mut Room<'_>,
        actor: usize,
        attack_passives: bool,
        bonus_crystal: f32,
        lifesteal: f32,
    ) {
        let swing = self.melee_swing_with_options(
            attack_passives,
            bonus_crystal,
            lifesteal,
            Some(world.tick),
        );
        swing.reserve_attempt(world, actor);
        world.entities.spawn_spell(swing);
    }

    fn melee_swing_with_options(
        self,
        attack_passives: bool,
        bonus_crystal: f32,
        lifesteal: f32,
        played: Option<u64>,
    ) -> Self {
        let Area::Target(target, school) = self.area else {
            unreachable!("a melee swing is aimed at one target");
        };
        Self {
            area: Area::MeleeSwing {
                target,
                school,
                attack_passives,
                bonus_crystal,
                lifesteal,
                played,
            },
            ..self
        }
    }

    pub(crate) fn targeted_impact(
        mut self,
        strike: crate::heroes::engine::strike::Strike,
        effect: crate::ImpactEffect,
    ) -> Self {
        let Area::Target(target, _) = self.area else {
            unreachable!("a targeted strike requires an actor");
        };
        self.area = Area::TargetedImpact {
            target,
            strike,
            effect,
        };
        self
    }

    pub(crate) fn defer_hero_projectile(
        mut self,
        id: crate::ProjectileId,
        release_tick: u64,
        projectile: HeroWindup,
        bonus_crystal: f32,
    ) -> Self {
        let (target, school, basic) = match self.area {
            Area::BasicTarget(target, school) => (target, school, true),
            Area::Target(target, school) => (target, school, false),
            _ => unreachable!("hero projectile needs a basic target area"),
        };
        self.area = Area::HeroWindup(shot::Reservation {
            id,
            target,
            school,
            projectile,
            basic,
            bonus_crystal,
        });
        self.with_basic_projectile_release(release_tick)
    }

    pub(crate) fn npc_windup(
        due: u64,
        src: u32,
        team: u8,
        target: u32,
        damage: f32,
        committed_lane_weapon: Option<f32>,
    ) -> Self {
        Self {
            due,
            src,
            team,
            area: Area::NpcWindup {
                target,
                committed_lane_weapon,
            },
            damage,
            heal: 0.,
            channel: 0,
            critical: false,
            projectile: None,
            basic_projectile_release_tick: None,
            nominal: None,
            baron_splash: None,
            trigger_kit_basic_hit: false,
        }
    }

    pub(crate) fn ringo_split(due: u64, src: u32, team: u8, target: u32, damage: f32) -> Self {
        let mut effect = Self::impact(due, src, team, target, damage, DamageSchool::Weapon);
        effect.area = Area::RingoSplit(target);
        effect.nominal = Some(damage);
        effect
    }

    pub fn basic_impact(
        due: u64,
        src: u32,
        team: u8,
        id: u32,
        damage: f32,
        school: DamageSchool,
    ) -> Self {
        let mut result = Self::impact(due, src, team, id, damage, school);
        result.area = Area::BasicTarget(id, school);
        result
    }
    pub(crate) fn item_impact(
        due: u64,
        src: u32,
        team: u8,
        id: u32,
        damage: f32,
        school: DamageSchool,
    ) -> Self {
        let mut result = Self::impact(due, src, team, id, damage, school);
        result.area = Area::ItemTarget(id, school);
        result
    }

    pub fn impact(
        due: u64,
        src: u32,
        team: u8,
        id: u32,
        damage: f32,
        school: DamageSchool,
    ) -> Self {
        Self {
            due,
            src,
            team,
            area: Area::Target(id, school),
            damage,
            heal: 0.,
            channel: 0,
            critical: false,
            projectile: None,
            basic_projectile_release_tick: None,
            nominal: None,
            baron_splash: None,
            trigger_kit_basic_hit: false,
        }
    }
}
const NPC_FLIGHT_DISTANCE_BAND: f32 = 2.;

/// Median launch-to-impact delays by two-unit separation band, quantized to
/// 20 Hz. The sparse outer bands reuse the last populated band.
fn npc_flight_ticks(template: u16, victim: u16, distance: f32) -> u64 {
    use halcyon_data::TemplateRole;

    let Some(tpl) = EntityTemplate::from_raw(template) else {
        unreachable!("only measured NPC ranged templates schedule a windup");
    };
    let bins = match tpl.role() {
        TemplateRole::Tower5v5 if tpl == EntityTemplate::OuterTurret5v5 => {
            match EntityTemplate::from_raw(victim).map(EntityTemplate::role) {
                Some(TemplateRole::MinionRange5v5 | TemplateRole::MinionMelee5v5) => return 7,
                Some(TemplateRole::MinionSiege5v5) => return 5,
                Some(
                    TemplateRole::Hero
                    | TemplateRole::Tower3v3
                    | TemplateRole::Tower5v5
                    | TemplateRole::Crystal3v3
                    | TemplateRole::Crystal5v5
                    | TemplateRole::MinionRanged3v3
                    | TemplateRole::MinionLead3v3
                    | TemplateRole::MinionTank3v3
                    | TemplateRole::MinionCaptain5v5
                    | TemplateRole::CombatNeutral
                    | TemplateRole::VisionDevice
                    | TemplateRole::SceneryOrShop,
                )
                | None => [4, 4, 6, 10, 14],
            }
        }
        TemplateRole::Tower3v3
        | TemplateRole::Tower5v5
        | TemplateRole::Crystal3v3
        | TemplateRole::Crystal5v5 => [4, 4, 6, 10, 14],
        TemplateRole::MinionRanged3v3 => [2, 6, 12, 14, 14],
        TemplateRole::MinionLead3v3 => [2, 6, 10, 10, 10],
        TemplateRole::MinionRange5v5
        | TemplateRole::MinionSiege5v5
        | TemplateRole::MinionCaptain5v5
        | TemplateRole::CombatNeutral => [2, 6, 10, 12, 14],
        TemplateRole::Hero
        | TemplateRole::MinionTank3v3
        | TemplateRole::MinionMelee5v5
        | TemplateRole::VisionDevice
        | TemplateRole::SceneryOrShop => {
            unreachable!("only measured NPC ranged templates schedule a windup")
        }
    };
    bins[((distance / NPC_FLIGHT_DISTANCE_BAND) as usize).min(bins.len() - 1)]
}

pub(crate) fn line_distance(p: Position, a: Position, b: Position) -> f32 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let denom = dx * dx + dy * dy;
    if denom == 0. {
        return p.dist(a);
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / denom).clamp(0., 1.);
    p.dist(Position {
        x: a.x + dx * t,
        y: a.y + dy * t,
    })
}
impl Room<'_> {
    pub(crate) fn predicted_hp_for(&self, target_id: u32, hp: f32, at: u64) -> f32 {
        let incoming: f32 = self
            .entities
            .spells::<SpellEffect>()
            .filter(|v| {
                !v.projectile.is_some_and(|p| matches!(p.flight, Flight::Homing { .. }))
                    && v.due <= at
                    && matches!(v.area, Area::Target(id, _) | Area::BasicTarget(id, _) if id == target_id)
            })
            .map(|v| v.damage)
            .sum();
        (hp - incoming).max(0.)
    }

    /// A teammate may have committed a last hit since the last bot decision.
    /// Count only an uninterrupted swing about to land, without assuming
    /// penetration, extra on-hit effects or a future critical roll.
    pub(crate) fn ally_finishing_minion(&self, actor: usize, target: usize) -> bool {
        let ally = &self.entities[actor];
        let victim = &self.entities[target];
        let shield = self.entities.shield_state(target);
        let health = self.entities.hp(target) + shield.barrier + shield.fortified_health;
        self.entities.spells::<SpellEffect>().any(|hit| {
            hit.team == ally.team
                && hit.src != ally.id
                && hit.due <= self.tick + 1
                && matches!(hit.area, Area::MeleeSwing {
                    target, played: Some(_), school: DamageSchool::Weapon, ..
                } if target == victim.id)
                && !hit.basic_windup_interrupted(self, victim.id)
                && crate::items::shop::mitigated(hit.damage, victim.stats.armor, 0.) >= health
        })
    }

    pub(crate) fn npc_launch_delay(&self, attacker: &Entity, victim: &Entity) -> Option<u64> {
        use halcyon_data::TemplateRole;

        let role = EntityTemplate::from_raw(attacker.type_id)?.role();
        match self.layout {
            Layout::Validation => None,
            Layout::SoloMid { .. } => {
                if attacker.kind == Kind::Tower
                    && attacker.type_id == EntityTemplate::OuterTurret5v5.as_raw()
                    && matches!(attacker.id, 510 | 512 | 514)
                    && victim.kind == Kind::Minion
                    && matches!(
                        EntityTemplate::from_raw(victim.type_id),
                        Some(
                            EntityTemplate::MinionRange5v5
                                | EntityTemplate::MinionMelee5v5
                                | EntityTemplate::MinionSiege5v5
                        )
                    )
                {
                    return Some(2);
                }
                match (attacker.kind, role) {
                    (Kind::Tower, TemplateRole::Tower5v5)
                    | (Kind::Crystal, TemplateRole::Crystal5v5) => Some(4),
                    (
                        Kind::Minion,
                        TemplateRole::MinionRange5v5
                        | TemplateRole::MinionSiege5v5
                        | TemplateRole::MinionCaptain5v5,
                    ) => Some(6),
                    (Kind::Neutral, TemplateRole::CombatNeutral) if attacker.stats.range >= 4.0 => {
                        Some(6)
                    }
                    (
                        Kind::Hero
                        | Kind::Minion
                        | Kind::Tower
                        | Kind::Crystal
                        | Kind::Armory
                        | Kind::Neutral,
                        TemplateRole::Hero
                        | TemplateRole::Tower3v3
                        | TemplateRole::Tower5v5
                        | TemplateRole::Crystal3v3
                        | TemplateRole::Crystal5v5
                        | TemplateRole::MinionRanged3v3
                        | TemplateRole::MinionLead3v3
                        | TemplateRole::MinionTank3v3
                        | TemplateRole::MinionRange5v5
                        | TemplateRole::MinionMelee5v5
                        | TemplateRole::MinionSiege5v5
                        | TemplateRole::MinionCaptain5v5
                        | TemplateRole::CombatNeutral
                        | TemplateRole::VisionDevice
                        | TemplateRole::SceneryOrShop,
                    ) => None,
                }
            }
            Layout::Aral { .. } | Layout::HalcyonFold { .. } | Layout::Blitz { .. } => {
                match (attacker.kind, role) {
                    (Kind::Tower, TemplateRole::Tower3v3) => Some(6),
                    (Kind::Minion, TemplateRole::MinionRanged3v3 | TemplateRole::MinionLead3v3) => {
                        Some(10)
                    }
                    (Kind::Neutral, TemplateRole::CombatNeutral) if attacker.stats.range >= 4.0 => {
                        Some(6)
                    }
                    (
                        Kind::Hero
                        | Kind::Minion
                        | Kind::Tower
                        | Kind::Crystal
                        | Kind::Armory
                        | Kind::Neutral,
                        TemplateRole::Hero
                        | TemplateRole::Tower3v3
                        | TemplateRole::Tower5v5
                        | TemplateRole::Crystal3v3
                        | TemplateRole::Crystal5v5
                        | TemplateRole::MinionRanged3v3
                        | TemplateRole::MinionLead3v3
                        | TemplateRole::MinionTank3v3
                        | TemplateRole::MinionRange5v5
                        | TemplateRole::MinionMelee5v5
                        | TemplateRole::MinionSiege5v5
                        | TemplateRole::MinionCaptain5v5
                        | TemplateRole::CombatNeutral
                        | TemplateRole::VisionDevice
                        | TemplateRole::SceneryOrShop,
                    ) => None,
                }
            }
        }
    }
}

impl crate::combat::persistent_spells::TimedSpell for SpellEffect {
    fn phase(&self, tick: u64) -> persistent_spells::Phase {
        use persistent_spells::Phase;
        if self.due == tick && matches!(self.area, Area::MeleeSwing { .. }) {
            Phase::MeleeContact
        } else {
            Phase::CastOrder
        }
    }
    fn expired_before_step(&self, _: u64) -> bool {
        false
    }
    fn begin_impact(&mut self) -> Self {
        *self
    }
    fn advance(
        &mut self,
        _: bevy_ecs::entity::Entity,
        world: &mut Room<'_>,
        events: &mut Vec<Event>,
    ) -> bool {
        if let Some(mut shot) = self.projectile {
            if world.winner.is_some() {
                shot.end(
                    world,
                    self.src,
                    None,
                    crate::ProjectileEnd::MatchEnded,
                    events,
                );
                return false;
            }
            if let Flight::RiseRocket { aim } = &mut shot.flight
                && let Some(victim) = world.index(shot.target)
            {
                *aim = world.entities.position(victim);
                self.projectile = Some(shot);
            }
            if self.due > world.tick {
                return true;
            }
            let Some(victim) = world
                .index(shot.target)
                .filter(|&i| world.entities.hp(i) > 0.)
            else {
                // ARAL 00 #98489–98501. A tower falls after the attack
                // order but before 961. Only the beam and Current still
                // connect, with no damage, lifesteal or other on-hit work.
                if self.trigger_kit_basic_hit
                    && world.is_aral_lane()
                    && let Some(caster) = world.index(self.src)
                    && world.entities[caster].type_id == EntityTemplate::Varya.as_raw()
                    && let Some(victim) = world.index(shot.target)
                {
                    let mut ctx = crate::heroes::engine::HeroKitContext::new(world, events, caster);
                    crate::heroes::kits::varya_beam(&mut ctx, victim);
                    world.aral_current_chain(caster, shot.target, events);
                }
                // c65272bb at 124.874 s: 040D/3f96 is already in flight.
                // Mortar kills 2d9b. The rocket only hits 2e01 with splash.
                // Do not run item passives or the primary kit callback.
                if let Flight::RiseRocket { aim } = shot.flight
                    && let Some(splash) = self.baron_splash
                    && let Some(caster) = world.index(self.src)
                {
                    world.resolve_projectile(shot.id, events, |world, events| {
                        let mut ctx =
                            crate::heroes::engine::HeroKitContext::new(world, events, caster);
                        crate::heroes::kits::baron_rocket_splash_at(&mut ctx, aim, None, splash);
                    });
                    shot.end(
                        world,
                        self.src,
                        Some(aim),
                        crate::ProjectileEnd::Arrived,
                        events,
                    );
                    return false;
                }
                let position = world.index(shot.target).map(|i| world.entities.position(i));
                shot.end(
                    world,
                    self.src,
                    position,
                    crate::ProjectileEnd::TargetLost,
                    events,
                );
                return false;
            };
            let position = world.entities.position(victim);
            if !shot.advance(position) {
                self.projectile = Some(shot);
                self.due = world.tick + 1;
                return true;
            }
            world.resolve_projectile(shot.id, events, |world, events| {
                // 8033dd36 records 13404..13408: crystal bonus, weapon
                // impact and stun all belong to the same tracked arrival.
                if let Flight::Homing {
                    charge: Some(charge),
                    ..
                } = shot.flight
                    && let Some(source) = world.index(self.src)
                {
                    let mut ctx = crate::heroes::engine::HeroKitContext::new(world, events, source);
                    ctx.deal_damage_with_effect(
                        victim,
                        charge.damage,
                        DamageSchool::Crystal,
                        0.0,
                        false,
                        crate::ImpactEffect::YlvaChargeShot {
                            fully_charged: charge.stun > 0.,
                        },
                    );
                    if world.entities.hp(victim) > 0. {
                        self.resolve_effect(world, events);
                    }
                    if charge.stun > 0. && world.entities.hp(victim) > 0. {
                        crate::heroes::engine::HeroKitContext::new(world, events, source)
                            .apply_stun(victim, charge.stun);
                    }
                    if charge.item_damage > 0. && world.entities.hp(victim) > 0. {
                        world.hurt_item(
                            self.src,
                            self.team,
                            victim,
                            charge.item_damage,
                            DamageSchool::Crystal,
                            events,
                        );
                    }
                } else {
                    self.resolve_effect(world, events);
                }
            });
            shot.end(
                world,
                self.src,
                Some(position),
                crate::ProjectileEnd::Arrived,
                events,
            );
            return false;
        }
        self.resolve_effect(world, events)
    }
}

impl Room<'_> {
    pub(crate) fn has_active_channel_beam(&self, actor: u32) -> bool {
        let tick = self.state.tick;
        self.entities
            .spells::<crate::heroes::engine::KitEffect>()
            .any(|k| {
                k.owner_id == actor
                    && matches!(
                        k.kind,
                        crate::heroes::engine::KitEffectKind::ChannelBeam { end_tick, .. }
                            if tick < end_tick
                    )
            })
    }

    pub(crate) fn has_active_locked_channel_beam(&self, actor: u32) -> bool {
        let tick = self.state.tick;
        self.entities
            .spells::<crate::heroes::engine::KitEffect>()
            .any(|k| {
                k.owner_id == actor
                    && matches!(
                        k.kind,
                        crate::heroes::engine::KitEffectKind::ChannelBeam {
                            end_tick,
                            lock_caster: true,
                            ..
                        } if tick < end_tick
                    )
            })
    }

    pub(crate) fn cancel_active_channel_beams_pending(&mut self, actor: u32, locked_only: bool) {
        while let Some(removed) = self
            .entities
            .remove_spell::<crate::heroes::engine::KitEffect>(|k| {
                k.owner_id == actor
                    && matches!(
                        k.kind,
                        crate::heroes::engine::KitEffectKind::ChannelBeam { lock_caster, .. }
                            if !locked_only || lock_caster
                    )
            })
        {
            if let crate::heroes::engine::KitEffectKind::ChannelBeam { ability_slot, .. } =
                removed.kind
            {
                let slot = match ability_slot {
                    0 => AbilitySlot::A,
                    1 => AbilitySlot::B,
                    _ => AbilitySlot::C,
                };
                self.state.pending_item_events.push(
                    CombatEvent::CastCancelled {
                        source: actor,
                        slot,
                    }
                    .into(),
                );
            }
        }
    }
}

impl SpellEffect {
    fn cancel_windup(self, world: &mut Room<'_>, events: &mut Vec<Event>) {
        self.retire_attempt(world);
        if let Area::HeroWindup(attack) = self.area {
            attack.cancel(self.src, events);
        }
        if let Area::HeroWindup(shot::Reservation { id, target, .. })
        | Area::LyraWindup(lyra::Windup {
            first: id,
            next: lyra::Round::Light,
            target,
            ..
        }) = self.area
        {
            world.finish_basic_reservation(self.src, target, Some(id));
            events.push(
                CombatEvent::ProjectileEnded {
                    projectile: id,
                    source: self.src,
                    target: Some(target),
                    position: None,
                    reason: crate::ProjectileEnd::CancelledBeforeLaunch,
                }
                .into(),
            );
        }
    }

    fn resolve_effect(&mut self, world: &mut Room<'_>, events: &mut Vec<Event>) -> bool {
        if world.winner.is_some() {
            self.cancel_windup(world, events);
            return false;
        }
        if let Area::LyraWindup(windup) = self.area {
            return self.advance_lyra(windup, world, events);
        }
        if let Area::HeroWindup(attack) = self.area {
            return self.advance_hero_windup(attack, world, events);
        }
        if let Area::MeleeSwing {
            target,
            school,
            attack_passives,
            bonus_crystal,
            lifesteal,
            ..
        } = self.area
        {
            if self.basic_windup_interrupted(world, target) {
                self.retire_attempt(world);
                world.finish_basic_reservation(self.src, target, None);
                events.push(
                    CombatEvent::AttackSwingCancelled {
                        source: self.src,
                        target,
                    }
                    .into(),
                );
                return false;
            }
            if self.due > world.tick {
                return true;
            }
            self.retire_attempt(world);
            let (Some(source), Some(victim)) = (world.index(self.src), world.index(target)) else {
                return false;
            };
            let live_on_arrival = world.entities.hp(victim) > 0.0;
            let victim_kind = world.entities[victim].kind;
            if let Some(raw) = self.nominal {
                world.reim_fortified(self.src, victim, raw, events);
            }
            let mut timing = self.attack_damage(school);
            if self.trigger_kit_basic_hit
                && live_on_arrival
                && school == DamageSchool::Weapon
                && world.entities[source].type_id == EntityTemplate::Tony.as_raw()
                && world.is_5v5_enabled()
                && let Some((bonus, effect)) = crate::heroes::kits::tony_rise_punch(
                    &crate::heroes::engine::HeroKitContext::new(world, events, source),
                    victim,
                )
            {
                self.damage += bonus;
                timing.effect = effect;
            }
            let mut impact = if attack_passives {
                world.basic_hit_with_critical(
                    self.src,
                    self.team,
                    victim,
                    self.damage,
                    timing,
                    events,
                )
            } else {
                world.hurt_basic_with_critical(
                    self.src,
                    self.team,
                    victim,
                    self.damage,
                    timing,
                    events,
                )
            };
            let events = impact.tail();
            if world.entities[source].kind == Kind::Hero {
                world.on_5v5_basic_hit(self.src, victim);
            }
            if lifesteal > 0.
                && self.damage > 0.
                && matches!(victim_kind, Kind::Hero | Kind::Minion | Kind::Neutral)
            {
                let mut vitals = world.entities.vitals(source);
                if vitals.hp > 0. {
                    let healed = (self.damage * lifesteal).min(vitals.max_hp - vitals.hp);
                    if healed > 0. {
                        vitals.hp += healed;
                        world.entities.set_vitals_accounted(
                            source,
                            vitals,
                            crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
                        );
                        events.push(
                            CombatEvent::Heal {
                                source: self.src,
                                target: self.src,
                                amount: healed,
                                hp: vitals.hp,
                                kind: crate::HealKind::Lifesteal,
                            }
                            .into(),
                        );
                    }
                }
            }
            if bonus_crystal > 0. {
                world.hurt_item(
                    self.src,
                    self.team,
                    victim,
                    bonus_crystal,
                    DamageSchool::Crystal,
                    events,
                );
            }
            self.finish_basic_kit_hit(world, victim, live_on_arrival, impact);
            return false;
        }
        if self.due > world.tick {
            return true;
        }
        if self.channel > 0
            && !world.index(self.src).is_some_and(|i| {
                world.entities.status(i).channel == self.channel && world.entities.hp(i) > 0.
            })
        {
            return false;
        }
        if let Area::Kick(flight) = &mut self.area {
            return flight.advance(world, self.src, self.team, self.damage, events);
        }
        if let Area::TargetedImpact {
            target,
            strike,
            effect,
        } = self.area
        {
            let (Some(a), Some(b)) = (world.index(self.src), world.index(target)) else {
                return false;
            };
            if world.entities.hp(b) > 0. && !world.is_untargetable(b) {
                let mut ctx = crate::heroes::engine::HeroKitContext::new(world, events, a);
                strike.apply(&mut ctx, b, effect, None);
            }
            return false;
        }
        if let Area::NpcWindup {
            target,
            committed_lane_weapon,
        } = self.area
        {
            let Some(a) = world.index(self.src).filter(|&i| world.entities.hp(i) > 0.) else {
                return false;
            };
            let victim_index = world.index(target);
            let live_target = victim_index.filter(|&i| world.entities.hp(i) > 0.);
            if live_target.is_none() && committed_lane_weapon.is_none() {
                return false;
            }
            // The launch clock only counts projectiles released after windup.
            if world.entities[a].kind == Kind::Tower
                && world.uses_launch_turret_ramp()
                && let Some(b) = live_target
            {
                let target_kind = world.entities[b].kind;
                let launch = world.tick;
                world
                    .entities
                    .combat_clock_mut(a)
                    .record_turret_shot(target_kind, launch);
            }
            let source_template = world.entities[a].type_id;
            if source_template == EntityTemplate::TankMinion.as_raw()
                && let Some(b) = live_target
            {
                world.hurt_basic_with_critical(
                    self.src,
                    self.team,
                    b,
                    self.damage,
                    self.attack_damage(DamageSchool::Weapon),
                    events,
                );
                return false;
            }
            let id = world.next_id;
            world.next_id += 1;
            let mut shot = TargetedProjectile {
                id: crate::ProjectileId::Npc(id),
                target,
                npc_source_kind: Some(world.entities[a].kind),
                flight: Flight::Scheduled,
            };
            events.push(
                CombatEvent::NpcProjectile {
                    id,
                    source: self.src,
                    target,
                    committed_lane_weapon,
                }
                .into(),
            );
            let Some(b) = live_target else {
                // The client can still show the arrow against the dying actor. End the
                // gameplay flight now so it cannot hit the target after a respawn.
                let position = victim_index.map(|i| world.entities.position(i));
                shot.end(
                    world,
                    self.src,
                    position,
                    crate::ProjectileEnd::TargetLost,
                    events,
                );
                return false;
            };
            let position = world.entities.position(a);
            let distance = position.dist(world.entities.position(b));
            let ticks = npc_flight_ticks(source_template, world.entities[b].type_id, distance);
            self.area = Area::Target(target, DamageSchool::Weapon);
            self.due = world.tick + ticks;
            if source_template == EntityTemplate::LeadMinion.as_raw()
                && world.uses_standard_blitz_basic_attack_phases()
                && distance >= NPC_FLIGHT_DISTANCE_BAND
            {
                // Keep the measured stationary flight time while following a
                // target that changes position after the muzzle event. The
                // unwitnessed point-blank band keeps its existing delay so
                // a near-zero launch distance cannot create a nearly idle shot.
                shot.flight = Flight::Homing {
                    position,
                    step: distance / ticks as f32,
                    charge: None,
                };
                self.due = world.tick + 1;
            }
            self.projectile = Some(shot);
            return true;
        }
        // Only a committed basic projectile invokes an arrival rule.
        // A split projectile shares that phase but cannot trigger another
        // attack, reserve another item or consume an empowered attack.
        let contact = match self.area {
            Area::RingoSplit(id) => Some(id),
            Area::Target(id, _) | Area::BasicTarget(id, _) | Area::LyraImpact(id, _)
                if self.trigger_kit_basic_hit =>
            {
                Some(id)
            }
            _ => None,
        };
        let mut part = None;
        if let Some(id) = contact
            && self.nominal.is_some()
            && world.is_aral_lane()
            && world.hero_kit_enabled()
            && let Some(source) = world.index(self.src)
            && let Some(target) = world.index(id)
            && let Some(rule) = crate::heroes::kits::kit_spec(world.entities[source].type_id)
                .and_then(|kit| kit.perk.before_shot)
        {
            if world.entities[target].team == self.team || world.entities.hp(target) <= 0. {
                return false;
            }
            part = self.prepare_shot(world, source, target, rule, events);
            if world.entities.hp(target) <= 0. {
                return false;
            }
        }
        let attack = |school| crate::ecs::progression::AttackDamage {
            shot: part,
            ..self.attack_damage(school)
        };
        let basic_target = match self.area {
            Area::BasicTarget(id, school) => Some((id, school)),
            Area::LyraImpact(id, _) => Some((id, DamageSchool::Crystal)),
            _ => None,
        };
        if let Some((id, school)) = basic_target {
            if let Some(i) = world.index(id) {
                let live_on_arrival = world.entities.hp(i) > 0.0;
                world.basic_hit_with_critical(
                    self.src,
                    self.team,
                    i,
                    self.damage,
                    attack(school),
                    events,
                );
                if world
                    .index(self.src)
                    .is_some_and(|s| world.entities[s].kind == Kind::Hero)
                {
                    world.on_5v5_basic_hit(self.src, i);
                }
                self.finish_baron_rocket(world, i, live_on_arrival, events);
                self.finish_basic_kit_hit(
                    world,
                    i,
                    live_on_arrival,
                    crate::ecs::progression::ImpactSpan::new(events),
                );
                if let Area::LyraImpact(_, missile) = self.area
                    && world.entities.hp(i) > 0.
                {
                    self.finish_lyra(world, i, missile, events);
                }
            }
            return false;
        }
        if let Area::RingoSplit(id) = self.area {
            if let Some(target) = world.index(id)
                && world.entities[target].team != self.team
                && !world.is_untargetable(target)
            {
                world.hurt_attack_bonus(
                    self.src,
                    self.team,
                    target,
                    self.damage,
                    attack(DamageSchool::Weapon),
                    events,
                );
            }
            return false;
        }
        if let Area::ItemTarget(id, school) = self.area {
            if let Some(i) = world.index(id) {
                world.hurt_item(self.src, self.team, i, self.damage, school, events);
            }
            return false;
        }
        if let Area::Target(id, school) = self.area {
            if let Some(i) = world.index(id) {
                let live_on_arrival = world.entities.hp(i) > 0.0;
                let is_hero = world
                    .index(self.src)
                    .is_some_and(|si| world.entities[si].kind == Kind::Hero);
                if is_hero && self.basic_projectile_release_tick.is_none() {
                    world.hurt_with_critical(
                        self.src,
                        self.team,
                        i,
                        self.damage,
                        self.attack_damage(school),
                        events,
                    );
                } else {
                    world.hurt_basic_with_critical(
                        self.src,
                        self.team,
                        i,
                        self.damage,
                        attack(school),
                        events,
                    );
                }
                if is_hero && matches!(school, DamageSchool::Weapon) {
                    world.on_5v5_basic_hit(self.src, i);
                }
                self.finish_baron_rocket(world, i, live_on_arrival, events);
                self.finish_basic_kit_hit(
                    world,
                    i,
                    live_on_arrival,
                    crate::ecs::progression::ImpactSpan::new(events),
                );
            }
            return false;
        }
        let mut shield_ignoring = false;
        if let Area::Hellfire(id, radius, impact) = self.area {
            let Some(target_idx) = world.index(id).filter(|&i| world.entities.hp(i) > 0.) else {
                return false;
            };
            self.area = Area::Circle(world.entities.position(target_idx), radius);
            if impact
                && world.hero_kit_enabled()
                && let Some(source) = world
                    .index(self.src)
                    .filter(|&i| world.entities.hp(i) > 0.0)
            {
                let mut ctx = crate::heroes::engine::HeroKitContext::new(world, events, source);
                crate::heroes::kits::ringo_spiked_brew_bounce(&mut ctx, target_idx, self.damage);
            }
            // Official Hellfire Brew pierces 100% shield on both impact and burn ticks.
            shield_ignoring = true;
        }
        let pierce = world
            .index(self.src)
            .map_or(0., |i| world.entities[i].item_stats.shield_pierce);
        for i in 0..world.entities.len() {
            let e = &world.entities[i];
            if world.entities.hp(i) <= 0. || !matches!(e.kind, Kind::Hero | Kind::Minion) {
                continue;
            }
            let e_pos = world.entities.position(i);
            let hit = match self.area {
                Area::Circle(p, r) | Area::WinterSpire(p, r, _) => p.dist(e_pos) <= r,
                Area::Suppression { from, to, .. } => line_distance(e_pos, from, to) <= 1.4,
                Area::Line(a, b, r) => line_distance(e_pos, a, b) <= r,
                Area::Kick(_)
                | Area::BasicTarget(..)
                | Area::LyraWindup(_)
                | Area::LyraImpact(..)
                | Area::ItemTarget(..)
                | Area::RingoSplit(..)
                | Area::Target(..)
                | Area::TargetedImpact { .. }
                | Area::MeleeSwing { .. }
                | Area::HeroWindup(_)
                | Area::NpcWindup { .. }
                | Area::Hellfire(..) => unreachable!(),
            };
            if !hit {
                continue;
            }
            if e.team == self.team {
                if self.heal > 0. {
                    world.heal(self.src, i, self.heal, events)
                }
            } else {
                let mut raw = self.damage;
                if matches!(self.area, Area::WinterSpire(..)) && e.kind == Kind::Minion {
                    raw *= 0.5;
                }
                if let Area::Suppression {
                    minion_multiplier, ..
                } = self.area
                    && e.kind == Kind::Minion
                {
                    raw *= minion_multiplier;
                }
                let dmg = if shield_ignoring {
                    raw
                } else {
                    crate::items::shop::mitigated(raw, e.stats.shield, pierce)
                };
                if let Area::Suppression { slow, ticks, .. } = self.area
                    && !world
                        .entities
                        .status(i)
                        .blocks_movement_impairment(world.state.tick)
                {
                    let until = world.tick + ticks;
                    let tick = world.tick;
                    let s = world.entities.status_mut(i);
                    s.slow_from(self.src, slow, until, tick);
                }
                if matches!(self.area, Area::WinterSpire(..)) && world.is_aral_lane() {
                    let effect = world.reim_spell(self.src, i, raw, AbilitySlot::A, events);
                    world.hurt_with_effect(
                        self.src,
                        self.team,
                        i,
                        dmg,
                        (DamageSchool::Crystal, effect),
                        events,
                    );
                } else {
                    world.hurt(self.src, self.team, i, dmg, DamageSchool::Crystal, events);
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use crate::CombatEvent;

    use super::*;
    use crate::BasicItem;
    use crate::World;
    use crate::ecs::world::base;

    #[test]
    fn blitz_pursuit_reports_only_the_active_kit_speed_window() {
        let data = GameData::builtin();
        let mut w = World::from_data(23, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Catherine", data).unwrap();
        w.use_blitz().unwrap();
        w.install_map_data(data).unwrap();
        w.enable_builtin_hero_kits();
        w.tick = 60 * TICK_HZ;
        w.entities.set_position(0, Position { x: -40., y: 4.5 });
        w.entities.set_level(0, 9);
        w.entities.set_skill_points(0, 3);
        w.learn(0, AbilitySlot::A).unwrap();
        assert_eq!(w.pursuit_speed(1), None);
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
        w.step();
        w.step();
        assert_eq!(w.pursuit_speed(1), Some(2.75));
        w.tick += 2 * TICK_HZ;
        assert_eq!(w.pursuit_speed(1), None);
    }

    fn duel() -> World {
        let mut w = World::new(1, 10);
        w.entities.set_position(0, Position { x: 26., y: 0. });
        w.entities.set_position(1, Position { x: 29., y: 0. });
        w
    }
    fn rise_attack_duel(hero: &str) -> World {
        let data = GameData::builtin();
        let mut world = World::from_data(77, 10, data).unwrap();
        world.select_hero(0, hero, data).unwrap();
        world.use_sovereigns_rise_5v5(None).unwrap();
        world.enable_builtin_hero_kits();
        world.set_external_bot_driver(true);
        world.tick = 60 * TICK_HZ;
        world.entities.set_position(0, Position { x: 0., y: 0. });
        world.entities.set_position(1, Position { x: 1.5, y: 0. });
        world.entities.set_hp(1, 5000.);
        world.command(1, Command::Attack(2)).unwrap();
        world
    }

    #[test]
    fn last_hit_prediction_requires_an_imminent_live_allied_swing() {
        let mut world = duel();
        world.entities[0].team = 0;
        world.entities[1].team = 0;
        world.entities[2].team = 1;
        world.entities[2].kind = Kind::Minion;
        world.entities[2].stats.armor = 100.;
        world.entities.set_hp(2, 100.);
        let target = world.entities[2].id;
        world.entities.set_order(0, Command::Attack(target));
        SpellEffect::impact(
            world.tick + 3,
            world.entities[0].id,
            0,
            target,
            200.,
            DamageSchool::Weapon,
        )
        .start_melee_swing(&mut world, 0, true, 0., 0.);
        assert!(!world.ally_finishing_minion(1, 2));
        world.tick += 2;
        assert!(world.ally_finishing_minion(1, 2));
        assert!(!world.ally_finishing_minion(0, 2));
        world.entities.set_hp(2, 101.);
        assert!(!world.ally_finishing_minion(1, 2));
        world.entities.set_hp(2, 100.);
        world.entities[1].team = 1;
        assert!(!world.ally_finishing_minion(1, 2));
        world.entities[1].team = 0;
        world.entities.combat_clock_mut(0).interrupt_attack();
        assert!(!world.ally_finishing_minion(1, 2));
    }

    #[test]
    fn ability_attack_recovery_sets_the_next_play_at_effective_speed() {
        use crate::CaineAmmo;

        for (hero, finish_delay, base_seconds) in [("Celeste", 0, 0.35), ("Caine", 4, 0.14)] {
            for slowed in [false, true] {
                let mut w = rise_attack_duel(hero);
                w.command(1, Command::Stop).unwrap();
                // Replace both a ready attack and a longer outstanding cooldown.
                if slowed {
                    w.entities.combat_clock_mut(0).next_attack = w.tick + TICK_HZ;
                    let until = w.tick + TICK_HZ;
                    let rt = w.entities.item_runtime_or_insert(0);
                    rt.atlas_debuff_until = until;
                    rt.atlas_as_slow = 0.5;
                }
                let mut events = Vec::new();
                let aim = CastTarget::Point(w.entities.position(1));
                w.kit_execute_release(0, AbilitySlot::A, 1, aim, &mut events)
                    .unwrap();
                for _ in 0..finish_delay {
                    events = w.step();
                }
                let seconds = events
                    .iter()
                    .find_map(|event| match event {
                        Event::HeroAbility(HeroAbilityEvent::CelesteHeliogenesisRecovery {
                            source: 1,
                            seconds,
                        }) => Some(*seconds),
                        Event::Combat(CombatEvent::CaineAmmo {
                            actor: 1,
                            change:
                                CaineAmmo::TripleTapFinished {
                                    attack_recovery, ..
                                },
                        }) => Some(*attack_recovery),
                        _ => None,
                    })
                    .expect("shared recovery at ability completion");
                let expected = if slowed {
                    base_seconds * 2.
                } else {
                    base_seconds
                };
                assert_eq!(seconds, expected, "{hero}, Atlas={slowed}");
                let ticks = (seconds * TICK_HZ as f32).round() as u64;
                assert_eq!(w.basic_attack_recovery_ticks(1), Some(ticks), "{hero}");
                w.command(1, Command::Attack(2)).unwrap();
                for elapsed in 1..=ticks {
                    let played = w.step().iter().any(|event| {
                        matches!(
                            event,
                            Event::Combat(CombatEvent::Attack {
                                source: 1,
                                target: 2,
                                ..
                            })
                        )
                    });
                    assert_eq!(
                        played,
                        elapsed == ticks,
                        "{hero}, Atlas={slowed}, tick {elapsed}"
                    );
                }
            }
        }
    }

    #[test]
    fn rise_ordinary_attacks_use_the_full_play_interval_and_launch_inside_it() {
        for (hero, period) in [
            ("Alpha", 20),
            ("Idris", 20),
            ("Inara", 20),
            ("Skye", 20),
            ("Tony", 20),
            ("Baron", 26),
        ] {
            let mut w = rise_attack_duel(hero);
            let mut plays = Vec::new();
            let mut launches = Vec::new();
            let start = w.tick + 1;
            for _ in 0..period + 10 {
                for event in w.step() {
                    match event {
                        Event::Combat(CombatEvent::Attack {
                            source: 1,
                            target: 2,
                            projectile,
                        }) => {
                            plays.push((w.tick, projectile));
                            assert_eq!(w.basic_attack_recovery_ticks(1), Some(period), "{hero}");
                        }
                        Event::Combat(CombatEvent::BaronProjectile {
                            source: 1,
                            target: 2,
                            projectile,
                            release_tick,
                        }) => {
                            assert!(projectile.is_some());
                            assert_eq!(w.tick, release_tick + 8);
                            launches.push((release_tick, projectile));
                        }
                        _ => {}
                    }
                }
            }
            assert_eq!(
                plays.iter().map(|p| p.0).collect::<Vec<_>>(),
                [start, start + period],
                "{hero}"
            );
            if hero == "Baron" {
                assert_eq!(launches, plays);
            } else {
                assert!(launches.is_empty());
                assert_eq!(w.basic_attack_interval(0, 1.), 10, "{hero}");
            }
        }
    }

    #[test]
    fn taunt_interrupts_a_different_target_but_allows_the_forced_melee_swing() {
        use crate::heroes::engine::HeroKitContext;

        // Solo Rise seed 20261124. Tony starts his second punch on Ardan,
        // then the opposing Tony taunts him. Only the original target is lost.
        for redirect in [false, true] {
            let mut w = rise_attack_duel("Tony");
            let taunter = if redirect { 3 } else { 1 };
            let forced = w.entities[taunter].id;
            w.entities.set_position(taunter, Position { x: 1.5, y: 0. });
            w.entities.set_hp(taunter, 5000.);
            assert!(w.step().iter().any(|event| matches!(
                event,
                Event::Combat(CombatEvent::AttackSwingStarted {
                    source: 1,
                    target: 2,
                    ..
                })
            )));
            HeroKitContext::new(&mut w, &mut vec![], taunter).apply_taunt(0, 3.);
            let mut cancelled = Vec::new();
            let mut hits = Vec::new();
            for _ in 0..30 {
                for event in w.step() {
                    match event {
                        Event::Combat(CombatEvent::AttackSwingCancelled { source: 1, target }) => {
                            cancelled.push(target)
                        }
                        Event::Combat(CombatEvent::Damage {
                            source: 1, target, ..
                        }) => hits.push(target),
                        _ => {}
                    }
                }
            }
            if redirect {
                assert_eq!(cancelled, [2]);
                assert_eq!(hits, [forced]);
            } else {
                assert!(cancelled.is_empty());
                assert_eq!(hits, [forced, forced]);
            }
        }
    }

    #[test]
    fn rise_tony_jawbreaker_changes_recovery_without_publishing_attack_speed() {
        for (rank, level) in [(1, 1), (2, 2)] {
            let mut w = rise_attack_duel("Tony");
            w.entities.set_level(0, level);
            w.entities.set_ability_ranks(0, [rank, 0, 0]);
            let base = w.hero_stat_layers(0);
            w.kit_execute_release(0, AbilitySlot::A, rank, CastTarget::SelfCast, &mut vec![])
                .unwrap();
            let mut plays = Vec::new();
            for _ in 0..60 {
                for event in w.step() {
                    if let Event::Combat(CombatEvent::Attack {
                        source: 1,
                        target: 2,
                        ..
                    }) = event
                    {
                        let stats = w.hero_stat_layers(0);
                        assert_eq!(stats.attack_speed, base.attack_speed);
                        assert_eq!(stats.attack_speed_bonus, base.attack_speed_bonus);
                        plays.push((w.tick, w.basic_attack_recovery_ticks(1).unwrap()));
                    }
                }
            }
            let first = 60 * TICK_HZ + 1;
            assert_eq!(
                plays,
                [
                    (first, 17),
                    (first + 17, 17),
                    (first + 34, 17),
                    (first + 51, 20)
                ]
            );
        }
    }

    /// c65272bb and 397: the hit, the stun and the next punch all belong to
    /// the tick of the punch's own play.
    #[test]
    fn rise_tony_jawbreaker_punches_land_on_their_play_tick() {
        use crate::ImpactEffect::{Standard, TonyFinalPunch};
        use crate::heroes::engine::marks;

        let mut w = rise_attack_duel("Tony");
        w.entities.set_ability_ranks(0, [1, 0, 0]);
        w.entities[0].stats.weapon = 83.;
        w.entities[1].stats.armor = 100.;
        w.kit_execute_release(0, AbilitySlot::A, 1, CastTarget::SelfCast, &mut vec![])
            .unwrap();
        // Half of 83, and half of rank one's ten bonus damage.
        let (plain, boosted) = (41.5, 46.5);
        let stage = |w: &World| {
            [
                marks::TONY_A_FIRST,
                marks::TONY_A_SECOND,
                marks::TONY_A_THIRD,
                marks::TONY_A_BOOST,
            ]
            .map(|mark| {
                w.entities
                    .hero_kit(0)
                    .unwrap()
                    .marks
                    .get(&mark)
                    .is_some_and(|m| m.until > w.tick)
            })
        };
        assert_eq!(stage(&w), [true, false, false, true]);

        let mut attacks = Vec::new();
        let mut late = Vec::new();
        for _ in 0..60 {
            let events = w.step();
            let played = events.iter().any(|event| {
                matches!(
                    event,
                    Event::Combat(CombatEvent::Attack {
                        source: 1,
                        target: 2,
                        ..
                    })
                )
            });
            let windup = events.iter().any(|event| {
                matches!(
                    event,
                    Event::Combat(CombatEvent::AttackSwingStarted { source: 1, .. })
                )
            });
            let hits: Vec<_> = events
                .iter()
                .filter_map(|event| match *event {
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: 2,
                        amount,
                        effect,
                        ..
                    }) => Some((amount, effect)),
                    _ => None,
                })
                .collect();
            if !played {
                late.extend(hits);
                continue;
            }
            let stunned = w.entities.status(1).stun.active(w.tick);
            attacks.push((windup, hits, stage(&w), stunned));
        }
        assert_eq!(attacks.len(), 4);
        assert_eq!(
            attacks[..3],
            [
                (
                    false,
                    vec![(boosted, Standard)],
                    [false, true, false, true],
                    false
                ),
                (
                    false,
                    vec![(boosted, Standard)],
                    [false, false, true, true],
                    false
                ),
                (false, vec![(boosted, TonyFinalPunch)], [false; 4], true),
            ]
        );
        // The next ordinary attack winds up again.
        assert!(attacks[3].0 && attacks[3].1.is_empty());
        assert_eq!(late, [(plain, Standard)]);
    }

    #[test]
    fn rise_baron_dead_target_before_launch_cancels_the_windup() {
        let mut w = rise_attack_duel("Baron");
        let shot = w
            .step()
            .into_iter()
            .find_map(|event| match event {
                Event::Combat(CombatEvent::Attack {
                    source: 1,
                    target: 2,
                    projectile,
                }) => projectile,
                _ => None,
            })
            .unwrap();
        w.entities.set_hp(1, 0.);
        w.entities.set_respawn(1, w.tick + 10 * TICK_HZ);
        let mut ends = Vec::new();
        for _ in 0..18 {
            for event in w.step() {
                match event {
                    Event::Combat(CombatEvent::BaronProjectile { source: 1, .. }) => {
                        panic!("a cancelled windup launched a rocket")
                    }
                    Event::Combat(CombatEvent::ProjectileEnded {
                        projectile, reason, ..
                    }) if projectile == shot => ends.push(reason),
                    _ => {}
                }
            }
        }
        assert_eq!(ends, [crate::ProjectileEnd::CancelledBeforeLaunch]);
    }

    #[test]
    fn rise_varya_beam_is_range_independent_and_uses_the_shared_attack_clock() {
        for distance in [1.5, 5.] {
            let mut world = rise_attack_duel("Varya");
            world
                .entities
                .set_position(1, Position { x: distance, y: 0. });
            world.entities.set_energy(0, 950.);
            let mut plays = Vec::new();
            let mut hits = Vec::new();
            let mut charges = Vec::new();
            for _ in 0..40 {
                for event in world.step() {
                    match event {
                        Event::Combat(CombatEvent::Attack {
                            source: 1,
                            target: 2,
                            ..
                        }) => {
                            plays.push(world.tick);
                        }
                        Event::HeroAbility(crate::HeroAbilityEvent::VaryaBasicHit {
                            source: 1,
                            target: 2,
                        }) => hits.push(world.tick),
                        Event::HeroAbility(crate::HeroAbilityEvent::VaryaSpeed {
                            source: 1,
                            chain_target: Some(2),
                            cooldown_seconds,
                        }) => {
                            assert_eq!(cooldown_seconds, 1.1);
                            assert_eq!(world.basic_attack_recovery_ticks(1), Some(22));
                            charges.push(world.tick);
                        }
                        _ => {}
                    }
                }
            }
            let first = plays[0];
            assert_eq!(plays, [first, first + 33]);
            assert_eq!(hits, [first + 1, first + 34]);
            assert_eq!(charges, [first + 11]);
        }
    }

    #[test]
    fn rise_varya_refreshes_the_beam_before_chaining_even_after_a_lethal_basic() {
        use crate::DamageSchool::{Crystal, Weapon};
        use crate::HeroAbilityEvent::{
            VaryaBasicHit, VaryaBeamRefresh, VaryaFallenPrimary, VaryaSpeed,
        };
        use crate::ImpactEffect::{Standard, VaryaChainPrimary, VaryaChainSecondary};
        use crate::ecs::world::Stats;

        // c65272bb 51.172..51.667 s and 58.04..58.49 s on the same
        // minion. Only the second basic kills it, both attacks chain.
        for lethal in [false, true] {
            let mut world = rise_attack_duel("Varya");
            world.entities.set_position(1, Position { x: 20., y: 0. });
            world.entities.set_energy(0, 950.);
            let team = 1 - world.entities[0].team;
            let minion = Stats::new(EntityTemplate::TankMinion, 600., 1., 0., 0., 0.);
            let [primary, near, far] = [3., 5., 6.].map(|x| {
                world.spawn_with_stats(team, Kind::Minion, minion, Position { x, y: 0. }, false)
            });
            if lethal {
                world.entities.set_hp(world.index(primary).unwrap(), 1.);
            }
            world.command(1, Command::Attack(primary)).unwrap();
            let mut basic = None;
            let mut refreshes = Vec::new();
            let mut releases = Vec::new();
            let mut fallen = Vec::new();
            let mut hits = Vec::new();
            for _ in 0..24 {
                for event in world.step() {
                    match event {
                        Event::HeroAbility(VaryaBasicHit { source: 1, target }) => {
                            assert_eq!(target, primary);
                            basic = Some(world.tick);
                        }
                        Event::HeroAbility(VaryaBeamRefresh { source: 1, target }) => {
                            refreshes.push((world.tick, target));
                        }
                        Event::HeroAbility(VaryaSpeed {
                            source: 1,
                            chain_target,
                            ..
                        }) => {
                            releases.push((world.tick, chain_target));
                        }
                        Event::HeroAbility(VaryaFallenPrimary { source: 1, target }) => {
                            fallen.push((world.tick, target));
                        }
                        Event::Combat(CombatEvent::Damage {
                            source: 1,
                            target,
                            presentation: Some(p),
                            effect,
                            ..
                        }) => {
                            hits.push((world.tick, target, p.school, effect));
                        }
                        _ => {}
                    }
                }
                if basic.is_some_and(|tick| world.tick >= tick + 10) {
                    break;
                }
            }
            let hit = basic.expect("Varya should land her first attack");
            assert_eq!(refreshes, [(hit + 6, primary)]);
            assert_eq!(releases, [(hit + 10, Some(primary))]);
            let mut expected = vec![(hit, primary, Crystal, Standard)];
            if lethal {
                assert!(world.index(primary).is_none());
                assert_eq!(fallen, [(hit + 10, primary)]);
            } else {
                assert!(fallen.is_empty());
                expected.extend([
                    (hit + 10, primary, Crystal, VaryaChainPrimary),
                    (hit + 10, primary, Weapon, Standard),
                ]);
            }
            expected.extend([
                (hit + 10, near, Crystal, VaryaChainSecondary),
                (hit + 10, far, Crystal, VaryaChainSecondary),
            ]);
            assert_eq!(hits, expected);
        }
    }

    #[test]
    fn rise_baron_mortar_can_overtake_a_rocket_without_suppressing_its_splash() {
        use crate::ecs::world::Stats;
        use crate::heroes::engine::{KitEffect, KitEffectKind};
        use crate::{ProjectileEnd, ProjectileId};
        let data = GameData::builtin();
        // c65272bb 82.045 s: splash precedes mortar. At 124.874 s
        // the mortar kills the rocket's primary before the splash lands.
        // Both recording timestamps include intervening resource updates.
        // Also exercise a true tie through the fixed tick schedule.
        for arrival_offset in [-1, 0, 1] {
            let blast_first = arrival_offset > 0;
            let mut world = World::from_data(77, 10, data).unwrap();
            world.select_hero(0, "Baron", data).unwrap();
            world.use_sovereigns_rise_5v5(None).unwrap();
            world.enable_builtin_hero_kits();
            world.set_external_bot_driver(true);
            world.tick = 60 * TICK_HZ;
            world.entities.set_position(0, Position { x: 0., y: 0. });
            let source = world.entities[0].id;
            let team = world.entities[0].team;
            let center = Position { x: 5., y: 0. };
            let minion = Stats::new(EntityTemplate::TankMinion, 600., 1., 0., 0., 0.);
            let target = world.spawn_with_stats(1 - team, Kind::Minion, minion, center, false);
            let other = world.spawn_with_stats(
                1 - team,
                Kind::Minion,
                minion,
                Position { x: 5., y: 1. },
                false,
            );
            let mut events = Vec::new();
            world
                .kit_execute_release(0, AbilitySlot::A, 1, CastTarget::Point(center), &mut events)
                .unwrap();
            let blast = world
                .entities
                .spells::<KitEffect>()
                .find_map(|k| match k.kind {
                    KitEffectKind::DelayedBlast { release_tick, .. } => Some(release_tick),
                    _ => None,
                })
                .unwrap();
            let arrival = blast.checked_add_signed(arrival_offset).unwrap();
            let launch = arrival - crate::ecs::world::basic_attack_travel_ticks(5.);
            let rocket = ProjectileId::Hero(7);
            let attack =
                SpellEffect::basic_impact(launch, source, team, target, 10., DamageSchool::Weapon)
                    .with_baron_splash(Some(63.9))
                    .with_kit_basic_hit()
                    .defer_hero_projectile(rocket, launch - 8, HeroWindup::Baron, 0.);
            world.entities.spawn_spell(attack);
            if blast_first {
                let primary = world.index(target).unwrap();
                world.entities.set_hp(primary, 1.);
            }
            world.tick = launch - 1;
            let mut hits = vec![];
            while world.tick <= blast.max(arrival) {
                let frame = world.step();
                for event in &frame {
                    if let Event::Combat(CombatEvent::Damage {
                        target,
                        effect,
                        projectile,
                        ..
                    }) = event
                        && *target == other
                    {
                        if *effect == ImpactEffect::BaronRocketSplash {
                            assert_eq!(*projectile, Some(rocket));
                        }
                        hits.push((world.tick, *effect));
                    }
                }
                events.extend(frame);
                if world.tick == blast && blast_first {
                    assert!(world.index(target).is_none());
                }
            }
            let splash = (arrival, ImpactEffect::BaronRocketSplash);
            let mortar = (blast, ImpactEffect::BaronMortar);
            assert_eq!(
                hits,
                if blast_first {
                    [mortar, splash]
                } else {
                    [splash, mortar]
                }
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(e, Event::Combat(CombatEvent::Damage {
                target: victim, projectile: Some(id), .. }) if *victim == target && *id == rocket))
                    .count(),
                usize::from(!blast_first)
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(e, Event::Combat(CombatEvent::ProjectileEnded {
                projectile, reason: ProjectileEnd::Arrived,.. }) if *projectile == rocket))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn ringo_rank_controls_release_debit_range_and_ready_tick() {
        let mut w = duel();
        std::sync::Arc::make_mut(&mut w.abilities).achilles = CastRanks {
            range: [8.; 5],
            energy: [40., 45., 50., 55., 60.],
            seconds: [9., 8.5, 8., 7.5, 7.],
        };
        let actor = w.entities[0].id;
        let target = w.entities[1].id;
        w.entities.set_level(0, 3);
        w.entities.set_skill_points(0, 2);
        w.command(actor, Command::Learn(AbilitySlot::A)).unwrap();
        w.command(actor, Command::Learn(AbilitySlot::A)).unwrap();
        let cast = Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Entity(target),
        };
        w.entities.set_energy(0, 44.);
        assert_eq!(w.command(actor, cast), Err("ability not ready"));
        w.entities.set_energy(0, 90.);
        w.entities.set_position(1, Position { x: 34.01, y: 0. });
        assert_eq!(w.command(actor, cast), Err("cast out of range"));
        w.entities.set_position(1, Position { x: 34., y: 0. });
        w.command(actor, cast).unwrap();
        w.tick = 4;
        w.advance_cast(0, &mut Vec::new());
        assert_eq!(w.entities.energy(0), 45.);
        let deadline = 4 + 170;
        assert_eq!(w.entities.cooldown(0)[0], deadline);
        w.tick = deadline - 1;
        assert_eq!(w.command(actor, cast), Err("ability not ready"));
        w.tick = deadline;
        w.command(actor, cast).unwrap();
    }

    fn standard_blitz_ringo() -> World {
        let data = GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Ringo", data).unwrap();
        world.select_hero(1, "Gwen", data).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        for _ in 0..25 * TICK_HZ {
            world.step();
        }
        world.entities.set_position(0, Position { x: -3., y: 4.5 });
        world.entities.set_position(1, Position { x: 2., y: 4.5 });
        world.step();
        world
    }

    #[test]
    fn standard_blitz_achilles_only_reveals_the_attacker_after_contact() {
        let mut world = standard_blitz_ringo();
        let source = world.entities[0].id;
        let target = world.entities[1].id;
        world
            .command(source, Command::Learn(AbilitySlot::A))
            .unwrap();
        world
            .command(
                source,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Entity(target),
                },
            )
            .unwrap();
        let hit = |event: &Event| {
            matches!(event, Event::Combat(CombatEvent::Damage {
                source: actor, target: victim, effect: crate::ImpactEffect::RingoAchillesShot, ..
            }) if (*actor, *victim) == (source, target))
        };
        assert!((0..TICK_HZ).any(|_| world.step().iter().any(hit)));
        assert!(world.visible_index(0, 1));
        world.entities.set_position(1, Position { x: 25., y: 4.5 });
        assert!(!world.visible_index(0, 1));
        assert!(world.visible_index(1, 0));
    }

    #[test]
    fn standard_blitz_ringo_resumes_the_existing_basic_target_after_achilles() {
        let mut world = standard_blitz_ringo();
        let source = world.entities[0].id;
        let target = world.entities[1].id;
        let is_basic = |event: &Event| {
            matches!(event, Event::Combat(CombatEvent::Attack { source: actor, target: victim, .. })
                if (*actor, *victim) == (source, target))
        };
        world
            .command(source, Command::Learn(AbilitySlot::A))
            .unwrap();
        world.command(source, Command::Attack(target)).unwrap();
        assert!((0..TICK_HZ).any(|_| world.step().iter().any(is_basic)));

        let cast_target = CastTarget::Entity(target);
        world
            .command(
                source,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: cast_target,
                },
            )
            .unwrap();
        let mut release_tick = None;
        let mut achilles_tick = None;
        let mut ordinary_launches = std::collections::HashSet::new();
        let mut achilles = None;
        let mut resumed = false;
        for _ in 0..2 * TICK_HZ {
            for event in world.step() {
                if is_basic(&event) {
                    assert!(
                        release_tick.is_some(),
                        "a new basic attack released during the cast windup"
                    );
                    resumed = true;
                }
                if let Event::Combat(CombatEvent::Cast {
                    source: actor,
                    slot: AbilitySlot::A,
                    target,
                    ref projectiles,
                }) = event
                    && actor == source
                    && target == cast_target
                {
                    assert!(world.entities.status(1).generic_slow_until() <= world.tick);
                    assert_eq!(projectiles.len(), 1);
                    assert_eq!(projectiles[0].target, cast_target);
                    achilles = Some(projectiles[0].id);
                    release_tick = Some(world.tick);
                }
                if let Event::Combat(CombatEvent::RingoProjectile {
                    source: actor,
                    target: victim,
                    projectile: Some(id),
                    ..
                }) = event
                    && (actor, victim) == (source, target)
                {
                    assert!(ordinary_launches.insert(id));
                }
                if let Event::Combat(CombatEvent::Damage {
                    source: actor,
                    target: victim,
                    projectile: Some(id),
                    effect: crate::ImpactEffect::Standard,
                    ..
                }) = event
                    && (actor, victim) == (source, target)
                {
                    assert!(ordinary_launches.contains(&id));
                    assert_ne!(Some(id), achilles);
                }
                if matches!(event, Event::Combat(CombatEvent::Damage {
                    source: actor, target: victim, projectile: Some(id), effect: crate::ImpactEffect::RingoAchillesShot, ..
                }) if actor == source && victim == target && Some(id) == achilles)
                {
                    assert!(world.entities.status(1).generic_slow_until() > world.tick);
                    assert!(achilles_tick.replace(world.tick).is_none());
                }
            }
        }
        assert_eq!(achilles_tick.unwrap() - release_tick.unwrap(), 2);
        assert!(ordinary_launches.len() >= 2);
        assert!(
            resumed,
            "an accepted same-target attack must resume without another input"
        );
    }

    #[test]
    fn delivered_ringo_tables_reach_every_learnable_rank() {
        let data = GameData::builtin();
        let w = World::from_data(1, 10, data).unwrap();
        for (skill, costs, seconds, range) in [
            (
                Skill::Achilles,
                &[40., 45., 50., 55., 60.][..],
                &[9., 8.5, 8., 7.5, 7.][..],
                8.,
            ),
            (
                Skill::Twirl,
                &[40., 45., 50., 55., 60.][..],
                &[8.; 5][..],
                0.,
            ),
            (
                Skill::Hellfire,
                &[100., 115., 130.][..],
                &[90., 80., 70.][..],
                13.,
            ),
        ] {
            for (rank, (&cost, &seconds)) in costs.iter().zip(seconds).enumerate() {
                let rule = w.rules(skill, rank);
                assert_eq!(
                    (rule.range, rule.cost, rule.cooldown_seconds),
                    (range, cost, seconds)
                );
            }
        }
    }

    #[test]
    fn committed_lane_arrow_fires_once_when_its_target_has_died() {
        for (weapon, source_alive, fires) in [
            (Some(64.5), true, true),
            (None, true, false),
            (Some(64.5), false, false),
        ] {
            let mut world = World::new(7, 2);
            let source = world.entities[0].id;
            let target = world.entities[1].id;
            let id = world.next_id;
            world
                .entities
                .spawn_spell(SpellEffect::npc_windup(10, source, 0, target, 42., weapon));
            world.entities.set_hp(1, 0.);
            if !source_alive {
                world.entities.set_hp(0, 0.);
            }
            let mut events = Vec::new();
            world.tick = 10;
            world.advance_spell_family::<SpellEffect>(&mut events);
            if fires {
                assert!(matches!(&events[..], [
                    Event::Combat(CombatEvent::NpcProjectile { id: shot, source: s, target: t, committed_lane_weapon: Some(64.5) }),
                    Event::Combat(CombatEvent::ProjectileEnded { projectile: crate::ProjectileId::Npc(ended), reason: crate::ProjectileEnd::TargetLost, .. })
                ] if (*shot,*s,*t,*ended)==(id,source,target,id)));
            } else {
                assert!(events.is_empty());
            }
            world.entities.set_hp(1, 100.);
            world.tick += 1;
            events.clear();
            world.advance_spell_family::<SpellEffect>(&mut events);
            assert!(events.is_empty());
            assert_eq!(world.entities.hp(1), 100.);
        }
    }

    #[test]
    fn standard_blitz_lead_projectile_follows_retreat_without_a_second_launch() {
        for (distance, target_step, kill_target, expected_hit) in [
            (0., 0., false, Some(8)),
            (0.001, 0.15, false, Some(8)),
            (2., 0., false, Some(12)),
            (4., 0., false, Some(16)),
            (4.61, 0., false, Some(16)),
            (4.61, 0.15, false, Some(21)),
            (4.61, -0.15, false, Some(14)),
            (4.61, 0.15, true, None),
        ] {
            let data = halcyon_data::GameData::builtin();
            let mut world = World::from_data(7, 6, data).unwrap();
            world.use_six_human_roster().unwrap();
            world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            world.use_blitz().unwrap();
            world.install_map_data(data).unwrap();
            let victim = 0;
            let team = 1 - world.entities[victim].team;
            let mut events = Vec::new();
            let stats = world.blitz_state().unwrap().units.rows[1];
            world.spawn_lane_minion(team, stats, Position { x: 0., y: 0. }, &mut events);
            let lead = world.entities.len() - 1;
            let source = world.entities[lead].id;
            let target = world.entities[victim].id;
            world.entities.set_position(lead, Position { x: 0., y: 0. });
            world
                .entities
                .set_position(victim, Position { x: distance, y: 0. });
            let projectile = world.next_id;
            events.clear();
            world
                .entities
                .spawn_spell(SpellEffect::npc_windup(6, source, team, target, 42., None));
            let mut hit_ticks = Vec::new();
            for tick in 6..=26 {
                world.tick = tick;
                if tick == 7 {
                    world.entities.set_hp(lead, 0.);
                }
                if tick >= 7 {
                    world.entities.set_position(
                        victim,
                        Position {
                            x: distance + (tick - 6) as f32 * target_step,
                            y: 0.,
                        },
                    );
                }
                if kill_target && tick == 17 {
                    world.entities.set_hp(victim, 0.);
                }
                if kill_target && tick == 18 {
                    world.entities.set_hp(victim, 100.);
                }
                let previous = events.len();
                world.advance_spell_family::<SpellEffect>(&mut events);
                for event in &events[previous..] {
                    if matches!(event, Event::Combat(CombatEvent::Damage {source: s, target: t, ..}) if (*s, *t) == (source, target))
                    {
                        hit_ticks.push(tick);
                    }
                }
            }
            assert_eq!(
                hit_ticks,
                expected_hit.into_iter().collect::<Vec<_>>(),
                "distance={distance}, target_step={target_step}, kill_target={kill_target}"
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(
                        event, Event::Combat(CombatEvent::NpcProjectile {id, source: s, target: t, ..})
                            if (*id, *s, *t) == (projectile, source, target)
                    ))
                    .count(),
                1
            );
            assert_eq!(world.next_id, projectile + 1);
            assert!(world.entities.spells::<SpellEffect>().next().is_none());
        }
    }

    #[test]
    fn same_tick_melee_contact_precedes_ordered_projectile_impacts() {
        let mut world = World::new(9, 6);
        let victim = world.entities[1].id;
        world.tick = 12;
        let impact = |actor| SpellEffect::impact(12, actor, 0, victim, 1., DamageSchool::Weapon);
        let ranged = [world.entities[0].id, world.entities[2].id];
        let melee = world.entities[4].id;
        for actor in ranged {
            world.entities.spawn_spell(
                impact(actor).launched(crate::ProjectileId::Hero(u64::from(actor)), victim),
            );
        }
        world
            .entities
            .spawn_spell(impact(melee).melee_swing(false, 0.));
        let mut events = Vec::new();
        world.advance_spell_family::<SpellEffect>(&mut events);
        let hits: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::Damage { source, .. }) => Some(*source),
                _ => None,
            })
            .collect();
        assert_eq!(hits, [melee, ranged[0], ranged[1]]);
    }

    #[test]
    fn settling_a_room_ends_each_flight_once_and_cancels_unreleased_shots() {
        use crate::{ProjectileEnd, ProjectileId};
        let mut world = World::new(9, 2);
        let owner = world.entities[0].id;
        let target = world.entities[1].id;
        let shot = SpellEffect::impact(12, owner, 0, target, 50., DamageSchool::Weapon);
        world
            .entities
            .spawn_spell(shot.launched(ProjectileId::Hero(1), target));
        world
            .entities
            .spawn_spell(shot.bonus_payload(ProjectileId::Hero(1), target));
        world.entities.spawn_spell(shot.defer_hero_projectile(
            ProjectileId::Hero(2),
            0,
            HeroWindup::Ringo,
            0.,
        ));
        let ended = world.finish_projectiles();
        assert!(matches!(
            ended.as_slice(),
            [
                Event::Combat(CombatEvent::ProjectileEnded {
                    projectile: ProjectileId::Hero(1),
                    reason: ProjectileEnd::MatchEnded,
                    ..
                }),
                Event::Combat(CombatEvent::ProjectileEnded {
                    projectile: ProjectileId::Hero(2),
                    reason: ProjectileEnd::CancelledBeforeLaunch,
                    ..
                })
            ]
        ));
        assert!(world.finish_projectiles().is_empty());
        assert!(world.entities.spells::<SpellEffect>().next().is_none());
    }

    #[test]
    fn tracked_npc_shot_keeps_its_due_time_and_never_reuses_an_actor_id() {
        let mut w = World::new(7, 6);
        w.use_six_human_roster().unwrap();
        w.use_aral_lane().unwrap();
        let tower = w
            .entities
            .iter()
            .position(|e| w.aral_structure_slot(e.id) == Some(7))
            .unwrap();
        let victim = w
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team != w.entities[tower].team)
            .unwrap();
        let source = w.entities[tower].id;
        let target = w.entities[victim].id;
        let team = w.entities[tower].team;
        let origin = w.entities.position(tower);
        w.entities.set_position(
            victim,
            Position {
                x: origin.x + 7.,
                y: origin.y,
            },
        );
        let first_id = w.next_id;
        let mut events = Vec::new();
        w.entities
            .spawn_spell(SpellEffect::npc_windup(6, source, team, target, 42., None));
        for tick in 1..=6 {
            w.tick = tick;
            w.advance_spell_family::<SpellEffect>(&mut events);
            assert_eq!(events.len(), usize::from(tick == 6));
        }
        assert_eq!(
            events,
            [Event::Combat(CombatEvent::NpcProjectile {
                id: first_id,
                committed_lane_weapon: None,
                source,
                target
            })]
        );
        assert!(w.index(first_id).is_none());
        assert_eq!(w.next_id, first_id + 1);
        w.entities.set_hp(tower, 0.);
        let hp = w.entities.hp(victim);
        for tick in 7..=16 {
            w.tick = tick;
            w.advance_spell_family::<SpellEffect>(&mut events);
            assert_eq!(
                w.entities.hp(victim),
                if tick == 16 { hp - 42. } else { hp }
            );
        }
        // Late turret contacts still allocate effect 193, without reviving
        // the dead shooter's amplification (ARAL 01 #27811).
        assert!(
            matches!(&events[1..], [
                Event::Progression(crate::ProgressionEvent::TravelSpeedChanged{id:slowed,delta:-0.5}),
                Event::Combat(CombatEvent::Damage{projectile: Some(crate::ProjectileId::Npc(hit)), source:a,target:b,..}),
                Event::Combat(CombatEvent::AralTurret{tower,change:crate::TurretEffect::Amplify{instance,delta:0.,..}}),
                Event::Combat(CombatEvent::ProjectileEnded{projectile: crate::ProjectileId::Npc(end), reason: crate::ProjectileEnd::Arrived,..})
            ] if *a==source && *b==target && *slowed==target && *hit==first_id && end==hit && *tower==source && *instance == first_id+1),
            "{events:?}"
        );
        let next_shot = first_id + 2;
        w.entities
            .spawn_spell(SpellEffect::npc_windup(17, source, team, target, 42., None));
        w.tick = 17;
        w.advance_spell_family::<SpellEffect>(&mut events);
        assert!(w.entities.spells::<SpellEffect>().next().is_none());
        assert_eq!(w.next_id, next_shot);

        w.entities.set_hp(tower, 10.);
        w.entities
            .spawn_spell(SpellEffect::npc_windup(18, source, team, target, 42., None));
        w.tick = 18;
        w.advance_spell_family::<SpellEffect>(&mut events);
        w.entities.set_hp(victim, 0.);
        let before = events.len();
        w.tick = 28;
        w.advance_spell_family::<SpellEffect>(&mut events);
        assert!(
            matches!(&events[before..], [Event::Combat(CombatEvent::ProjectileEnded {
            projectile: crate::ProjectileId::Npc(id), reason: crate::ProjectileEnd::TargetLost, ..
        })] if *id == next_shot)
        );
        assert!(w.entities.spells::<SpellEffect>().next().is_none());
    }

    #[test]
    fn released_minion_shot_keeps_impact_type_and_applied_structure_credit_after_despawn() {
        for (kind, hp, expected) in [(Kind::Tower, 100., 12.5), (Kind::Crystal, 7., 7.)] {
            let mut w = World::new(7, 10);
            let victim = w
                .entities
                .iter()
                .position(|e| e.team == 1 && e.kind == kind)
                .unwrap();
            let target = w.entities[victim].id;
            let mut pos = w.entities.position(victim);
            pos.x += 4.;
            w.entities.set_hp(victim, hp);
            let source = w.spawn(0, Kind::Minion, 6, pos, false);
            let shooter = w.index(source).unwrap();
            assert_eq!(
                w.entities[shooter].type_id,
                EntityTemplate::MinionSiege5v5.as_raw()
            );
            let mut events = Vec::new();
            w.entities
                .spawn_spell(SpellEffect::npc_windup(1, source, 0, target, 12.5, None));
            w.tick = 1;
            w.advance_spell_family::<SpellEffect>(&mut events);
            let [Event::Combat(CombatEvent::NpcProjectile { id: shot, .. })] = events[..] else {
                panic!("expected one released minion projectile");
            };
            w.entities.set_hp(shooter, 0.);
            w.entities.retain(|e| e.id != source);
            assert!(w.index(source).is_none());
            events.clear();
            for tick in 2..=15 {
                w.tick = tick;
                w.advance_spell_family::<SpellEffect>(&mut events);
            }
            let mut hits = events.iter().filter_map(|e| match e {
                Event::Combat(CombatEvent::Damage {
                    source: from,
                    target: to,
                    projectile: Some(crate::ProjectileId::Npc(id)),
                    presentation: Some(p),
                    amount,
                    ..
                }) if (*from, *to, *id) == (source, target, shot) => Some((p.source_kind, *amount)),
                _ => None,
            });
            assert_eq!(hits.next(), Some((Some(Kind::Minion), expected)));
            assert!(hits.next().is_none());
            let totals = w.team_scores()[0].structure_damage;
            let (bucket, untouched) = if kind == Kind::Tower {
                (totals.towers, totals.crystals)
            } else {
                (totals.crystals, totals.towers)
            };
            assert_eq!(bucket.minions, expected);
            assert_eq!(bucket.others, 0.);
            assert_eq!(untouched, Default::default());
        }
    }

    #[test]
    fn solo_outer_tower_launches_then_impacts_only_the_measured_minion_profiles() {
        for (stat, flight) in [(5, 7), (4, 7), (6, 5)] {
            let mut w = World::new(12, 10);
            w.use_solo_mid_lane().unwrap();
            let tower = w.index(510).unwrap();
            let p = w.entities.position(tower);
            let target = w.spawn(
                1,
                Kind::Minion,
                stat,
                Position {
                    x: p.x + 3.,
                    y: p.y,
                },
                false,
            );
            let victim = w.index(target).unwrap();
            assert_eq!(
                w.npc_launch_delay(&w.entities[tower], &w.entities[victim]),
                Some(2)
            );
            assert_eq!(
                w.npc_launch_delay(&w.entities[tower], &w.entities[1]),
                Some(4)
            );
            w.entities.set_order(tower, Command::Attack(target));
            w.entities.combat_clock_mut(tower).winding = Some((1, target));
            let events = w.step();
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e,Event::Combat(CombatEvent::Attack{source:510,target:t, .. }) if *t==target))
            );
            for n in 1..=flight + 2 {
                let events = w.step();
                assert_eq!(
                    events.iter().any(
                        |e| matches!(e,Event::Combat(CombatEvent::NpcProjectile{source:510,target:t,..}) if *t==target)
                    ),
                    n == 2
                );
                assert_eq!(
                    events
                        .iter()
                        .any(|e| matches!(e,Event::Combat(CombatEvent::Damage{source:510,target:t,..}) if *t==target)),
                    n == flight + 2
                );
                if n == 2 {
                    w.entities.set_hp(tower, 0.);
                }
            }
        }
    }

    #[test]
    fn only_original_aral_ranged_npcs_use_the_measured_delays() {
        let mut w = World::new(3, 6);
        let tower = w.entities.iter().find(|e| e.kind == Kind::Tower).unwrap();
        assert_eq!(w.npc_launch_delay(tower, &w.entities[0]), None);
        w.use_six_human_roster().unwrap();
        w.use_aral_lane().unwrap();
        for _ in 0..18 * TICK_HZ {
            w.step();
        }
        for e in &w.entities {
            let delay = match e.type_id {
                300 | 301 => Some(6),
                287 | 288 => Some(10),
                _ => None,
            };
            assert_eq!(w.npc_launch_delay(e, &w.entities[0]), delay);
        }
        assert_eq!(npc_flight_ticks(287, 243, 5.), 12);
        assert_eq!(npc_flight_ticks(288, 243, 5.), 10);
        assert_eq!(npc_flight_ticks(300, 243, 5.), 6);
        assert_eq!(npc_flight_ticks(301, 243, 9.), 14);
    }

    #[test]
    fn windup_interrupt_and_release_charge_once() {
        let mut w = duel();
        let slot = AbilitySlot::A;
        let cast = Command::Cast {
            slot,
            target: CastTarget::Entity(2),
        };
        assert!(w.command(1, cast).is_err());
        w.command(1, Command::Learn(slot)).unwrap();
        w.command(1, cast).unwrap();
        w.step();
        w.command(1, Command::Stop).unwrap();
        for _ in 0..5 {
            w.step();
        }
        assert_eq!(w.entities.energy(0), w.entities.max_energy(0));
        assert_eq!(w.entities.hp(1), 703.);
        w.command(1, cast).unwrap();
        let mut fired = 0;
        for _ in 0..5 {
            fired += w
                .step()
                .iter()
                .filter(|e| matches!(e, Event::Combat(CombatEvent::Cast { source: 1, .. })))
                .count();
        }
        assert_eq!(fired, 1);
        assert!(w.entities.hp(1) < 703.);
        assert!(w.entities.energy(0) < 145.);
        assert!(w.command(1, cast).is_err());
    }
    #[test]
    fn linear_cooldown_matches_native_duration_words_before_scheduling() {
        // ARAL 00 Lyra A, 07 Varya B, 08 Skye A.
        for (base, cdr, word) in [
            (13., 0.075, 0x4140_6666),
            (23., 0.15, 0x419c_6666),
            (24., 0.15, 0x41a3_3333),
            (6., 0.15, 0x40a3_3333),
        ] {
            assert_eq!(super::apply_linear_cdr(base, cdr).to_bits(), word);
        }
    }

    #[test]
    fn native_lorelai_cooldown_uses_release_tick_and_equipped_reduction() {
        let mut w = World::new(0, 10);
        w.entities[0].type_id = 409;
        w.entities.set_gold(0, 250);
        w.purchase(1, BasicItem::Hourglass).unwrap();
        let slot = AbilitySlot::B;
        w.command(1, Command::Learn(slot)).unwrap();
        let cast = Command::Cast {
            slot,
            target: CastTarget::Point(w.entities.position(0)),
        };
        w.command(1, cast).unwrap();
        w.command(1, Command::Stop).unwrap();
        w.step();
        assert_eq!(w.entities.cooldown(0)[slot.idx()], 0);
        w.command(1, cast).unwrap();
        let mut released = false;
        for _ in 0..3 {
            if w.step()
                .iter()
                .any(|e| matches!(e, Event::Combat(CombatEvent::Cast { source: 1, .. })))
            {
                released = true;
                break;
            }
        }
        assert!(released);
        let deadline = w.entities.cooldown(0)[slot.idx()];
        assert_eq!(deadline, w.tick + 148); // ceil(8 seconds * 20 Hz * (1 - 0.075)).
        w.tick = deadline - 1;
        assert!(w.command(1, cast).is_err());
        w.tick = deadline;
        assert!(w.command(1, cast).is_ok());
    }

    #[test]
    fn targeted_spell_rechecks_visibility_and_range_on_release() {
        let mut w = duel();
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Entity(2),
            },
        )
        .unwrap();
        w.entities.set_position(1, base(1));
        for _ in 0..8 {
            w.step();
        }
        assert_eq!(w.entities.energy(0), w.entities.max_energy(0));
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
    }
    #[test]
    fn saw_channel_stops_before_next_damage_pulse() {
        let mut w = duel();
        w.entities[0].type_id = 250;
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Point(Position { x: 33., y: 0. }),
            },
        )
        .unwrap();
        for _ in 0..8 {
            w.step();
        }
        let hp = w.entities.hp(1);
        assert!((hp - (703. - 70. / 1.2)).abs() < 0.01);
        w.command(1, Command::MoveTo(Position { x: 24., y: 0. }))
            .unwrap();
        for _ in 0..40 {
            w.step();
        }
        assert_eq!(w.entities.hp(1), hp);
    }
    #[test]
    fn lyra_sigil_applies_heal_and_shielded_damage_only_inside_zone() {
        let mut w = duel();
        w.entities[0].type_id = 269;
        w.entities.set_position(2, Position { x: 27.5, y: 0. });
        w.entities.set_hp(2, 100.);
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 28., y: 0. }),
            },
        )
        .unwrap();
        for _ in 0..8 {
            w.step();
        }
        assert_eq!(w.entities.hp(2), 125.);
        let enemy = w.entities.hp(1);
        w.entities.set_position(1, Position { x: 33., y: 0. });
        for _ in 0..40 {
            w.step();
        }
        assert_eq!(w.entities.hp(2), 175.);
        assert_eq!(w.entities.hp(1), enemy);
    }
    #[test]
    fn gwen_windup_needs_live_endpoints_but_launched_damage_survives_source_death() {
        for (dead_actor, before_launch) in [(0, true), (1, true), (0, false)] {
            let mut world = World::new(7, 6);
            world.use_six_human_roster().unwrap();
            world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            world.entities.set_position(0, Position { x: 0., y: 0. });
            world.entities.set_position(1, Position { x: 5., y: 0. });
            let (source, team, target) = (
                world.entities[0].id,
                world.entities[0].team,
                world.entities[1].id,
            );
            world.entities.spawn_spell(
                SpellEffect::basic_impact(1, source, team, target, 50., DamageSchool::Weapon)
                    .defer_hero_projectile(
                        crate::ProjectileId::Hero(1),
                        0,
                        HeroWindup::Gwen { charged: false },
                        0.,
                    ),
            );
            if before_launch {
                world.entities.mut_view(dead_actor).set_hp(0.);
            }
            let launched = world.step().iter().any(|event| {
                matches!(event, Event::Combat(CombatEvent::GwenProjectile { source: s, target: t, charged: false, release_tick: 0, .. }) if (*s,*t) == (source,target))
            });
            assert_eq!(launched, !before_launch);
            if !before_launch {
                world.entities.mut_view(dead_actor).set_hp(0.);
            }
            let hit = (0..4).any(|_| {
                world.step().iter().any(|event| {
                    matches!(event, Event::Combat(CombatEvent::Damage { source: s, target: t, presentation: Some(p), .. })
                        if (*s,*t) == (source,target) && p.basic_projectile_release_tick == Some(0))
                })
            });
            assert_eq!(hit, !before_launch);
        }
    }

    #[test]
    fn attack_projectile_survives_attacker_stop_and_is_counted_for_last_hits() {
        let mut w = duel();
        let id = w.spawn(1, Kind::Minion, 4, Position { x: 30., y: 0. }, false);
        let last = w.entities.len() - 1;
        w.entities.set_hp(last, 10.);
        w.command(1, Command::Attack(id)).unwrap();
        for _ in 0..4 {
            w.step();
        }
        let target = w.index(id).unwrap();
        assert_eq!(w.entities.hp(target), 10.);
        assert_eq!(
            w.predicted_hp_for(id, w.entities.hp(target), w.tick + 10),
            0.
        );
        w.command(1, Command::Stop).unwrap();
        for _ in 0..8 {
            w.step();
        }
        assert!(w.index(id).is_none());
        assert_eq!(w.entities.gold(0), 35);
    }

    #[test]
    fn exhaustive_npc_launch_delay_and_flight_cover_all_map_modes() {
        let mut blitz = World::new(7, 6);
        blitz.use_six_human_roster().unwrap();
        blitz.use_blitz().unwrap();
        let blitz_victim = blitz.entities[0].clone();
        for tpl in [
            EntityTemplate::HfOuterTurret,
            EntityTemplate::HfMiddleTurret,
            EntityTemplate::HfBaseTurret,
            EntityTemplate::HfVainTurret,
        ] {
            let mut tower = blitz_victim.clone();
            tower.team = 1;
            tower.kind = Kind::Tower;
            tower.type_id = tpl.as_raw();
            assert_eq!(blitz.npc_launch_delay(&tower, &blitz_victim), Some(6));
            assert!(npc_flight_ticks(tpl.as_raw(), blitz_victim.type_id, 6.0) > 0);
        }
        for (tpl, expected) in [
            (EntityTemplate::RangedMinion, Some(10)),
            (EntityTemplate::LeadMinion, Some(10)),
            (EntityTemplate::TankMinion, None),
        ] {
            let mut minion = blitz_victim.clone();
            minion.team = 1;
            minion.kind = Kind::Minion;
            minion.type_id = tpl.as_raw();
            assert_eq!(blitz.npc_launch_delay(&minion, &blitz_victim), expected);
            if expected.is_some() {
                assert!(npc_flight_ticks(tpl.as_raw(), blitz_victim.type_id, 4.0) > 0);
            }
        }

        let mut solo = World::new(8, 10);
        solo.use_solo_mid_lane().unwrap();
        let hero_victim = solo.entities[0].clone();
        for (kind, tpl, expected) in [
            (Kind::Tower, EntityTemplate::Turret5v5, Some(4)),
            (Kind::Tower, EntityTemplate::OuterTurret5v5, Some(4)),
            (Kind::Tower, EntityTemplate::ArmoryTurret5v5, Some(4)),
            (Kind::Crystal, EntityTemplate::VainCrystalHome5v5, Some(4)),
            (Kind::Crystal, EntityTemplate::VainCrystalAway5v5, Some(4)),
            (Kind::Minion, EntityTemplate::MinionRange5v5, Some(6)),
            (Kind::Minion, EntityTemplate::MinionSiege5v5, Some(6)),
            (Kind::Minion, EntityTemplate::MinionCaptain5v5, Some(6)),
            (Kind::Minion, EntityTemplate::MinionMelee5v5, None),
        ] {
            let mut attacker = hero_victim.clone();
            attacker.id = 999;
            attacker.team = 1;
            attacker.kind = kind;
            attacker.type_id = tpl.as_raw();
            assert_eq!(solo.npc_launch_delay(&attacker, &hero_victim), expected);
            if expected.is_some() {
                assert!(npc_flight_ticks(tpl.as_raw(), hero_victim.type_id, 6.0) > 0);
            }
        }
    }
}
