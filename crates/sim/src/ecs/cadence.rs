//! One attack-speed sample drives the muzzle and the next play.
//! Recovery modifiers affect only the interval between plays.
use super::{rules::Layout, world::BASIC_ATTACK_WINDUP_TICKS};
use crate::{Kind, Room, TICK_HZ};
use halcyon_data::EntityTemplate;

const STANDARD_BARON_BASIC_COOLDOWN_TICKS: f32 = 23.;
const RISE_BARON_BASIC_INTERVAL_TICKS: f32 = 26.;
const MIN_INTERVAL_TICKS: f32 = 2.;

#[derive(Clone, Copy)]
pub(crate) struct Cadence {
    pub(crate) speed: f32,
    pub(crate) attack_delay: f32,
    pub(crate) interval: u64,
}

/// Basic-attack phase timing selected by the active mode and actor class.
///
/// The attack resolver consumes this profile as state-machine input. It does
/// not inspect a map variant while deciding whether a ready swing enters a
/// silent pre-play phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BasicAttackProfile {
    pub(crate) opening_pre_windup: u64,
    pub(crate) repeat_pre_windup: u64,
}

impl BasicAttackProfile {
    pub(crate) const fn new(opening_pre_windup: u64, repeat_pre_windup: u64) -> Self {
        Self {
            opening_pre_windup,
            repeat_pre_windup,
        }
    }

    pub(crate) fn pre_windup(self, opening: bool) -> u64 {
        if opening {
            self.opening_pre_windup
        } else {
            self.repeat_pre_windup
        }
    }
}

impl Room<'_> {
    /// Resolve the phase profile once per attack attempt. Standard Blitz plays
    /// the opening swing at once and prepares each repeat for three silent
    /// ticks. On the other match layouts the recovery interval already runs
    /// from one play to the next: Rise recordings start the next 0415 at the
    /// 0428 deadline, and ARAL chains are shorter than a preparation allows.
    /// The Fold has no recording and follows them.
    /// Validation keeps the explicit windup used by deterministic unit tests.
    pub(crate) fn basic_attack_profile(&self, index: usize) -> BasicAttackProfile {
        if self.entities[index].kind != Kind::Hero {
            return BasicAttackProfile::new(BASIC_ATTACK_WINDUP_TICKS, BASIC_ATTACK_WINDUP_TICKS);
        }
        if matches!(self.layout, Layout::Validation) {
            BasicAttackProfile::new(BASIC_ATTACK_WINDUP_TICKS, BASIC_ATTACK_WINDUP_TICKS)
        } else if self.uses_standard_blitz_basic_attack_phases() {
            BasicAttackProfile::new(0, BASIC_ATTACK_WINDUP_TICKS)
        } else {
            BasicAttackProfile::new(0, 0)
        }
    }

    pub(crate) fn basic_attack_interval(&self, index: usize, extra_attack_speed: f32) -> u64 {
        self.attack_cadence(index, extra_attack_speed, 0.).interval
    }

    pub(crate) fn attack_cadence(
        &self,
        index: usize,
        haste_bonus: f32,
        recovery_only: f32,
    ) -> Cadence {
        let e = &self.entities[index];
        let level = self.entities.level(index);
        let status = self.entities.status(index);
        let rt = self.entities.item_runtime(index);
        let haste = status.haste_until > self.tick;
        let twirl = self
            .abilities
            .ringo_b
            .as_ref()
            .zip(status.twirl_rank.filter(|_| haste));
        let speed = e.base_attack_speed(level).unwrap_or(1.0);
        let attack_delay = e.stats.physiology.map_or(0.3, |p| p.attack_delay);
        let as_weight = e
            .stats
            .physiology
            .map_or(1.0, |p| p.as_scale_weight)
            .clamp(0.0, 1.0);
        let eff = if as_weight < 1.0 {
            // Official `stat_308` already weights attack-speed scaling per `0xbfb9e4`.
            1.0
        } else if self.hero_kit_enabled() {
            crate::heroes::kits::kit_spec(e.type_id).map_or(1.0, |s| s.perk.attack_speed_efficiency)
        } else {
            1.0
        };
        let ace = self.ace_minion_bonus(index, crate::AceBuff::ATTACK_SPEED);
        let twirl_speed = twirl.map_or(0., |(b, r)| b.attack_speed[r]);
        let rate = |bonus: f32| {
            let haste = (e.item_stats.attack_speed + bonus + ace) * eff;
            (speed + haste + twirl_speed).max(1.)
        };
        // Apply Atlas after the normal floor, so debuffs remain effective.
        let atlas = crate::items::actives::atlas_attack_speed_multiplier(rt, self.tick).max(0.05);
        let raw = rate(haste_bonus);
        let recovery = if recovery_only == 0. {
            raw
        } else {
            rate(haste_bonus + recovery_only)
        };
        let base_interval = if haste && twirl.is_none() {
            10.0
        } else if e.type_id == EntityTemplate::Baron.as_raw() && self.uses_baron_rocket_impact() {
            // c65272bb, 78.606..85.068 s and 120..124 s. The muzzle delay
            // lies inside the play-to-play period on the Rise.
            if self.is_5v5_enabled() {
                RISE_BARON_BASIC_INTERVAL_TICKS
            } else {
                STANDARD_BARON_BASIC_COOLDOWN_TICKS
            }
        } else if self.is_5v5_enabled()
            && e.kind == Kind::Hero
            && matches!(
                EntityTemplate::from_raw(e.type_id),
                Some(
                    EntityTemplate::Alpha
                        | EntityTemplate::Idris
                        | EntityTemplate::Inara
                        | EntityTemplate::Skye
                        | EntityTemplate::Tony
                )
            )
        {
            // 22 ordinary 048A residuals in c65272bb agree with 1 / AS
            // within a tick. Heroes skip the silent three-tick preparation
            // on this map, so the full interval runs from the 0415 play.
            TICK_HZ as f32
        } else if e.kind == Kind::Minion && matches!(self.layout, Layout::SoloMid { .. }) {
            // 0415 repeat periods in c65272bb are 1.30 / 1.55 s including
            // the three ticks spent preparing the attack.
            match EntityTemplate::from_raw(e.type_id) {
                Some(EntityTemplate::MinionSiege5v5) => 28.,
                Some(
                    EntityTemplate::MinionRange5v5
                    | EntityTemplate::MinionMelee5v5
                    | EntityTemplate::MinionCaptain5v5,
                ) => 23.,
                _ => 17.,
            }
        } else if e.kind == Kind::Tower && self.is_aral_lane() {
            // ARAL turret 0415 repeats at 1.6 s including three ticks of preparation.
            29.
        } else if e.kind == Kind::Minion
            && (self.is_aral_lane() || self.uses_standard_blitz_basic_attack_phases())
        {
            // Stable stock 0415 chains span 27, 32, and 26 ticks between plays.
            // The normal three-tick preparation happens after this cooldown.
            match EntityTemplate::from_raw(e.type_id) {
                Some(EntityTemplate::RangedMinion) => 24.0,
                Some(EntityTemplate::LeadMinion) => 29.0,
                Some(EntityTemplate::TankMinion) => 23.0,
                _ => 17.0,
            }
        } else if e.kind == Kind::Hero && attack_delay > 0.3 {
            // Official `attack_delay_312` adds heavier base windup (Amael 0.4s, Baron/Leo/Yates 0.5s, Lance 0.6s).
            17.0 + ((attack_delay - 0.3) * TICK_HZ as f32).round()
        } else {
            17.0
        };
        // 0xbfb9e4. Weight the accelerated part of the cooldown only.
        let interval = if self.is_aral_lane() && e.kind == Kind::Minion && recovery > 1. {
            // During Ace the silent preparation belongs inside the scaled interval.
            let prep = BASIC_ATTACK_WINDUP_TICKS as f32;
            ((base_interval + prep) / (recovery * atlas)).round() - prep
        } else {
            let scaled = (base_interval / (recovery * atlas)).max(MIN_INTERVAL_TICKS);
            (base_interval * (1. - as_weight) + scaled * as_weight).ceil()
        };
        Cadence {
            speed: raw * atlas,
            attack_delay,
            interval: interval.max(MIN_INTERVAL_TICKS) as u64,
        }
    }
}
