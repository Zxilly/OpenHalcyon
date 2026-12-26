//! Presentation of a declared ability child. Live and reconnect use the
//! simulation clock. A recording can only use its observed declaration.

use super::{Position, TICK_HZ, World, field, seconds_to_ticks};
use halcyon_data::{
    AbilitySlot, ChildEntityWireSpec, CombatChildTemplate as Child, EntityTemplate, GameData,
    hero_ability_profile_by_template,
};
use halcyon_protocol::{BuffDefinition, EntitySpawnBody, EntityStatMask};
use halcyon_sim::{ActiveCombatChild, map_5v5::TreantRoot};

/// Exactly one producer declares a child. A cast descriptor may describe
/// a visual that only becomes real later, once the world creates it.
#[derive(Clone, Copy)]
enum Birth {
    Cast,
    Dedicated,
    Bare,
    Marked(BuffDefinition),
    Pair(BuffDefinition, BuffDefinition),
    Locator,
    Mine,
}

#[derive(Clone, Copy)]
enum Height {
    Ground,
    AralPlane,
    AralTerrain,
    Field,
    Movement,
    Supplied,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Checkpoint {
    Stationary,
    Visibility,
    Flight,
}

#[derive(Clone, Copy)]
enum Lifetime {
    Explicit,
    KeepPrimary,
    KeepMarkers,
    Corpse(u64),
    GauntletWarning,
    MortarWarning,
    TreantRoot,
}

/// What the client needs when the child reaches its last tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum End {
    Silent,
    Destroy,
    CancelSecondary,
    CancelBoth,
    Corpse(u64),
}

#[derive(Clone, Copy)]
pub(crate) struct ChildPresentation {
    birth: Birth,
    height: Height,
    lifetime: Lifetime,
    pub(crate) checkpoint: Checkpoint,
}

impl ChildPresentation {
    /// Both the visual child and the attackable ARAL actor are
    /// re-declared with the current controllers when sight returns.
    pub(crate) fn is_mine(self) -> bool {
        matches!(self.birth, Birth::Mine)
    }

    /// Neutral casters share the child clock and slot pool with hero
    /// effects. They have no associated hero ability profile.
    pub(crate) const TREANT_ROOT: Self = Self {
        birth: Birth::Dedicated,
        height: Height::Ground,
        lifetime: Lifetime::TreantRoot,
        checkpoint: Checkpoint::Visibility,
    };

    pub(crate) fn for_spawn(template: u16) -> Option<Self> {
        if template == EntityTemplate::JungleMinionTreeEntRootField.as_raw() {
            return Some(Self::TREANT_ROOT);
        }
        Child::from_raw(template).map(Self::for_template)
    }

    /// c65272bb Baron A and Healing Treant checkpoints preserve the
    /// declaration, filling omitted stats from the delivery unit table.
    /// Neutral fields retain the masks delivered by their own 042B rows.
    pub(crate) fn snapshot(self, mut body: EntitySpawnBody) -> EntitySpawnBody {
        let Some(unit) = GameData::builtin().combat_content().units().find(|unit| {
            unit.entity_type_id.map(u32::from) == Some(body.template) && !unit.is_hero
        }) else {
            return body;
        };
        body.set_stat_mask(EntityStatMask::Full);
        body.hp = unit.hp;
        body.max_hp = unit.hp;
        body.set_move_speed(unit.move_speed);
        body.set_attack_speed(unit.attack_speed);
        body.set_stat_level(f32::from(body.level));
        if matches!(self.lifetime, Lifetime::TreantRoot) {
            body.visibility_required = EntitySpawnBody::VISIBILITY_ALL_REQUIRED;
        } else {
            body.set_team_visibility(0, EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
            body.visibility_mask[usize::from(3 - body.team_index)] =
                EntitySpawnBody::VISIBILITY_PRISTINE_MASK;
        }
        body
    }

    /// Every new template must select a declaration, expiry and seek policy.
    /// Special fields can still run their own phases before final cleanup.
    pub(crate) const fn for_template(template: Child) -> Self {
        use Birth::*;
        use BuffDefinition as Def;
        use Checkpoint::{Flight, Stationary, Visibility};
        use Height::{AralPlane, AralTerrain, Field, Ground, Movement, Supplied};
        use Lifetime::*;
        // ARAL 01 #3885..4175, #3923..4574 and ARAL 00 #35298..36137.
        let short = Corpse(18 * TICK_HZ / 10);
        let long = Corpse(field::CORPSE_TICKS);
        let (birth, height, lifetime, checkpoint) = match template {
            Child::ArdanArenaWarningIndicator => (Cast, AralTerrain, GauntletWarning, Stationary),
            Child::BaronAWarning => (Cast, Ground, MortarWarning, Stationary),
            Child::BaptisteZombie => (Dedicated, Supplied, Explicit, Flight),
            Child::SkyeMissileVolley | Child::SkyeLineMissileVolley => {
                (Dedicated, AralPlane, Explicit, Visibility)
            }
            Child::LorelaiFishFood | Child::LorelaiSplashdown => {
                (Dedicated, Field, Explicit, Visibility)
            }
            Child::LyraPortal => (Dedicated, Supplied, Explicit, Stationary),
            Child::LyraSigil => (
                Pair(Def::Revealed, Def::LyraSpiritFlame),
                Field,
                KeepPrimary,
                Stationary,
            ),
            Child::LyraBulwark => (
                Pair(Def::GloballyVisible, Def::LyraBulwark),
                Field,
                KeepMarkers,
                Stationary,
            ),
            Child::GenericLocator => (Locator, AralTerrain, KeepPrimary, Stationary),
            Child::SkaarfGoop => (Marked(Def::SkaarfGoopPool), Field, Explicit, Stationary),
            Child::ArdanArena => (Marked(Def::ArdanArena), AralTerrain, Explicit, Stationary),
            Child::YlvaTrap | Child::YlvaShatteredFangTrap => {
                (Mine, AralTerrain, Explicit, Stationary)
            }
            Child::CelesteStar => (Marked(Def::CelesteStarSpawn), Field, short, Stationary),
            Child::CelesteCore => (Marked(Def::CelesteCoreCollapse), Field, short, Stationary),
            Child::RonaRupturedGround => (Marked(Def::RonaRuptureWarning), Field, long, Stationary),
            Child::ReimA => (Marked(Def::ReimSpawnA), Field, long, Stationary),
            Child::ReimC => (Marked(Def::ReimSpawnC), Field, long, Stationary),
            Child::VaryaStrikeA => (Marked(Def::VaryaStrikeA), Field, long, Stationary),
            Child::VaryaStrikeB => (Marked(Def::VaryaStrikeB), Field, long, Stationary),
            Child::VaryaStrikeC => (Marked(Def::VaryaStrikeC), Field, long, Stationary),
            Child::VaryaStrikeTalent => (Marked(Def::VaryaStrikeTalent), Field, long, Stationary),
            Child::PetalSeed => (Marked(Def::PetalSeedLandMine), Ground, Explicit, Stationary),
            Child::SamuelNightmareWarning => (
                Marked(Def::SamuelNightmareWarning),
                Ground,
                Explicit,
                Stationary,
            ),
            Child::SamuelDarkField => {
                (Marked(Def::SamuelDarkField), Movement, Explicit, Stationary)
            }
            Child::MaleneShadowBurst => {
                (Marked(Def::MaleneShadowBurst), Ground, Explicit, Stationary)
            }
            Child::WarhawkCWarning => (Bare, Ground, Explicit, Stationary),
            Child::PetalMinion | Child::FortressMinion | Child::IshtarMinion => {
                (Dedicated, Ground, Explicit, Stationary)
            }
            // ff8a37e1 (25/25) and b98d3255 (9/9) end 387 and its 753 with 040B alone.
            Child::LanceALandingIndicator => (Cast, Ground, KeepMarkers, Stationary),
            Child::BaronAWarningTalent
            | Child::BaronCWarning
            | Child::JoulePreTarget
            | Child::KestrelTrap
            | Child::FlickerFairyTrap
            | Child::TonyCWarningIndicator
            | Child::BaptisteSoulWellCorruptedGround
            | Child::RezaCWarningIndicator
            | Child::GraceAGuard
            | Child::AnkaCClone
            | Child::SilvernailGroundedBolt
            | Child::HeroPluSmokeCloud
            | Child::MihoBWave
            | Child::MihoCCenterWave => (Cast, Ground, Explicit, Stationary),
        };
        Self {
            birth,
            height,
            lifetime,
            checkpoint,
        }
    }

    pub(super) fn on_cast(spec: &ChildEntityWireSpec) -> bool {
        matches!(Self::for_template(spec.template).birth, Birth::Cast)
    }

    pub(super) fn from_world(child: ActiveCombatChild, tick: u64) -> Option<ChildEntityWireSpec> {
        use BuffDefinition as Def;
        let (primary, secondary) = match Self::for_template(child.template).birth {
            Birth::Cast | Birth::Dedicated => return None,
            Birth::Bare => (None, None),
            Birth::Marked(marker) => (Some(marker), None),
            Birth::Pair(first, second) => (Some(first), Some(second)),
            Birth::Locator => (
                Some(if child.active_phase {
                    Def::VoxCWaitForIt
                } else {
                    Def::VoxSoundwave
                }),
                None,
            ),
            Birth::Mine => (
                Some(Def::YlvaTrap),
                child.armed_at.map(|at| {
                    if at > tick {
                        Def::YlvaTrapArming
                    } else {
                        Def::YlvaTrapArmed
                    }
                }),
            ),
        };
        Some(ChildEntityWireSpec {
            template: child.template,
            primary_buff: primary.map(BuffDefinition::as_raw),
            secondary_buff: secondary.map(BuffDefinition::as_raw),
            duration_seconds: child.remaining_seconds,
            self_anchored: false,
        })
    }

    pub(super) fn position(self, world: &World, point: Position) -> [f32; 3] {
        // ARAL 04 #50791 and #51839 use the WSpawn mesh on slopes.
        // Retain the true X/Z of the impact.
        let height = match self.height {
            Height::AralTerrain | Height::Field if world.is_aral_lane() => world
                .placement_height(point)
                .unwrap_or_else(|| f32::from_bits(EntitySpawnBody::ARAL_FIELD_HEIGHT_BITS)),
            Height::AralPlane if world.is_aral_lane() => {
                f32::from_bits(EntitySpawnBody::ARAL_FIELD_HEIGHT_BITS)
            }
            // Drifting fields follow the movement mesh even on ARAL.
            Height::Field | Height::Movement => {
                return crate::replication::messages::movement_point(world, point);
            }
            _ => f32::from_bits(EntitySpawnBody::GROUND_HEIGHT_BITS),
        };
        [point.x, height, point.y]
    }

    /// The recorder has no world or terrain. Preserve the fixed-height
    /// checks for every template which does not project onto a mesh.
    pub(crate) fn allows_height(self, height: f32) -> bool {
        match self.height {
            Height::Ground => height.to_bits() == EntitySpawnBody::GROUND_HEIGHT_BITS,
            Height::AralPlane => matches!(
                height.to_bits(),
                EntitySpawnBody::GROUND_HEIGHT_BITS | EntitySpawnBody::ARAL_FIELD_HEIGHT_BITS
            ),
            Height::AralTerrain | Height::Field | Height::Movement | Height::Supplied => {
                height.is_finite()
            }
        }
    }

    pub(super) fn field_visibility(self) -> bool {
        matches!(
            self.lifetime,
            Lifetime::Corpse(_) | Lifetime::GauntletWarning
        )
    }

    pub(super) fn end(self, solo_rise: bool, waiting: bool) -> End {
        if waiting {
            return End::Corpse(field::CORPSE_TICKS);
        }
        match self.lifetime {
            // ARAL 04 #22520..22708 and four later casts. The warning
            // disappears as the arena forms, without a cancel or destroy.
            Lifetime::GauntletWarning => End::Silent,
            // c65272bb: 12/12 mortar warnings end with 040B alone.
            Lifetime::MortarWarning if solo_rise => End::Destroy,
            Lifetime::KeepMarkers => End::Destroy,
            Lifetime::KeepPrimary => End::CancelSecondary,
            Lifetime::Corpse(delay) => End::Corpse(delay),
            Lifetime::TreantRoot => End::Corpse(field::CORPSE_TICKS),
            Lifetime::MortarWarning | Lifetime::Explicit => End::CancelBoth,
        }
    }

    fn warning(self) -> Option<ChildEntityWireSpec> {
        let (hero, slot, template) = match self.lifetime {
            Lifetime::GauntletWarning => (
                EntityTemplate::Ardan,
                AbilitySlot::C,
                Child::ArdanArenaWarningIndicator,
            ),
            Lifetime::MortarWarning => {
                (EntityTemplate::Baron, AbilitySlot::A, Child::BaronAWarning)
            }
            _ => return None,
        };
        hero_ability_profile_by_template(hero)?
            .slot(slot, 0)
            .child_entity
            .filter(|spec| spec.template == template)
    }

    /// An implicit end applies to the actor itself. All other declarations
    /// remain until a witnessed death, destruction, or slot replacement.
    pub(crate) fn implicit_end(self, birth: u64) -> Option<u64> {
        if matches!(self.lifetime, Lifetime::TreantRoot) {
            // The field dies on impact. Only an already-declared seat
            // continues to see its corpse during the destruction delay.
            return Some(birth.saturating_add(TreantRoot::FIELD_TICKS));
        }
        if !matches!(self.lifetime, Lifetime::GauntletWarning) {
            return None;
        }
        Some(birth.saturating_add(seconds_to_ticks(self.warning()?.duration_seconds)))
    }

    /// c65272bb #8843..8844 and #9175. A compact untimed 587 becomes
    /// a timed 043F on seek. Its deadline does not retire the actor.
    pub(crate) fn marker_end(self, definition: u16, birth: u64) -> Option<u64> {
        if matches!(self.lifetime, Lifetime::TreantRoot) {
            return (definition == BuffDefinition::TreeEntRootField.as_raw())
                .then(|| birth.saturating_add(TreantRoot::FIELD_TICKS));
        }
        if !matches!(self.lifetime, Lifetime::MortarWarning) {
            return None;
        }
        let spec = self.warning()?;
        (spec.primary_buff == Some(definition))
            .then(|| birth.saturating_add(seconds_to_ticks(spec.duration_seconds)))
    }

    pub(super) fn marker_seconds(
        self,
        definition: u16,
        remaining: f32,
        armed_at: Option<u64>,
        tick: u64,
        solo_birth: bool,
    ) -> f32 {
        match BuffDefinition::from_raw(definition) {
            Some(BuffDefinition::BaronAWarning)
                if solo_birth && matches!(self.lifetime, Lifetime::MortarWarning) =>
            {
                -1.
            }
            Some(BuffDefinition::ArdanArenaWarning)
                if matches!(self.lifetime, Lifetime::GauntletWarning) =>
            {
                -1.
            }
            Some(
                BuffDefinition::YlvaTrap
                | BuffDefinition::YlvaTrapArmed
                | BuffDefinition::Untargetable
                | BuffDefinition::Revealed
                | BuffDefinition::GloballyVisible
                | BuffDefinition::LyraSpiritFlame
                | BuffDefinition::LyraBulwark
                | BuffDefinition::LanceALandingIndicator
                | BuffDefinition::VaryaStrikeA
                | BuffDefinition::VaryaStrikeB
                | BuffDefinition::VaryaStrikeC
                | BuffDefinition::VaryaStrikeTalent
                | BuffDefinition::ReimSpawnA
                | BuffDefinition::ReimSpawnC
                | BuffDefinition::CelesteCoreCollapse
                | BuffDefinition::CelesteStarSpawn
                | BuffDefinition::SkaarfGoopPool
                | BuffDefinition::SkaarfGoopPoolOnFire
                | BuffDefinition::ArdanArena
                | BuffDefinition::RonaRuptureWarning,
            ) => -1.,
            Some(BuffDefinition::YlvaTrapArming) => armed_at.map_or(remaining, |at| {
                at.saturating_sub(tick) as f32 / TICK_HZ as f32
            }),
            _ => remaining,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::packets;
    use super::*;
    use crate::transport::recording::is_recordable_message;

    #[test]
    fn warning_clocks_distinguish_actor_expiry_from_marker_expiry() {
        for template in Child::ALL {
            let presentation = ChildPresentation::for_template(template);
            let marker = BuffDefinition::BaronAWarning.as_raw();
            let birth = 101;
            let actor_end = presentation.implicit_end(birth);
            let marker_end = presentation.marker_end(marker, birth);
            let warning = presentation.warning();
            match template {
                Child::ArdanArenaWarningIndicator => {
                    let spec = warning.unwrap();
                    assert_eq!(spec.template, template);
                    assert_eq!(spec.primary_buff, Some(522));
                    assert_eq!((actor_end, marker_end), (Some(123), None));
                    assert_eq!(presentation.end(false, false), End::Silent);
                }
                Child::BaronAWarning => {
                    let spec = warning.unwrap();
                    assert_eq!(spec.template, template);
                    assert_eq!(spec.primary_buff, Some(587));
                    assert_eq!((actor_end, marker_end), (None, Some(125)));
                    assert_eq!(presentation.marker_end(522, birth), None);
                    assert_eq!(presentation.end(true, false), End::Destroy);
                    assert_eq!(presentation.end(false, false), End::CancelBoth);
                }
                _ => {
                    assert!(warning.is_none());
                    assert_eq!((actor_end, marker_end), (None, None));
                }
            }
        }
    }

    #[test]
    fn projected_births_are_recordable_on_both_maps() {
        let mut aral = World::new(19, 6);
        aral.use_six_human_roster().unwrap();
        aral.use_aral_lane().unwrap();
        let mut rise = World::new(42, 10);
        rise.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        rise.use_sovereigns_rise_5v5(None).unwrap();
        for world in [&aral, &rise] {
            for template in Child::ALL {
                let point = Position { x: 5.3, y: -2.05 };
                let rule = ChildPresentation::for_template(template);
                let position = rule.position(world, point);
                assert_eq!([position[0], position[2]], [point.x, point.y]);
                let spawn = packets::spawn_child_entity(
                    template,
                    40_001,
                    1500,
                    150,
                    0,
                    position,
                    (3., -4.),
                );
                assert!(is_recordable_message(spawn), "{template:?} {position:?}");
                assert!(!rule.allows_height(f32::NAN));
            }
        }
    }

    #[test]
    fn lance_landing_indicator_ends_with_its_destroy_alone() {
        let indicator = ChildPresentation::for_template(Child::LanceALandingIndicator);
        for solo_rise in [false, true] {
            assert!(matches!(indicator.end(solo_rise, false), End::Destroy));
        }
    }
}
