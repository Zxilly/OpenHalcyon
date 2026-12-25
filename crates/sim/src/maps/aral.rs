pub(crate) mod turrets;
use crate::Event;
use crate::Kind;
use crate::Position;
use crate::ProgressionEvent;
use crate::Room;
use crate::TICK_HZ;
use crate::ecs::rules::Layout;
use crate::ecs::rules::point;
use crate::ecs::world::Stats;
use halcyon_data::EntityTemplate;
use halcyon_data::GameData;
use serde::Serialize;
pub use turrets::TurretEffect;

pub(crate) const START_LEVEL: u8 = 4;

pub(crate) fn base_health(stats: &Stats, level: u8) -> f32 {
    stats
        .growth
        .hp
        .mul_add(f32::from(level.saturating_sub(1)), stats.hp)
}

/// ARAL 00 #88997 and 04 #23021. As with maximum HP, compute
/// from the template once instead of accumulating rounded increments.
pub(crate) fn base_shield(stats: &Stats, level: u8) -> f32 {
    stats
        .growth
        .shield
        .mul_add(f32::from(level.saturating_sub(1)), stats.base_shield)
}

/// For an unpierced hero hit the only rounding is on the final operand.
pub(crate) fn crystal_after_shield(raw: f32, shield: f32) -> f32 {
    (f64::from(raw) * 100. / (100. + f64::from(shield))) as f32
}

/// At the start of ARAL the maximum is evaluated from the level-one
/// baseline. Current health grows one level at a time, capped at each
/// step. These differ by one ULP for Vox (06, actor 1503).
pub(crate) fn starting_health(stats: &Stats) -> (f32, f32) {
    let growth = stats.growth.hp;
    let hp = (2..=START_LEVEL).fold(stats.hp, |hp, level| {
        (hp + growth).min(base_health(stats, level))
    });
    (hp, base_health(stats, START_LEVEL))
}

/// A hosted match keeps simulating after the outcome is decided. A standalone
/// world terminates at the objective, as it has no client settlement phase.
#[derive(Clone, Copy, Default, Serialize)]
pub(crate) enum Settlement {
    #[default]
    Immediate,
    Playing,
    Shattered {
        winner: u8,
        tick: u64,
    },
    Surrendered {
        winner: u8,
        tick: u64,
    },
}

impl Room<'_> {
    /// Public registration position, including shuffled teams and team-relative slots.
    pub fn aral_hero_pad(&self, actor: u32) -> Option<Position> {
        let Layout::Aral { hero_starts, .. } = &self.layout else {
            return None;
        };
        hero_starts.get(actor.checked_sub(1)? as usize).copied()
    }

    pub fn enable_aral_settlement(&mut self) {
        if self.is_aral_lane() && matches!(self.aral_settlement, Settlement::Immediate) {
            self.aral_settlement = Settlement::Playing;
        }
    }

    pub fn begin_aral_surrender(&mut self, winner: u8) -> bool {
        if winner > 1 || !matches!(self.aral_settlement, Settlement::Playing) {
            return false;
        }
        self.aral_settlement = Settlement::Surrendered {
            winner,
            tick: self.tick,
        };
        true
    }

    pub(crate) fn defer_aral_crystal(&mut self, winner: u8) -> bool {
        if matches!(self.aral_settlement, Settlement::Playing) {
            self.aral_settlement = Settlement::Shattered {
                winner,
                tick: self.tick,
            };
        }
        self.pending_aral_winner().is_some()
    }

    pub fn pending_aral_winner(&self) -> Option<u8> {
        match self.aral_settlement {
            Settlement::Shattered { winner, .. } | Settlement::Surrendered { winner, .. } => {
                Some(winner)
            }
            _ => None,
        }
    }

    pub fn aral_crystal_shattered(&self) -> bool {
        matches!(self.aral_settlement, Settlement::Shattered { .. })
    }

    pub fn aral_settlement_ticks(&self) -> Option<u64> {
        match self.aral_settlement {
            Settlement::Shattered { tick, .. } | Settlement::Surrendered { tick, .. } => {
                Some(self.tick - tick)
            }
            _ => None,
        }
    }

    pub fn finish_aral_settlement(&mut self) {
        if let Some(winner) = self.pending_aral_winner() {
            self.winner = Some(winner);
            self.aral_settlement = Settlement::Immediate;
        }
    }
}

/// Official CFF0 `GameplaySettings[+0x00]` opening countdown for ARAL (`15.0s`).
pub const ARAL_PREP_TICKS: u64 = 15 * TICK_HZ;
pub const ARAL_STAGE_SPEED_TICKS: u64 = 20 * TICK_HZ;
pub const ARAL_STAGE_PULSE_TICKS: u64 = TICK_HZ / 2;
// Controller 123 runs on the loading clock, one tenth of a second
// before every ordinary income update and again half a second later.
const REGEN_LEAD_TICKS: u64 = TICK_HZ / 10;
const REGEN_COMBAT_DELAY: u64 = 5 * TICK_HZ;
const REGEN_MISSING_FRACTION: f32 = 0.02;
const MIN_REGEN_PULSE: f32 = 1.;
const ENERGY_REGEN_BONUS: f32 = 0.35;
pub const ARAL_PLATFORM_TICKS: u64 = 3 * TICK_HZ / 2;
// 042E positions in ff8a37e1, 8033dd36 and b98d3255, excluding
// purchased boots. Buff 254 decays outside StatBlock[18].
const ARAL_STAGE_INITIAL_SPEED: f32 = 4.0;

pub const ARAL_RECHARGE_TICKS: u64 = 2 * TICK_HZ;
pub const ARAL_RESPAWN_SPEED_TICKS: u64 = 5 * TICK_HZ;
// Median arrival times at 20 Hz over all 63 archived hero respawns.
// The final grant coincides with the end of 251.
pub const ARAL_RESPAWN_PULSES: [u64; 7] = [4, 11, 17, 23, 29, 35, ARAL_RECHARGE_TICKS];

#[derive(Serialize)]
pub(crate) struct Stage {
    last_pulse: [Option<u64>; 6],
    #[serde(skip_serializing_if = "Option::is_none")]
    interrupted_speed: Option<[u64; 6]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) regen_ready_at: Option<[u64; 6]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) income_phase_ticks: Option<u64>,
    #[serde(skip_serializing_if = "turrets::Turrets::is_empty")]
    turrets: turrets::Turrets,
    pub(crate) travel: super::travel::Travel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) gwen_travel: Option<[Option<crate::heroes::native::skedaddle::Travel>; 6]>,
}

impl Default for Stage {
    fn default() -> Self {
        Self {
            last_pulse: [Some(0); 6],
            interrupted_speed: None,
            regen_ready_at: Some([0; 6]),
            income_phase_ticks: None,
            turrets: Default::default(),
            travel: super::travel::Travel::aral(),
            gwen_travel: None,
        }
    }
}

impl Room<'_> {
    pub(crate) fn refresh_aral_shield(&mut self, index: usize) {
        if !self.is_aral_lane() || self.entities[index].kind != Kind::Hero {
            return;
        }
        let hero = &self.entities[index];
        let base = base_shield(&hero.stats, self.entities.level(index));
        let (_, bonus) = self.equipment_defenses(hero);
        self.entities[index].stats.shield = base + bonus;
    }

    pub(crate) fn uses_aral_regen(&self) -> bool {
        matches!(&self.layout, Layout::Aral { stage, .. } if stage.regen_ready_at.is_some())
    }

    /// Both ends of a hero hit pause 123. Towers interrupt only Item Travel.
    pub(crate) fn interrupt_aral_regen(&mut self, attacker: usize, target: usize) {
        let tick = self.tick;
        if let Layout::Aral { stage, .. } = &mut self.state.layout
            && let Some(deadlines) = &mut stage.regen_ready_at
        {
            for seat in [attacker, target] {
                if let Some(deadline) = deadlines.get_mut(seat) {
                    *deadline = tick + REGEN_COMBAT_DELAY;
                }
            }
        }
    }

    fn advance_aral_regen(&mut self, events: &mut Vec<Event>) {
        let Layout::Aral { stage, .. } = &self.state.layout else {
            return;
        };
        let tick = self.tick;
        let phase = stage.income_phase_ticks.unwrap_or_default();
        let map_due = (tick + phase + REGEN_LEAD_TICKS).is_multiple_of(ARAL_STAGE_PULSE_TICKS);
        let Some(ready_at) = stage.regen_ready_at else {
            return;
        };
        let mut map_pulses = [0.; 6];
        // 04 #75343..51 and #75461..65. Controller 300 generally writes
        // before 123, but both use the deficit before either pulse.
        for (seat, ready) in ready_at.into_iter().enumerate().rev() {
            let Some(hero) = self.entities.get_view(seat) else {
                continue;
            };
            if hero.kind != Kind::Hero || hero.id != seat as u32 + 1 {
                continue;
            }
            if map_due && tick >= ready && !self.entities.is_rebooting(seat) {
                let v = hero.vitals();
                if v.hp > 0. || self.entities.respawn_tick(seat) > tick {
                    map_pulses[seat] = (v.max_hp - v.hp.max(0.)) * REGEN_MISSING_FRACTION;
                }
            }
            self.advance_aral_lifespring(seat, events);
        }
        // 06 #11523..27. Living and fallen heroes both appear in descending order.
        for (seat, delta) in map_pulses.into_iter().enumerate().rev() {
            if delta < MIN_REGEN_PULSE {
                continue;
            }
            let v = self.entities.vitals(seat);
            if v.hp > 0. {
                self.entities.set_hp_accounted(
                    seat,
                    (v.hp + delta).min(v.max_hp),
                    crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
                );
            }
            events.push(
                ProgressionEvent::HealthRegenerated {
                    id: self.entities[seat].id,
                    delta,
                }
                .into(),
            );
        }
    }

    /// 04 #8402..06 and 00 #12136..40 order each hero's natural updates
    /// as HP, gold, XP, energy, then level. Varya uses tenths of a second.
    pub(crate) fn aral_base_regen(&mut self, seat: usize, parts: u64, events: &mut Vec<Event>) {
        let v = self.entities.vitals(seat);
        // Vox in 06 starts one ULP below the maximum. His first natural
        // increment is #5716, after an actual hit at #5710.
        // ARAL 00 #88297..88862. Termination suppresses base HP regen
        // (stat 1, layer 2) while leaving life steal independent.
        if v.hp <= 0.
            || v.hp.next_up() >= v.max_hp
            || self.entities.is_rebooting(seat)
            || self.entities.status(seat).alpha_detonation.is_some()
        {
            return;
        }
        let Some(p) = self.entities[seat].stats.physiology else {
            return;
        };
        let levels = f32::from(self.entities.level(seat).saturating_sub(1));
        let delta = p.hp_regen_growth.mul_add(levels, p.hp_regen) * (1. / parts as f32);
        if delta > 0. {
            self.entities.set_hp_accounted(
                seat,
                (v.hp + delta).min(v.max_hp),
                crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
            );
            events.push(
                ProgressionEvent::HealthRegenerated {
                    id: self.entities[seat].id,
                    delta,
                }
                .into(),
            );
        }
    }

    pub(crate) fn aral_energy_regen(&mut self, seat: usize, parts: u64, events: &mut Vec<Event>) {
        let v = self.entities.vitals(seat);
        if v.energy >= v.max_energy
            || self.entities.is_rebooting(seat)
            || (v.hp <= 0. && self.entities.respawn_tick(seat) <= self.tick)
        {
            return;
        }
        let hero = &self.entities[seat];
        let levels = f32::from(self.entities.level(seat).saturating_sub(1));
        let base = hero.stats.physiology.map_or(2., |p| {
            p.energy_regen_growth.mul_add(levels, p.energy_regen)
        });
        // All 9,088 sampled post-XP operands match when the rounded base
        // and the flat item layer are combined before rounding the bonus.
        let flat = f64::from(base) + f64::from(hero.item_stats.energy_regen);
        let rate = (flat * (1. + f64::from(ENERGY_REGEN_BONUS))) as f32;
        let amount = rate * (1. / parts as f32);
        if amount <= 0. {
            return;
        }
        // 07 #19890..23242 repeats the nominal amount throughout death.
        // A living hero still receives the full operand on the final pulse.
        let mut energy = v.energy;
        if v.hp > 0. {
            energy = (energy + amount).min(v.max_energy);
            self.entities.set_energy_accounted(
                seat,
                energy,
                crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
            );
        }
        events.push(
            ProgressionEvent::EnergyRestored {
                id: self.entities[seat].id,
                amount,
                energy,
            }
            .into(),
        );
    }

    pub(crate) fn advance_aral_stage(&mut self, events: &mut Vec<Event>) {
        self.advance_travel(events);
        self.advance_gwen_travel(events);
        self.advance_aral_turret_levels();
        self.advance_aral_regen(events);
        let tick = self.tick;
        if !tick.is_multiple_of(ARAL_STAGE_PULSE_TICKS) {
            return;
        }
        for seat in 0..self.entities.len().min(6) {
            let hero = self.entities.view(seat);
            if hero.kind != Kind::Hero || hero.id != seat as u32 + 1 {
                continue;
            }
            let alive = hero.hp() > 0.;
            let on_pad = tick <= ARAL_PREP_TICKS || self.in_spawn_stage(hero.team, hero.position());
            if let Layout::Aral { stage, .. } = &mut self.state.layout {
                if !alive {
                    stage.last_pulse[seat] = None;
                } else if on_pad {
                    stage.last_pulse[seat] = Some(tick);
                }
            }
        }
    }

    fn stage_remaining(&self, actor: u32, duration: u64) -> u64 {
        let Layout::Aral { stage, .. } = &self.layout else {
            return 0;
        };
        actor
            .checked_sub(1)
            .and_then(|seat| stage.last_pulse.get(seat as usize).copied().flatten())
            .map_or(0, |pulse| (pulse + duration).saturating_sub(self.tick))
    }

    pub fn aral_platform_remaining_ticks(&self, actor: u32) -> u64 {
        self.stage_remaining(actor, ARAL_PLATFORM_TICKS)
    }

    /// 07 #41659..81 covers two heroes on their own platform. In
    /// 00 #73692..96 and 01 #29570..80, the victim has already stepped
    /// out after a respawn, with both 121 and 253 still running. The
    /// opening countdown sends shopping pulses for all seats regardless
    /// of position. Those grants alone do not protect a hero in lane.
    pub(crate) fn aral_platform_protects(&self, i: usize) -> bool {
        if !self.is_aral_lane() || self.tick <= ARAL_PREP_TICKS {
            return false;
        }
        let hero = self.entities.view(i);
        self.aral_platform_remaining_ticks(hero.id) > 0
            && (self.in_spawn_stage(hero.team, hero.position())
                || self.aral_respawn_pulse(hero.id).is_some())
    }

    pub fn aral_spawn_speed_remaining_ticks(&self, actor: u32) -> u64 {
        self.stage_remaining(actor, ARAL_STAGE_SPEED_TICKS)
    }

    /// Age of the current life, excluding the initial spawn and dead heroes.
    /// ActorLifecycle retains the deadline after the respawn step.
    fn aral_return_age(&self, actor: u32) -> Option<u64> {
        if !matches!(self.layout, Layout::Aral { .. }) {
            return None;
        }
        let seat = actor.checked_sub(1)? as usize;
        if seat >= 6 {
            return None;
        }
        let hero = self.entities.get_view(seat)?;
        if hero.id != actor || hero.kind != Kind::Hero || hero.hp() <= 0. {
            return None;
        }
        let at = self.entities.respawn_tick(seat);
        (at > 0).then_some(self.tick.checked_sub(at)?)
    }

    pub fn aral_recharge_remaining_ticks(&self, actor: u32) -> u64 {
        self.aral_return_age(actor)
            .map_or(0, |age| ARAL_RECHARGE_TICKS.saturating_sub(age))
    }

    /// Absolute tick of the most recent 253 grant, if still in its
    /// five-second window. A later grant supersedes an interruption.
    fn aral_respawn_pulse(&self, actor: u32) -> Option<u64> {
        let age = self.aral_return_age(actor)?;
        let at = ARAL_RESPAWN_PULSES
            .into_iter()
            .rev()
            .find(|&at| age >= at)?;
        let elapsed = age - at;
        (elapsed < ARAL_RESPAWN_SPEED_TICKS).then_some(self.tick - elapsed)
    }

    pub fn aral_respawn_speed_remaining_ticks(&self, actor: u32) -> u64 {
        let Some(pulse) = self.aral_respawn_pulse(actor) else {
            return 0;
        };
        if let Layout::Aral { stage, .. } = &self.layout
            && let Some(interrupted) = &stage.interrupted_speed
            && interrupted[(actor - 1) as usize] >= pulse
        {
            return 0;
        }
        ARAL_RESPAWN_SPEED_TICKS - (self.tick - pulse)
    }

    /// 00 #97191 (minion), #73696 (platform) and #100665 (shroud).
    /// Two impacts during one update cancel the same instance twice
    /// in 07 #32201 and #32218. The next tick sees no active speed.
    pub(crate) fn interrupt_aral_respawn_speed(
        &mut self,
        contact: &crate::ecs::progression::Contact,
        before_impact: bool,
    ) -> Option<Event> {
        let seat = contact.target_idx;
        let target = &self.entities[seat];
        if seat >= 6 || target.kind != Kind::Hero || target.team == contact.team {
            return None;
        }
        let id = target.id;
        let pulse = self.aral_respawn_pulse(id)?;
        let now = self.tick;
        let Layout::Aral { stage, .. } = &mut self.state.layout else {
            return None;
        };
        let previous = &mut stage.interrupted_speed.get_or_insert([0; 6])[seat];
        if *previous >= pulse && *previous != now {
            return None;
        }
        *previous = now;
        Some(ProgressionEvent::AralRespawnSpeedInterrupted { id, before_impact }.into())
    }

    pub(crate) fn aral_stage_speed(&self, actor: u32) -> f32 {
        let opening = ARAL_STAGE_INITIAL_SPEED
            * self.aral_spawn_speed_remaining_ticks(actor) as f32
            / ARAL_STAGE_SPEED_TICKS as f32;
        // Use the shared 253 curve while the longer 254 pulse is absent.
        let homeguard = super::sovereigns_5v5::HOMEGUARD_SPEED_BONUS
            * self.aral_respawn_speed_remaining_ticks(actor) as f32
            / ARAL_RESPAWN_SPEED_TICKS as f32;
        opening.max(homeguard)
    }
}

// Lane timers restart on the first tick after a full 23 s period.
const WAVE_INTERVAL: u64 = 23 * TICK_HZ + 1;
const LEVEL_SCALING_START: u64 = 240 * TICK_HZ;
const LEVEL_INTERVAL: u64 = 165 * TICK_HZ;

/// Standard_3v3_MinionSettings. The initial level lasts through the
/// scaling delay and the first full interval (first change at 405 s).
pub(crate) fn lane_level(tick: u64) -> u8 {
    (2 + tick.saturating_sub(LEVEL_SCALING_START) / LEVEL_INTERVAL).min(6) as u8
}

/// Each lane birth moves this much faster than its template. All 328 recorded
/// births carry it as a 041C on stat 18: +0.2 at level 2, +0.3 at level 3.
pub fn aral_lane_move_bonus(level: u8) -> f32 {
    f32::from(level) * 0.1
}

// Slots 0, 2, 8 and 10 are presentation-only shop/beacon declarations.
// Native scene IDs use simulation ID + 1499. Opening actors and tower attachments occupy wire IDs through 2083.
pub const ARAL_FIRST_STATIC_ACTOR: u32 = 501;
const FIRST_STATIC_ACTOR: u32 = ARAL_FIRST_STATIC_ACTOR;
pub const ARAL_SIDE_SLOTS: u8 = 8;

/// Per-side scene slots. The crystal loses one guard for each fallen
/// base turret. Both base turrets share the same inner lane turret.
pub const ARAL_GUARDS: [(u8, &[u8]); 5] =
    [(1, &[3, 4]), (3, &[5]), (4, &[5]), (5, &[6]), (6, &[7])];

impl Room<'_> {
    pub(crate) fn aral_structure_protected(&self, target: &crate::Entity) -> bool {
        let Some(slot) = target.id.checked_sub(FIRST_STATIC_ACTOR) else {
            return false;
        };
        let per_side = u32::from(ARAL_SIDE_SLOTS);
        let base = u32::from(target.team) * per_side;
        let Some((_, guards)) = ARAL_GUARDS
            .iter()
            .find(|(local, _)| slot == base + u32::from(*local))
        else {
            return false;
        };
        guards.iter().any(|&guard| {
            self.index(FIRST_STATIC_ACTOR + base + u32::from(guard))
                .is_some_and(|i| {
                    self.entities[i].kind == Kind::Tower
                        && self.entities[i].team == target.team
                        && self.entities.hp(i) > 0.
                })
        })
    }
}
const FIRST_DYNAMIC_ACTOR: u32 = FIRST_STATIC_ACTOR + 84;

pub(crate) const PADS: [[(f32, f32); 3]; 2] = [
    [(-78.18, 0.88), (-81.81, 1.97), (-77.03, -1.94)],
    [(79.66, -0.91), (78.6, -5.06), (83.22, 0.72)],
];

// Original placement index within one side, template, unsigned X and world Z.
const TOWERS: [(u8, EntityTemplate, f32, f32); 5] = [
    (3, EntityTemplate::VainTurret, 75.48, 11.96),
    (4, EntityTemplate::VainTurret, 68.59, 19.97),
    (5, EntityTemplate::Turret, 54., 2.92),
    (6, EntityTemplate::Turret, 35.78, 1.17),
    (7, EntityTemplate::Turret, 17.06, 1.93),
];

#[derive(Clone, Copy, Serialize)]
pub(crate) struct Units([Stats; 7]);
impl Default for Units {
    fn default() -> Self {
        let mut rows = [
            Stats::new(EntityTemplate::RangedMinion, 350., 10., 0., 4.5, 3.2),
            Stats::new(EntityTemplate::LeadMinion, 522., 32., 0., 2.9, 3.2),
            Stats::new(EntityTemplate::TankMinion, 400., 13., 0., 1.2, 3.2),
            Stats::new(EntityTemplate::VainCrystalHome3v3, 10000., 0., 0., 0., 0.),
            Stats::new(EntityTemplate::VainCrystalAway3v3, 10000., 0., 0., 0., 0.),
            Stats::new(EntityTemplate::Turret, 3500., 300., 32., 9., 0.),
            Stats::new(EntityTemplate::VainTurret, 2600., 400., 32., 9., 0.),
        ];
        for (s, (hp, weapon)) in rows.iter_mut().zip([(56., 4.), (272., 15.), (96., 3.)]) {
            s.growth.hp = hp;
            s.growth.weapon = weapon;
        }
        for stats in &mut rows[5..] {
            stats.growth.armor = 13.;
            stats.growth.shield = 13.;
        }
        Self(rows)
    }
}
impl Units {
    pub fn load(&mut self, data: &GameData) {
        for (stats, name) in self.0.iter_mut().zip([
            "RangedMinion",
            "LeadMinion",
            "TankMinion",
            "VainCrystal_Home_3v3",
            "VainCrystal_Away_3v3",
            "Turret",
            "VainTurret",
        ]) {
            if let Some(unit) = data.unit(name) {
                // ARAL uses Turret / VainTurret (32 defenses). In ARAL 06,
                // a level-four Baptiste hits the outer tower for
                // 152.3/1.32 weapon and 120/1.32 crystal (#6299, #7389).
                *stats = Stats::load(stats.id, unit, data);
            }
        }
    }
}

/// The two linear segments seen in 0433 go from 10 to 35 seconds
/// over the first six minutes, then to 50 at ten minutes.
pub(crate) fn respawn_seconds(tick: u64) -> f32 {
    const FIRST: u64 = 360 * TICK_HZ;
    const LAST: u64 = 600 * TICK_HZ;
    if tick < FIRST {
        10. + 25. * tick as f32 / FIRST as f32
    } else if tick < LAST {
        35. + 15. * (tick - FIRST) as f32 / (LAST - FIRST) as f32
    } else {
        50.
    }
}

pub(crate) fn respawn_ticks(tick: u64) -> u64 {
    (respawn_seconds(tick) * TICK_HZ as f32).ceil() as u64
}

impl Room<'_> {
    /// A tower pays the entire opposing team in descending seat order,
    /// including dead heroes. Defenders receive a countdown refresh only.
    pub(crate) fn aral_tower_loss(&mut self, i: usize, events: &mut Vec<Event>) {
        use crate::{ProgressionEvent, RewardSource};

        let tower = &self.entities[i];
        let side = tower.team;
        let amount = if tower.type_id == EntityTemplate::VainTurret.as_raw() {
            100
        } else {
            300
        };
        for j in (0..6).rev() {
            let hero = &self.entities[j];
            if hero.team == side {
                continue;
            }
            let id = hero.id;
            let gold = self.entities.gold(j) + amount;
            self.entities.set_gold_accounted(
                j,
                gold,
                crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
            );
            self.state.scores[j].gold_income.tower_team_awards += u64::from(amount);
            events.push(
                ProgressionEvent::GoldAward {
                    id,
                    amount,
                    reward: RewardSource::TowerTeam,
                }
                .into(),
            );
        }
        for j in (0..6).rev() {
            let hero = &self.entities[j];
            if hero.team == side
                && let Some(seconds) = self.respawn_seconds(hero.id)
            {
                events.push(
                    ProgressionEvent::RespawnTimer {
                        id: hero.id,
                        seconds,
                    }
                    .into(),
                );
            }
        }
    }

    /// Activate once after assigning the six human ARAL seats, before the first simulated tick.
    pub fn use_aral_lane(&mut self) -> Result<(), String> {
        if self.tick != 0 {
            return Err("ARAL layout requires an unstarted world".into());
        }
        if matches!(self.layout, Layout::Aral { .. }) {
            return Ok(());
        }
        let mut starts = [Position::default(); 6];
        let mut counts = [0usize; 2];
        for hero in self.entities.iter().filter(|e| e.kind == Kind::Hero) {
            let t = usize::from(hero.team);
            let &(x, z) = PADS[t]
                .get(counts[t])
                .ok_or("ARAL requires three seats on each team")?;
            let spot = starts
                .get_mut((hero.id - 1) as usize)
                .ok_or("ARAL requires six roster seats")?;
            *spot = Position { x, y: z };
            counts[t] += 1;
        }
        if counts != [3, 3] {
            return Err("ARAL requires three seats on each team".into());
        }
        self.layout = Layout::Aral {
            hero_starts: starts,
            stage: Box::default(),
        };
        self.aral_left_spawn = [false; 6];
        self.entities.retain(|actor| actor.kind == Kind::Hero);
        for idx in 0..self.entities.len() {
            let (id, team, kind) = {
                let hero = &self.entities[idx];
                (hero.id, hero.team, hero.kind)
            };
            let home = self.state.layout.home(id, team, kind);
            self.entities.set_position(idx, home);
            {
                let mut prog = self.entities.progression(idx);
                prog.level = START_LEVEL;
                prog.skill_points = START_LEVEL;
                prog.gold = 2000;
                self.entities.set_progression_accounted(
                    idx,
                    prog,
                    crate::ecs::actors::SilentProgressionReason::SpawnInit,
                );
            }
            self.entities.mut_view(idx).apply_aral_starting_levels();
            self.entities[idx].aral_inventory = Some(Box::new(crate::AralInventory::starting()));
            self.state.scores[(id - 1) as usize]
                .gold_income
                .starting_balance = 2000;
        }
        for team in 0..2 {
            let first = FIRST_STATIC_ACTOR + u32::from(team) * 8;
            self.next_id = first + 1;
            self.spawn_with_stats(
                team,
                Kind::Crystal,
                self.aral_units.0[3 + usize::from(team)],
                self.layout.objective(team),
                false,
            );
            for (slot, template, x, z) in TOWERS {
                self.next_id = first + u32::from(slot);
                let stats = self.aral_units.0[if template == EntityTemplate::Turret {
                    5
                } else {
                    6
                }];
                self.spawn_with_stats(team, Kind::Tower, stats, point(team, x, z), false);
            }
        }
        self.next_id = FIRST_DYNAMIC_ACTOR;
        Ok(())
    }

    pub fn is_aral_lane(&self) -> bool {
        matches!(self.layout, Layout::Aral { .. })
    }

    pub fn aral_structure_slot(&self, actor: u32) -> Option<u8> {
        if !self.is_aral_lane() {
            return None;
        }
        let slot = actor.checked_sub(FIRST_STATIC_ACTOR)?;
        let kind = self.entities[self.index(actor)?].kind;
        (slot < 16 && matches!(kind, Kind::Crystal | Kind::Tower)).then_some(slot as u8)
    }

    pub(crate) fn is_outer_tower(&self, actor_idx: usize) -> bool {
        let actor = &self.entities[actor_idx];
        let pos = self.entities.position(actor_idx);
        actor.kind == Kind::Tower
            && match self.layout {
                Layout::SoloMid { .. } => actor.type_id == EntityTemplate::OuterTurret5v5.as_raw(),
                Layout::Aral { .. } => pos == point(actor.team, 17.06, 1.93),
                Layout::HalcyonFold { .. } => self.is_halcyon_fold_outer_tower(actor_idx),
                Layout::Blitz { .. } => self.is_blitz_outer_tower(actor_idx),
                Layout::Validation => true,
            }
    }

    pub(crate) fn spawn_aral_wave(&mut self, events: &mut Vec<Event>) {
        let Some(elapsed) = self.tick.checked_sub(ARAL_PREP_TICKS) else {
            return;
        };
        let offset = elapsed % WAVE_INTERVAL;
        if !offset.is_multiple_of(TICK_HZ) {
            return;
        }
        let Some(&slot) = [2, 2, 1, 0].get((offset / TICK_HZ) as usize) else {
            return;
        };
        for team in 0..2 {
            self.spawn_lane_minion(
                team,
                self.aral_units.0[slot],
                self.layout.wave(team, 0),
                events,
            );
        }
    }

    pub(crate) fn aral_march_goal(&self, idx: usize) -> Position {
        let actor = &self.entities[idx];
        let team = actor.team;
        let pos = self.entities.position(idx);
        let objective = self.layout.objective(1 - team);
        let goal = if actor.kind == Kind::Minion
            && self
                .blitz_state()
                .is_some_and(|blitz| blitz.variant == crate::maps::blitz::BlitzVariant::Standard)
        {
            // Native lane orders sample the approach at 10 Hz. Published
            // handoff origins span one 100 ms step inside the two-unit radius.
            if !self.tick.is_multiple_of(TICK_HZ / 10)
                && let crate::Command::MoveTo(current) = self.entities.order(idx)
                && crate::maps::blitz::is_standard_lane_waypoint(team, current)
            {
                current
            } else {
                crate::maps::blitz::standard_lane_march_goal(team, pos, objective)
            }
        } else {
            march_goal(team, pos, objective)
        };
        if pos.y > 11.0
            && matches!(
                self.layout,
                crate::ecs::rules::Layout::HalcyonFold { .. }
                    | crate::ecs::rules::Layout::Blitz { .. }
            )
            && self.native_navigation.is_none()
            && !crate::nav::fold_mesh::segment_clear(pos, goal)
        {
            return crate::nav::fold_mesh::next_waypoint(pos, goal).unwrap_or(goal);
        }
        goal
    }

    /// Computes a full-map polyanya route across Blitz/ARAL lane and jungle corridors, using the
    /// native mesh when present and the built-in `fold_mesh` fallback otherwise.
    pub fn blitz_navmesh_route(&self, from: Position, to: Position) -> Option<Vec<Position>> {
        if let Some(nav) = self.native_navigation.as_ref() {
            nav.route_waypoints(from, to)
        } else {
            crate::nav::fold_mesh::route(from, to)
        }
    }
}

const LANE_WAYPOINTS: [(f32, f32); 15] = [
    (-63.0, 7.5),
    (-54.0, 7.2),
    (-45.0, 5.5),
    (-35.78, 5.8),
    (-26.0, 5.5),
    (-17.06, 6.5),
    (0.0, 5.0),
    (17.06, 6.5),
    (26.0, 5.5),
    (35.78, 5.8),
    (45.0, 5.5),
    (54.0, 7.2),
    (63.0, 7.5),
    (68.0, 12.5),
    (71.28, 12.93),
];

pub(crate) fn march_goal(team: u8, pos: Position, objective: Position) -> Position {
    // Route along the navmesh-verified lane corridor clear of turret obstacles.
    let direction = if team == 0 { 1. } else { -1. };
    for &(x, z) in &LANE_WAYPOINTS {
        if direction * pos.x < x - 1.0 {
            return Position {
                x: direction * x,
                y: z,
            };
        }
    }
    objective
}

#[cfg(test)]
mod tests {
    use crate::{CombatEvent, LifecycleEvent};

    use super::*;

    use crate::AbilitySlot;
    use crate::CastTarget;
    use crate::Command;
    use crate::World;
    fn lane() -> World {
        let mut w = World::new(7, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[1, 0, 1, 0, 0, 1]).unwrap();
        w.use_aral_lane().unwrap();
        w
    }

    fn regen(events: &[Event]) -> Vec<(u32, f32)> {
        events
            .iter()
            .filter_map(|event| match *event {
                Event::Progression(ProgressionEvent::HealthRegenerated { id, delta }) => {
                    Some((id, delta))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn aral_platform_protects_only_the_owner_through_the_last_tick_of_121() {
        use crate::DamageSchool;

        let mut w = lane();
        let mut events = vec![];
        w.tick = 30 * TICK_HZ;
        let returned = w.tick - TICK_HZ;
        w.entities.set_respawn(1, returned);
        let home = w.entities.position(1);
        let away = w.entities.position(0);
        w.entities.set_position(3, away);
        w.advance_aral_stage(&mut events);
        assert_eq!(w.aral_platform_remaining_ticks(2), ARAL_PLATFORM_TICKS);
        assert_eq!(w.aral_platform_remaining_ticks(4), 0);
        let hp = w.entities.hp(1);
        let other = w.entities.hp(3);
        w.hurt(1, 1, 3, 10., DamageSchool::Crystal, &mut events);
        assert_eq!(w.entities.hp(3), other - 10.);
        // 00 #73368 -> #73684..96. The victim has left the triangle
        // before Bulwark takes Travel and grants sight without a hit.
        w.entities.set_position(1, Position { x: -68.4, y: 5.78 });
        assert!(!w.in_spawn_stage(0, w.entities.position(1)));
        w.tick += ARAL_PLATFORM_TICKS - 1;
        assert_eq!(w.aral_platform_remaining_ticks(2), 1);
        events.clear();
        w.hurt(1, 1, 1, hp * 2., DamageSchool::Crystal, &mut events);
        assert_eq!(w.entities.hp(1), hp);
        assert!(matches!(
            events.as_slice(),
            [
                Event::Progression(ProgressionEvent::TravelSpeedChanged { id: 2, delta: -0.5 }),
                Event::Progression(ProgressionEvent::AralRespawnSpeedInterrupted {
                    id: 2,
                    before_impact: false
                })
            ]
        ));
        assert_eq!(w.aral_respawn_speed_remaining_ticks(2), 0);
        w.tick += 1;
        assert_eq!(w.aral_platform_remaining_ticks(2), 0);
        assert!(w.aral_spawn_speed_remaining_ticks(2) > 0);
        w.hurt(1, 1, 1, 10., DamageSchool::Crystal, &mut events);
        assert_eq!(w.entities.hp(1), hp - 10.);
        w.entities.set_position(1, home);
        w.advance_aral_stage(&mut events);
        assert_eq!(w.aral_platform_remaining_ticks(2), ARAL_PLATFORM_TICKS);
        w.hurt(1, 1, 1, 10., DamageSchool::Crystal, &mut events);
        assert_eq!(w.entities.hp(1), hp - 10.);
    }

    #[test]
    fn aral_respawn_speed_remains_next_to_damage_after_both_gwen_travel_debits() {
        let mut w = lane();
        let mut events = vec![];
        w.tick = 30 * TICK_HZ;
        w.entities[1].type_id = halcyon_data::EntityTemplate::Gwen.as_raw();
        w.learn_skedaddle(1);
        w.entities.set_position(1, Position::default());
        w.entities.set_respawn(1, w.tick - 2 * TICK_HZ);
        w.hurt(1, 1, 1, 10., crate::DamageSchool::Weapon, &mut events);
        assert!(
            matches!(
                events.as_slice(),
                [
                    Event::Progression(ProgressionEvent::TravelSpeedChanged { id: 2, delta: -0.5 }),
                    Event::Progression(ProgressionEvent::TravelSpeedChanged { id: 2, delta: -0.2 }),
                    Event::Progression(ProgressionEvent::AralRespawnSpeedInterrupted {
                        id: 2,
                        before_impact: true
                    }),
                    Event::Combat(crate::CombatEvent::Damage { target: 2, .. }),
                    ..
                ]
            ),
            "{events:?}"
        );
    }

    #[test]
    fn aral_respawn_speed_interruptions_share_one_tick_and_reset_on_a_new_grant() {
        use crate::{CombatEvent, DamageSchool};
        let mut w = lane();
        let mut events = vec![];
        w.tick = 30 * TICK_HZ;
        let first = w.tick;
        w.entities.set_position(1, Position::default());
        w.entities.set_respawn(1, first);
        for (age, active) in [
            (4, true),
            (5, false),
            (11, true),
            (40, true),
            (40, true),
            (41, false),
        ] {
            w.tick = first + age;
            events.clear();
            w.hurt(1, 1, 1, 10., DamageSchool::Crystal, &mut events);
            let mut order = events.iter().rev();
            assert!(matches!(
                order.next(),
                Some(Event::Combat(CombatEvent::Damage { target: 2, .. }))
            ));
            assert_eq!(
                matches!(
                    order.next(),
                    Some(Event::Progression(
                        ProgressionEvent::AralRespawnSpeedInterrupted {
                            id: 2,
                            before_impact: true
                        }
                    ))
                ),
                active,
                "age {age}"
            );
            assert_eq!(w.aral_respawn_speed_remaining_ticks(2), 0);
        }
        let next = first + 15 * TICK_HZ;
        w.entities.set_respawn(1, next);
        w.tick = next + ARAL_RESPAWN_PULSES[0];
        assert_eq!(
            w.aral_respawn_speed_remaining_ticks(2),
            ARAL_RESPAWN_SPEED_TICKS
        );
    }

    #[test]
    fn aral_regen_pauses_for_both_heroes_on_a_hit_but_not_for_a_tower() {
        use crate::DamageSchool;
        let mut w = lane();
        w.tick = 20 * TICK_HZ + 1;
        for seat in 0..3 {
            w.entities.set_max_hp(seat, 2000.);
            w.entities.set_hp(seat, 1500.);
        }
        let mut events = Vec::new();
        w.hurt(1, 1, 1, 100., DamageSchool::True, &mut events);
        let tower = ARAL_FIRST_STATIC_ACTOR + 7;
        w.hurt(tower, 0, 2, 200., DamageSchool::True, &mut events);
        w.tick = 20 * TICK_HZ + 8;
        events.clear();
        w.advance_aral_stage(&mut events);
        assert_eq!(regen(&events), [(3, 14.)]);
        // A second hit starts a full five-second interval for both actors.
        w.tick = 21 * TICK_HZ + 7;
        w.hurt(2, 0, 0, 100., DamageSchool::True, &mut events);
        w.entities.set_hp(2, 2000.);
        for tick in 21 * TICK_HZ + 8..26 * TICK_HZ + 8 {
            w.tick = tick;
            events.clear();
            w.advance_aral_stage(&mut events);
            assert!(regen(&events).is_empty(), "unexpected regen at {tick}");
        }
        w.tick = 26 * TICK_HZ + 8;
        events.clear();
        w.advance_aral_stage(&mut events);
        assert_eq!(regen(&events), [(2, 12.), (1, 12.)]);
        assert_eq!(w.entities.hp(0), 1412.);
        assert_eq!(w.entities.hp(1), 1412.);
    }

    #[test]
    fn aral_regen_uses_the_current_deficit_and_cannot_revive_a_fallen_hero() {
        let mut w = lane();
        w.set_aral_income_phase(4);
        for seat in 0..3 {
            w.entities.set_max_hp(seat, 2000.);
        }
        w.entities.set_hp(0, 0.);
        w.entities.set_respawn(0, 24);
        w.entities.set_hp(1, 1951.);
        w.entities.set_hp(2, 1750.);
        let mut events = Vec::new();
        w.tick = 4;
        w.advance_aral_stage(&mut events);
        assert_eq!(regen(&events), [(3, 5.), (1, 40.)]);
        assert_eq!(w.entities.hp(0), 0.);
        assert_eq!(w.entities.hp(1), 1951.);
        assert_eq!(w.entities.hp(2), 1755.);
        w.entities.set_max_hp(0, 2150.);
        events.clear();
        w.tick = 14;
        w.advance_aral_stage(&mut events);
        assert_eq!(regen(&events), [(3, 245. * 0.02), (1, 43.)]);
        w.entities.set_hp(2, 2000.);
        w.tick = 23;
        let events = w.step();
        assert!(regen(&events).is_empty());
        assert_eq!(w.entities.hp(0), 2150.);
    }

    #[test]
    fn aral_respawn_refreshes_speed_seven_times_after_the_return_step() {
        let mut w = lane();
        let at = 20 * TICK_HZ + 3;
        w.tick = at - 4;
        w.entities.set_hp(0, 0.);
        w.entities.set_respawn(0, at);
        assert_eq!(w.aral_respawn_speed_remaining_ticks(1), 0);
        while w.tick < at {
            w.step();
        }
        assert!(w.entities.hp(0) > 0.);
        assert_eq!(w.aral_recharge_remaining_ticks(1), 40);
        assert_eq!(w.aral_respawn_speed_remaining_ticks(1), 0);
        w.entities.set_position(0, Position::default());
        let mut refreshes = Vec::new();
        for age in 1..=140 {
            w.step();
            assert_eq!(
                w.aral_recharge_remaining_ticks(1),
                40u64.saturating_sub(age)
            );
            let remaining = w.aral_respawn_speed_remaining_ticks(1);
            if remaining == 100 {
                refreshes.push(age);
                assert_eq!(w.aral_stage_speed(1), 2.05);
            }
            if age == 90 {
                assert_eq!(remaining, 50);
                assert_eq!(w.aral_stage_speed(1), 1.025);
            }
        }
        assert_eq!(refreshes, [4, 11, 17, 23, 29, 35, 40]);
        assert_eq!(w.aral_respawn_speed_remaining_ticks(1), 0);
        assert_eq!(w.aral_stage_speed(1), 0.);
    }

    #[test]
    fn guarded_structures_block_damage_until_the_last_guard_falls_on_either_side() {
        use crate::{
            CombatFeedback, DamageSchool, FeedbackEffect, HeroAbilityEvent, ProgressionEvent,
            RewardSource,
        };
        for side in [0, 1] {
            let mut w = lane();
            let src = w
                .entities
                .iter()
                .find(|e| e.kind == Kind::Hero && e.team != side)
                .unwrap()
                .id;
            let source_index = w.index(src).unwrap();
            w.entities[source_index].type_id = if side == 0 {
                EntityTemplate::Ardan
            } else {
                EntityTemplate::Ringo
            }
            .as_raw();
            let slot =
                |local: u8| ARAL_FIRST_STATIC_ACTOR + u32::from(side * ARAL_SIDE_SLOTS + local);
            let mut events = vec![];
            for (target, guard) in [(5, 6), (3, 5), (4, 5), (6, 7), (1, 3)] {
                let i = w.index(slot(target)).unwrap();
                let hp = w.entities.hp(i);
                assert!(w.structure_protected(&w.entities[i]));
                for show in [true, false, true] {
                    events.clear();
                    w.hurt(src, 1 - side, i, hp * 2., DamageSchool::True, &mut events);
                    assert_eq!(w.entities.hp(i), hp, "slot {target} with guard {guard}");
                    assert!(
                        matches!(events.as_slice(), [Event::Combat(CombatEvent::Feedback {
                        actor, feedback: CombatFeedback::Timed {
                            effect: FeedbackEffect::StructureProtection, show_text, ..
                        }
                    })] if *actor == slot(target) && *show_text == show)
                    );
                    if !show {
                        w.tick += FeedbackEffect::StructureProtection.duration_ticks();
                    }
                }
            }
            // A dead teammate must still receive every tower payment.
            for team in [0, 1] {
                let j = (0..6)
                    .find(|&j| w.entities[j].team == team && w.entities[j].id != src)
                    .unwrap();
                w.entities.set_hp(j, 0.);
                w.entities.set_respawn(j, w.tick + 100);
            }
            let mut paid = 0;
            for (local, reward) in [(7, 300), (6, 300), (5, 300), (3, 100), (4, 100)] {
                let i = w.index(slot(local)).unwrap();
                let crystal = w.index(slot(1)).unwrap();
                assert!(w.structure_protected(&w.entities[crystal]));
                assert!(!w.structure_protected(&w.entities[i]));
                events.clear();
                w.hurt(src, 1 - side, i, 100000., DamageSchool::True, &mut events);
                assert_eq!(w.entities.hp(i), 0.);
                paid += reward;
                let awards = events
                    .iter()
                    .filter_map(|e| match *e {
                        Event::Progression(ProgressionEvent::GoldAward {
                            id,
                            amount,
                            reward: RewardSource::TowerTeam,
                        }) => Some((id, amount)),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                let expected = (0..6)
                    .rev()
                    .filter(|&j| w.entities[j].team != side)
                    .map(|j| (w.entities[j].id, reward))
                    .collect::<Vec<_>>();
                assert_eq!(awards, expected);
                assert_eq!(
                    events
                        .iter()
                        .filter(|e| matches!(
                            e,
                            Event::Progression(ProgressionEvent::RespawnTimer { seconds: 5., .. })
                        ))
                        .count(),
                    1
                );
                let (boundary, rewards) = events.split_last().unwrap();
                assert!(matches!(boundary,
                    Event::Progression(ProgressionEvent::AralStructureLost { id }) if *id == slot(local)
                ));
                // ARAL 04 #80403..80410. Only the first tower arms Ringo
                // here, as no basic attack consumes that grant between hits.
                let payouts = if side == 1 && local == 7 {
                    let (perk, payouts) = rewards.split_last().unwrap();
                    assert!(
                        matches!(perk, Event::HeroAbility(HeroAbilityEvent::DoubleDown {
                        source, instance, attack_target: None,
                    }) if *source == src && Some(*instance) == w.entities.status(source_index).double_down)
                    );
                    payouts
                } else {
                    rewards
                };
                assert!(matches!(
                    payouts.last(),
                    Some(Event::Progression(ProgressionEvent::RespawnTimer { .. }))
                ));
                assert!(
                    !events
                        .iter()
                        .any(|e| matches!(e, Event::Progression(ProgressionEvent::XpGain { .. })))
                );
                for (id, _) in &awards {
                    assert_eq!(
                        w.player_score(*id).unwrap().gold_income.tower_team_awards,
                        u64::from(paid)
                    );
                }
            }
            let crystal = w.index(slot(1)).unwrap();
            assert!(!w.structure_protected(&w.entities[crystal]));
            w.hurt(
                src,
                1 - side,
                crystal,
                100000.,
                DamageSchool::True,
                &mut events,
            );
            assert_eq!(w.winner, Some(1 - side));
        }
    }

    #[test]
    fn timer_curve_matches_all_74_deaths_and_29_tower_refreshes() {
        use crate::DamageSchool;
        let mut count = [0; 2];
        // Times use arrival timestamps minus the median 0451 clock origin.
        // Quantize the death and elapsed interval separately to 20 Hz.
        let mut w = lane();
        let mut events = vec![];
        for line in include_str!("../ecs/score/aral_respawns.tsv")
            .lines()
            .skip(1)
        {
            let fields: Vec<_> = line.split_whitespace().collect();
            let at = |i: usize| fields[i].parse::<u64>().unwrap();
            let to_ticks = |ms: u64| (ms * TICK_HZ + 500) / 1000;
            let start = to_ticks(at(2));
            let elapsed = to_ticks(at(3) - at(2));
            let refresh = fields[4] != "death";
            count[usize::from(refresh)] += 1;
            let body = fields[6];
            let expected = f32::from_bits(u32::from_str_radix(&body[8..16], 16).unwrap());
            let id = at(5) as u32 - 1499;
            let i = w.index(id).unwrap();
            let side = 1 - w.entities[i].team;
            let killer = w
                .entities
                .iter()
                .find(|e| e.team == side && e.kind == Kind::Hero)
                .unwrap()
                .id;
            w.tick = start;
            w.entities.set_hp(i, 1.);
            events.clear();
            w.hurt(killer, side, i, 10000., DamageSchool::True, &mut events);
            w.tick += elapsed;
            let remaining = w.respawn_seconds(id).unwrap();
            let tolerance = if refresh { 0.075 } else { 0.008 };
            assert!(
                (remaining - expected).abs() < tolerance,
                "{line}: {remaining} vs {expected}"
            );
            let scheduled = (w.entities.respawn_tick(i) - w.tick) as f32 / TICK_HZ as f32;
            assert!((0.0..=0.05001).contains(&(scheduled - remaining)));
        }
        assert_eq!(count, [74, 29]);
    }

    #[test]
    fn level_changes_during_the_wave_crossing_570_seconds() {
        let mut w = lane();
        let mut births = Vec::new();
        // Stream 4, declarations 88393, 88575, 88683, 88802, one side.
        let mut units = Vec::new();
        for tick in 568 * TICK_HZ..572 * TICK_HZ {
            w.tick = tick;
            w.spawn_aral_wave(&mut births);
            for event in births.drain(..) {
                if let Event::Lifecycle(LifecycleEvent::Spawn { id }) = event {
                    let unit = w.entities.view(w.index(id).unwrap());
                    let native = w
                        .aral_units
                        .0
                        .iter()
                        .find(|stats| stats.id == unit.type_id)
                        .unwrap();
                    assert_eq!(
                        unit.stats.speed,
                        native.speed + aral_lane_move_bonus(unit.level()),
                        "the birth bonus applies once"
                    );
                    if unit.team == 0 {
                        units.push((unit.type_id, unit.level()));
                    }
                }
            }
        }
        assert_eq!(units, [(289, 3), (289, 3), (288, 4), (287, 4)]);
        assert_eq!(aral_lane_move_bonus(2), 0.2);
        assert_eq!(aral_lane_move_bonus(3), 3.0 * 0.1);
        assert_eq!(lane_level(404 * TICK_HZ), 2);
        assert_eq!(lane_level(405 * TICK_HZ), 3);
        assert_eq!(lane_level(1800 * TICK_HZ), 6);
    }

    #[test]
    fn measured_seats_static_slots_and_staggered_waves() {
        let mut w = lane();
        w.use_aral_lane().unwrap();
        assert_eq!(w.entities.len(), 18);
        assert!(
            w.entities
                .iter()
                .is_sorted_by(|left, right| left.id < right.id)
        );
        let sim_slots: Vec<_> = w
            .entities
            .iter()
            .skip(6)
            .map(|e| e.id - FIRST_STATIC_ACTOR)
            .collect();
        assert_eq!(sim_slots, [1, 3, 4, 5, 6, 7, 9, 11, 12, 13, 14, 15]);
        for slot in [0, 2, 8, 10] {
            assert!(w.index(FIRST_STATIC_ACTOR + slot).is_none());
        }
        assert_eq!(w.next_id, FIRST_DYNAMIC_ACTOR);
        for team in [0, 1] {
            let positions: Vec<_> = (0..6)
                .filter(|&i| w.entities[i].team == team)
                .map(|i| {
                    let pos = w.entities.position(i);
                    (pos.x, pos.y)
                })
                .collect();
            assert_eq!(positions, PADS[usize::from(team)]);
            let mut slots: Vec<_> = (0..w.entities.len())
                .filter(|&i| w.entities[i].team == team)
                .filter_map(|i| {
                    let e = &w.entities[i];
                    w.aral_structure_slot(e.id)
                        .map(|slot| (slot - team * 8, e.type_id, w.entities.hp(i) as u32))
                })
                .collect();
            slots.sort();
            assert_eq!(
                slots,
                [
                    (1, 292 + u16::from(team), 10000),
                    (3, 301, 2600),
                    (4, 301, 2600),
                    (5, 300, 3500),
                    (6, 300, 3500),
                    (7, 300, 3500)
                ]
            );
        }
        let mut rows = Vec::new();
        for _ in 0..40 * TICK_HZ {
            for ev in w.step() {
                if let Event::Lifecycle(LifecycleEvent::Spawn { id }) = ev
                    && let Some(i) = w.index(id)
                {
                    let pos = w.entities.position(i);
                    let e = &w.entities[i];
                    assert!(id >= 517);
                    if e.kind == Kind::Minion && e.team == 0 {
                        assert!(pos.dist(point(0, 71.28, 12.93)) < 0.2);
                        rows.push((w.tick / TICK_HZ, e.type_id));
                    }
                }
            }
        }
        assert_eq!(
            rows,
            [
                (15, 289),
                (16, 289),
                (17, 288),
                (18, 287),
                (38, 289),
                (39, 289)
            ]
        );
        assert!(w.use_aral_lane().is_err());
    }

    #[test]
    fn four_archived_idris_inputs_fit_range_and_playable_geometry() {
        for (px, pz, x, z) in [
            (-38.417, 0.785, -40.8939, 1.4944),
            (-65.077, 12.327, -58.2402, 14.9417),
            (-46.192, 8.335, -44.1787, 3.5794),
            (-36.317, 5.817, -34.1510, -0.7185),
        ] {
            let mut w = lane();
            w.entities[0].type_id = 273;
            w.entities.set_position(0, Position { x: px, y: pz });
            w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
            let target = CastTarget::Point(Position { x, y: z });
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target,
                },
            )
            .unwrap();
            assert!((0..5).flat_map(|_| w.step()).any(|e| matches!(
                e,
                Event::Combat(CombatEvent::Cast {
                    source: 1,
                    slot: AbilitySlot::B,
                    ..
                })
            )));
        }
    }

    #[test]
    fn native_lane_can_finish_via_normal_commands_and_crystal_combat() {
        let mut w = lane();
        for _ in 0..(60 * 45 * TICK_HZ) {
            if w.tick.is_multiple_of(4) {
                for i in 0..6 {
                    let order = w.decide(i);
                    if w.entities.hp(i) > 0. && w.entities.order(i) != order {
                        let _ = w.command(w.entities[i].id, order);
                    }
                }
            }
            w.step();
            if w.winner.is_some() {
                break;
            }
        }
        let winner = w
            .winner
            .expect("six active heroes and staggered waves reach a crystal");
        assert_eq!(
            w.team_scores()[usize::from(winner)]
                .structure_kills
                .crystals,
            1
        );
        assert!((0..w.entities.len()).any(|i| {
            w.entities[i].kind == Kind::Crystal
                && w.entities[i].team != winner
                && w.entities.hp(i) == 0.
        }));
    }

    #[test]
    fn blitz_fallback_polyanya_routes_from_jungle_objectives_without_native_assets() {
        let mut w = World::new(13, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.use_blitz().unwrap();
        assert!(w.native_navigation.is_none());

        let lane = Position { x: -24.0, y: 0.0 };
        let gold_mine = Position { x: 0.2, y: 39.5 };
        let kraken = Position { x: 0.0, y: 23.6 };
        for goal in [gold_mine, kraken] {
            let route = w
                .blitz_navmesh_route(lane, goal)
                .expect("blitz route exists");
            assert!(!route.is_empty());
            assert!(route.last().unwrap().dist(goal) < 2.0);
        }
        w.entities.set_position(0, gold_mine);
        let march = w.aral_march_goal(0);
        assert!(crate::nav::fold_mesh::has_ground(march));
    }
}
