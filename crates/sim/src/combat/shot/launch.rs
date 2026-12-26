//! Ranged basics have one turn at which the projectile is committed.
//! Lyra owns two missiles. Other windups transfer one attack and all
//! of its attached damage to the launch tick.
use super::Payload;
use crate::ecs::world::{BASIC_ATTACK_WINDUP_TICKS, basic_attack_travel_ticks};
use crate::{CombatEvent, Event, Kind, ProjectileId, Room, TICK_HZ};
use halcyon_data::EntityTemplate as Hero;
use serde::Serialize;

#[derive(Clone, Copy)]
pub(crate) enum Launch {
    OnPlay,
    PrincipleArcanum,
    Windup(HeroWindup),
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) enum HeroWindup {
    Weapon(Payload),
    Gwen { charged: bool },
    Baron,
    Kestrel,
    Ringo,
}

/// How a ranged hero's Attack ID reaches observers. An ordinary
/// weapon retains the release's profile until BasicProjectile. Kits
/// with their own launch events supply their profile at that point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BasicLaunch {
    OnPlay,
    Reserved,
    Separate,
}

impl Room<'_> {
    pub fn basic_launch(&self, source: usize) -> Option<BasicLaunch> {
        if self.entities.get(source)?.kind != Kind::Hero {
            return None;
        }
        Some(match self.ranged_launch(source) {
            Launch::OnPlay => BasicLaunch::OnPlay,
            Launch::Windup(HeroWindup::Weapon(_)) => BasicLaunch::Reserved,
            Launch::PrincipleArcanum | Launch::Windup(_) => BasicLaunch::Separate,
        })
    }

    pub(crate) fn ranged_launch(&self, source: usize) -> Launch {
        let hero = self.entities[source].type_id;
        let windup = if hero == Hero::Lyra.as_raw() {
            return Launch::PrincipleArcanum;
        } else if hero == Hero::Baron.as_raw() && self.uses_baron_rocket_impact() {
            HeroWindup::Baron
        } else if hero == Hero::Gwen.as_raw() && self.uses_deferred_gwen_projectile() {
            let charged = self
                .entities
                .hero_kit(source)
                .is_none_or(|k| self.tick >= k.timers[0]);
            HeroWindup::Gwen { charged }
        } else if hero == Hero::Kestrel.as_raw() && self.uses_standard_blitz_basic_attack_phases() {
            HeroWindup::Kestrel
        } else if hero == Hero::Ringo.as_raw() && self.uses_standard_blitz_basic_attack_phases() {
            HeroWindup::Ringo
        } else if self.is_aral_lane()
            && self.entities[source].kind == Kind::Hero
            && matches!(
                Hero::from_raw(hero),
                Some(
                    Hero::Caine
                        | Hero::Celeste
                        | Hero::Gwen
                        | Hero::Idris
                        | Hero::Ishtar
                        | Hero::Kestrel
                        | Hero::Magnus
                        | Hero::Malene
                        | Hero::Ringo
                        | Hero::Saw
                        | Hero::Skaarf
                        | Hero::Skye
                        | Hero::Vox
                        | Hero::Ylva
                )
            )
        {
            // ARAL 00/01/02/04/06/07/08. The measured Karas cadence
            // is different. Lyra has two interruptible releases above.
            HeroWindup::Weapon(Payload::Single)
        } else if self.entities[source].kind == Kind::Hero
            && match Hero::from_raw(hero) {
                Some(Hero::Ishtar) => self.halcyon_fold_state().is_some() || self.is_5v5_enabled(),
                // Spitfire and Mystic Missile may still be in flight when
                // the next Fold attack plays. Reserve its weapon separately.
                Some(Hero::Magnus | Hero::Skaarf) if self.halcyon_fold_state().is_some() => true,
                // Rise d8f6ff75 at 949.50s: Wait for It hits on the
                // attack play. Vox's weapon still has its own windup.
                // Magnus and Celeste have the same spell overlap. Caine's
                // final round starts the reload sprint only at bullet release.
                // Without hero kits the attack itself still owns the launch.
                Some(Hero::Vox | Hero::Magnus | Hero::Celeste | Hero::Caine | Hero::Kinetic) => {
                    self.is_5v5_enabled() && self.hero_kit_enabled()
                }
                Some(Hero::Silvernail) => self.uses_standard_blitz_basic_attack_phases(),
                Some(Hero::Kestrel) => self.halcyon_fold_state().is_some(),
                _ => false,
            }
        {
            // Shadow Razor can hit as the next basic starts (Rise 77f2eff5,
            // 908.50s). Keep that sweep independent of the weapon's flight.
            HeroWindup::Weapon(Payload::Single)
        } else {
            return Launch::OnPlay;
        };
        Launch::Windup(windup)
    }
}

impl HeroWindup {
    /// Simultaneous gun and bow attacks in Standard Blitz use descending
    /// actor order. A rocket keeps its place in the normal cast queue.
    pub(crate) fn blitz_order(self) -> bool {
        match self {
            Self::Gwen { .. } | Self::Ringo | Self::Kestrel => true,
            Self::Baron | Self::Weapon(_) => false,
        }
    }

    pub(crate) fn delay(
        self,
        room: &Room<'_>,
        source: usize,
        target: u32,
        volley: bool,
        swing_ticks: u64,
        cadence: crate::ecs::cadence::Cadence,
    ) -> u64 {
        match self {
            Self::Weapon(_) => room.weapon_delay(source, target, cadence),
            // The charged shot reaches the muzzle two ticks earlier.
            Self::Gwen { charged: true } => 2,
            Self::Gwen { charged: false } => 4,
            Self::Ringo | Self::Kestrel => swing_ticks,
            Self::Baron if volley => 2,
            // Solo c65272bb, 20 tracked shots. Median 0415 to 040D is 0.410 s.
            Self::Baron if room.is_5v5_enabled() => 8,
            Self::Baron => {
                let clock = room.entities.combat_clock(source);
                // Stock openings cluster around 0.30s (one 0.20s), repeated
                // rockets against the same target near 0.40s.
                if clock.next_attack != 0
                    && clock.baron_followup_target == Some(target)
                    && room.tick <= clock.next_attack + BASIC_ATTACK_WINDUP_TICKS
                {
                    8
                } else {
                    6
                }
            }
        }
    }

    pub(in crate::combat) fn travel(self, distance: f32) -> u64 {
        match self {
            // Estimates from five units in four ticks. Gwen also has a
            // 6.69-unit witness at six ticks. Edge vs center is unresolved.
            Self::Gwen { .. } | Self::Ringo => (distance * TICK_HZ as f32 / 25.).ceil() as u64,
            Self::Baron | Self::Weapon(_) => basic_attack_travel_ticks(distance),
            // Stock Kestrel travels three world units in two simulation ticks.
            Self::Kestrel => (distance * TICK_HZ as f32 / 30.).ceil() as u64,
        }
    }

    pub(in crate::combat) fn fire(
        self,
        world: &mut Room<'_>,
        shooter: usize,
        target: u32,
        id: ProjectileId,
        release_tick: u64,
        events: &mut Vec<Event>,
    ) -> CombatEvent {
        let source = world.entities[shooter].id;
        let projectile = Some(id);
        match self {
            Self::Weapon(payload) => CombatEvent::BasicProjectile {
                projectile: id,
                source,
                target,
                release_tick,
                secondary: match payload {
                    Payload::Ringo { split, double_down } => {
                        // 02 #21684 and #21761 keep the grant. Only #21799
                        // reaches the muzzle at #21815 and consumes it.
                        if let Some(instance) = double_down
                            && world.entities.status(shooter).double_down == Some(instance)
                        {
                            world.entities.status_mut(shooter).double_down = None;
                            events.push(
                                crate::HeroAbilityEvent::DoubleDown {
                                    source,
                                    instance,
                                    attack_target: Some(target),
                                }
                                .into(),
                            );
                        }
                        split.and_then(|extra| extra.fire(world, shooter, release_tick, events))
                    }
                    Payload::Single | Payload::Charge(_) => None,
                },
            },
            Self::Gwen { charged } => {
                // Stock Buff_Gwen_PerkTimer starts at the muzzle. Level-nine
                // equipment controls give 1.4s divided by total attack speed.
                let speed = world.entities.view(shooter).replicated_stats().attack_speed;
                let seconds = 1.4 / speed.max(0.05);
                let ready = world.tick + (seconds * TICK_HZ as f32).ceil() as u64;
                world.entities.hero_kit_or_insert(shooter).timers[0] = ready;
                CombatEvent::GwenProjectile {
                    projectile,
                    source,
                    target,
                    charged,
                    release_tick,
                    perk_recharge_seconds: Some(seconds),
                }
            }
            Self::Ringo => CombatEvent::RingoProjectile {
                projectile,
                source,
                target,
                release_tick,
            },
            Self::Kestrel => CombatEvent::KestrelProjectile {
                projectile,
                source,
                target,
                release_tick,
            },
            Self::Baron => CombatEvent::BaronProjectile {
                projectile,
                source,
                target,
                release_tick,
            },
        }
    }
}
