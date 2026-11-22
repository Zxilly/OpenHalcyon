pub use halcyon_types::BotDifficulty;

/// Typed per-difficulty behavioral tuning profile consumed by the Layer 1–4 AI pipeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotBehaviorProfile {
    /// Reaction / behavior-tree decision interval in 20 Hz simulation ticks.
    pub decision_ticks: u64,
    /// Fraction of projectile flight time predicted when checking minion last-hits (`0.0..=1.0`).
    pub last_hit_prediction_scale: f32,
    /// Multiplier on hero basic-attack damage used to trigger minion last-hit priority (`1.0` = exact).
    pub last_hit_threshold_mult: f32,
    /// Whether the bot holds premature auto-attacks when allied damage will bring a minion into lethal range shortly.
    pub last_hit_hold_fire: bool,
    /// Priority weight multiplier applied to lethal hero/focus targets during skirmishes.
    pub target_focus_weight: f32,
    /// Velocity lead factor applied to directional / point skillshots (`0.0..=1.0`).
    pub skillshot_lead_factor: f32,
    /// Utility score bonus added when chaining follow-up abilities onto CC'd or burst-window targets.
    pub combo_chain_bonus: f32,
    /// Score threshold offset applied to utility ability casts (positive = more hesitant, negative = eager).
    pub ability_cast_threshold_offset: f32,
    /// Health ratio below which the bot enters critical `Retreat` unconditionally.
    pub retreat_hp_threshold: f32,
    /// Health ratio below which high incoming threat triggers `Retreat`.
    pub threatened_retreat_hp_threshold: f32,
    /// Minimum health ratio required to join allied `Teamfight` support.
    pub teamfight_min_hp_ratio: f32,
    /// Minimum health ratio required to clear neutral `JungleFarm` camps.
    pub jungle_farm_min_hp_ratio: f32,
    /// Attack-cooldown margin (in ticks) required before orb-walking/kiting (`u64::MAX` disables kiting).
    pub kite_cooldown_margin: u64,
    /// Fraction of attack range at which the bot kites backward between auto-attacks.
    pub kite_range_ratio: f32,
    /// Hazard intensity threshold above which the bot actively sidesteps spell/trap hazards.
    pub hazard_dodge_threshold: f32,
    /// Awareness multiplier applied to detected spell & trap hazards (`0.0..=1.5`).
    pub hazard_awareness: f32,
    /// Caution multiplier applied to undefended enemy turret threat (`0.5..=1.4`).
    pub turret_caution: f32,
    /// Awareness multiplier applied to fog ambush risk from last-seen enemies.
    pub fog_ambush_awareness: f32,
    /// Rotation eagerness scalar for major objectives (Gold Miner, Kraken, Blackclaw, Ghostwing, Sentry).
    pub objective_eagerness: f32,
    /// Distance search multiplier for rotating to objectives across the map.
    pub objective_search_radius_scale: f32,
    /// Minimum health ratio required to initiate or contest a neutral objective.
    pub objective_min_hp_ratio: f32,
    /// Additive priority shift applied when scoring objective rotations.
    pub objective_priority_bonus: f32,
    /// Minimum active-item utility score required before activating an item.
    pub active_item_min_score: f32,
    /// Deterministic activation probability percentage (`0..=100`) when an active item clears threshold.
    pub active_item_usage_pct: u8,
    /// Score multiplier for defensive cleanse/barrier items (`ReflexBlock`, `Aegis`, `Crucible`).
    pub active_item_defensive_priority: f32,
    /// Score multiplier for healing items (`HealingFlask`, `FountainOfRenewal`).
    pub active_item_heal_priority: f32,
    /// Score multiplier for offensive/debuff active items (`AtlasPauldron`, `Shiversteel`).
    pub active_item_utility_priority: f32,
    /// Score multiplier for speed boots (`SprintBoots`, `TravelBoots`, `JourneyBoots`, `HalcyonChargers`, `WarTreads`).
    pub active_item_boots_priority: f32,
    /// Whether the bot safely channels Recall from concealed positions when low HP in 5v5/3v3.
    pub smart_recall: bool,
}

impl BotBehaviorProfile {
    /// Returns the deterministic behavior profile for `difficulty`.
    pub const fn for_difficulty(difficulty: BotDifficulty) -> Self {
        match difficulty {
            BotDifficulty::VeryEasy => Self {
                decision_ticks: difficulty.decision_ticks(),
                last_hit_prediction_scale: 0.0,
                last_hit_threshold_mult: 1.85,
                last_hit_hold_fire: false,
                target_focus_weight: 0.55,
                skillshot_lead_factor: 0.0,
                combo_chain_bonus: 0.0,
                ability_cast_threshold_offset: 0.18,
                retreat_hp_threshold: 0.15,
                threatened_retreat_hp_threshold: 0.22,
                teamfight_min_hp_ratio: 0.42,
                jungle_farm_min_hp_ratio: 0.55,
                kite_cooldown_margin: u64::MAX,
                kite_range_ratio: 0.0,
                hazard_dodge_threshold: 1.50,
                hazard_awareness: 0.25,
                turret_caution: 0.55,
                fog_ambush_awareness: 0.0,
                objective_eagerness: 0.20,
                objective_search_radius_scale: 0.45,
                objective_min_hp_ratio: 0.70,
                objective_priority_bonus: -30.0,
                active_item_min_score: 0.88,
                active_item_usage_pct: 20,
                active_item_defensive_priority: 0.70,
                active_item_heal_priority: 0.68,
                active_item_utility_priority: 0.55,
                active_item_boots_priority: 0.75,
                smart_recall: false,
            },
            BotDifficulty::Easy => Self {
                decision_ticks: difficulty.decision_ticks(),
                last_hit_prediction_scale: 0.40,
                last_hit_threshold_mult: 1.40,
                last_hit_hold_fire: false,
                target_focus_weight: 0.78,
                skillshot_lead_factor: 0.25,
                combo_chain_bonus: 0.05,
                ability_cast_threshold_offset: 0.08,
                retreat_hp_threshold: 0.19,
                threatened_retreat_hp_threshold: 0.28,
                teamfight_min_hp_ratio: 0.38,
                jungle_farm_min_hp_ratio: 0.46,
                kite_cooldown_margin: 10,
                kite_range_ratio: 0.55,
                hazard_dodge_threshold: 0.55,
                hazard_awareness: 0.60,
                turret_caution: 0.80,
                fog_ambush_awareness: 0.45,
                objective_eagerness: 0.55,
                objective_search_radius_scale: 0.72,
                objective_min_hp_ratio: 0.58,
                objective_priority_bonus: -14.0,
                active_item_min_score: 0.76,
                active_item_usage_pct: 50,
                active_item_defensive_priority: 0.85,
                active_item_heal_priority: 0.84,
                active_item_utility_priority: 0.78,
                active_item_boots_priority: 0.88,
                smart_recall: true,
            },
            BotDifficulty::Medium => Self {
                decision_ticks: difficulty.decision_ticks(),
                last_hit_prediction_scale: 0.85,
                last_hit_threshold_mult: 1.05,
                last_hit_hold_fire: false,
                target_focus_weight: 1.00,
                skillshot_lead_factor: 0.60,
                combo_chain_bonus: 0.14,
                ability_cast_threshold_offset: 0.0,
                retreat_hp_threshold: 0.23,
                threatened_retreat_hp_threshold: 0.34,
                teamfight_min_hp_ratio: 0.34,
                jungle_farm_min_hp_ratio: 0.40,
                kite_cooldown_margin: 4,
                kite_range_ratio: 0.72,
                hazard_dodge_threshold: 0.35,
                hazard_awareness: 1.00,
                turret_caution: 1.00,
                fog_ambush_awareness: 1.00,
                objective_eagerness: 1.00,
                objective_search_radius_scale: 1.00,
                objective_min_hp_ratio: 0.45,
                objective_priority_bonus: 0.0,
                active_item_min_score: 0.60,
                active_item_usage_pct: 100,
                active_item_defensive_priority: 1.00,
                active_item_heal_priority: 1.00,
                active_item_utility_priority: 1.00,
                active_item_boots_priority: 1.00,
                smart_recall: true,
            },
            BotDifficulty::Hard => Self {
                decision_ticks: difficulty.decision_ticks(),
                last_hit_prediction_scale: 1.0,
                last_hit_threshold_mult: 1.02,
                last_hit_hold_fire: true,
                target_focus_weight: 1.25,
                skillshot_lead_factor: 0.85,
                combo_chain_bonus: 0.24,
                ability_cast_threshold_offset: -0.03,
                retreat_hp_threshold: 0.27,
                threatened_retreat_hp_threshold: 0.37,
                teamfight_min_hp_ratio: 0.30,
                jungle_farm_min_hp_ratio: 0.35,
                kite_cooldown_margin: 2,
                kite_range_ratio: 0.88,
                hazard_dodge_threshold: 0.22,
                hazard_awareness: 1.15,
                turret_caution: 1.15,
                fog_ambush_awareness: 1.20,
                objective_eagerness: 1.30,
                objective_search_radius_scale: 1.18,
                objective_min_hp_ratio: 0.38,
                objective_priority_bonus: 14.0,
                active_item_min_score: 0.54,
                active_item_usage_pct: 100,
                active_item_defensive_priority: 1.12,
                active_item_heal_priority: 1.12,
                active_item_utility_priority: 1.10,
                active_item_boots_priority: 1.08,
                smart_recall: true,
            },
            BotDifficulty::VeryHard => Self {
                decision_ticks: difficulty.decision_ticks(),
                last_hit_prediction_scale: 1.0,
                last_hit_threshold_mult: 1.00,
                last_hit_hold_fire: true,
                target_focus_weight: 1.50,
                skillshot_lead_factor: 1.00,
                combo_chain_bonus: 0.34,
                ability_cast_threshold_offset: -0.06,
                retreat_hp_threshold: 0.31,
                threatened_retreat_hp_threshold: 0.40,
                teamfight_min_hp_ratio: 0.26,
                jungle_farm_min_hp_ratio: 0.30,
                kite_cooldown_margin: 1,
                kite_range_ratio: 0.96,
                hazard_dodge_threshold: 0.14,
                hazard_awareness: 1.30,
                turret_caution: 1.30,
                fog_ambush_awareness: 1.40,
                objective_eagerness: 1.60,
                objective_search_radius_scale: 1.35,
                objective_min_hp_ratio: 0.32,
                objective_priority_bonus: 26.0,
                active_item_min_score: 0.48,
                active_item_usage_pct: 100,
                active_item_defensive_priority: 1.25,
                active_item_heal_priority: 1.25,
                active_item_utility_priority: 1.20,
                active_item_boots_priority: 1.15,
                smart_recall: true,
            },
        }
    }
}

/// Bind a rules variant to the existing federation compatibility version.
pub fn bot_difficulty_rules_digest(difficulty: BotDifficulty, base: &str) -> String {
    format!("{base}:bot-{}", difficulty.as_str())
}

/// Extension trait preserving `BotDifficulty::rules_digest` on `halcyon_types::BotDifficulty`,
/// while exposing deterministic behavioral parameter profiles for `halcyon-sim`.
pub trait BotDifficultyExt {
    fn rules_digest(self, base: &str) -> String;
    fn behavior_profile(self) -> BotBehaviorProfile;
}

impl BotDifficultyExt for BotDifficulty {
    fn rules_digest(self, base: &str) -> String {
        bot_difficulty_rules_digest(self, base)
    }

    fn behavior_profile(self) -> BotBehaviorProfile {
        BotBehaviorProfile::for_difficulty(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bot_difficulty_behavior_profiles_scale_monotonically_across_all_tiers() {
        let very_easy = BotDifficulty::VeryEasy.behavior_profile();
        let easy = BotDifficulty::Easy.behavior_profile();
        let medium = BotDifficulty::Medium.behavior_profile();
        let hard = BotDifficulty::Hard.behavior_profile();
        let very_hard = BotDifficulty::VeryHard.behavior_profile();

        assert_eq!(very_easy.decision_ticks, 16);
        assert_eq!(medium.decision_ticks, 5);
        assert_eq!(very_hard.decision_ticks, 2);

        // Last-hit accuracy tightens and prediction rises from VeryEasy -> VeryHard.
        assert!(very_easy.last_hit_prediction_scale < medium.last_hit_prediction_scale);
        assert!(medium.last_hit_prediction_scale < very_hard.last_hit_prediction_scale);
        assert!(very_easy.last_hit_threshold_mult > medium.last_hit_threshold_mult);
        assert!(medium.last_hit_threshold_mult > very_hard.last_hit_threshold_mult);
        assert!(!very_easy.last_hit_hold_fire);
        assert!(very_hard.last_hit_hold_fire);

        // Skillshot lead, combo chaining, kiting, hazard awareness, and objective eagerness scale up.
        for pair in [
            (very_easy, easy),
            (easy, medium),
            (medium, hard),
            (hard, very_hard),
        ] {
            assert!(pair.0.decision_ticks > pair.1.decision_ticks);
            assert!(pair.0.skillshot_lead_factor < pair.1.skillshot_lead_factor);
            assert!(pair.0.combo_chain_bonus < pair.1.combo_chain_bonus);
            assert!(pair.0.ability_cast_threshold_offset > pair.1.ability_cast_threshold_offset);
            assert!(pair.0.retreat_hp_threshold < pair.1.retreat_hp_threshold);
            assert!(
                pair.0.threatened_retreat_hp_threshold < pair.1.threatened_retreat_hp_threshold
            );
            assert!(pair.0.kite_cooldown_margin > pair.1.kite_cooldown_margin);
            assert!(pair.0.kite_range_ratio < pair.1.kite_range_ratio);
            assert!(pair.0.hazard_dodge_threshold > pair.1.hazard_dodge_threshold);
            assert!(pair.0.objective_eagerness < pair.1.objective_eagerness);
            assert!(pair.0.objective_search_radius_scale < pair.1.objective_search_radius_scale);
            assert!(pair.0.objective_priority_bonus < pair.1.objective_priority_bonus);
            assert!(pair.0.active_item_min_score > pair.1.active_item_min_score);
            assert!(pair.0.active_item_defensive_priority < pair.1.active_item_defensive_priority);
        }
        assert_eq!(very_easy.active_item_usage_pct, 20);
        assert_eq!(very_hard.active_item_usage_pct, 100);
        assert!(!very_easy.smart_recall);
        assert!(very_hard.smart_recall);
    }

    #[test]
    fn bot_difficulty_rules_digest_uses_explicit_version_suffix() {
        let base = crate::RULES_VERSION;
        assert_eq!(
            bot_difficulty_rules_digest(BotDifficulty::VeryEasy, base),
            "openhalcyon-ce-4.13.4-v1:bot-very_easy"
        );
        assert_eq!(
            BotDifficulty::VeryHard.rules_digest(base),
            "openhalcyon-ce-4.13.4-v1:bot-very_hard"
        );
    }
}
