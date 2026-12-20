//! Combat reactions whose text is tied to an attempted action, not to
//! polling a status or re-entering vision.
use crate::{CombatEvent, CombatFeedback, Event, FeedbackEffect, Kind, Room};

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub(crate) struct ActiveFeedback {
    effect: FeedbackEffect,
    until: u64,
}

impl Room<'_> {
    pub(crate) fn lance_recovering(&self, i: usize) -> bool {
        self.entities[i].type_id == halcyon_data::EntityTemplate::Lance.as_raw()
            && self.forced_motion_active(i)
    }

    pub(crate) fn feedback_effect(
        &mut self,
        i: usize,
        effect: FeedbackEffect,
        events: &mut Vec<Event>,
    ) {
        let now = self.tick;
        let status = self.entities.status_mut(i);
        // The three effects apply to distinct actor types. A protected
        // structure shows text on the first hit, Caine on a repeat dry fire.
        let repeated = status
            .feedback
            .is_some_and(|active| active.effect == effect && now < active.until);
        let show_text = match effect {
            FeedbackEffect::StructureProtection => !repeated,
            FeedbackEffect::CaineDryFire => repeated,
            FeedbackEffect::LanceRecovery => true,
        };
        status.feedback = Some(ActiveFeedback {
            effect,
            until: now + effect.duration_ticks(),
        });
        let instance = self.state.next_id;
        self.state.next_id += 1;
        events.push(
            CombatEvent::Feedback {
                actor: self.entities[i].id,
                feedback: CombatFeedback::Timed {
                    effect,
                    instance,
                    show_text,
                },
            }
            .into(),
        );
    }

    pub(crate) fn apply_interrupting_stun(
        &mut self,
        i: usize,
        source: u32,
        team: u8,
        until: u64,
        events: &mut Vec<Event>,
    ) {
        let tick = self.tick;
        if self.entities.status(i).blocks_movement_impairment(tick) {
            self.blocked_debuff(i, team, events);
            return;
        }
        use super::control::{Duration, Response};
        self.stun_control(
            i,
            source,
            Duration::ticks(until.saturating_sub(tick)),
            Response::Channel,
            events,
        );
    }

    pub(crate) fn blocked_debuff(&self, i: usize, source_team: u8, events: &mut Vec<Event>) {
        let actor = &self.entities[i];
        if actor.kind == Kind::Hero
            && actor.team != source_team
            && self.entities.hp(i) > 0.
            && !self.is_untargetable(i)
        {
            events.push(
                CombatEvent::Feedback {
                    actor: actor.id,
                    feedback: CombatFeedback::DebuffBlocked,
                }
                .into(),
            );
        }
    }
}
