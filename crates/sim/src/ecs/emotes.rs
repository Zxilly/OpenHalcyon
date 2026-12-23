//! Hero taunt emote: a short standing animation and its separate voice-line cooldown.

use crate::ecs::world::Command;
use crate::{Kind, LifecycleEvent, Room, TICK_HZ};
use serde::{Deserialize, Serialize};

const HERO_SEATS: usize = 10;
/// b98d3255 #10199 and #29181: `Buff_Emote_Taunt` lasts 2.0 seconds.
pub const EMOTE_TAUNT_TICKS: u64 = 2 * TICK_HZ;
/// b98d3255 #10200 and #29182: `Buff_Emote_Taunt_VO_Cooldown` lasts 15.0 seconds.
pub const EMOTE_TAUNT_VOICE_COOLDOWN_TICKS: u64 = 15 * TICK_HZ;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ActiveEmoteTaunt {
    application: u32,
    expires_at: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct HeroEmoteTaunt {
    active: Option<ActiveEmoteTaunt>,
    voice_cooldown: Option<ActiveEmoteTaunt>,
}

/// A running emote effect, identified by the taunt that started it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmoteEffect {
    pub application: u32,
    pub remaining_ticks: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmoteSnapshot {
    pub animation: Option<EmoteEffect>,
    pub voice_cooldown: Option<EmoteEffect>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct EmoteTaunts {
    heroes: [HeroEmoteTaunt; HERO_SEATS],
    next_application: u32,
}

fn hero_seat(id: u32) -> Option<usize> {
    let seat = usize::try_from(id.checked_sub(1)?).ok()?;
    (seat < HERO_SEATS).then_some(seat)
}

impl Room<'_> {
    pub fn emote_snapshot(&self, id: u32) -> EmoteSnapshot {
        let Some(seat) = hero_seat(id) else {
            return EmoteSnapshot::default();
        };
        let hero = self.state.emote_taunts.heroes[seat];
        let remaining = |effect: ActiveEmoteTaunt| {
            (self.tick < effect.expires_at).then(|| EmoteEffect {
                application: effect.application,
                remaining_ticks: effect.expires_at - self.tick,
            })
        };
        EmoteSnapshot {
            animation: hero.active.and_then(remaining),
            voice_cooldown: hero.voice_cooldown.and_then(remaining),
        }
    }

    /// Stop the hero and play its taunt. The voice cooldown starts only when
    /// the previous one has run out, while the animation restarts every time.
    pub(crate) fn begin_emote_taunt(&mut self, i: usize) -> Result<(), &'static str> {
        let tick = self.tick;
        if self.winner.is_some() {
            return Err("match ended");
        }
        if self.entities[i].kind != Kind::Hero {
            return Err("not a hero");
        }
        if self.channel_crowd_controlled(i) {
            return Err("crowd controlled");
        }
        let id = self.entities[i].id;
        let seat = hero_seat(id).ok_or("not a hero")?;
        if self.state.emote_taunts.heroes[seat]
            .active
            .is_some_and(|taunt| tick < taunt.expires_at)
        {
            return Err("taunt in progress");
        }
        // Orders arrive between steps, so the last walk belongs to either tick.
        let was_moving = [tick, tick.saturating_sub(1)]
            .into_iter()
            .any(|step| self.entities.walked_position(i, step).is_some());
        self.interrupt_recall_from_command(i);
        self.order(i, Command::Stop)?;

        let taunts = &mut self.state.emote_taunts;
        let application = taunts.next_application;
        taunts.next_application = application.wrapping_add(1);
        let hero = &mut taunts.heroes[seat];
        let starts_voice_cooldown = hero
            .voice_cooldown
            .is_none_or(|voice| voice.expires_at <= tick);
        if starts_voice_cooldown {
            hero.voice_cooldown = Some(ActiveEmoteTaunt {
                application,
                expires_at: tick + EMOTE_TAUNT_VOICE_COOLDOWN_TICKS,
            });
        }
        hero.active = Some(ActiveEmoteTaunt {
            application,
            expires_at: tick + EMOTE_TAUNT_TICKS,
        });
        self.state.pending_item_events.push(
            LifecycleEvent::EmoteTauntStarted {
                id,
                application,
                starts_voice_cooldown,
                was_moving,
            }
            .into(),
        );
        Ok(())
    }

    /// End a running taunt early. Its voice cooldown always runs to the end.
    pub(crate) fn interrupt_emote_taunt(&mut self, i: usize) {
        let id = self.entities[i].id;
        let Some(seat) = hero_seat(id) else {
            return;
        };
        let Some(taunt) = self.state.emote_taunts.heroes[seat].active.take() else {
            return;
        };
        if self.tick < taunt.expires_at {
            self.state.pending_item_events.push(
                LifecycleEvent::EmoteTauntInterrupted {
                    id,
                    application: taunt.application,
                }
                .into(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AbilitySlot, CastTarget, Event, Position, World};
    use halcyon_data::GameData;

    fn blitz() -> World {
        let data = GameData::builtin();
        let mut world = World::from_data(7, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        world.select_hero(0, "Ringo", data).unwrap();
        world.enable_builtin_hero_kits();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        for _ in 0..crate::maps::blitz::BLITZ_PREP_TICKS {
            world.step();
        }
        world.entities.set_position(0, Position { x: -10., y: 4.5 });
        world.entities.set_ability_ranks(0, [1, 1, 1]);
        world
    }

    fn taunts(events: Vec<Event>) -> Vec<LifecycleEvent> {
        events
            .into_iter()
            .filter_map(|event| match event {
                Event::Lifecycle(
                    taunt @ (LifecycleEvent::EmoteTauntStarted { id: 1, .. }
                    | LifecycleEvent::EmoteTauntInterrupted { id: 1, .. }),
                ) => Some(taunt),
                _ => None,
            })
            .collect()
    }

    fn started(application: u32, starts_voice_cooldown: bool, was_moving: bool) -> LifecycleEvent {
        LifecycleEvent::EmoteTauntStarted {
            id: 1,
            application,
            starts_voice_cooldown,
            was_moving,
        }
    }

    #[test]
    fn move_attack_recall_and_ability_each_interrupt_a_running_taunt() {
        let enemy = blitz().entities[3].id;
        for interrupt in [
            Command::MoveTo(Position { x: -8., y: 4.5 }),
            Command::Attack(enemy),
            Command::Recall,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            },
        ] {
            let mut world = blitz();
            world.entities.set_position(3, Position { x: -8., y: 4.5 });
            world.step();
            world.command(1, Command::EmoteTaunt).unwrap();
            assert_eq!(taunts(world.step()), [started(0, true, false)]);
            assert_eq!(
                world.command(1, Command::EmoteTaunt),
                Err("taunt in progress")
            );
            world.command(1, interrupt).unwrap();
            assert_eq!(
                taunts(world.step()),
                [LifecycleEvent::EmoteTauntInterrupted {
                    id: 1,
                    application: 0
                }],
                "{interrupt:?}"
            );
        }
    }

    #[test]
    fn voice_cooldown_outlives_the_taunt_and_an_expired_taunt_is_not_interrupted() {
        let mut world = blitz();
        world.command(1, Command::EmoteTaunt).unwrap();
        let first = world.tick;
        world.step();
        while world.tick < first + EMOTE_TAUNT_TICKS {
            assert!(taunts(world.step()).is_empty());
        }
        let step = |x| Command::MoveTo(Position { x, y: 4.5 });
        world.command(1, step(-6.)).unwrap();
        assert!(taunts(world.step()).is_empty());

        // Still walking, and the first voice cooldown has not run out.
        world.command(1, Command::EmoteTaunt).unwrap();
        assert_eq!(taunts(world.step()), [started(1, false, true)]);
        while world.tick < first + EMOTE_TAUNT_VOICE_COOLDOWN_TICKS {
            world.step();
        }
        world.command(1, Command::EmoteTaunt).unwrap();
        assert_eq!(taunts(world.step()), [started(2, true, false)]);
    }

    #[test]
    fn rejected_flask_does_not_interrupt_the_active_taunt() {
        let mut world = World::from_data(7, 6, GameData::builtin()).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let flask = Command::ActivateHealingFlask {
            instance: world.flask_instance(0).unwrap(),
        };
        world.command(1, Command::EmoteTaunt).unwrap();
        world.command(1, flask).unwrap();
        assert_eq!(
            taunts(world.step()),
            [
                started(0, true, false),
                LifecycleEvent::EmoteTauntInterrupted {
                    id: 1,
                    application: 0
                }
            ]
        );

        world.command(1, Command::EmoteTaunt).unwrap();
        assert_eq!(world.command(1, flask), Err("cannot activate flask"));
        assert_eq!(taunts(world.step()), [started(1, false, false)]);
        assert_eq!(
            world.command(1, Command::EmoteTaunt),
            Err("taunt in progress")
        );
    }

    #[test]
    fn dead_and_stunned_heroes_cannot_taunt() {
        let mut world = blitz();
        let until = world.tick + TICK_HZ;
        world.entities.status_mut(0).stun.set_unattributed(until);
        assert_eq!(
            world.command(1, Command::EmoteTaunt),
            Err("crowd controlled")
        );
        while world.tick < until {
            world.step();
        }
        world.command(1, Command::EmoteTaunt).unwrap();
        let mut world = blitz();
        world.entities.set_hp(0, 0.);
        assert_eq!(world.command(1, Command::EmoteTaunt), Err("dead"));
    }
}
