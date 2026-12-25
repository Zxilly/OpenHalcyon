//! The 10 Hz attack clock and the payload that survives a windup.
//! Preserve the release tick for damage attribution. Launch sets the
//! flight deadline and is the first point at which a missile exists.

use super::{HeroWindup, SpellEffect};
use crate::combat::{Area, Flight, YlvaCharge};
use crate::ecs::world::basic_attack_travel_ticks;
use crate::{
    CastProjectile, CastTarget, CombatEvent, DamageSchool, Event, Kind, ProjectileEnd,
    ProjectileId, Room, TICK_HZ,
};
use halcyon_data::EntityTemplate;
use serde::Serialize;

const SAMPLE_HZ: u64 = 10;
const SAMPLE: u64 = TICK_HZ / SAMPLE_HZ;

pub(in crate::combat) enum Phase {
    BeforeUpdate,
    AfterUpdate,
}

impl Phase {
    pub(in crate::combat) fn delay(self, seconds: f32, speed: f32) -> u64 {
        let samples = (seconds * SAMPLE_HZ as f32 / speed) as u64;
        match self {
            Self::BeforeUpdate => samples.saturating_sub(1) * SAMPLE,
            Self::AfterUpdate => samples * SAMPLE,
        }
    }
}

impl Room<'_> {
    pub(crate) fn weapon_speed(&self, actor: usize) -> f32 {
        self.attack_cadence(actor, self.kit_bonus_stats(actor).attack_speed, 0.)
            .speed
    }

    /// Timed ARAL 04 #5794 and #6616 both have a stop. Only the latter
    /// precedes the resource update. Approximate that phase by arrival
    /// from a pursuit of this target, never by a free walk or knockback.
    pub(super) fn weapon_delay(
        &self,
        source: usize,
        target: u32,
        cadence: crate::ecs::cadence::Cadence,
    ) -> u64 {
        let phase = if self
            .entities
            .movement_step(source, self.tick.saturating_sub(1))
            .is_some_and(|(_, followed)| followed == Some(target))
        {
            Phase::BeforeUpdate
        } else {
            Phase::AfterUpdate
        };
        phase.delay(cadence.attack_delay, cadence.speed)
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Split {
    pub id: ProjectileId,
    pub target: u32,
    pub weapon: f32,
}

impl Split {
    pub(crate) fn cast(self) -> CastProjectile {
        CastProjectile {
            id: self.id,
            target: CastTarget::Entity(self.target),
        }
    }

    fn cancel(self, source: u32, events: &mut Vec<Event>) {
        events.push(
            CombatEvent::ProjectileEnded {
                projectile: self.id,
                source,
                target: Some(self.target),
                position: None,
                reason: ProjectileEnd::CancelledBeforeLaunch,
            }
            .into(),
        );
    }

    pub(super) fn fire(
        self,
        world: &mut Room<'_>,
        shooter: usize,
        release_tick: u64,
        events: &mut Vec<Event>,
    ) -> Option<CastProjectile> {
        let actor = &world.entities[shooter];
        let Some(victim) = world.index(self.target).filter(|&v| {
            world.entities.hp(v) > 0.
                && world.entities[v].team != actor.team
                && !world.is_untargetable(v)
        }) else {
            self.cancel(actor.id, events);
            return None;
        };
        let distance = world
            .entities
            .position(shooter)
            .dist(world.entities.position(victim));
        let due = world.tick + basic_attack_travel_ticks(distance).max(1);
        let split = SpellEffect::ringo_split(due, actor.id, actor.team, self.target, self.weapon)
            .with_basic_projectile_release(release_tick)
            .launched(self.id, self.target);
        world.entities.spawn_spell(split);
        Some(self.cast())
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) enum Payload {
    Single,
    Ringo {
        split: Option<Split>,
        double_down: Option<u32>,
    },
    Charge(YlvaCharge),
}

/// Select the secondary before assigning the primary ID, but publish
/// the variant only after the attack. A charge may close a recast at
/// this point. The resulting payload survives until the muzzle.
pub(crate) enum WeaponPlay {
    Ordinary,
    Ringo {
        twirling: bool,
        split: Option<Split>,
        double_down: Option<u32>,
    },
    Ylva,
}

impl WeaponPlay {
    pub(crate) fn prepare(
        world: &mut Room<'_>,
        source: usize,
        target: usize,
        weapon: f32,
        events: &mut Vec<Event>,
    ) -> Self {
        use halcyon_data::EntityTemplate as Hero;
        match Hero::from_raw(world.entities[source].type_id) {
            Some(Hero::Ringo) if world.is_aral_lane() => {
                let status = world.entities.status(source);
                let double_down = status.double_down;
                let twirling = (world.abilities.ringo_b.is_some()
                    && status.twirl_rank.is_some()
                    && status.haste_until > world.tick)
                    || world.entities.hero_kit(source).is_some_and(|kit| {
                        kit.marks
                            .get(&crate::heroes::engine::marks::TWIRLING_SILVER)
                            .is_some_and(|state| state.until > world.tick)
                    });
                let split = if twirling && world.hero_kit_enabled() {
                    crate::heroes::kits::ringo_split_shot(
                        &mut crate::heroes::engine::HeroKitContext::new(world, events, source),
                        target,
                        weapon,
                    )
                } else {
                    None
                };
                Self::Ringo {
                    twirling,
                    split,
                    double_down,
                }
            }
            Some(Hero::Ylva) if world.hero_kit_enabled() => Self::Ylva,
            _ => Self::Ordinary,
        }
    }

    pub(crate) fn reserves_grant(&self) -> bool {
        matches!(
            self,
            Self::Ringo {
                double_down: Some(_),
                ..
            }
        )
    }

    pub(crate) fn publish(
        self,
        world: &mut Room<'_>,
        source: usize,
        projectile: ProjectileId,
        critical: bool,
        bonus_crystal: f32,
        events: &mut Vec<Event>,
    ) -> Payload {
        match self {
            Self::Ordinary => Payload::Single,
            Self::Ringo {
                twirling,
                split,
                double_down,
            } => {
                events.push(
                    crate::HeroAbilityEvent::RingoBasicShot {
                        source: world.entities[source].id,
                        projectile,
                        critical,
                        twirling,
                        double_down,
                        split: split.map(Split::cast),
                    }
                    .into(),
                );
                Payload::Ringo { split, double_down }
            }
            Self::Ylva => crate::heroes::kits::ylva_release_charge(
                &mut crate::heroes::engine::HeroKitContext::new(world, events, source),
                projectile,
                bonus_crystal,
            )
            .map_or(Payload::Single, Payload::Charge),
        }
    }
}

impl Payload {
    pub(crate) fn charge(self) -> Option<YlvaCharge> {
        match self {
            Self::Charge(charge) => Some(charge),
            _ => None,
        }
    }

    /// Charge Shot carries its bonus in the homing shot. The five full
    /// charges (selector 9) fire in the play frame. Partial charges span
    /// zero or one resource update.
    pub(crate) fn load(self, windup: HeroWindup, delay: u64) -> (HeroWindup, u64) {
        match windup {
            HeroWindup::Weapon(_) => (
                HeroWindup::Weapon(self),
                if self.charge().is_some() { 0 } else { delay },
            ),
            _ => (windup, delay),
        }
    }
}

/// One delayed attack owns its presentation ID and payload until it
/// either cancels or transfers them to a flight. Only ordinary weapons
/// can still fire after the target is gone.
#[derive(Clone, Copy, Debug, Serialize)]
pub(in crate::combat) struct Reservation {
    pub id: ProjectileId,
    pub target: u32,
    pub school: DamageSchool,
    pub projectile: HeroWindup,
    pub basic: bool,
    pub bonus_crystal: f32,
}

impl Reservation {
    pub(in crate::combat) fn interruptible(self) -> bool {
        matches!(self.projectile, HeroWindup::Weapon(_))
    }

    pub(in crate::combat) fn cancel(self, source: u32, events: &mut Vec<Event>) {
        if let HeroWindup::Weapon(Payload::Ringo {
            split: Some(secondary),
            ..
        }) = self.projectile
        {
            secondary.cancel(source, events);
        }
    }
}

impl SpellEffect {
    pub(crate) fn start_hero_windup(
        mut self,
        world: &mut Room<'_>,
        source: usize,
        events: &mut Vec<Event>,
    ) {
        let Area::HeroWindup(attack) = self.area else {
            unreachable!("a windup must own a reserved attack")
        };
        self.reserve_attempt(world, source);
        if attack.projectile.blitz_order() {
            world.entities.spawn_blitz_ranged_windup(self);
        } else if self.due > world.tick || self.resolve_effect(world, events) {
            world.entities.spawn_spell(self);
        }
    }

    pub(in crate::combat) fn advance_hero_windup(
        &mut self,
        attack: Reservation,
        world: &mut Room<'_>,
        events: &mut Vec<Event>,
    ) -> bool {
        let Reservation {
            id,
            target,
            school,
            projectile,
            basic,
            bonus_crystal,
        } = attack;
        if attack.interruptible() && self.basic_windup_interrupted(world, target) {
            self.cancel_windup(world, events);
            return false;
        }
        if self.due > world.tick {
            return true;
        }
        let Some(source) = world.index(self.src).filter(|&i| world.entities.hp(i) > 0.) else {
            self.cancel_windup(world, events);
            return false;
        };
        let victim = world.index(target);
        let live = victim.filter(|&i| world.entities.hp(i) > 0.);
        if !attack.interruptible() && live.is_none() {
            self.cancel_windup(world, events);
            return false;
        }
        let caine_weapon = matches!(projectile, HeroWindup::Weapon(_))
            && world.hero_kit_enabled()
            && world.entities[source].type_id == EntityTemplate::Caine.as_raw();
        if caine_weapon
            && !crate::heroes::kits::caine::has_ammo(
                &mut crate::heroes::engine::HeroKitContext::new(world, events, source),
            )
        {
            self.cancel_windup(world, events);
            return false;
        }
        self.retire_attempt(world);
        let release_tick = self
            .basic_projectile_release_tick
            .expect("reserved release");
        *self = self.launched(id, target);
        let Some(victim) = live else {
            // ARAL 04 #4426, #4445, #4460. A defeated minion can
            // already be absent. Issue the muzzle, settle the primary
            // now and leave the split projectile to its own target.
            let launch = projectile.fire(world, source, target, id, release_tick, events);
            events.push(launch.into());
            if caine_weapon {
                crate::heroes::kits::caine::fire(&mut crate::heroes::engine::HeroKitContext::new(
                    world, events, source,
                ));
            }
            self.projectile.expect("launched weapon").end(
                world,
                self.src,
                victim.map(|i| world.entities.position(i)),
                ProjectileEnd::TargetLost,
                events,
            );
            return false;
        };
        let origin = world.entities.position(source);
        let aim = world.entities.position(victim);
        self.due = world.tick + projectile.travel(origin.dist(aim)).max(1);
        self.area = if basic {
            Area::BasicTarget(target, school)
        } else {
            Area::Target(target, school)
        };
        if matches!(projectile, HeroWindup::Baron)
            && world.is_5v5_enabled()
            && world.entities[victim].kind == Kind::Minion
            && let Some(shot) = &mut self.projectile
        {
            shot.flight = Flight::RiseRocket { aim };
        }
        if bonus_crystal > 0. {
            let impact = if basic {
                Self::item_impact
            } else {
                Self::impact
            };
            world.entities.spawn_spell(
                impact(
                    self.due,
                    self.src,
                    self.team,
                    target,
                    bonus_crystal,
                    DamageSchool::Crystal,
                )
                .bonus_payload(id, target),
            );
        }
        if let HeroWindup::Weapon(Payload::Charge(charge)) = projectile {
            *self = self.with_ylva_charge(origin, charge);
            self.due = world.tick + 1;
        }
        let launch = projectile.fire(world, source, target, id, release_tick, events);
        events.push(launch.into());
        if caine_weapon {
            crate::heroes::kits::caine::fire(&mut crate::heroes::engine::HeroKitContext::new(
                world, events, source,
            ));
        }
        true
    }
}
