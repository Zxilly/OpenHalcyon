//! Ordered subscriptions for one phase and one participant. The caller
//! chooses the phase and the actor. Each owner declares its own handler.
//! The equipment list only controls eligibility, never execution order.
use super::ImpactSpan;
use crate::{BasicItem, Kind, Room};
use halcyon_data::EntityTemplate;

type Handler<P> = fn(&mut Room<'_>, usize, &P, &mut ImpactSpan<'_>);
type Selected<P> = fn(&mut Room<'_>, usize, BasicItem, &P, &mut ImpactSpan<'_>);

pub(crate) enum Rule<P> {
    /// A shared controller or map rule applies independently of the
    /// selected kit and equipment. The handler owns its mode predicate.
    AnyHero(Handler<P>),
    Hero(EntityTemplate, Handler<P>),
    Item(BasicItem, Handler<P>),
    /// Mutually exclusive upgrades share one trigger. The first equipped
    /// entry wins, even if its cooldown prevents it from responding.
    FirstItem(&'static [BasicItem], Selected<P>),
}

impl<P> Rule<P> {
    pub(crate) fn run(
        rules: &[Self],
        room: &mut Room<'_>,
        actor: usize,
        phase: &P,
        output: &mut ImpactSpan<'_>,
    ) {
        if room.entities[actor].kind != Kind::Hero {
            return;
        }
        for rule in rules {
            // No ECS borrow survives the call. A nested attack resolves
            // completely before the next responder samples live state.
            let owner = &room.entities[actor];
            match *rule {
                Self::AnyHero(handle) => handle(room, actor, phase, output),
                Self::Hero(hero, handle) if owner.type_id == hero.as_raw() => {
                    handle(room, actor, phase, output)
                }
                Self::Item(item, handle) if owner.has_item(item) => {
                    handle(room, actor, phase, output)
                }
                Self::FirstItem(order, handle) => {
                    if let Some(item) = order.iter().copied().find(|&item| owner.has_item(item)) {
                        handle(room, actor, item, phase, output);
                    }
                }
                _ => {}
            }
        }
    }
}
