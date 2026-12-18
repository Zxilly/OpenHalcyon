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
            && self
                .entities
                .hero_kit(i)
                .is_some_and(|kit| self.tick < kit.forced_move_lock_until)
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
        team: u8,
        until: u64,
        events: &mut Vec<Event>,
    ) {
        let tick = self.tick;
        if self.entities.status(i).blocks_movement_impairment(tick) {
            self.blocked_debuff(i, team, events);
            return;
        }
        let rt = self.entities.ability_runtime_mut(i);
        rt.status.stun_until = rt.status.stun_until.max(until);
        rt.status.channel = 0;
        rt.status.channel_until = 0;
        self.entities.take_cast(i, tick);
        self.entities.combat_clock_mut(i).winding = None;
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
