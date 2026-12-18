//! Combat text and its short-lived self buff share the same visibility
//! boundary. Neither can be reconstructed as a new hit on reconnect.
use super::messages::wire_id;
use halcyon_protocol::{BuffApplication, BuffDefinition, BuffPrefix, Flyout, FlyoutText, Message};
use halcyon_sim::{CombatFeedback, FeedbackEffect, TICK_HZ};

pub(super) fn append(out: &mut Vec<Message>, actor: u32, feedback: CombatFeedback) {
    let target = actor;
    let actor = u32::from(wire_id(actor));
    let text = match feedback {
        CombatFeedback::DeathReveal { instance } => {
            out.extend(super::attack_reveal_buff_message(
                target,
                instance + u32::from(wire_id(0)),
                BuffDefinition::Revealed,
            ));
            return;
        }
        CombatFeedback::DebuffBlocked => FlyoutText::Blocked,
        CombatFeedback::Timed {
            effect,
            instance,
            show_text,
        } => {
            let (definition, text) = match effect {
                FeedbackEffect::StructureProtection => (
                    BuffDefinition::TurretInvulnerableFlyout,
                    FlyoutText::Invulnerable,
                ),
                FeedbackEffect::LanceRecovery => {
                    (BuffDefinition::LanceRecovery, FlyoutText::Missed)
                }
                FeedbackEffect::CaineDryFire => {
                    (BuffDefinition::CaineDryFire, FlyoutText::Reloading)
                }
            };
            let mut prefix = BuffPrefix::timed_self(
                actor,
                u32::from(wire_id(0)) + instance,
                definition,
                effect.duration_ticks() as f32 / TICK_HZ as f32,
            );
            if effect == FeedbackEffect::LanceRecovery {
                prefix.duration_bits = BuffPrefix::truncated_duration_bits(
                    effect.duration_ticks() as f32 / TICK_HZ as f32,
                );
            }
            out.push(
                BuffApplication {
                    prefix,
                    extras: None,
                    suffix: &[],
                }
                .to_message()
                .expect("compact combat feedback"),
            );
            if !show_text {
                return;
            }
            text
        }
    };
    out.push(Flyout::new(actor, text, u32::MAX).to_message());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Opcode;
    use crate::modes::aral::fixtures;
    use crate::replication::messages;
    use halcyon_sim::{CombatEvent, World};

    #[test]
    fn native_feedback_matches_all_self_effects_52_texts_and_six_silent_repeats() {
        let world = World::new(7, 6);
        let base = u32::from(wire_id(0));
        let mut counts = [0; 3];
        for row in fixtures::flyouts() {
            let feedback = if let Some(buff) = row.buff {
                let instance = u32::from_str_radix(&buff[20..28], 16).unwrap() - base;
                let effect = match u16::from_str_radix(&buff[28..32], 16).unwrap() {
                    206 => FeedbackEffect::StructureProtection,
                    740 => FeedbackEffect::LanceRecovery,
                    1206 => FeedbackEffect::CaineDryFire,
                    raw => panic!("unexpected feedback effect {raw}"),
                };
                counts[0] += 1;
                CombatFeedback::Timed {
                    effect,
                    instance,
                    show_text: row.text.is_some(),
                }
            } else {
                match &row.text.unwrap()[8..12] {
                    "0007" => CombatFeedback::DebuffBlocked,
                    "000d" => continue, // Native Skedaddle has its own ordered batch.
                    _ => panic!("{}", row.line),
                }
            };
            let actor = row.actor - base;
            let event = CombatEvent::Feedback { actor, feedback }.into();
            let mut out = Vec::new();
            messages::append_combat(&mut out, &world, &event, |_| false);
            assert!(out.is_empty());
            messages::append_combat(&mut out, &world, &event, |id| id == actor);
            assert_eq!(
                out.len(),
                usize::from(row.buff.is_some()) + usize::from(row.text.is_some())
            );
            for message in &mut out {
                assert!(
                    crate::transport::recording::is_recordable_message(message.clone()),
                    "{}",
                    row.line
                );
                message.pad_transport_body();
                let body = match message.known_opcode().unwrap() {
                    Opcode::ApplyBuffCompact => row.buff.unwrap(),
                    Opcode::ShowFlyoutText => {
                        counts[1] += 1;
                        row.text.unwrap()
                    }
                    _ => panic!("{}", row.line),
                };
                assert_eq!(message.body, fixtures::bytes(body), "{}", row.line);
            }
            counts[2] += usize::from(row.text.is_none());
        }
        assert_eq!(counts, [25, 52, 6]);
    }
}
