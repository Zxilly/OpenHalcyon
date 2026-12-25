use crate::combat::AbilityBook;
#[cfg(test)]
use crate::ecs::score;
use crate::ecs::score::DamageSchool;
use crate::ecs::world::{NAMES, Stats, base};
#[cfg(test)]
use crate::{AbilitySlot, BasicItem, CastTarget};
use crate::{Command, Entity, Event, Kind, Position, Room, TICK_HZ, World};
use crate::{LifecycleEvent, ProgressionEvent};
use halcyon_data::{EntityTemplate, GameData};
use serde::Serialize;

use std::sync::{Arc, LazyLock};

/// Compiled once per installation. Rooms share numeric tables and keep their own store selection.
pub struct WorldRules {
    pub(crate) stats: [Stats; 8],
    pub(crate) aral_units: crate::maps::aral::Units,
    pub(crate) solo_inner_towers: [Stats; 2],
    pub(crate) solo_lane_rewards: Option<halcyon_data::SoloLaneRewards>,
    pub(crate) first_wave: u64,
    pub(crate) wave_interval: u64,
    pub(crate) abilities: Arc<AbilityBook>,
    pub(crate) ability_intents: Arc<crate::ai::utility::HeroIntentCatalog>,
    pub(crate) shop: crate::items::shop::Shop,
}
pub(crate) static BUILTIN: LazyLock<WorldRules> = LazyLock::new(|| {
    // Confirmed delivery base numbers, usable without distributing extracted assets.
    let stats = [
        Stats::new(EntityTemplate::Ringo, 703., 74., 25., 6.2, 3.6),
        Stats::new(EntityTemplate::OuterTurret5v5, 3000., 190., 100., 9., 0.),
        Stats::new(EntityTemplate::VainCrystalHome5v5, 20000., 0., 0., 22., 0.),
        Stats::new(EntityTemplate::VainCrystalAway5v5, 20000., 0., 0., 22., 0.),
        Stats::new(EntityTemplate::MinionMelee5v5, 575., 13., 0., 1.3, 3.5),
        Stats::new(EntityTemplate::MinionRange5v5, 475., 15., 0., 4.5, 3.5),
        Stats::new(EntityTemplate::MinionSiege5v5, 880., 15., 0., 4., 3.5),
        Stats::new(EntityTemplate::MinionCaptain5v5, 950., 15., 0., 5., 3.5),
    ];

    WorldRules {
        stats,
        aral_units: Default::default(),
        solo_inner_towers: solo_inner_towers(),
        solo_lane_rewards: None,
        first_wave: 900,
        wave_interval: 600,
        abilities: Default::default(),
        ability_intents: Default::default(),
        shop: Default::default(),
    }
});
impl WorldRules {
    pub fn load(data: &GameData) -> Result<Self, String> {
        let units = NAMES.map(|name| {
            let unit = data
                .unit(name)
                .ok_or_else(|| format!("missing unit {name}"))?;
            let id = data
                .type_id(name)
                .ok_or_else(|| format!("missing manifest entry {name}"))?;
            Ok::<_, String>(Stats::load(id, unit, data))
        });
        let stats: Vec<_> = units.into_iter().collect::<Result<_, _>>()?;
        let timing = |key: &str| {
            data.official_rules["five_v_five"]["waves"][key]
                .as_u64()
                .and_then(|v| v.checked_mul(TICK_HZ))
                .filter(|n| *n > 0)
                .ok_or_else(|| format!("invalid wave timing {key}"))
        };

        let mut aral_units = crate::maps::aral::Units::default();
        aral_units.load(data);
        let mut solo_inner_towers = solo_inner_towers();
        for (stats, name) in solo_inner_towers
            .iter_mut()
            .zip(["Turret5v5", "ArmoryTurret5v5"])
        {
            if let Some(unit) = data.unit(name) {
                *stats = Stats::load(stats.id, unit, data);
            }
        }
        Ok(Self {
            stats: stats.try_into().expect("eight unit types"),
            first_wave: timing("first_spawn_s")?,
            wave_interval: timing("interval_s")?,
            aral_units,
            solo_inner_towers,
            solo_lane_rewards: data.solo_lane_rewards(),
            abilities: Arc::new(AbilityBook::from_data(data)?),
            ability_intents: Arc::new(crate::ai::utility::HeroIntentCatalog::from_data(data)),
            shop: crate::items::shop::Shop::load(data)?,
        })
    }
    pub fn world(&self, seed: u64, human_seats: u8) -> World {
        World::build(seed, human_seats, self)
    }
}

#[cfg(test)]
mod world_rules_tests {
    use super::*;

    #[test]
    fn rooms_share_rules_and_keep_independent_shop_selections() {
        let mut first = BUILTIN.world(1, 6);
        let second = BUILTIN.world(1, 6);
        assert!(Arc::ptr_eq(&first.abilities, &second.abilities));
        assert!(first.shop.shares_offers_with(&second.shop));
        assert_eq!(first.state_digest(), second.state_digest());
        first.use_item_store(&[]);
        assert_ne!(first.state_digest(), second.state_digest());
        assert!(first.shop.shares_offers_with(&second.shop));
    }
}

/// Room-local wire instance IDs for the six alternating startup applications
/// per crystal, in declaration order (away, then home). The fixed Solo
/// structure effects already occupy IDs through 2169.
pub const SOLO_CRYSTAL_START_INSTANCES: std::ops::Range<u32> = 2170..2182;

/// The validation map and the measured lanes of the Android Solo map.
#[derive(Default, Serialize)]
pub(crate) enum Layout {
    #[default]
    Validation,
    Aral {
        hero_starts: [Position; 6],
        stage: Box<crate::maps::aral::Stage>,
    },
    HalcyonFold {
        hero_starts: [Position; 6],
    },
    Blitz {
        hero_starts: [Position; 6],
        variant: crate::map_blitz::BlitzVariant,
    },
    SoloMid {
        hero_starts: [Position; 10],
    },
}

pub(crate) fn point(team: u8, x: f32, z: f32) -> Position {
    Position {
        x: if team == 0 { -x } else { x },
        y: z,
    }
}

const STARTS: [(f32, f32); 5] = [(90., 0.), (94., -6.), (101., -3.), (101., 3.), (94., 6.)];

impl Layout {
    pub(crate) fn native_xp_required(&self, level: u8) -> Option<f32> {
        match (self, level) {
            (Self::Aral { .. }, 4) => Some(90.),
            (Self::Aral { .. }, 5..=12) => Some(130. + 10. * f32::from(level - 5)),
            (
                Self::Blitz {
                    variant: crate::map_blitz::BlitzVariant::Standard,
                    ..
                },
                9..=12,
            ) => Some(match level {
                9 => 90.,
                10 => 180.,
                11 => 190.,
                _ => 200.,
            }),
            (Self::HalcyonFold { .. } | Self::Blitz { .. } | Self::SoloMid { .. }, 1..=12) => {
                Some(68. + 16. * f32::from(level - 1))
            }
            _ => None,
        }
    }

    pub fn home(&self, id: u32, team: u8, kind: Kind) -> Position {
        match self {
            Self::SoloMid { hero_starts } if kind == Kind::Hero => hero_starts[(id - 1) as usize],
            Self::SoloMid { .. } => point(team, 90., 0.),
            Self::Aral { hero_starts, .. }
            | Self::HalcyonFold { hero_starts }
            | Self::Blitz { hero_starts, .. }
                if kind == Kind::Hero =>
            {
                let idx = (id - 1) as usize;
                hero_starts.get(idx).copied().unwrap_or_else(|| {
                    let pads = &crate::maps::aral::PADS[usize::from(team).min(1)];
                    let &(x, z) = &pads[idx % pads.len()];
                    Position { x, y: z }
                })
            }
            Self::Aral { .. } | Self::HalcyonFold { .. } | Self::Blitz { .. } => self.wave(team, 0),
            Self::Validation => base(team),
        }
    }

    pub fn at_base(&self, team: u8, pos: Position, inclusive: bool) -> bool {
        let radius = match self {
            Self::Validation => 3.,
            Self::Aral { .. }
            | Self::HalcyonFold { .. }
            | Self::Blitz { .. }
            | Self::SoloMid { .. } => 8.,
        };
        let inside = |p| {
            let distance = pos.dist(p);
            if inclusive {
                distance <= radius
            } else {
                distance < radius
            }
        };
        match self {
            Self::Aral { .. } | Self::HalcyonFold { .. } | Self::Blitz { .. } => {
                crate::maps::aral::PADS[usize::from(team)]
                    .iter()
                    .any(|&(x, z)| inside(Position { x, y: z }))
            }
            Self::Validation => inside(base(team)),
            Self::SoloMid { .. } => STARTS.iter().any(|&(x, z)| inside(point(team, x, z))),
        }
    }

    pub fn objective(&self, team: u8) -> Position {
        match self {
            Self::Validation => base(team),
            Self::SoloMid { .. } => point(team, 75., 0.),
            Self::Aral { .. } | Self::HalcyonFold { .. } | Self::Blitz { .. } => {
                point(team, 76.12, 19.9)
            }
        }
    }

    pub fn wave(&self, team: u8, slot: usize) -> Position {
        match self {
            Self::Validation => Position {
                y: slot as f32 - 1.5,
                ..base(team)
            },
            Self::SoloMid { .. } => point(team, 70., 0.),
            Self::Aral { .. } | Self::HalcyonFold { .. } => point(team, 71.28, 12.93),
            Self::Blitz { .. } => crate::maps::blitz::blitz_lane_spawn_position(team),
        }
    }

    pub fn walkable(&self, p: Position) -> bool {
        match self {
            // Broad phase only. The A001 WSpawn mesh spans Z -14.367 to
            // 32.734. The crystal ramps (ARAL 04 #83597 and 07 #53374)
            // are above 21 and participate in sight, casts and combat.
            Self::Aral { .. } => (-95.0..=95.).contains(&p.x) && (-15.0..=33.).contains(&p.y),
            Self::HalcyonFold { .. } | Self::Blitz { .. } => {
                (-95.0..=95.).contains(&p.x) && (-12.0..=55.).contains(&p.y)
            }
            Self::Validation => crate::nav::grid::walkable(p),
            Self::SoloMid { .. } => crate::maps::solo_side::walkable(p),
        }
    }

    pub fn clear(&self, a: Position, b: Position) -> bool {
        match self {
            Self::Validation => crate::nav::grid::clear(a, b),
            Self::SoloMid { .. } => crate::maps::solo_side::clear(a, b),
            Self::Aral { .. } | Self::HalcyonFold { .. } | Self::Blitz { .. } => {
                self.walkable(a) && self.walkable(b)
            }
        }
    }
}

pub(crate) fn solo_inner_towers() -> [Stats; 2] {
    [
        Stats::new(EntityTemplate::Turret5v5, 4000., 250., 100., 9., 0.),
        Stats::new(EntityTemplate::ArmoryTurret5v5, 5000., 280., 100., 9., 0.),
    ]
}

impl Room<'_> {
    /// The native Solo replay has three staggered lanes for each team.
    /// Once an enemy lane armory is destroyed, every allied wave in that lane
    /// upgrades its siege slot to a Super Minion (`MinionCaptain5v5`), with a
    /// second Captain when all three opposing armories are down.
    pub(crate) fn spawn_solo_mid_wave(&mut self, events: &mut Vec<Event>) {
        if self.first_wave == u64::MAX {
            return;
        }
        let Some(elapsed) = self.tick.checked_sub(19 * TICK_HZ) else {
            return;
        };
        let offset = elapsed % (25 * TICK_HZ);
        if !offset.is_multiple_of(TICK_HZ) {
            return;
        }
        let wave = elapsed / (25 * TICK_HZ) + 1;
        let slot = (offset / TICK_HZ) as usize;
        if slot >= 5 {
            return;
        }
        let aram_mid_only = !self.has_rise_side_lanes();
        for team in 0..2 {
            let enemy_team = 1 - team;
            let all_enemy_armories_down = self.living_armories(enemy_team) == 0;
            let mid_armory = crate::maps::solo_side::armory_id_for_lane(enemy_team, 0);
            let mid_super = self
                .index(mid_armory)
                .is_some_and(|idx| self.entities.hp(idx) <= 0.);
            let mid_lineup = if all_enemy_armories_down && mid_super {
                [4, 4, 7, 5, 7]
            } else if mid_super || wave.is_multiple_of(4) {
                [4, 4, 5, 5, 7]
            } else {
                [4, 4, 6, 5, 5]
            };
            self.spawn_lane_minion(
                team,
                self.stats[mid_lineup[slot]],
                self.layout.wave(team, 0),
                events,
            );
        }
        if slot < 4 && !aram_mid_only {
            for team in 0..2 {
                let enemy_team = 1 - team;
                let all_enemy_armories_down = self.living_armories(enemy_team) == 0;
                for side in [-1, 1] {
                    let side_armory = crate::maps::solo_side::armory_id_for_lane(enemy_team, side);
                    let side_super = self
                        .index(side_armory)
                        .is_some_and(|idx| self.entities.hp(idx) <= 0.);
                    let side_lineup = if all_enemy_armories_down && side_super {
                        [4, 7, 5, 7]
                    } else if side_super || wave.is_multiple_of(4) {
                        [4, 4, 5, 7]
                    } else {
                        [4, 4, 6, 5]
                    };
                    self.spawn_lane_minion(
                        team,
                        self.stats[side_lineup[slot]],
                        crate::maps::solo_side::anchor(team, side),
                        events,
                    );
                    let last = self.entities.len() - 1;
                    self.entities.set_solo_side(last, side);
                }
            }
        }
    }

    /// Install the measured Solo lane coordinates after team assignment and before the opening tick.
    pub fn use_solo_mid_lane(&mut self) -> Result<(), String> {
        if self.tick != 0 {
            return Err("Solo layout requires an unstarted world".into());
        }
        if matches!(self.layout, Layout::SoloMid { .. }) {
            return Ok(());
        }
        if matches!(self.layout, Layout::HalcyonFold { .. }) {
            return Err("Solo layout cannot replace an active Halcyon Fold layout".into());
        }
        let mut counts = [0usize; 2];
        let mut starts = [Position::default(); 10];
        let mut lanes = [0i8; 10];
        for hero in self.entities.iter().filter(|e| e.kind == Kind::Hero) {
            let seat = &mut counts[usize::from(hero.team)];
            let &(x, z) = STARTS
                .get(*seat)
                .ok_or("Solo layout requires five heroes on each team")?;
            starts[(hero.id - 1) as usize] = point(hero.team, x, z);
            lanes[(hero.id - 1) as usize] = [0, -1, 1, 0, -1][*seat];
            *seat += 1;
        }
        if counts != [5, 5] {
            return Err("Solo layout requires five heroes on each team".into());
        }
        self.layout = Layout::SoloMid {
            hero_starts: starts,
        };
        self.entities.retain(|e| e.kind == Kind::Hero);
        for idx in 0..self.entities.len() {
            let (id, team, kind) = {
                let e = &self.entities[idx];
                (e.id, e.team, e.kind)
            };
            let home = self.state.layout.home(id, team, kind);
            self.entities.set_solo_side(idx, lanes[(id - 1) as usize]);
            self.entities.set_gold_accounted(
                idx,
                600,
                crate::ecs::actors::SilentProgressionReason::SpawnInit,
            );
            self.state.scores[(id - 1) as usize]
                .gold_income
                .starting_balance = 600;
            self.entities.set_position(idx, home);
        }
        self.spawn_solo_armories();
        // Preserve the original actor namespace, including gaps between static actors.
        for (wire, team, kind, stats, x) in [
            (2006, 0, Kind::Crystal, self.stats[2], 75.),
            (2007, 1, Kind::Crystal, self.stats[3], 75.),
            (2009, 0, Kind::Tower, self.stats[1], 17.5),
            (2012, 1, Kind::Tower, self.stats[1], 17.5),
            (2060, 0, Kind::Tower, self.solo_inner_towers[0], 34.5),
            (2065, 0, Kind::Tower, self.solo_inner_towers[1], 53.04),
            (2102, 1, Kind::Tower, self.solo_inner_towers[0], 34.5),
            (2107, 1, Kind::Tower, self.solo_inner_towers[1], 53.04),
        ] {
            self.next_id = wire - 1499;
            self.spawn_with_stats(team, kind, stats, point(team, x, 0.), false);
        }
        for (wire, team, tier, x, z) in [
            (2008, 0, 0, 21.30, -57.50),
            (2010, 0, 0, 21.30, 57.50),
            (2011, 1, 0, 21.30, -57.50),
            (2013, 1, 0, 21.30, 57.50),
            (2046, 0, 1, 49.24, -37.84),
            (2051, 0, 2, 63., -22.41),
            (2074, 0, 1, 49.24, 37.84),
            (2079, 0, 2, 63., 22.41),
            (2088, 1, 1, 49.24, -37.84),
            (2093, 1, 2, 63., -22.41),
            (2116, 1, 1, 49.24, 37.84),
            (2121, 1, 2, 63., 22.41),
        ] {
            self.next_id = wire - 1499;
            let stats = [
                self.stats[1],
                self.solo_inner_towers[0],
                self.solo_inner_towers[1],
            ][tier];
            self.spawn_with_stats(team, Kind::Tower, stats, point(team, x, z), false);
        }
        self.entities.sort_unstable_by_key(|e| e.id);
        self.next_id = SOLO_CRYSTAL_START_INSTANCES.end - 1499;
        Ok(())
    }

    fn hero_index(&self, actor_id: u32) -> Result<usize, String> {
        let idx = self
            .index(actor_id)
            .ok_or_else(|| format!("unknown actor {actor_id}"))?;
        if self.entities[idx].kind != Kind::Hero {
            return Err(format!("actor {actor_id} is not a hero"));
        }
        Ok(idx)
    }

    pub fn practice_add_gold(&mut self, actor_id: u32, amount: u32) -> Result<u32, String> {
        let idx = self.hero_index(actor_id)?;
        let gold = self.entities.gold(idx).saturating_add(amount);
        self.entities.set_gold_accounted(
            idx,
            gold,
            crate::ecs::actors::SilentProgressionReason::PracticeCommand,
        );
        Ok(gold)
    }

    pub fn practice_add_levels(&mut self, actor_id: u32, levels: u8) -> Result<(u8, u8), String> {
        let idx = self.hero_index(actor_id)?;
        let is_rebooting = self.entities.is_rebooting(idx);
        let mut view = self.entities.mut_view(idx);
        let mut prog = view.progression();
        let target = prog.level.saturating_add(levels).min(12);
        let delta = target.saturating_sub(prog.level);
        if delta > 0 {
            let was_dead = view.hp() <= 0.0;
            let reboot_hp = is_rebooting.then_some(view.hp());
            prog.level = target;
            prog.skill_points = prog.skill_points.saturating_add(delta);
            view.set_progression_accounted(
                prog,
                crate::ecs::actors::SilentProgressionReason::PracticeCommand,
            );
            view.apply_level_up(delta, None);
            if let Some(hp) = reboot_hp {
                view.set_hp_accounted(hp, crate::ecs::actors::SilentVitalsReason::LevelGrowth);
            } else if was_dead {
                view.set_hp_accounted(0.0, crate::ecs::actors::SilentVitalsReason::LevelGrowth);
            }
        }
        if prog.level >= 12 {
            prog.xp = 0.0;
            view.set_progression_accounted(
                prog,
                crate::ecs::actors::SilentProgressionReason::PracticeCommand,
            );
        }
        Ok((prog.level, prog.skill_points))
    }

    pub fn practice_set_max_level(&mut self, actor_id: u32) -> Result<(u8, u8), String> {
        self.practice_add_levels(actor_id, 12)
    }

    pub fn practice_reset_cooldowns(&mut self, actor_id: u32) -> Result<(), String> {
        let idx = self.hero_index(actor_id)?;
        *self.entities.cooldown_mut(idx) = [0; 3];
        let hero = &mut self.entities[idx];
        hero.item_stats.sprint_ready = 0;
        hero.item_stats.reflex_ready = hero.item_stats.reflex_ready.map(|_| 0);
        if let Some(rt) = self.entities.item_runtime_mut(idx) {
            rt.crucible_ready = 0;
            rt.fountain_ready = 0;
            rt.atlas_ready = 0;
            rt.war_treads_ready = 0;
            rt.teleport_ready = 0;
            rt.shiversteel_ready = 0;
            rt.aftershock_ready = 0;
            rt.clockwork_ready = 0;
            rt.protector_ready = 0;
            rt.rooks_ready = 0;
            rt.dragonblood_ready = 0;
            rt.stormguard_ready = 0;
            rt.slumbering_ready = 0;
            rt.seraphic_ready = 0;
            rt.pulseweave_ready = 0;
            rt.flare_cast_ready = 0;
            rt.flare_spent = 0;
            rt.flare_recharge_at = 0;
            rt.trap_ready = 0;
            rt.scout_cam_charges = Default::default();
            rt.nullwave_ready = 0;
            rt.halcyon_potion_ready = 0;
            rt.warmail_ready = 0;
            rt.capacitor_lockouts.clear();
        }
        if let Some(kit) = self.entities.hero_kit_mut(idx) {
            kit.recast_until = [0; 3];
            kit.effect_cooldown = None;
            kit.charge_regen_at = [0; 3];
        }
        Ok(())
    }

    pub fn actor_cooldowns(&self, actor_id: u32) -> Option<[u64; 3]> {
        let idx = self.hero_index(actor_id).ok()?;
        Some(*self.entities.cooldown(idx))
    }

    pub fn practice_set_minions_paused(&mut self, paused: bool) {
        if paused {
            self.state.first_wave = u64::MAX;
        } else {
            self.state.first_wave = if matches!(self.state.layout, Layout::SoloMid { .. }) {
                19 * TICK_HZ
            } else {
                900
            };
        }
    }

    pub fn practice_minions_paused(&self) -> bool {
        self.state.first_wave == u64::MAX
    }

    pub fn practice_spawn_wave(&mut self) -> Vec<u32> {
        let mut ids = Vec::new();
        match self.state.layout {
            Layout::SoloMid { .. } => {
                let mid_lineup = [4usize, 4, 6, 5, 5];
                for team in 0..2u8 {
                    let pos = self.state.layout.wave(team, 0);
                    for &slot in &mid_lineup {
                        ids.push(self.spawn(team, Kind::Minion, slot, pos, false));
                    }
                    let side_lineup = [4usize, 4, 6, 5];
                    for side in [-1, 1] {
                        let s_pos = crate::maps::solo_side::anchor(team, side);
                        for &slot in &side_lineup {
                            let id = self.spawn(team, Kind::Minion, slot, s_pos, false);
                            let last = self.entities.len() - 1;
                            self.entities.set_solo_side(last, side);
                            ids.push(id);
                        }
                    }
                }
            }
            Layout::HalcyonFold { .. } | Layout::Blitz { .. } | Layout::Aral { .. } => {
                let lineup = [4usize, 4, 5, 5];
                for team in 0..2u8 {
                    let pos = self.state.layout.wave(team, 0);
                    for &slot in &lineup {
                        ids.push(self.spawn(team, Kind::Minion, slot, pos, false));
                    }
                }
            }
            Layout::Validation => {
                let lineup = [4usize, 4, 5, 5];
                for team in 0..2u8 {
                    for (idx, &slot) in lineup.iter().enumerate() {
                        let pos = self.state.layout.wave(team, idx);
                        ids.push(self.spawn(team, Kind::Minion, slot, pos, false));
                    }
                }
            }
        }
        ids
    }

    pub fn practice_spawn_dummy(&mut self, pos: Position) -> u32 {
        let stats = Stats::new(EntityTemplate::GoldTreant, 100_000.0, 0.0, 0.0, 0.0, 0.0);
        self.spawn_with_stats(
            crate::maps::native_camps::NEUTRAL_TEAM,
            Kind::Neutral,
            stats,
            pos,
            false,
        )
    }

    pub fn practice_top_up_dummy(&mut self, dummy_id: u32) {
        if let Some(idx) = self.index(dummy_id) {
            let vitals = self.entities.vitals(idx);
            if self.entities[idx].kind == Kind::Neutral && vitals.hp < vitals.max_hp * 0.25 {
                self.entities.set_hp_accounted(
                    idx,
                    vitals.max_hp,
                    crate::ecs::actors::SilentVitalsReason::RoundReset,
                );
            }
        }
    }

    pub fn practice_clear_dummies(&mut self, dummy_ids: &[u32]) {
        if dummy_ids.is_empty() {
            return;
        }
        for idx in 0..self.entities.len() {
            if let Command::Attack(target) = self.entities.order(idx)
                && dummy_ids.contains(&target)
            {
                self.entities.set_order(idx, Command::Stop);
            }
        }
        self.entities.retain(|e| !dummy_ids.contains(&e.id));
    }

    pub fn practice_spawn_boss(&mut self, template: EntityTemplate) -> Result<u32, String> {
        let (stats, pos) = match template {
            EntityTemplate::Ghostwing => {
                let stats = Stats::new(EntityTemplate::Ghostwing, 4_800.0, 145.0, 55.0, 4.5, 3.2);
                let pos = if matches!(self.state.layout, Layout::SoloMid { .. }) {
                    Position { x: -2.85, y: 29.77 }
                } else {
                    Position { x: 0.0, y: 8.0 }
                };
                (stats, pos)
            }
            EntityTemplate::BlackclawUncaptured => {
                let stats = Stats::new(
                    EntityTemplate::BlackclawUncaptured,
                    6_200.0,
                    180.0,
                    65.0,
                    4.5,
                    3.2,
                );
                let pos = if matches!(self.state.layout, Layout::SoloMid { .. }) {
                    Position { x: 2.85, y: -29.77 }
                } else {
                    Position { x: 0.0, y: 8.0 }
                };
                (stats, pos)
            }
            EntityTemplate::HfKrakenJungle | EntityTemplate::KrakenJungle => {
                let stats = Stats::new(template, 5_500.0, 150.0, 60.0, 3.5, 3.2);
                let pos = if matches!(self.state.layout, Layout::Validation) {
                    Position { x: 0.0, y: 8.0 }
                } else {
                    crate::maps::fold_3v3::KRAKEN_POS
                };
                (stats, pos)
            }
            _ => return Err("unsupported practice boss template".into()),
        };

        let target_type_id = template as u16;
        for idx in 0..self.entities.len() {
            let existing = &self.entities[idx];
            let vitals = self.entities.vitals(idx);
            if existing.kind == Kind::Neutral
                && existing.type_id == target_type_id
                && vitals.hp > 0.0
            {
                let id = existing.id;
                self.entities.set_hp_accounted(
                    idx,
                    vitals.max_hp,
                    crate::ecs::actors::SilentVitalsReason::RoundReset,
                );
                return Ok(id);
            }
        }

        let id = self.spawn_with_stats(
            crate::maps::native_camps::NEUTRAL_TEAM,
            Kind::Neutral,
            stats,
            pos,
            false,
        );
        Ok(id)
    }

    pub fn practice_reset_match(&mut self, opening_gold: u32) {
        self.entities
            .retain(|e| matches!(e.kind, Kind::Hero | Kind::Tower | Kind::Crystal));
        for idx in 0..self.entities.len() {
            let kind = self.entities[idx].kind;
            match kind {
                Kind::Hero => {
                    let bonus_hp = self.entities.bonus_hp(idx);
                    *self.entities.bonus_hp_mut(idx) = 0.0;
                    self.entities.clear_item_runtime(idx);
                    self.entities.clear_hero_kit(idx);
                    self.entities.set_mobile_bulwark(idx, None);
                    self.entities.set_long_shot(idx, None);
                    self.entities.set_speed_loader(idx, None);
                    self.entities.set_reboot(idx, None);
                    *self.entities.ability_runtime_mut(idx) = Default::default();
                    let solo_side = self.entities.solo_side(idx);
                    *self.entities.navigation_mut(idx) = crate::ecs::components::ActorNavigation {
                        solo_side,
                        ..Default::default()
                    };
                    *self.entities.combat_clock_mut(idx) = Default::default();
                    let home = {
                        let e = &self.entities[idx];
                        self.state.layout.home(e.id, e.team, e.kind)
                    };
                    let mut view = self.entities.mut_view(idx);
                    let extra = f32::from(view.level().saturating_sub(1));
                    let old_vitals = view.vitals();
                    let g = view.entity().stats.growth;
                    let max_hp = (old_vitals.max_hp - bonus_hp - g.hp * extra).max(1.0);
                    let max_energy = (old_vitals.max_energy - g.energy * extra).max(0.0);
                    let e = view.entity_mut();
                    e.stats.weapon = (e.stats.weapon - g.weapon * extra).max(0.0);
                    e.stats.armor = (e.stats.armor - g.armor * extra).max(0.0);
                    e.stats.shield = (e.stats.shield - g.shield * extra).max(0.0);
                    e.inventory.clear();
                    e.item_stats = Default::default();
                    view.set_vitals_accounted(
                        crate::ecs::components::ActorVitals {
                            hp: max_hp,
                            max_hp,
                            energy: max_energy,
                            max_energy,
                        },
                        crate::ecs::actors::SilentVitalsReason::RoundReset,
                    );
                    view.set_progression_accounted(
                        crate::ecs::components::ActorProgression {
                            gold: opening_gold,
                            level: 1,
                            xp: 0.0,
                            skill_points: 1,
                            ability_ranks: [0; 3],
                        },
                        crate::ecs::actors::SilentProgressionReason::RoundReset,
                    );
                    view.set_order(Command::Stop);
                    view.set_position(home);
                    view.set_respawn(0);
                    self.entities.sync_shield_state(idx, 0);
                    self.entities.sync_visibility_flags(idx, 0);
                }
                Kind::Tower | Kind::Crystal => {
                    *self.entities.combat_clock_mut(idx) = Default::default();
                    let max_hp = self.entities.max_hp(idx);
                    self.entities.set_hp_accounted(
                        idx,
                        max_hp,
                        crate::ecs::actors::SilentVitalsReason::RoundReset,
                    );
                    self.entities.set_order(idx, Command::Stop);
                    self.entities.set_respawn(idx, 0);
                }
                _ => {}
            }
        }
        self.state.tick = 0;
        self.state.winner = None;
        self.state.first_blood = false;
        self.state.scores = Default::default();
        self.state.team_scores = Default::default();
        self.state.first_wave = if matches!(self.state.layout, Layout::SoloMid { .. }) {
            19 * TICK_HZ
        } else {
            900
        };
    }

    pub fn apply_true_damage(&mut self, target_id: u32, amount: f32) -> Vec<Event> {
        let mut events = Vec::new();
        if amount <= 0.0 {
            return events;
        }
        if let Some(idx) = self.index(target_id) {
            let src_team = if self.entities[idx].team == crate::maps::native_camps::NEUTRAL_TEAM {
                0
            } else {
                crate::maps::native_camps::NEUTRAL_TEAM
            };
            self.hurt(0, src_team, idx, amount, DamageSchool::True, &mut events);
        }
        events
    }

    pub fn suppress_hero_respawn(&mut self, hero_id: u32) {
        if let Some(idx) = self.index(hero_id)
            && self.entities[idx].kind == Kind::Hero
            && self.entities.hp(idx) <= 0.0
        {
            self.entities.set_respawn(idx, u64::MAX);
        }
    }

    pub fn onslaught_reset_round(&mut self, round_bonus_gold: u32) {
        self.entities
            .retain(|e| matches!(e.kind, Kind::Hero | Kind::Tower | Kind::Crystal));
        let tick = self.state.tick;
        for idx in 0..self.entities.len() {
            let kind = self.entities[idx].kind;
            match kind {
                Kind::Hero => {
                    *self.entities.ability_runtime_mut(idx) = Default::default();
                    let solo_side = self.entities.solo_side(idx);
                    *self.entities.navigation_mut(idx) = crate::ecs::components::ActorNavigation {
                        solo_side,
                        ..Default::default()
                    };
                    *self.entities.combat_clock_mut(idx) = Default::default();
                    let home = {
                        let e = &self.entities[idx];
                        self.state.layout.home(e.id, e.team, e.kind)
                    };
                    let mut view = self.entities.mut_view(idx);
                    let mut vitals = view.vitals();
                    vitals.hp = vitals.max_hp;
                    vitals.energy = vitals.max_energy;
                    view.set_vitals_accounted(
                        vitals,
                        crate::ecs::actors::SilentVitalsReason::RoundReset,
                    );
                    view.set_order(Command::Stop);
                    let gold = view.gold().saturating_add(round_bonus_gold);
                    view.set_gold_accounted(
                        gold,
                        crate::ecs::actors::SilentProgressionReason::RoundReset,
                    );
                    view.set_position(home);
                    view.set_respawn(0);
                    self.entities.sync_shield_state(idx, tick);
                    self.entities.sync_visibility_flags(idx, tick);
                }
                Kind::Tower | Kind::Crystal => {
                    *self.entities.combat_clock_mut(idx) = Default::default();
                    let max_hp = self.entities.max_hp(idx);
                    self.entities.set_hp_accounted(
                        idx,
                        max_hp,
                        crate::ecs::actors::SilentVitalsReason::RoundReset,
                    );
                    self.entities.set_order(idx, Command::Stop);
                    self.entities.set_respawn(idx, 0);
                }
                _ => {}
            }
        }
    }

    pub fn set_winner(&mut self, team: u8) {
        self.state.winner = Some(team);
    }

    /// Install 5v5 Rumble on 3v3 Halcyon Fold map geometry with accelerated gold/XP pace.
    pub fn use_rumble_fold_5v5(&mut self, starting_gold: u32) -> Result<(), String> {
        if self.tick != 0 {
            return Err("Rumble Fold requires an unstarted world".into());
        }
        let mut counts = [0usize; 2];
        for hero in self.entities.iter().filter(|e| e.kind == Kind::Hero) {
            let team = usize::from(hero.team);
            if team < 2 {
                counts[team] += 1;
            }
        }
        if counts != [5, 5] {
            return Err("Rumble Fold requires five heroes on each team".into());
        }
        let mut starts = [Position::default(); 6];
        for hero in self.entities.iter().filter(|e| e.kind == Kind::Hero) {
            let idx = (hero.id - 1) as usize;
            if let Some(slot) = starts.get_mut(idx) {
                let team = usize::from(hero.team);
                let &(x, z) = &crate::maps::aral::PADS[team][idx % 3];
                *slot = Position { x, y: z };
            }
        }
        self.layout = Layout::HalcyonFold {
            hero_starts: starts,
        };
        self.entities.retain(|actor| actor.kind == Kind::Hero);
        for idx in 0..self.entities.len() {
            let (id, team, kind) = {
                let hero = &self.entities[idx];
                (hero.id, hero.team, hero.kind)
            };
            let home = self.state.layout.home(id, team, kind);
            self.entities.set_position(idx, home);
            self.entities.set_gold_accounted(
                idx,
                starting_gold,
                crate::ecs::actors::SilentProgressionReason::SpawnInit,
            );
            if let Some(score) = self.state.scores.get_mut((id - 1) as usize) {
                score.gold_income.starting_balance = starting_gold;
            }
        }
        let outer = Stats::new(
            EntityTemplate::HfOuterTurret,
            2500.0,
            200.0,
            100.0,
            9.0,
            0.0,
        );
        let middle = Stats::new(
            EntityTemplate::HfMiddleTurret,
            3000.0,
            250.0,
            100.0,
            9.0,
            0.0,
        );
        let base_t = Stats::new(EntityTemplate::HfBaseTurret, 3500.0, 300.0, 100.0, 9.0, 0.0);
        let vain = Stats::new(EntityTemplate::HfVainTurret, 3000.0, 300.0, 100.0, 9.0, 0.0);
        let crystal_home = Stats::new(
            EntityTemplate::VainCrystalHome3v3,
            10000.0,
            0.0,
            0.0,
            0.0,
            0.0,
        );
        let crystal_away = Stats::new(
            EntityTemplate::VainCrystalAway3v3,
            10000.0,
            0.0,
            0.0,
            0.0,
            0.0,
        );
        for team in 0..2u8 {
            let first = crate::maps::fold_3v3::FIRST_STATIC_ACTOR + u32::from(team) * 8;
            self.next_id = first + 1;
            let crystal_stats = if team == 0 {
                crystal_home
            } else {
                crystal_away
            };
            self.spawn_with_stats(
                team,
                Kind::Crystal,
                crystal_stats,
                self.layout.objective(team),
                false,
            );
            for (slot, stats, x, z) in [
                (3u32, vain, 75.48f32, 11.96f32),
                (4, vain, 68.59, 19.97),
                (5, base_t, 54.0, 2.92),
                (6, middle, 35.78, 1.17),
                (7, outer, 17.06, 1.93),
            ] {
                self.next_id = first + slot;
                self.spawn_with_stats(team, Kind::Tower, stats, point(team, x, z), false);
            }
        }
        self.next_id = crate::maps::fold_3v3::FIRST_DYNAMIC_ACTOR;
        self.state.halcyon_fold = Some(Box::new(crate::maps::fold_3v3::FoldState::default()));
        Ok(())
    }

    fn is_rise_side_tower(&self, index: usize) -> bool {
        const MID_LANE_HALF_WIDTH: f32 = 6.;
        self.entities[index].kind == Kind::Tower
            && self.entities.position(index).y.abs() > MID_LANE_HALF_WIDTH
    }

    pub(crate) fn has_rise_side_lanes(&self) -> bool {
        (0..self.entities.len()).any(|i| self.is_rise_side_tower(i))
    }

    /// Configure an already-initialized Sovereign's Rise 5v5 room for mid-only ARAM rules.
    pub fn configure_aram_mid_only(
        &mut self,
        starting_gold: u32,
        starting_level: u8,
    ) -> Result<(), String> {
        if !matches!(self.state.layout, Layout::SoloMid { .. }) {
            return Err("ARAM mid-only requires Sovereign's Rise 5v5 layout".into());
        }
        let remove_ids: Vec<u32> = self
            .entities
            .iter()
            .enumerate()
            .filter(|(idx, _)| self.is_rise_side_tower(*idx))
            .map(|(_, e)| e.id)
            .collect();
        self.entities.retain(|e| !remove_ids.contains(&e.id));
        let target_level = starting_level.clamp(1, 12);
        for idx in 0..self.entities.len() {
            if self.entities[idx].kind == Kind::Hero {
                let id = self.entities[idx].id;
                self.set_5v5_jungle_assignment(idx, false);
                self.entities.set_solo_side(idx, 0);
                self.entities.set_gold_accounted(
                    idx,
                    starting_gold,
                    crate::ecs::actors::SilentProgressionReason::SpawnInit,
                );
                if let Some(score) = self.state.scores.get_mut((id - 1) as usize) {
                    score.gold_income.starting_balance = starting_gold;
                }
                let mut view = self.entities.mut_view(idx);
                let mut prog = view.progression();
                if target_level > prog.level {
                    let delta = target_level - prog.level;
                    prog.level = target_level;
                    prog.skill_points = prog.skill_points.saturating_add(delta);
                    view.set_progression_accounted(
                        prog,
                        crate::ecs::actors::SilentProgressionReason::SpawnInit,
                    );
                    view.apply_growth(delta);
                }
            }
        }
        Ok(())
    }

    pub fn hero_at_fountain_or_dead(&self, actor_id: u32) -> bool {
        let Some(idx) = self.index(actor_id) else {
            return false;
        };
        let hero = &self.entities[idx];
        let pos = self.entities.position(idx);
        hero.kind == Kind::Hero
            && (self.entities.hp(idx) <= 0.0 || self.state.layout.at_base(hero.team, pos, true))
    }

    pub fn award_mode_pace(&mut self, bonus_gold: u32, bonus_xp: f32) -> Vec<Event> {
        let mut events = Vec::new();
        for i in 0..self.entities.len() {
            if self.entities[i].kind != Kind::Hero {
                continue;
            }
            if bonus_gold > 0 {
                let new_gold = self.entities.gold(i).saturating_add(bonus_gold);
                self.entities.set_gold_accounted(
                    i,
                    new_gold,
                    crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
                );
                events.push(
                    ProgressionEvent::GoldAward {
                        id: self.entities[i].id,
                        amount: bonus_gold,
                        reward: crate::RewardSource::Passive,
                    }
                    .into(),
                );
            }
            if bonus_xp > 0.0 {
                self.award_xp_from(i, bonus_xp, crate::RewardSource::Passive, &mut events);
            }
        }
        events
    }
}

#[cfg(test)]
mod layout_tests {
    use crate::{CombatEvent, LifecycleEvent, ProgressionEvent};

    use super::*;

    use crate::SOLO_CRYSTAL_START_INSTANCES;
    #[test]
    fn solo_seats_shop_navigation_and_respawn_share_one_coordinate_system() {
        let mut world = World::new(8, 10);
        world.assign_teams(&[1, 0, 1, 0, 0, 1, 0, 1, 1, 0]).unwrap();
        world.use_solo_mid_lane().unwrap();
        world.use_solo_mid_lane().unwrap();
        for team in [0, 1] {
            let starts: Vec<_> = world
                .entities
                .iter()
                .enumerate()
                .filter(|(_, e)| e.kind == Kind::Hero && e.team == team)
                .map(|(i, _)| world.entities.position(i))
                .collect();
            assert_eq!(starts, STARTS.map(|(x, z)| point(team, x, z)));
        }
        let home = world.entities.position(0);
        world.entities.set_gold(0, 600);
        world.purchase(1, BasicItem::WeaponBlade).unwrap();
        assert!(
            world
                .command(1, Command::MoveTo(Position { x: 0., y: 7. }))
                .is_err()
        );
        world
            .command(1, Command::MoveTo(Position { x: 0., y: 0. }))
            .unwrap();
        world.step();
        assert!(world.entities.position(0).x < home.x);
        assert!(world.use_solo_mid_lane().is_err());
        world.entities.set_position(0, point(1, 17.5, 0.));
        assert!(world.purchase(1, BasicItem::WeaponBlade).is_err());
        world.entities.set_hp(0, 0.);
        world.entities.set_respawn(0, world.tick + 1);
        world.step();
        assert_eq!(world.entities.position(0), home);
        assert!(world.visible_index(1, 0));
        assert!(!world.visible_index(0, 0));
        let mut aral = World::new(1, 6);
        aral.use_six_human_roster().unwrap();
        assert!(aral.use_solo_mid_lane().is_err());
        assert_eq!(aral.entities.position(0).x, 0.);
    }

    #[test]
    fn negative_lane_coordinates_support_targeted_casts_and_tick_cooldowns() {
        let mut world = World::new(7, 10);
        world.use_solo_mid_lane().unwrap();
        world.entities.set_position(0, Position { x: -40., y: 0. });
        world.entities.set_position(1, Position { x: -37., y: 0. });
        let cast = Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Entity(2),
        };
        world.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        world.command(1, cast).unwrap();
        let hp = world.entities.hp(1);
        for _ in 0..5 {
            world.step();
        }
        assert!(world.entities.hp(1) < hp);
        assert!(world.command(1, cast).is_err());
    }

    #[test]
    fn three_tower_tiers_award_local_bounties_but_only_outer_records_the_milestone() {
        let mut world = World::new(1, 10);
        world.use_solo_mid_lane().unwrap();
        let mut events = Vec::new();
        for (tick, wire, ty, hp, weapon) in [
            (20, 2107, 341, 5000., 280.),
            (40, 2102, 339, 4000., 250.),
            (60, 2012, 340, 3000., 190.),
        ] {
            let id = wire - 1499;
            let i = world.index(id).unwrap();
            let tower = &world.entities[i];
            assert_eq!(
                (
                    tower.type_id,
                    world.entities.max_hp(i),
                    tower.weapon_power(),
                    tower.armor(),
                    tower.shield()
                ),
                (ty, hp, weapon, 100., 100.)
            );
            assert!(!world.visible_index(0, i));
            world.tick = tick;
            world.hurt(1, 0, i, hp, score::DamageSchool::True, &mut events);
            assert!(events.contains(&Event::Lifecycle(LifecycleEvent::Death { id, killer: 1 })));
            assert!(
                events.contains(&Event::Progression(ProgressionEvent::GoldAward {
                    id: 1,
                    amount: 50,
                    reward: crate::RewardSource::Bounty
                }))
            );
            assert_eq!(
                world.team_scores()[0].first_enemy_outer_tower_kill_seconds,
                (ty == 340).then_some(3.)
            );
            events.clear();
        }
        assert_eq!(world.entities.gold(0), 750);
        assert_eq!(world.team_scores()[0].structure_kills.towers, 3);
        assert_eq!(world.next_id + 1499, SOLO_CRYSTAL_START_INSTANCES.end);
    }

    #[test]
    fn first_five_mid_waves_follow_the_game_clock_without_health_growth() {
        let mut w = World::new(37, 10);
        w.use_solo_mid_lane().unwrap();
        let mut counts = [0; 2];
        for tick in 1..144 * TICK_HZ {
            let events = w.step();
            let spawns: Vec<_> = events
                .iter()
                .filter_map(|ev| {
                    if let Event::Lifecycle(LifecycleEvent::Spawn { id }) = ev {
                        w.index(*id)
                            .filter(|&i| w.entities.solo_side(i) == 0)
                            .map(|_| *id)
                    } else {
                        None
                    }
                })
                .collect();
            let sec = tick / TICK_HZ;
            let expected = tick.is_multiple_of(TICK_HZ) && sec >= 19 && (sec - 19) % 25 < 5;
            assert_eq!(spawns.len(), if expected { 2 } else { 0 }, "tick {tick}");
            if !expected {
                continue;
            }
            let wave = (sec - 19) / 25;
            let slot = ((sec - 19) % 25) as usize;
            let lineup = if wave == 3 {
                [336, 336, 335, 335, 338]
            } else {
                [336, 336, 337, 335, 335]
            };
            for (team, id) in spawns.into_iter().enumerate() {
                let idx = w.index(id).unwrap();
                let e = &w.entities[idx];
                let vitals = w.entities.vitals(idx);
                assert_eq!(
                    (e.team, e.type_id, w.entities.level(idx)),
                    (team as u8, lineup[slot], 1)
                );
                assert_eq!(
                    vitals.max_hp,
                    [475., 575., 880., 950.][usize::from(e.type_id - 335)]
                );
                assert_eq!(vitals.hp, vitals.max_hp);
                assert!(
                    w.entities.position(idx).dist(point(team as u8, 70., 0.))
                        <= e.stats.speed / TICK_HZ as f32 + 0.001
                );
                counts[team] += 1;
            }
        }
        assert_eq!(counts, [25, 25]);
    }

    #[test]
    #[ignore = "slow soak; run with cargo nextest run --run-ignored all"]
    fn solo_mid_waves_and_bots_reach_an_authoritative_crystal_victory() {
        let mut w = World::new(17, 0);
        w.use_solo_mid_lane().unwrap();
        let mut wave_seen = false;
        let mut side_towers_fired = std::collections::BTreeSet::new();
        let mut tiers_fired = std::collections::BTreeSet::new();
        while w.winner.is_none() && w.tick < 200_000 {
            let events = w.step();
            for event in &events {
                if let Event::Combat(CombatEvent::Attack { source, .. }) = event
                    && let Some(i) = w.index(*source)
                    && w.entities[i].kind == Kind::Tower
                {
                    let pos_y = w.entities.position(i).y;
                    if pos_y.abs() > 6. {
                        side_towers_fired.insert(pos_y.is_sign_positive());
                    }
                    tiers_fired.insert(w.entities[i].type_id);
                }
            }
            if !wave_seen {
                let born: Vec<_> = events
                    .iter()
                    .filter_map(|ev| match ev {
                        Event::Lifecycle(LifecycleEvent::Spawn { id }) => {
                            w.index(*id).filter(|&i| {
                                w.entities[i].kind == Kind::Minion && w.entities.solo_side(i) == 0
                            })
                        }
                        _ => None,
                    })
                    .collect();
                if !born.is_empty() {
                    assert_eq!(born.len(), 2);
                    for idx in born {
                        let e = &w.entities[idx];
                        assert!(
                            w.entities.position(idx).dist(point(e.team, 70., 0.))
                                <= e.stats.speed / TICK_HZ as f32 + 0.001
                        );
                    }
                    wave_seen = true;
                }
            }
        }
        assert!(wave_seen);
        assert_eq!(side_towers_fired.len(), 2);
        assert_eq!(tiers_fired, [339, 340, 341].into_iter().collect());
        let winner = w.winner.expect("bot teams must reach a crystal victory");
        assert_eq!(w.team_scores()[winner as usize].structure_kills.crystals, 1);
        assert!(
            w.entities
                .iter()
                .enumerate()
                .any(|(i, e)| e.kind == Kind::Crystal
                    && e.team != winner
                    && w.entities.hp(i) == 0.)
        );
    }
}

#[cfg(test)]
mod assignments {
    use super::*;

    #[test]
    fn solo_lane_assignments_follow_team_slot_with_grouped_or_alternating_actors() {
        for teams in [
            [0, 0, 0, 0, 0, 1, 1, 1, 1, 1],
            [1, 0, 1, 0, 1, 0, 1, 0, 1, 0],
            [0, 0, 0, 1, 1, 1, 0, 0, 1, 1],
        ] {
            let mut w = World::new(19, 10);
            w.assign_teams(&teams).unwrap();
            w.use_solo_mid_lane().unwrap();
            for team in 0..2 {
                let lanes: Vec<_> = w
                    .entities
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.kind == Kind::Hero && e.team == team)
                    .map(|(i, _)| w.entities.solo_side(i))
                    .collect();
                assert_eq!(lanes, [0, -1, 1, 0, -1]);
            }
        }
    }
}

// Update 3.7 sets living regeneration; 3.5 sets the independent rebuild timer.
pub(crate) const REGENERATE: u64 = 180 * TICK_HZ;
pub(crate) const REBUILD: u64 = 270 * TICK_HZ;

impl Room<'_> {
    pub(crate) fn spawn_solo_armories(&mut self) {
        let stats = Stats::new(EntityTemplate::VainNode, 4350., 0., 100., 0., 0.);
        self.next_id = 2000 - 1499;
        for team in 0..2 {
            for (x, z) in [(70., -11.), (63., 0.), (70., 11.)] {
                self.spawn_with_stats(team, Kind::Armory, stats, point(team, x, z), false);
            }
        }
    }

    /// Outer turret that protects this Fold or Blitz turret until its destruction.
    pub fn protecting_outer_turret(&self, target: &Entity) -> Option<u32> {
        if target.kind != Kind::Tower {
            return None;
        }
        let slot = self
            .halcyon_fold_structure_slot(target.id)
            .or_else(|| self.blitz_structure_slot(target.id))?;
        const OUTER_SLOT: u8 = 7;
        let side_slot = slot % 8;
        (side_slot < OUTER_SLOT).then(|| target.id + u32::from(OUTER_SLOT - side_slot))
    }

    pub fn turret_guard_active(&self, target: &Entity) -> bool {
        self.protecting_outer_turret(target)
            .and_then(|id| self.index(id))
            .is_some_and(|i| self.entities.lifecycle(i).alive)
    }

    pub(crate) fn structure_protected(&self, target: &Entity) -> bool {
        if matches!(self.layout, Layout::Aral { .. }) {
            return matches!(target.kind, Kind::Tower | Kind::Crystal)
                && self.aral_structure_protected(target);
        }
        match target.kind {
            Kind::Armory => self.armory_protected(target),
            Kind::Tower => self.turret_guard_active(target),
            Kind::Crystal if matches!(self.layout, Layout::SoloMid { .. }) => {
                self.team_scores[usize::from(1 - target.team)].armories_destroyed == 0
            }
            _ => false,
        }
    }

    fn armory_protected(&self, node: &Entity) -> bool {
        if !matches!(self.layout, Layout::SoloMid { .. }) {
            return false;
        }
        // Static actor order is home top/mid/bottom, then away top/mid/bottom.
        const BASE_TURRETS: [u32; 6] = [2051, 2065, 2079, 2093, 2107, 2121];
        let Some(slot) = node.id.checked_sub(2000 - 1499) else {
            return false;
        };
        let Some(&wire) = BASE_TURRETS.get(slot as usize) else {
            return false;
        };
        self.index(wire - 1499).is_some_and(|i| {
            let tower = &self.entities[i];
            tower.team == node.team
                && tower.kind == Kind::Tower
                && tower.type_id == EntityTemplate::ArmoryTurret5v5.as_raw()
                && self.entities.hp(i) > 0.
        })
    }

    pub(crate) fn living_armories(&self, team: u8) -> usize {
        let first = 501 + 3 * u32::from(team);
        (first..first + 3)
            .filter(|&id| self.index(id).is_some_and(|i| self.entities.hp(i) > 0.))
            .count()
    }

    pub(crate) fn advance_armory(&mut self, i: usize, events: &mut Vec<Event>) {
        let respawn = self.entities.respawn_tick(i);
        let vitals = self.entities.vitals(i);
        if vitals.hp >= vitals.max_hp || self.state.tick < respawn {
            return;
        }
        let id = self.entities[i].id;
        if vitals.hp == 0. {
            self.entities.set_hp_accounted(
                i,
                vitals.max_hp,
                crate::ecs::actors::SilentVitalsReason::SpawnInit,
            );
            events.push(LifecycleEvent::Spawn { id }.into());
        } else {
            self.heal_with_kind(id, i, vitals.max_hp, crate::HealKind::PassiveRegen, events);
        }
    }
}

#[cfg(test)]
mod armory_tests {
    use crate::{CombatEvent, LifecycleEvent};

    use super::*;

    #[test]
    fn only_the_same_side_and_lane_base_turret_protects_each_node() {
        for (wire_node, wire_tower) in [
            (2000, 2051),
            (2001, 2065),
            (2002, 2079),
            (2003, 2093),
            (2004, 2107),
            (2005, 2121),
        ] {
            let mut room = World::new(23, 10);
            room.use_solo_mid_lane().unwrap();
            let node = room.index(wire_node - 1499).unwrap();
            let guard = room.index(wire_tower - 1499).unwrap();
            let team = 1 - room.entities[node].team;
            let source = room
                .entities
                .iter()
                .find(|e| e.kind == Kind::Hero && e.team == team)
                .unwrap()
                .id;
            for i in 0..room.entities.len() {
                if i != guard && room.entities[i].kind == Kind::Tower {
                    room.entities.set_hp(i, 0.);
                }
            }
            let mut events = Vec::new();
            room.hurt(source, team, node, 20., DamageSchool::True, &mut events);
            assert!(events.is_empty());
            assert_eq!(
                (room.entities.hp(node), room.entities.respawn_tick(node)),
                (4350., 0)
            );
            room.entities.set_hp(guard, 0.);
            room.hurt(source, team, node, 20., DamageSchool::True, &mut events);
            assert_eq!(room.entities.hp(node), 4330.);
            assert!(matches!(
                events.as_slice(),
                [Event::Combat(CombatEvent::Damage { .. })]
            ));
        }
    }
    #[test]
    fn first_armory_breach_opens_only_its_own_crystal_to_damage() {
        for (team, crystal, opposite, node, turret) in
            [(0, 2007, 2006, 2004, 2107), (1, 2006, 2007, 2001, 2065)]
        {
            let mut w = World::new(0, 10);
            w.use_solo_mid_lane().unwrap();
            let source = w
                .entities
                .iter()
                .find(|e| e.kind == Kind::Hero && e.team == team)
                .unwrap()
                .id;
            let crystal = w.index(crystal - 1499).unwrap();
            let other = w.index(opposite - 1499).unwrap();
            let node = w.index(node - 1499).unwrap();
            let turret = w.index(turret - 1499).unwrap();
            let hp = w.entities.hp(crystal);
            let mut events = vec![];
            w.hurt(source, team, crystal, hp, DamageSchool::True, &mut events);
            assert!(events.is_empty());
            assert_eq!(w.entities.hp(crystal), hp);
            assert!(w.winner.is_none());
            w.hurt(
                source,
                team,
                turret,
                100_000.,
                DamageSchool::True,
                &mut events,
            );
            events.clear();
            w.hurt(source, team, crystal, hp, DamageSchool::True, &mut events);
            assert!(events.is_empty());
            w.hurt(
                source,
                team,
                node,
                100_000.,
                DamageSchool::True,
                &mut events,
            );
            events.clear();
            w.hurt(
                source,
                team,
                crystal,
                20.,
                DamageSchool::Weapon,
                &mut events,
            );
            assert_eq!(w.entities.hp(crystal), hp - 20.);
            assert!(matches!(
                events.as_slice(),
                [Event::Combat(CombatEvent::Damage { .. })]
            ));
            events.clear();
            let enemy = w
                .entities
                .iter()
                .find(|e| e.kind == Kind::Hero && e.team != team)
                .unwrap()
                .id;
            w.hurt(
                enemy,
                1 - team,
                other,
                50.,
                DamageSchool::Crystal,
                &mut events,
            );
            assert!(events.is_empty());
            w.tick = w.entities.respawn_tick(node);
            w.advance_armory(node, &mut events);
            assert_eq!(w.entities.hp(node), w.entities.max_hp(node));
            w.hurt(
                source,
                team,
                crystal,
                25.,
                DamageSchool::Crystal,
                &mut events,
            );
            assert_eq!(w.entities.hp(crystal), hp - 45.);
        }
    }

    #[test]
    fn solo_crystal_resumes_shooting_after_an_armory_returns() {
        let mut w = World::new(10, 10);
        w.use_solo_mid_lane().unwrap();
        let crystal = 2007 - 1499;
        let i = w.index(crystal).unwrap();
        for id in 504..=506 {
            let j = w.index(id).unwrap();
            w.entities.set_hp(j, 0.);
            w.entities.set_respawn(j, REBUILD);
        }
        w.entities.set_position(0, w.entities.position(i));
        let fired = |events: &[Event]| {
            events
                .iter()
                .any(|event| matches!(event,Event::Combat(CombatEvent::Attack{source,target:1, .. }) if *source == crystal))
        };
        for _ in 0..30 {
            assert!(!fired(&w.step()));
        }
        let j = w.index(504).unwrap();
        w.entities.set_respawn(j, w.tick + 1);
        let mut released = false;
        for _ in 0..40 {
            let events = w.step();
            if fired(&events) {
                assert_eq!(w.entities.status(0).active_slow_factor(w.tick), 0.4);
                let mut post_events = events;
                for _ in 0..10 {
                    post_events.extend(w.step());
                }
                assert!(post_events.iter().any(|event| {
                    matches!(event, Event::Combat(CombatEvent::NpcProjectile { source, target: 1, .. }) if *source == crystal)
                }));
                assert!(post_events.iter().any(|event| {
                    matches!(
                        event,
                        Event::Combat(CombatEvent::Damage { source, target: 1, amount, .. })
                            if *source == crystal && (*amount - w.entities.max_hp(0) * 0.04).abs() < 0.01
                    )
                }));
                released = true;
                break;
            }
        }
        assert!(released);
    }

    #[test]
    fn six_armories_recover_or_rebuild_without_turret_credit_or_gold() {
        let mut world = World::new(23, 10);
        assert!(!world.entities.iter().any(|e| e.kind == Kind::Armory));
        world.use_solo_mid_lane().unwrap();
        assert_eq!(world.living_armories(0), 3);
        assert_eq!(world.living_armories(1), 3);
        for id in 501..=506 {
            let idx = world.index(id).unwrap();
            let e = &world.entities[idx];
            assert_eq!((e.kind, e.type_id), (Kind::Armory, 297));
            assert_eq!(
                (world.entities.max_hp(idx), e.stats.armor, e.stats.shield),
                (4350., 100., 100.)
            );
            assert_eq!((e.stats.speed, e.stats.weapon, e.stats.range), (0., 0., 0.));
        }
        let i = world.index(504).unwrap();
        for wire in [2093, 2107, 2121] {
            let guard = world.index(wire - 1499).unwrap();
            world.entities.set_hp(guard, 0.);
        }
        let (gold, xp) = (world.entities.gold(0), world.entities.xp(0));
        let mut events = vec![];
        world.tick = 125;
        world.hurt(1, 0, i, 100., DamageSchool::True, &mut events);
        world.tick += REGENERATE - 1;
        world.hurt(1, 0, i, 100., DamageSchool::True, &mut events);
        world.tick += REGENERATE - 1;
        world.advance_armory(i, &mut events);
        assert_eq!(world.entities.hp(i), 4150.);
        world.tick += 1;
        world.advance_armory(i, &mut events);
        assert_eq!(world.entities.hp(i), 4350.);
        let kill_tick = world.tick;
        for id in 504..=506 {
            let j = world.index(id).unwrap();
            world.hurt(1, 0, j, 4350., DamageSchool::True, &mut events);
        }
        assert_eq!(world.winner, None);
        assert_eq!(
            world.team_scores[0].structure_kills,
            score::StructureKills::default()
        );
        assert_eq!(world.team_scores[0].armories_destroyed, 3);
        assert_eq!(
            world.team_scores[0].first_enemy_armory_kill_seconds,
            Some(kill_tick as f64 / TICK_HZ as f64)
        );
        assert_eq!((world.entities.gold(0), world.entities.xp(0)), (gold, xp));
        assert_eq!(world.living_armories(1), 0);
        world.tick += REBUILD - 1;
        world.advance_armory(i, &mut events);
        assert_eq!(world.living_armories(1), 0);
        world.tick += 1;
        world.advance_armory(i, &mut events);
        assert_eq!(world.entities.hp(i), 4350.);
        assert_eq!(world.living_armories(1), 1);
        assert_eq!(
            events.last(),
            Some(&Event::Lifecycle(LifecycleEvent::Spawn { id: 504 }))
        );
    }

    #[test]
    fn destroyed_opposing_lane_armory_upgrades_that_lane_wave_to_super_minions() {
        let mut world = World::new(29, 10);
        world.use_solo_mid_lane().unwrap();
        let mut events = Vec::new();
        // Destroy Team 1's mid base turret (2107 -> 608) then Team 1's mid armory (505):
        // Team 0's mid lane gets Super Minions (MinionCaptain5v5), while Team 0's side lanes
        // and Team 1's lanes keep regular wave 1 composition.
        let mid_turret_idx = world.index(2107 - 1499).unwrap();
        world.hurt(1, 0, mid_turret_idx, 5000., DamageSchool::True, &mut events);
        let mid_armory_idx = world.index(505).unwrap();
        world.hurt(1, 0, mid_armory_idx, 4350., DamageSchool::True, &mut events);
        assert_eq!(world.entities.hp(mid_armory_idx), 0.);

        world.tick = 19 * TICK_HZ;
        for step in 0..5 {
            world.spawn_solo_mid_wave(&mut events);
            world.tick += TICK_HZ;
            let _ = step;
        }
        let captain_id = EntityTemplate::MinionCaptain5v5.as_raw();
        let siege_id = EntityTemplate::MinionSiege5v5.as_raw();
        let team0_mid_captains = world
            .entities
            .iter()
            .enumerate()
            .filter(|&(i, e)| {
                e.kind == Kind::Minion
                    && e.team == 0
                    && world.entities.solo_side(i) == 0
                    && e.type_id == captain_id
            })
            .count();
        let team0_side_captains = world
            .entities
            .iter()
            .enumerate()
            .filter(|&(i, e)| {
                e.kind == Kind::Minion
                    && e.team == 0
                    && world.entities.solo_side(i) != 0
                    && e.type_id == captain_id
            })
            .count();
        let team0_side_sieges = world
            .entities
            .iter()
            .enumerate()
            .filter(|&(i, e)| {
                e.kind == Kind::Minion
                    && e.team == 0
                    && world.entities.solo_side(i) != 0
                    && e.type_id == siege_id
            })
            .count();
        let team1_mid_captains = world
            .entities
            .iter()
            .enumerate()
            .filter(|&(i, e)| {
                e.kind == Kind::Minion
                    && e.team == 1
                    && world.entities.solo_side(i) == 0
                    && e.type_id == captain_id
            })
            .count();
        assert_eq!(team0_mid_captains, 1);
        assert_eq!(team0_side_captains, 0);
        assert_eq!(team0_side_sieges, 2);
        assert_eq!(team1_mid_captains, 0);

        // Destroying all three Team 1 base turrets & armories upgrades every Team 0 lane to double Captains.
        for wire_turret in [2093_u32, 2121] {
            let idx = world.index(wire_turret - 1499).unwrap();
            world.hurt(1, 0, idx, 5000., DamageSchool::True, &mut events);
        }
        for id in [504, 506] {
            let idx = world.index(id).unwrap();
            world.hurt(1, 0, idx, 4350., DamageSchool::True, &mut events);
        }
        assert_eq!(world.living_armories(1), 0);
        let wave2_tick = 19 * TICK_HZ + 25 * TICK_HZ;
        for slot in 0..5 {
            world.tick = wave2_tick + slot * TICK_HZ;
            world.spawn_solo_mid_wave(&mut events);
        }
        let team0_mid_captains_after = world
            .entities
            .iter()
            .enumerate()
            .filter(|&(i, e)| {
                e.kind == Kind::Minion
                    && e.team == 0
                    && world.entities.solo_side(i) == 0
                    && e.type_id == captain_id
            })
            .count();
        let team0_side_captains_after = world
            .entities
            .iter()
            .enumerate()
            .filter(|&(i, e)| {
                e.kind == Kind::Minion
                    && e.team == 0
                    && world.entities.solo_side(i) != 0
                    && e.type_id == captain_id
            })
            .count();
        assert_eq!(team0_mid_captains_after, 3); // 1 from wave 1 + 2 from wave 2
        assert_eq!(team0_side_captains_after, 4); // 2 each in top and bot lanes
    }
}

#[cfg(test)]
mod phase_cost {
    use crate::CombatEvent;

    use super::*;
    use std::{hint::black_box, time::Instant};

    #[test]
    #[ignore = "release microbenchmark"]
    fn effect_phase_cost() {
        let data = GameData::builtin();
        let mut w = crate::heroes::native::effects_replay::field_replay_world(data);
        for i in 0..w.entities.len().min(6) {
            w.entities.set_position(
                i,
                Position {
                    x: i as f32 * 0.6,
                    y: 0.,
                },
            );
            let mut vitals = w.entities.vitals(i);
            vitals.max_hp = 4000.;
            vitals.hp = 2000.;
            w.entities.set_vitals(i, vitals);
        }
        let mut events = vec![];
        let mut costs = Vec::new();
        let mut event_count = 0u64;
        let (mut damage, mut heals, mut hits, mut slows, mut travel) = (0, 0, 0, 0, 0);
        for block in 0..25 {
            let mut ns = 0;
            for index in 0..1200 {
                w.tick += 1;
                if index % 100 == 0 {
                    for idx in 0..w.entities.len().min(6) {
                        w.entities.set_hp(idx, 2000.);
                    }
                    w.gift_of_fire(1, 1, 0, &mut events);
                    w.gift_of_fire(3, 3, 0, &mut events);
                    w.create_bulwark(0, 0, &mut events);
                    w.create_bulwark(2, 0, &mut events);
                }
                let t = Instant::now();
                w.advance_spell_family::<crate::heroes::native::bulwark::Field>(&mut events);
                w.advance_spell_family::<crate::heroes::native::arcane_fire::Pulse>(&mut events);
                ns += t.elapsed().as_nanos();
                event_count += black_box(events.len()) as u64;
                for event in &events {
                    match event {
                        Event::Combat(CombatEvent::Damage { .. }) => damage += 1,
                        Event::Combat(CombatEvent::Heal { .. }) => heals += 1,
                        Event::HeroAbility(crate::HeroAbilityEvent::BulwarkHit { .. }) => hits += 1,
                        Event::HeroAbility(crate::HeroAbilityEvent::BulwarkSlow { .. }) => {
                            slows += 1
                        }
                        Event::Progression(crate::ProgressionEvent::TravelSpeedChanged {
                            ..
                        }) => travel += 1,
                        other => panic!("unexpected effect event {other:?}"),
                    }
                }
                events.clear();
            }
            if block > 0 {
                costs.push(ns / 1200);
            }
        }
        assert_eq!((damage, heals), (9_000, 4_200));
        assert_eq!((hits, slows, travel), (1_800, 3_600, 6));
        assert_eq!(event_count, 13_200 + hits + slows + travel);
        assert_eq!(
            w.state_digest(),
            "30599fd391dfc842aa69ee89408997f33cd8dbe48e71a612d7128721f232b38a"
        );
        costs.sort_unstable();
        println!(
            "phase median_block_ns {} min {} max {} events {} final {}",
            costs[12],
            costs[0],
            costs[23],
            event_count,
            w.state_digest()
        );
    }

    #[test]
    fn practice_primitives_and_rumble_aram_onslaught_helpers_behave_deterministically() {
        let mut w = World::new(42, 1);
        assert_eq!(w.practice_add_gold(1, 5000).unwrap(), 5000);
        assert_eq!(w.practice_add_levels(1, 2).unwrap(), (3, 3));
        assert_eq!(w.practice_set_max_level(1).unwrap(), (12, 12));

        *w.entities.cooldown_mut(0) = [100, 200, 300];
        w.practice_reset_cooldowns(1).unwrap();
        assert_eq!(*w.entities.cooldown(0), [0, 0, 0]);

        w.practice_set_minions_paused(true);
        assert!(w.practice_minions_paused());
        w.practice_set_minions_paused(false);
        assert!(!w.practice_minions_paused());

        let wave_ids = w.practice_spawn_wave();
        assert_eq!(wave_ids.len(), 8);

        let dummy_id = w.practice_spawn_dummy(Position { x: 2.0, y: 2.0 });
        assert!(w.index(dummy_id).is_some());
        let events = w.apply_true_damage(dummy_id, 250.0);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Combat(CombatEvent::Damage { target, amount, .. }) if *target == dummy_id && (*amount - 250.0).abs() < 0.01))
        );
        w.practice_clear_dummies(&[dummy_id]);
        assert!(w.index(dummy_id).is_none());

        let gw = w.practice_spawn_boss(EntityTemplate::Ghostwing).unwrap();
        let bc = w
            .practice_spawn_boss(EntityTemplate::BlackclawUncaptured)
            .unwrap();
        let kr = w
            .practice_spawn_boss(EntityTemplate::HfKrakenJungle)
            .unwrap();
        assert!(w.index(gw).is_some() && w.index(bc).is_some() && w.index(kr).is_some());

        w.practice_reset_match(600);
        assert_eq!(w.entities.gold(0), 600);
        assert_eq!(w.entities.level(0), 1);
        assert_eq!(w.entities.skill_points(0), 1);
        assert!(w.index(gw).is_none());

        let mut rumble = World::new(7, 10);
        rumble.use_rumble_fold_5v5(1200).unwrap();
        assert_eq!(
            rumble
                .entities
                .iter()
                .filter(|e| e.kind == Kind::Hero)
                .count(),
            10
        );
        assert_eq!(rumble.entities.gold(9), 1200);
        assert!(rumble.award_mode_pace(20, 40.0).len() >= 10);

        let mut aram = World::new(9, 10);
        aram.use_solo_mid_lane().unwrap();
        aram.configure_aram_mid_only(2000, 3).unwrap();
        assert_eq!(aram.entities.gold(0), 2000);
        assert_eq!(aram.entities.level(0), 3);
        assert!(
            !aram
                .entities
                .iter()
                .enumerate()
                .any(|(i, e)| e.kind == Kind::Tower && aram.entities.position(i).y.abs() > 6.0)
        );
        assert!(aram.hero_at_fountain_or_dead(1));
        aram.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        assert!(!aram.hero_at_fountain_or_dead(1));
        aram.entities.set_hp(0, 0.0);
        assert!(aram.hero_at_fountain_or_dead(1));
    }
}
