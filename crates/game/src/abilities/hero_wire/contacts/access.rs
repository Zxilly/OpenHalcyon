//! Access rules for a single projection. A declaration belongs to one
//! connection. A sight grant belongs to one contact, including its own
//! prefix and suffix. Neither is sufficient to publish an unrelated hit.
use super::super::{ActiveReconnectChild, bulwark, lyra};
use super::{
    AbilityWireState, Action, At, ImpactEffect, Message, PlacementAt, View, World, reveal,
};
use halcyon_sim::Kind;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reference {
    Visible(u32),
    Declared(u32),
    /// The second field names this tick's exact contact opening.
    Revealed(u32, usize),
}

impl Reference {
    fn id(self) -> u32 {
        match self {
            Self::Visible(id) | Self::Declared(id) | Self::Revealed(id, _) => id,
        }
    }
}

/// Only a matching damage receipt, close and subsequent defeat can
/// complete a grant after end-of-tick visibility has dropped the victim.
pub(super) struct Witness {
    pub(super) opening: usize,
    pub(super) closed: usize,
    pub(super) target: u32,
    pub(super) team: u8,
    pub(super) impact: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Audience {
    actors: Option<[Reference; 2]>,
    via: Option<Reference>,
    child: Child,
    teams: [bool; 2],
}

/// A missing field is different from a contact without a field. Neither
/// an observer nor a recipient with an old slot can restore that link.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Child {
    Independent,
    Declared(u8, u32),
    Missing,
}

impl Child {
    fn permits(self, view: &View) -> bool {
        match self {
            Self::Independent => true,
            Self::Declared(slot, actor) => view.mirror.knows_child(slot, actor),
            Self::Missing => false,
        }
    }
}

impl Audience {
    pub(super) fn pair(source: u32, target: u32, teams: [bool; 2]) -> Self {
        Self {
            actors: Some([source, target].map(Reference::Visible)),
            via: None,
            child: Child::Independent,
            teams,
        }
    }

    pub(super) fn marked(source: u32, target: u32, teams: [bool; 2]) -> Self {
        Self {
            actors: Some([Reference::Declared(source), Reference::Visible(target)]),
            via: None,
            child: Child::Independent,
            teams,
        }
    }

    /// The detected hero stays hidden, so only its declaration is required.
    /// The cue belongs to the team that sensed it.
    pub(super) fn detection(world: &World, source: u32, target: u32) -> Self {
        let team = world
            .entities
            .gameplay_index(source)
            .map(|i| world.entities[i].team);
        Self {
            actors: Some([Reference::Visible(source), Reference::Declared(target)]),
            via: None,
            child: Child::Independent,
            teams: [0, 1].map(|t| team == Some(t)),
        }
    }

    pub(super) fn resource(child: &ActiveReconnectChild) -> Self {
        Self {
            actors: None,
            via: None,
            child: Child::Declared(child.slot, child.actor_id),
            teams: [true; 2],
        }
    }

    pub(super) fn matches_child(self, child: &ActiveReconnectChild, target: u32) -> bool {
        self.matches(child.owner_id, target)
            && self.child == Child::Declared(child.slot, child.actor_id)
    }

    /// A self marker normally needs only the victim. For a child contact
    /// the marker belongs to that same sample, even on full absorption.
    pub(super) fn feedback(scope: Option<Self>, target: u32) -> Self {
        scope
            .filter(|s| {
                s.child != Child::Independent && s.actors.is_some_and(|[_, v]| v.id() == target)
            })
            .unwrap_or_else(|| Self::pair(target, target, [true; 2]))
    }

    /// 00 #55202..08. A field outliving its caster has no fresh owner
    /// position. Keep the source ID only on a view with this exact field.
    pub(super) fn field(world: &World, child: &ActiveReconnectChild, target: u32) -> Self {
        let source = child.owner_id;
        let teams = Self::target_sight(world, target);
        let mut audience = if Self::detached(world, source) {
            Self::marked(source, target, teams)
        } else {
            Self::pair(source, target, teams)
        };
        audience.child = Child::Declared(child.slot, child.actor_id);
        audience
    }

    fn detached(world: &World, source: u32) -> bool {
        world.is_aral_lane()
            && world
                .entities
                .gameplay_index(source)
                .is_some_and(|i| world.entities.hp(i) <= 0.)
    }

    /// A slot or short visibility hold cannot reveal a hidden living
    /// target. For a lethal contact use the pre-death witness instead.
    pub(super) fn target_sight(world: &World, target: u32) -> [bool; 2] {
        let living = world
            .entities
            .gameplay_index(target)
            .filter(|&i| world.entities.hp(i) > 0.);
        [0, 1].map(|team| living.is_none_or(|i| world.visible_index(team, i)))
    }

    pub(super) fn bulwark(
        world: &World,
        state: &AbilityWireState,
        source: u32,
        target: u32,
    ) -> Self {
        if Self::detached(world, source)
            && let Some(wall) = bulwark::active(state, source)
        {
            Self::field(world, wall, target)
        } else {
            Self::pair(source, target, Self::target_sight(world, target))
        }
    }

    pub(super) fn matches(self, source: u32, target: u32) -> bool {
        self.actors
            .is_some_and(|pair| pair.map(Reference::id) == [source, target])
    }

    pub(super) fn permits(
        self,
        view: &View,
        team: Option<u8>,
        visible: impl Fn(u32) -> bool,
        grants: &[Witness],
    ) -> bool {
        let permits = |actor: Reference| {
            view.knows(actor.id())
                && match actor {
                    Reference::Visible(id) => visible(id),
                    Reference::Declared(_) => true,
                    Reference::Revealed(id, opening) => {
                        visible(id)
                            || grants
                                .iter()
                                .any(|g| (g.target, g.opening, Some(g.team)) == (id, opening, team))
                    }
                }
        };
        team.is_none_or(|t| self.teams.get(usize::from(t)) == Some(&true))
            && self.child.permits(view)
            && self.via.is_none_or(permits)
            && self.actors.is_none_or(|pair| pair.into_iter().all(permits))
    }
}

/// A scoped contact starts before controller effects and closes after
/// item reactions. Only its innermost matching receipt can prove a kill.
pub(super) struct OpenContact {
    pub(super) audience: Audience,
    pub(super) effect: ImpactEffect,
    after: Option<Message>,
    team: Option<u8>,
    lethal: Option<usize>,
}

impl OpenContact {
    pub(super) fn matches(&self, source: u32, target: u32) -> bool {
        self.audience.matches(source, target)
    }

    pub(super) fn landed(&mut self, index: usize, source: u32, target: u32, effect: ImpactEffect) {
        if self.effect == effect && self.matches(source, target) {
            self.lethal.get_or_insert(index);
        }
    }

    pub(super) fn finish(self, at: &mut At<'_, '_>) {
        if let (Some([_, Reference::Revealed(target, opening)]), Some(team), Some(impact)) =
            (self.audience.actors, self.team, self.lethal)
        {
            at.plan.fatal_sight.push(Witness {
                opening,
                closed: at.index,
                team,
                target,
                impact,
            });
        }
        if let Some(message) = self.after {
            at.show(PlacementAt::Before, self.audience, vec![message]);
        }
    }
}

/// A spear introduces the primary before any bounces. Only the next
/// beam can cite the just-fallen hop as its previous victim.
#[derive(Default)]
pub(super) struct Leads {
    primary: Option<usize>,
    hop: Option<usize>,
    previous: Option<(u32, Reference)>,
}

impl Leads {
    pub(super) fn primary(
        &mut self,
        at: &mut At<'_, '_>,
        source: u32,
        target: u32,
        flash: Message,
    ) {
        *self = Self {
            primary: Some(at.plan.actions.len()),
            ..Self::default()
        };
        at.pair(source, target, vec![flash]);
    }

    pub(super) fn beam(
        &mut self,
        at: &mut At<'_, '_>,
        source: u32,
        target: u32,
        previous: u32,
        beam: Message,
    ) {
        let mut audience = Audience::pair(source, target, [true; 2]);
        audience.via = Some(
            self.previous
                .take()
                .filter(|(owner, via)| (*owner, via.id()) == (source, previous))
                .map_or(Reference::Visible(previous), |(_, via)| via),
        );
        self.hop = Some(at.plan.actions.len());
        at.show(PlacementAt::Before, audience, vec![beam]);
    }

    fn bind(&mut self, at: &mut At<'_, '_>, effect: ImpactEffect, audience: Audience) {
        let (lead, previous) = match effect {
            ImpactEffect::VaryaSpear => (self.primary.take(), None),
            ImpactEffect::VaryaSpearHop { previous } => (self.hop.take(), Some(previous)),
            _ => return,
        };
        self.previous = None;
        let Some([source, target]) = audience.actors else {
            return;
        };
        if let Some(i) = lead
            && let Action::Show {
                audience: prefix, ..
            } = &mut at.plan.actions[i].action
            && prefix.matches(source.id(), target.id())
            && prefix.via.map(Reference::id) == previous
        {
            prefix.actors = audience.actors;
            if previous.is_some() && self.primary.is_some() {
                self.previous = Some((source.id(), target));
            }
        }
    }
}

impl At<'_, '_> {
    pub(super) fn open(
        &mut self,
        world: &World,
        state: &mut AbilityWireState,
        leads: &mut Leads,
        actors: [u32; 2],
        effect: ImpactEffect,
        revealed_to: Option<u8>,
    ) -> OpenContact {
        let [source, target] = actors;
        let mut audience = Audience::pair(source, target, [true; 2]);
        if let ImpactEffect::LyraSigilPulse { field } = effect {
            let Some(i) = lyra::sigil_index(state, source, Some(field)) else {
                audience.child = Child::Missing;
                return OpenContact {
                    audience,
                    effect,
                    after: None,
                    team: None,
                    lethal: None,
                };
            };
            audience = Audience::field(world, &state.active_children[i], target);
        }
        let origin = if matches!(audience.actors, Some([Reference::Declared(_), _])) {
            reveal::Origin::DetachedField
        } else {
            reveal::Origin::Live
        };
        let cue = reveal::contact(world, state, source, target, effect, origin);
        let team = revealed_to.filter(|&team| {
            cue.as_ref()
                .is_some_and(|c| c.visible.get(usize::from(team)) == Some(&true))
                && world
                    .entities
                    .gameplay_index(source)
                    .is_some_and(|i| world.entities[i].team == team)
                && world.entities.gameplay_index(target).is_some_and(|i| {
                    world.entities[i].kind == Kind::Hero
                        && world.entities[i].team != team
                        && world.entities.hp(i) <= 0.
                })
        });
        if team.is_some()
            && let Some(pair) = &mut audience.actors
        {
            pair[1] = Reference::Revealed(target, self.index);
        }
        leads.bind(self, effect, audience);
        let after = if let Some(cue) = cue {
            audience.teams = cue.visible;
            self.show(PlacementAt::Before, audience, cue.before);
            cue.after
        } else {
            audience.teams = [false; 2];
            None
        };
        OpenContact {
            audience,
            effect,
            after,
            team,
            lethal: None,
        }
    }
}
