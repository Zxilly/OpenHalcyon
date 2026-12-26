//! Presentation for a released projectile. A visual can finish on the
//! client even though its simulated flight still has an authoritative end.
//! Selection is independent of recipient, slot, or connection generation.
use super::{AbilityWireState, ProjectileAudience};
use super::{
    BARON_A_PROJ_DEF, GLAIVE_A_PROJ_DEF, Position, ProjectileScope, World, celeste, karas, magnus,
    packets, skaarf, vox,
};
use halcyon_data::fnv1a_32_const as hash;
use halcyon_sim::{ProjectileDefinition as Shot, ProjectileId, ProjectileLaunchKind as Launch};

/// One owner per in-flight simulation identity. A per-view point shot
/// remembers only its wire ID here. Each recipient keeps its own launch
/// witness. A shared shot keeps the original audience and muzzle instead.
#[derive(Clone, Debug)]
pub(super) struct Active {
    source: u32,
    pub(super) wire_id: u32,
    route: Route,
}

#[derive(Clone, Debug)]
enum Route {
    Point,
    Shared(Shared),
}

#[derive(Clone, Debug)]
pub(super) struct Shared {
    pub(super) audience: ProjectileAudience,
    pub(super) origin: Position,
    pub(super) finish: Finish,
}

impl AbilityWireState {
    pub(super) fn track_projectile(
        &mut self,
        id: ProjectileId,
        source: u32,
        finish: Option<Finish>,
        wire_id: u32,
        origin: Position,
        audience: ProjectileAudience,
    ) {
        if let Some(finish) = finish {
            self.active_projectiles.insert(
                id,
                Active {
                    source,
                    wire_id,
                    route: Route::Shared(Shared {
                        origin,
                        finish,
                        audience,
                    }),
                },
            );
        }
    }

    pub(super) fn track_point(&mut self, id: ProjectileId, source: u32, wire_id: u32) {
        self.active_projectiles.insert(
            id,
            Active {
                source,
                wire_id,
                route: Route::Point,
            },
        );
    }

    pub(super) fn launched(&self, id: ProjectileId, source: u32) -> bool {
        self.active_projectiles
            .get(&id)
            .is_some_and(|flight| flight.source == source)
    }

    /// A wrong source or a pass that does not own the stop leaves the
    /// whole entry intact. A claimed stop is consumed even on a miss.
    fn take_when(
        &mut self,
        id: ProjectileId,
        source: u32,
        claims: impl FnOnce(&Route) -> bool,
    ) -> Option<Active> {
        use std::collections::hash_map::Entry;
        let Entry::Occupied(entry) = self.active_projectiles.entry(id) else {
            return None;
        };
        let flight = entry.get();
        (flight.source == source && claims(&flight.route)).then(|| entry.remove())
    }

    pub(super) fn take_point(&mut self, id: ProjectileId, source: u32) -> Option<u32> {
        self.take_when(id, source, |route| matches!(route, Route::Point))
            .map(|active| active.wire_id)
    }

    pub(super) fn take_shared(
        &mut self,
        id: ProjectileId,
        source: u32,
        at: EndAt,
    ) -> Option<(u32, Shared)> {
        let Active {
            wire_id,
            route: Route::Shared(shared),
            ..
        } = self.take_when(id, source, |route| match route {
            Route::Point => false,
            Route::Shared(shot) => match at {
                // Solar Storm anchors each comet to its final true-sight
                // marker in the late pass, even when the contact is known.
                EndAt::Contact => shot.finish != Finish::CelesteTrail,
                EndAt::Cleanup => true,
            },
        })?
        else {
            return None;
        };
        Some((wire_id, shared))
    }
}

pub(super) enum EndAt {
    Contact,
    Cleanup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Finish {
    Standard,
    PrimeDirective,
    AcesHigh,
    Afterburn,
    Returning,
    Spitfire,
    CelesteTrail,
    MagnusMissile,
    MagnusBinding,
    KarasDust,
}

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Heading,
    Aim,
    Motion,
    Directed,
    Shockwave,
    Barrage,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Placement {
    #[default]
    Launch,
    AfterContact,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Cue {
    None,
    Dust,
    Reveal,
}

pub(super) struct Policy {
    pub(super) muzzle: u32,
    pub(super) facing: Direction,
    pub(super) finish: Option<Finish>,
    pub(super) placement: Placement,
    pub(super) cue: Cue,
    tracked_parameter: f32,
}

impl Policy {
    /// Fold uses the same scheduled blades as ARAL, without its reveal
    /// sequence. Gust flies to range and Dust stops at its first contact.
    pub(super) fn fold_wind(&mut self, definition: Option<Shot>) {
        match definition {
            Some(Shot::KarasGust) => {
                self.facing = Direction::Aim;
                self.finish = None;
            }
            Some(Shot::KarasDustBlade | Shot::KarasDustBurst) => {
                self.facing = Direction::Heading;
                self.finish = Some(Finish::KarasDust);
            }
            _ => {}
        }
    }

    pub(super) fn resolve(
        scope: ProjectileScope,
        definition: Option<Shot>,
        operand: u16,
        origin: Option<u32>,
        launch: Launch,
        fallback: u32,
        returning: bool,
    ) -> Option<Self> {
        use Shot::*;
        let aral = scope == ProjectileScope::Aral;
        let center = hash("CenterBody");
        let right = hash("BasicAttack_RightHand");
        let muzzle = match definition {
            _ if origin.is_some() => center,
            Some(RingoHellfire) if aral => hash("Projectile_HeartOfTheMatter_Mouth"),
            Some(GwenAcesHigh) if aral => hash("C"),
            Some(VoxSonicZoom | VoxInitialWave) if aral => right,
            Some(CelesteLeadStar | CelesteTrailStar) => {
                let Launch::SolarStorm { lane, .. } = launch else {
                    return None;
                };
                celeste::muzzle(lane)
            }
            Some(SawMadCannon) => hash("GunMuzzleTip_Attack"),
            Some(KineticTracer) => hash("Aemit"),
            Some(SilvernailDoubleShot | AdagioEmpoweredBolt) => right,
            Some(YlvaChargingShot) => {
                halcyon_data::YlvaAttack::Charging
                    .projectile()
                    .muzzle_primary
            }
            Some(YlvaChargedShot) => {
                halcyon_data::YlvaAttack::Charged
                    .projectile()
                    .muzzle_primary
            }
            Some(KrulHellrazor) => hash("ThrowSword"),
            Some(PhinnForcedAccord) => hash("C_Hook_Start"),
            Some(YatesWolfHands) => hash("HookLocator"),
            Some(BaptisteFearsomeShade) => hash("ZombieForwardLeft"),
            Some(
                BaptisteSoulFragment
                | CatherineReflectShot
                | ChurnwalkerChainHook
                | YatesWolfHandsReturn
                | ShinFireShot
                | ShinFireShotEmpowered,
            ) => center,
            _ => fallback,
        };
        let facing = match definition {
            Some(
                VoxInitialWave | MagnusMysticMissile | MagnusBinding | KarasGust | GwenAcesHigh,
            ) if aral => Direction::Aim,
            Some(AlphaPrimeDirective | KarasDustBlade | KarasDustBurst) if aral => {
                Direction::Heading
            }
            Some(VoxShockwave) if aral => Direction::Shockwave,
            Some(SkyeForwardBarrage) => Direction::Barrage,
            _ if skaarf::fireball(operand) => Direction::Motion,
            _ => Direction::Directed,
        };
        let placement = match (aral, origin, definition) {
            (
                true,
                Some(_),
                Some(RingoHellfire | MagnusSecondaryMissile | VoxResonance | VoxResonanceSilent),
            ) => Placement::AfterContact,
            _ => Placement::Launch,
        };
        let cue = match (aral, definition) {
            (true, Some(RingoHellfire)) if origin.is_none() => Cue::Reveal,
            (true, Some(KarasDustBlade | KarasDustBurst)) => Cue::Dust,
            _ => Cue::None,
        };
        let finish = Finish::select(
            aral,
            operand,
            returning || definition == Some(KrulHellrazor),
        );
        // 04 #25195, #38319 and #96699 carry 1 on the continuation.
        // Vox and Magnus use zero in 06 #4635, #4654 and #5184.
        let tracked_parameter =
            if placement == Placement::AfterContact && definition == Some(RingoHellfire) {
                1.
            } else {
                0.
            };
        Some(Self {
            muzzle,
            facing,
            finish,
            placement,
            cue,
            tracked_parameter,
        })
    }

    pub(super) fn tracked_parameter(&self) -> f32 {
        self.tracked_parameter
    }
}

impl Finish {
    /// Select the terminal behavior for both profile and simulation launches.
    /// Unknown operands retain the profile's normal or returning lifetime.
    pub(super) fn select(aral: bool, operand: u16, returning: bool) -> Option<Self> {
        use Shot::*;
        let is = |shot: Shot| operand == shot as u16;
        // c65272bb: 12 Mortars. ARAL 06: 8 soul returns. ARAL 08:
        // 383 Skye A arrows and 18 B missiles. No explicit stop.
        if operand == BARON_A_PROJ_DEF
            || is(CelesteLeadStar)
            || is(SkyeForwardBarrage)
            || is(SkyeSuriStrike)
            || is(BaptisteSoulFragment)
        {
            return None;
        }
        if aral {
            if is(AlphaPrimeDirective) {
                return Some(Self::PrimeDirective);
            }
            if is(GwenAcesHigh) {
                return Some(Self::AcesHigh);
            }
            // 02/04: all 40 Achilles Shots and all 12 legs of Hellfire.
            if is(RingoAchilles)
                || is(RingoHellfire)
                || is(KarasGust)
                || is(MagnusSecondaryMissile)
                || vox::client_finishes(operand)
            {
                return None;
            }
            if is(MagnusMysticMissile) {
                return Some(Self::MagnusMissile);
            }
            if is(MagnusBinding) {
                return Some(Self::MagnusBinding);
            }
            if is(KarasDustBlade) || is(KarasDustBurst) {
                return Some(Self::KarasDust);
            }
        }
        Some(if operand == GLAIVE_A_PROJ_DEF {
            Self::Afterburn
        } else if is(CelesteTrailStar) {
            Self::CelesteTrail
        } else if skaarf::fireball(operand) {
            Self::Spitfire
        } else if returning {
            Self::Returning
        } else {
            Self::Standard
        })
    }

    pub(super) fn message(
        self,
        world: &World,
        wire: u32,
        origin: Position,
        end: Option<Position>,
        hit: bool,
    ) -> Option<crate::Message> {
        use Finish::*;
        if !hit
            && matches!(
                self,
                PrimeDirective | AcesHigh | Spitfire | CelesteTrail | MagnusMissile | KarasDust
            )
        {
            return None;
        }
        let position = end.unwrap_or(origin);
        let height = match self {
            // ARAL 00 #10506..100527, nine identical altitude offsets.
            PrimeDirective => {
                crate::replication::messages::movement_point(world, origin)[1] + 0.0675
            }
            // 08 #21230 and #21360. The crystal contact #42330 has no 0410.
            AcesHigh => crate::replication::messages::movement_point(world, origin)[1] + 1.89,
            Spitfire => skaarf::flight_height(world, origin),
            CelesteTrail => celeste::flight_height(world, origin),
            KarasDust => karas::dust_height(world, origin),
            MagnusMissile | MagnusBinding => magnus::flight_height(world, origin),
            Afterburn => crate::replication::messages::movement_point(world, position)[1],
            Standard | Returning => packets::LAUNCH_Y,
        };
        let flag = u8::from(!matches!(self, Returning | Afterburn | MagnusBinding));
        packets::detonate_projectile(wire, position, height, flag)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_owning_route_and_source_can_consume_a_stop() {
        let mut state = AbilityWireState::default();
        let id = ProjectileId::Hero(17);
        state.track_point(id, 2, 40);
        for phase in [EndAt::Contact, EndAt::Cleanup] {
            assert!(state.take_shared(id, 2, phase).is_none());
        }
        assert_eq!(state.take_point(id, 3), None);
        assert_eq!(state.take_point(id, 2), Some(40));
        assert_eq!(state.take_point(id, 2), None);
        for finish in [Finish::Standard, Finish::CelesteTrail] {
            state.track_projectile(
                id,
                3,
                Some(finish),
                41,
                Position { x: 2., y: 3. },
                ProjectileAudience(vec![(1, 8)]),
            );
            assert_eq!(state.take_point(id, 3), None);
            assert!(state.take_shared(id, 2, EndAt::Cleanup).is_none());
            let contact = state.take_shared(id, 3, EndAt::Contact);
            assert_eq!(contact.is_some(), finish != Finish::CelesteTrail);
            let (wire, shot) = contact
                .or_else(|| state.take_shared(id, 3, EndAt::Cleanup))
                .unwrap();
            assert_eq!((wire, shot.finish), (41, finish));
            assert_eq!(shot.audience.0, [(1, 8)]);
            assert!(state.take_shared(id, 3, EndAt::Cleanup).is_none());
        }
    }
}
