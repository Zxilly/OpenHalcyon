//! Preserve the presentation chosen at play. A network ID and visibility
//! belong only to a launch. Keeping a reservation across ticks also keeps
//! alternating hands and one-shot replacements independent of later casts.
use super::super::npc_attack::{Appearance, Profile};
use super::*;
use halcyon_sim::BasicLaunch;
use halcyon_sim::{CastProjectile, ProjectileId};

#[derive(Default)]
pub(crate) struct Reservations(Vec<Pending>);

#[derive(Clone, Copy)]
struct Pending {
    projectile: ProjectileId,
    source: u32,
    target: u32,
    tick: u64,
    muzzle: Muzzle,
    double_down: Option<u32>,
}

#[derive(Clone, Copy)]
pub(super) struct Muzzle {
    pub profile: u32,
    pub operand: u16,
}

impl Reservations {
    fn reserve(&mut self, pending: Pending) {
        if !self.0.iter().any(|p| p.projectile == pending.projectile) {
            self.0.push(pending);
        }
    }

    fn cancel(&mut self, id: ProjectileId, source: u32, target: Option<u32>) {
        if let Some(i) = self
            .0
            .iter()
            .position(|p| (p.projectile, p.source, Some(p.target)) == (id, source, target))
        {
            self.0.swap_remove(i);
        }
    }

    fn release(
        &mut self,
        id: ProjectileId,
        source: u32,
        target: u32,
        tick: u64,
    ) -> Option<Pending> {
        let index = self.0.iter().position(|p| {
            (p.projectile, p.source, p.target, p.tick) == (id, source, target, tick)
        })?;
        Some(self.0.swap_remove(index))
    }
}

#[cfg(test)]
pub(super) fn collect(
    world: &World,
    state: &mut crate::abilities::AbilityWireState,
    picks: &[crate::Pick],
    event: &Event,
    alt: bool,
    events: &[Event],
) -> Option<(Shot, Option<CastProjectile>)> {
    let profile = Profile::read(world, event, alt, events);
    project(world, state, picks, event, profile, alt, events)
}

pub(super) fn project(
    world: &World,
    state: &mut crate::abilities::AbilityWireState,
    picks: &[crate::Pick],
    event: &Event,
    profile: Option<Profile>,
    alt: bool,
    events: &[Event],
) -> Option<(Shot, Option<CastProjectile>)> {
    match *event {
        Event::Combat(CombatEvent::ProjectileEnded {
            projectile,
            source,
            target,
            ..
        }) => {
            state.reservations.cancel(projectile, source, target);
            None
        }
        Event::Combat(CombatEvent::BasicProjectile {
            projectile,
            source,
            target,
            release_tick,
            secondary,
        }) => {
            let entry = state
                .reservations
                .release(projectile, source, target, release_tick)?;
            let shot = Shot {
                wire_id: state.projectile_ids.allocate(),
                projectile: Some(projectile),
                source,
                target,
                profile: entry.muzzle.profile,
                operand: entry.muzzle.operand,
                scalar: 0.,
                sight: Sight::Committed {
                    double_down: entry.double_down,
                },
                lyra_heavy: None,
                perk_timer: None,
                unlearned_jump_jets: false,
            };
            Some((shot, secondary))
        }
        Event::Combat(CombatEvent::Attack {
            source,
            target,
            projectile: Some(id),
        }) if profile.is_some_and(|plan| plan.launch == Some(BasicLaunch::Reserved)) => {
            let profile = profile?;
            let template = EntityTemplate::from_raw(world.entities[profile.actor].type_id)?;
            let muzzle = Muzzle::select(
                world,
                template,
                Some(id),
                profile.alternate,
                profile.appearance,
            )?
            .for_actor(template, source, state, picks.get(profile.actor));
            state.reservations.reserve(Pending {
                source,
                target,
                projectile: id,
                tick: world.tick,
                muzzle,
                double_down: profile.appearance.double_down(),
            });
            None
        }
        _ => {
            let direct = Direct::read(world, event, profile, alt, events)?;
            let muzzle = direct.muzzle.for_actor(
                direct.template,
                direct.source,
                state,
                picks.get(direct.actor),
            );
            Some((direct.fire(muzzle, &mut state.projectile_ids), None))
        }
    }
}

pub(super) struct Direct {
    actor: usize,
    template: EntityTemplate,
    source: u32,
    target: u32,
    projectile: Option<ProjectileId>,
    pub(super) muzzle: Muzzle,
    heavy: Option<halcyon_sim::LyraHeavyRelease>,
    sight: Sight,
    unlearned_jump_jets: bool,
}

impl Direct {
    pub(super) fn read(
        world: &World,
        event: &Event,
        profile: Option<Profile>,
        alternate: bool,
        events: &[Event],
    ) -> Option<Self> {
        let mut heavy = None;
        let mut charged = false;
        let (source, target, projectile) = match *event {
            Event::Combat(CombatEvent::Attack {
                source,
                target,
                projectile,
            }) => {
                if profile?.launch != Some(BasicLaunch::OnPlay) {
                    return None;
                }
                (source, target, projectile)
            }
            Event::Combat(CombatEvent::GwenProjectile {
                source,
                target,
                projectile,
                charged: ready,
                ..
            }) => {
                charged = ready;
                (source, target, projectile)
            }
            Event::Combat(CombatEvent::LyraProjectile {
                source,
                target,
                projectile,
                heavy: release,
            }) => {
                heavy = release;
                (source, target, Some(projectile))
            }
            Event::Combat(
                CombatEvent::BaronProjectile {
                    source,
                    target,
                    projectile,
                    ..
                }
                | CombatEvent::KestrelProjectile {
                    source,
                    target,
                    projectile,
                    ..
                }
                | CombatEvent::RingoProjectile {
                    source,
                    target,
                    projectile,
                    ..
                },
            ) => (source, target, projectile),
            _ => return None,
        };
        let actor = if let Some(play) = profile {
            play.actor
        } else {
            world.entities.gameplay_index(source)?
        };
        let a = world.entities.get_view(actor)?;
        if a.kind != Kind::Hero {
            return None;
        }
        // A heavy release already spent energy. World::step can even remove a
        // fallen minion before this pass, leaving no target for tracked fire.
        let sight = match entity_by_id(world, target) {
            Some((_, b)) if a.team == b.team => return None,
            Some((_, b)) if a.hp() > 0. && b.hp() > 0. => Sight::Visible,
            _ if heavy.is_some() => Sight::DebitOnly,
            Some(_) if profile.is_none() => Sight::Visible,
            _ => return None,
        };
        let template = EntityTemplate::from_raw(a.type_id)?;
        if template == EntityTemplate::Saw && world.saw_roadie_ready(source) {
            return None;
        }
        let muzzle = if heavy.is_some() {
            let proj = halcyon_data::LYRA_HEAVY_PROJECTILE;
            Muzzle {
                profile: proj.muzzle_for_swing(alternate),
                operand: proj.operand,
            }
        } else {
            let appearance = if charged {
                Appearance::Boomstick
            } else if let Some(play) = profile {
                play.appearance
            } else {
                Appearance::select(template, source, target, projectile, alternate, events)
            };
            Muzzle::select(world, template, projectile, alternate, appearance)?
        };
        Some(Self {
            actor,
            template,
            source,
            target,
            projectile,
            muzzle,
            heavy,
            sight,
            unlearned_jump_jets: template == EntityTemplate::Baron
                && world.is_5v5_enabled()
                && a.ability_ranks()[halcyon_data::AbilitySlot::B.ordinal()] == 0,
        })
    }

    pub(super) fn fire(self, muzzle: Muzzle, next: &mut ProjectileIds) -> Shot {
        Shot {
            sight: self.sight,
            lyra_heavy: self.heavy,
            perk_timer: None,
            unlearned_jump_jets: self.unlearned_jump_jets,
            wire_id: next.allocate(),
            source: self.source,
            target: self.target,
            profile: muzzle.profile,
            scalar: 0.,
            operand: muzzle.operand,
            projectile: self.projectile,
        }
    }
}

impl Muzzle {
    fn for_actor(
        mut self,
        template: EntityTemplate,
        source: u32,
        state: &crate::abilities::AbilityWireState,
        pick: Option<&crate::Pick>,
    ) -> Self {
        if template == EntityTemplate::Idris && state.idris_empowered_projectile(source) {
            self.operand = halcyon_data::IDRIS_EMPOWERED_PROJECTILE.operand;
        } else if template == EntityTemplate::Celeste
            && pick.is_some_and(|p| p.skin == halcyon_types::skin_hash("Celeste_Skin_Queen_T3"))
        {
            self.profile = halcyon_data::CELESTE_QUEEN_T3_PROJECTILE.muzzle_primary;
        }
        self
    }
    pub(super) fn select(
        world: &World,
        template: EntityTemplate,
        projectile: Option<ProjectileId>,
        alt_swing: bool,
        appearance: Appearance,
    ) -> Option<Self> {
        let proj = if template == EntityTemplate::Idris {
            // Crystal Path also allows melee swings. Only authoritative
            // ranged attacks launch a chakram (ARAL 01, selectors 10..=12).
            projectile?;
            IDRIS_RANGED_PROJECTILE
        } else if matches!(appearance, Appearance::Boomstick) {
            GWEN_BOOMSTICK_PROJECTILE
        } else if template == EntityTemplate::Magnus && alt_swing && world.is_aral_lane() {
            halcyon_data::MagnusAttack::ALTERNATE_PROJECTILE
        } else if template == EntityTemplate::Karas && alt_swing && world.is_aral_lane() {
            halcyon_data::KarasAttack::ALTERNATE_PROJECTILE
        } else if let Appearance::Ringo {
            attack, twirling, ..
        } = appearance
        {
            attack.projectile(twirling)
        } else if let Appearance::Ylva(attack) = appearance {
            attack.projectile()
        } else {
            hero_basic_attack_profile(template)?.projectile?
        };
        Some(Self {
            // ARAL 06 #4579/4609 and #4815/4825 alternate plays 11/10.
            // All 85 shots still launch from BasicAttack_RightHand.
            profile: proj.muzzle_for_swing(
                alt_swing && !(template == EntityTemplate::Vox && world.is_aral_lane()),
            ),
            operand: proj.operand,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mismatched_play_or_end_never_takes_the_real_reservation() {
        let id = ProjectileId::Hero(44);
        let mut shots = Reservations::default();
        let play = Pending {
            projectile: id,
            source: 1,
            target: 4,
            tick: 799,
            muzzle: Muzzle {
                profile: 0x9721_0b3e,
                operand: 91,
            },
            double_down: Some(2491),
        };
        shots.reserve(play);
        shots.reserve(Pending { tick: 801, ..play });
        for (source, target, tick) in [(3, 4, 799), (1, 2, 799), (1, 4, 801)] {
            assert!(shots.release(id, source, target, tick).is_none());
        }
        shots.cancel(id, 1, None);
        shots.cancel(id, 2, Some(4));
        shots.cancel(id, 1, Some(2));
        let shot = shots.release(id, 1, 4, 799).unwrap();
        assert_eq!(shot.double_down, Some(2491));
        assert!(shots.release(id, 1, 4, 799).is_none());
        assert!(shots.0.is_empty());
        shots.reserve(play);
        shots.cancel(id, 1, Some(4));
        assert!(shots.0.is_empty());
    }
}
