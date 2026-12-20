//! Point projection is independent of the command opcode and reply format.
use super::{AbilitySlot, CastTarget, Hero, KitCheck, Room};
use crate::heroes::engine::CastTargeting;
use crate::{Kind, Position};

#[derive(Clone, Copy, Debug)]
pub(super) enum AimPolicy {
    AsRequested,
    ActorEdges,
    Ground { tolerance: f32 },
    Sphere { radius: Option<f32>, tolerance: f32 },
    Impale,
    Shroudstep,
    Valkyrie,
}

impl AimPolicy {
    fn sphere(radius: Option<f32>) -> Self {
        Self::Sphere {
            radius,
            tolerance: 0.,
        }
    }

    pub(super) fn for_slot(hero: Option<Hero>, slot: AbilitySlot, aral: bool) -> Self {
        use AbilitySlot::{A, B, C};
        match (hero, slot) {
            // ARAL 04 #93140 reaches 8.88 with an 8-unit Achilles Shot.
            // Ylva's Crimson Fang reaches 6.59 and 7.50 at one 5.5-unit rank
            // in ARAL 07 #25890 and #23583.
            // ARAL 04 #98882 reaches 5.925 on a 5-unit Foesplitter.
            // ARAL 00 #65641 reaches Lyra at 5.983 with a 5-unit Core Charge.
            (Some(Hero::Ringo), A) | (Some(Hero::Alpha | Hero::Ylva | Hero::Rona), B) if aral => {
                Self::ActorEdges
            }
            // ARAL 00 #74675: only Idris's subsequent leap is limited.
            (Some(Hero::Idris), C) => Self::AsRequested,
            // The authored pool controllers reject an invalid endpoint.
            (Some(Hero::Lorelai), A | B) if aral => Self::AsRequested,
            // ARAL 06 #5194, #6658, #13107. The dash itself is shorter.
            (Some(Hero::Vox), A) => Self::sphere(aral.then_some(5.5)),
            // ARAL 07 #16391 and 08 #42351 use the same sphere on a slope.
            (Some(Hero::Ylva), C) if aral => Self::sphere(Some(3.5)),
            (Some(Hero::Celeste | Hero::Magnus | Hero::Karas), A | B) => Self::sphere(None),
            // 91 paired 0412 / 0416 inputs, with independent caster positions
            // and grant records in the ARAL cast_points fixture. Only the
            // point is projected. A dash can still have its own travel length.
            // All Impale plays in aral_lance.tsv reach the full radius.
            (Some(Hero::Lance), A) if aral => Self::Impale,
            (Some(Hero::Lance), B | C)
            | (Some(Hero::Caine), B | C)
            | (Some(Hero::Gwen | Hero::Glaive), A)
            // Super Punch's second press is limited to exactly ten units
            // at rank 3 (ARAL 01 #9467 and #12132).
            | (Some(Hero::Amael), A | B)
            | (Some(Hero::Lyra | Hero::Ardan), C)
                if aral =>
            {
                Self::sphere(None)
            }
            // The 042E correction can move during startup. Its distance
            // to an already valid aim exceeds the limit by up to 0.00713
            // in 00 #46788, 01 #9482/#34159 and 04 #37075/#72450.
            (Some(Hero::Reim | Hero::Rona), A) | (Some(Hero::Idris), B) if aral => Self::Sphere {
                radius: None,
                tolerance: halcyon_data::ability_profiles::POINT_AIM_TOLERANCE,
            },
            (Some(Hero::Idris), A) if aral => Self::Shroudstep,
            (Some(Hero::Reim), C) if aral => Self::Valkyrie,
            (Some(Hero::Reim | Hero::Rona), A) | (Some(Hero::Skaarf), A | B) => Self::Ground {
                tolerance: halcyon_data::ability_profiles::POINT_AIM_TOLERANCE,
            },
            _ => Self::Ground { tolerance: 0. },
        }
    }

    fn actor_edges(self, room: &Room<'_>, i: usize, j: usize) -> Option<f32> {
        use crate::ecs::world::basic_attack_collision_radius as radius;
        matches!(self, Self::ActorEdges)
            .then(|| radius(&room.entities[i]) + radius(&room.entities[j]))
    }

    fn resolve(self, room: &Room<'_>, i: usize) -> Self {
        match self {
            Self::Shroudstep => {
                let blink = room.idris_unlocked_paths(room.entities[i].id).0;
                Self::sphere(
                    (!blink).then_some(halcyon_data::ability_profiles::IDRIS_DASH_DISTANCE),
                )
            }
            // ARAL 01 #15447 is the first C grant. #33375..79 projects to
            // eight units. No second or third rank clamp was captured.
            Self::Valkyrie if room.entities.ability_ranks(i)[AbilitySlot::C.idx()] == 1 => {
                Self::sphere(Some(8.))
            }
            Self::Valkyrie => Self::Ground { tolerance: 0. },
            other => other,
        }
    }

    pub(super) fn radius(self, room: &Room<'_>, i: usize) -> Option<f32> {
        match self.resolve(room, i) {
            Self::Sphere { radius, .. } => radius,
            _ => None,
        }
    }

    fn project(self, origin: [f32; 3], target: [f32; 3], range: f32, has_height: bool) -> [f32; 3] {
        if range >= 180. || matches!(self, Self::AsRequested) {
            return target;
        }
        let dx = target[0] - origin[0];
        let dz = target[2] - origin[2];
        let tolerance = match self {
            Self::Sphere { .. } | Self::Impale if has_height => {
                let distance = dx.hypot(target[1] - origin[1]).hypot(dz);
                let error = match self {
                    Self::Sphere { tolerance, .. } => distance - range - tolerance,
                    Self::Impale if distance <= 0.0001 => {
                        return [origin[0] + range, origin[1], origin[2]];
                    }
                    _ => (distance - range).abs(),
                };
                // A replay can feed the original 0416 back as the input.
                // Do not perturb an already projected point by a float ULP.
                if error <= 4. * f32::EPSILON * range {
                    return target;
                }
                let scale = range / distance;
                return std::array::from_fn(|i| origin[i] + (target[i] - origin[i]) * scale);
            }
            Self::Ground { tolerance } => tolerance,
            _ => 0.,
        };
        let distance = dx.hypot(dz);
        let max_range = (range - 0.1).max(0.5);
        if distance <= range + tolerance || distance <= max_range {
            return target;
        }
        let scale = max_range / distance;
        [origin[0] + dx * scale, target[1], origin[2] + dz * scale]
    }
}

impl CastTargeting {
    fn accepts_kind(self, kind: Kind) -> bool {
        !matches!(self, Self::TargetEnemyHero | Self::TargetAnyHero) || kind == Kind::Hero
    }
}

impl Room<'_> {
    /// Filter assisted locks before ranking candidates by tap distance.
    /// A nearer minion must not mask a hero-only target.
    pub fn accepts_cast_actor_kind(&self, caster: u32, slot: AbilitySlot, kind: Kind) -> bool {
        self.index(caster)
            .and_then(|i| self.active_ability_spec(i, slot))
            .is_none_or(|ab| ab.targeting.accepts_kind(kind))
    }

    /// Check the live actor before deriving a quick-cast point or target
    /// from its position. A freely supplied ground point needs no actor lock.
    pub fn selectable_cast_target(&self, team: u8, idx: usize) -> bool {
        self.entities.get(idx).is_some()
            && self.entities.hp(idx) > 0.
            && self.has_cast_lock(team, idx, false)
    }

    fn has_cast_lock(&self, team: u8, idx: usize, tracking: bool) -> bool {
        self.entities[idx].team == team
            || (!self.is_untargetable(idx) && (tracking || self.visible_index(team, idx)))
    }

    /// A tracked actor can leave range or vision during windup, but a
    /// dead, untargetable or wrong-team recipient still cancels the cast.
    pub(crate) fn check_kit_target(
        &self,
        i: usize,
        target: CastTarget,
        targeting: CastTargeting,
        range: f32,
        check: KitCheck,
    ) -> Result<(), &'static str> {
        use CastTargeting::*;
        const CENTER_ALLOWANCE: f32 = 0.75;
        let (point, allowance) = match target {
            CastTarget::Entity(id) => {
                let j = self.index(id).ok_or("unknown target")?;
                let caster = &self.entities[i];
                let recipient = &self.entities[j];
                let ally = caster.team == recipient.team;
                let dead = self.entities.hp(j) <= 0.;
                if !self.has_cast_lock(caster.team, j, check.tracks_actor()) {
                    return Err("invalid target");
                }
                if !targeting.accepts_kind(recipient.kind) {
                    return Err("invalid hero target");
                }
                match targeting {
                    TargetEnemy | TargetEnemyHero if ally || dead => return Err("invalid target"),
                    TargetAlly | TargetAllyOrSelf if !ally || dead => {
                        return Err("invalid ally target");
                    }
                    TargetAlly if j == i => return Err("cannot target self"),
                    TargetAnyHero if dead => return Err("invalid hero target"),
                    _ if dead => return Err("invalid target"),
                    _ => {}
                }
                if check.tracks_actor() {
                    return Ok(());
                }
                let allowance = check
                    .policy
                    .aim
                    .actor_edges(self, i, j)
                    .unwrap_or(CENTER_ALLOWANCE);
                (self.entities.position(j), allowance)
            }
            CastTarget::SelfCast => {
                return match targeting {
                    TargetEnemy | TargetEnemyHero => Err("target required"),
                    TargetAlly => Err("ally target required"),
                    GroundPoint => Err("point target required"),
                    Directional => Err("direction target required"),
                    InstantSelf | TargetAllyOrSelf | TargetAnyHero | TargetLocationOrEntity => {
                        Ok(())
                    }
                };
            }
            CastTarget::Point(p) => match targeting {
                TargetEnemy | TargetEnemyHero => return Err("target required"),
                TargetAlly => return Err("ally target required"),
                TargetAnyHero => return Err("hero target required"),
                Directional => return Ok(()),
                GroundPoint | TargetLocationOrEntity | TargetAllyOrSelf | InstantSelf => {
                    (p, CENTER_ALLOWANCE)
                }
            },
        };
        if range < 180.
            && self.entities.position(i).dist(point) > range + allowance + check.range_leeway()
        {
            return Err("cast out of range");
        }
        Ok(())
    }

    pub(crate) fn kit_aim_radius(&self, i: usize, slot: AbilitySlot) -> Option<f32> {
        self.cast_policy(self.entities[i].type_id, slot)
            .aim
            .radius(self, i)
    }

    /// Scoring an actor-locked ability uses the same edge-to-edge reach
    /// as admission. Leave point and directional projection radii unchanged.
    pub(crate) fn bot_cast_reach(&self, i: usize, slot: AbilitySlot, j: usize, range: f32) -> f32 {
        let aim = self.cast_policy(self.entities[i].type_id, slot).aim;
        range + aim.actor_edges(self, i, j).unwrap_or_default()
    }

    /// The bot has no elevation input. Its catalog play and simulation both
    /// use the horizontal section of the same sphere. Reuse the range the
    /// classifier already resolved for the current rank, form and talent.
    pub(crate) fn project_bot_target(
        &self,
        i: usize,
        slot: AbilitySlot,
        target: CastTarget,
        range: f32,
    ) -> CastTarget {
        if self.is_aral_lane()
            && let CastTarget::Point(p) = target
        {
            let aim = self
                .cast_policy(self.entities[i].type_id, slot)
                .aim
                .resolve(self, i);
            if matches!(aim, AimPolicy::Sphere { .. } | AimPolicy::Impale) {
                let origin = self.entities.position(i);
                let [x, _, y] = aim.project([origin.x, 0., origin.y], [p.x, 0., p.y], range, true);
                return CastTarget::Point(Position { x, y });
            }
        }
        target
    }

    /// Return the canonical [X, elevation, Z] for both simulation and reply.
    /// Omit the origin height for input that supplied only two coordinates.
    pub fn project_cast_point(
        &self,
        actor: u32,
        slot: AbilitySlot,
        origin_height: Option<f32>,
        target: [f32; 3],
    ) -> Option<[f32; 3]> {
        if !target.iter().all(|x| x.is_finite()) || origin_height.is_some_and(|h| !h.is_finite()) {
            return None;
        }
        // Check the raw A001 lane bounds before shortening a point. A distant
        // request outside the map must not turn into a valid short cast. This
        // is the broad phase only. A projectile can be aimed through terrain.
        if self.is_aral_lane()
            && !self.layout.walkable(Position {
                x: target[0],
                y: target[2],
            })
        {
            return None;
        }
        let i = self.index(actor)?;
        let mut policy = self.cast_policy(self.entities[i].type_id, slot);
        policy.aim = policy.aim.resolve(self, i);
        let p = self.entities.position(i);
        let origin = [p.x, origin_height.unwrap_or_default(), p.y];
        let range = self.range_for_policy(i, slot, policy)?;
        Some(
            policy
                .aim
                .project(origin, target, range, origin_height.is_some()),
        )
    }
}
