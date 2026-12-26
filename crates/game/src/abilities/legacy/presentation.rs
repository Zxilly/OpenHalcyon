//! Per-cast presentation for the legacy ARAL adapter. The simulation chooses
//! when the play is owed. This module turns that one decision into one
//! ordered delivery, regardless of player or AI control.
use super::super::{hero_wire, publish_projected};
use super::{energy, followups};
use crate::replication::messages::wire_id;
use crate::{Message, Opcode, Room};
use halcyon_data::EntityTemplate as Hero;
use halcyon_protocol::{PlayPointAbilityBody, PlayTargetAbilityBody};
use halcyon_sim::{AbilitySlot, CastTarget, Kind};

#[derive(Clone, Copy)]
enum Motion {
    Keep,
    StopOnly,
    Position,
    StopAndPosition,
}

#[derive(Clone, Copy)]
enum Sight {
    None,
    Reveal,
    Global,
}

enum Cue {
    Play(Motion, Sight),
    Termination,
    Afterburn,
    Celeste,
    Baptiste,
    Varya(f32),
    Karas,
    Magnus,
    Vox,
    CrimsonFang(u32),
    AttackSpeed(halcyon_sim::SimBuffKind),
}

pub(super) struct Cast {
    pub index: usize,
    pub slot: AbilitySlot,
    pub target: CastTarget,
    pub cost: Option<f32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FreeTiming {
    Start,
    Release,
}

impl Cast {
    /// The primary forms that play without an energy debit or a stored
    /// client request. Other free forms require the validated request.
    pub(super) fn free_timing(&self, room: &Room) -> Option<FreeTiming> {
        use AbilitySlot::{A, B, C};
        use CastTarget::{Entity, Point, SelfCast};
        use FreeTiming::{Release, Start};
        let hero = Hero::from_raw(room.world.entities[self.index].type_id)?;
        match (hero, self.slot, self.target) {
            // ARAL 00 #66036..39 stops the walk and plays Prime Directive
            // about 500 ms before the first scan projectile at #66120.
            // Core Charge #8393..98 starts before its HP debit and dash.
            (Hero::Alpha, A, Point(_)) | (Hero::Alpha, B, Entity(_)) => Some(Start),
            (Hero::Caine, _, Point(_))
            | (Hero::Rona, B, Entity(_))
            | (Hero::Alpha, C, SelfCast) => Some(Release),
            (Hero::Ardan, A, SelfCast | Entity(_)) | (Hero::Ardan, B, Entity(_))
                if room.world.is_aral_lane() =>
            {
                Some(Release)
            }
            _ => None,
        }
    }

    fn cue(&self, hero: Option<Hero>, recipient: Option<Kind>) -> Cue {
        use AbilitySlot::{A, B, C};
        use Cue::Play;
        use Motion::{Keep, Position, StopAndPosition, StopOnly};
        use Sight::{Global, Reveal};
        if let (Some(Hero::Varya), A | B, Some(cost)) = (hero, self.slot, self.cost) {
            return Cue::Varya(cost);
        }
        match (hero, self.slot, self.target) {
            // 02 #16560..62 and #27454..56 anchor the cast before the backstep.
            (Some(Hero::Inara), B, CastTarget::Point(_)) => Play(Position, Reveal),
            (Some(Hero::Inara), C, _) => Play(Position, Reveal),
            // 01 #4050..53 (40/40 Caine A casts), #26778..81 (Caine C), #4421..25 (Amael B),
            // #33535..39 (Reim C), #33665..69 (Reim A), and 02 #6744..46, #14960..63.
            // Only an active walk adds 03FB; every cast anchors position and applies Reveal (61).
            (Some(Hero::Alpha | Hero::Gwen | Hero::Inara), A, _)
            | (Some(Hero::Caine), A | C, _)
            | (Some(Hero::Amael), B, _)
            | (Some(Hero::Reim), A | C, _) => Play(StopAndPosition, Reveal),
            // 01 #4001..08 stops an active walk before PlayTargetAbility without adding a post-play anchor.
            (Some(Hero::Amael), A, _) => Play(StopOnly, Reveal),
            (Some(Hero::Alpha), B, _) => Play(StopAndPosition, targeted_sight(recipient)),
            (Some(Hero::Gwen), C, _) => Play(Position, Reveal),
            (Some(Hero::Alpha), C, _) => Cue::Termination,
            // ARAL 02/04. Every Achilles Shot anchors and reveals at
            // acceptance. Hellfire's reveal follows the later launch.
            (Some(Hero::Ringo), A, _) => Play(StopAndPosition, Global),
            (Some(Hero::Ringo), B, _) => {
                Cue::AttackSpeed(halcyon_sim::SimBuffKind::RingoTwirlingSilver)
            }
            (Some(Hero::Ringo), C, _) => Play(StopAndPosition, Sight::None),
            (Some(Hero::Ylva), B, CastTarget::Entity(victim)) => Cue::CrimsonFang(victim),
            (Some(Hero::Ylva), C, _) => Play(StopAndPosition, Sight::None),
            (Some(Hero::Ardan), A, _) => Play(StopAndPosition, Reveal),
            (Some(Hero::Ardan), B, _) => Play(StopAndPosition, Sight::None),
            (Some(Hero::Celeste), _, _) => Cue::Celeste,
            (Some(Hero::Glaive), A, _) => Cue::Afterburn,
            (Some(Hero::Glaive), _, _) | (Some(Hero::Skaarf), A, _) => Play(Keep, Reveal),
            // All 50 Foesplitter plays in ARAL 04 have an anchor and 61.
            // Only the 35 hero or structure targets add global sight (66).
            (Some(Hero::Rona), B, _) => Play(Position, targeted_sight(recipient)),
            (Some(Hero::Rona), A, _) | (Some(Hero::Skaarf), B, _) => Play(Position, Reveal),
            // ARAL 00 #9953..9955 (Lyra A) and #38577..38580 (Lyra C): a moving Lyra stops
            // between the energy debit and PlayPointAbility.
            (Some(Hero::Lyra), A | C, CastTarget::Point(_)) => Play(StopAndPosition, Sight::None),
            (Some(Hero::Baptiste), A, CastTarget::Point(_)) => Cue::Baptiste,
            (Some(Hero::Karas), _, _) => Cue::Karas,
            (Some(Hero::Magnus), _, _) => Cue::Magnus,
            (Some(Hero::Vox), A | C, _) => Cue::Vox,
            _ => Play(Keep, Sight::None),
        }
    }

    pub(super) fn publish(
        self,
        room: &mut Room,
        play: Message,
        departure: Option<halcyon_sim::Position>,
    ) {
        let Self {
            index, slot, cost, ..
        } = self;
        let actor = &room.world.entities[index];
        let source = actor.id;
        let hero = Hero::from_raw(actor.type_id);
        let origin = departure.unwrap_or_else(|| room.world.entities.position(index));

        // Validate the actual wire references even when an automated play
        // or a follow-up selects a different actor from the original input.
        let actors;
        let mut visible: &[u32] = &[source];
        let mut recipient = None;
        if play.is(Opcode::PlayTargetAbility) {
            let Ok(body) = PlayTargetAbilityBody::read_body(&play.body) else {
                return;
            };
            if body.target != u32::MAX {
                let Some(id) = body.target.checked_sub(u32::from(wire_id(0))) else {
                    return;
                };
                actors = [source, id];
                visible = &actors;
                recipient = room
                    .world
                    .entities
                    .gameplay_index(id)
                    .map(|idx| room.world.entities[idx].kind);
            }
        }
        if matches!(
            (hero, slot),
            (
                Some(Hero::Baptiste | Hero::Lyra | Hero::Reim),
                AbilitySlot::A
            ) | (Some(Hero::Gwen), AbilitySlot::C)
        ) && play.is(Opcode::PlayPointAbility)
            && let Ok(point) = PlayPointAbilityBody::read_body(&play.body)
        {
            room.ability_wire
                .primary_aim
                .insert(source, point.coordinates);
        }

        let cue = self.cue(hero, recipient);
        let mut anchor = None;
        let mut batch = Vec::with_capacity(5);
        if !matches!(cue, Cue::Varya(_)) {
            batch.extend(cost.map(|amount| energy::payment(source, amount)));
        }
        match cue {
            Cue::Play(motion, sight) => {
                // Existing anchored and global cues already include a self reveal.
                let sight = match sight {
                    Sight::None
                        if hero.is_some_and(|h| hero_wire::cast_start_reveals(h, &play)) =>
                    {
                        Sight::Reveal
                    }
                    other => other,
                };
                if matches!(motion, Motion::StopOnly | Motion::StopAndPosition) {
                    hero_wire::field::stop_for_cast(room, index, &mut batch);
                    if departure.is_some()
                        && let Some(stop) = batch.last_mut()
                        && stop.is(Opcode::StopActor)
                    {
                        *stop = crate::replication::slots::point_move::stop(
                            &room.world,
                            source,
                            origin,
                        );
                    }
                }
                batch.push(play);
                if matches!(motion, Motion::Position | Motion::StopAndPosition) {
                    if matches!(motion, Motion::Position) || hero == Some(Hero::Lyra) {
                        anchor = Some(batch.len());
                    }
                    batch.push(Message::position(wire_id(source), origin.x, origin.y));
                }
                match sight {
                    Sight::None => {}
                    Sight::Reveal => {
                        hero_wire::field::reveal(source, &mut room.ability_wire, &mut batch)
                    }
                    Sight::Global => {
                        hero_wire::field::global_sight(source, &mut room.ability_wire, &mut batch)
                    }
                }
            }
            Cue::Celeste => hero_wire::celeste::aral_cast(room, index, slot, play, &mut batch),
            Cue::CrimsonFang(victim) => {
                hero_wire::ylva::release(room, index, victim, play, &mut batch)
            }
            Cue::AttackSpeed(kind) => {
                batch.push(play);
                room.ability_wire
                    .cast_attack_speed(&room.world, source, kind, &mut batch);
            }
            Cue::Termination => {
                batch.push(play);
                hero_wire::alpha::activate(&room.world, &mut room.ability_wire, source, &mut batch);
            }
            Cue::Afterburn => {
                hero_wire::field::stop_for_cast(room, index, &mut batch);
                batch.push(play);
                hero_wire::afterburn::arm(source, origin, &mut room.ability_wire, &mut batch);
            }
            Cue::Baptiste => {
                batch.push(play);
                hero_wire::baptiste::cast(source, origin, &mut room.ability_wire, &mut batch);
            }
            Cue::Karas => {
                batch.push(play);
                hero_wire::karas::cast(
                    &mut room.ability_wire,
                    &room.world,
                    index,
                    slot,
                    &mut batch,
                );
            }
            Cue::Magnus => {
                batch.push(play);
                hero_wire::magnus::cast(&mut room.ability_wire, source, slot, origin, &mut batch);
            }
            Cue::Vox => {
                batch.push(play);
                hero_wire::vox::cast(&mut room.ability_wire, source, slot, origin, &mut batch);
            }
            Cue::Varya(cost) => {
                return followups::varya_cast(
                    room,
                    source,
                    slot,
                    energy::payment(source, cost),
                    play,
                );
            }
        }
        let tick = room.world.tick;
        let fold = !room.world.is_aral_lane() && !room.world.is_5v5_enabled();
        publish_projected(room, visible, &batch, |view| {
            let offset = anchor?;
            let caster = view.mirror.get(source)?;
            if fold && caster.leap_covers(tick, origin) {
                let mut airborne = batch.clone();
                airborne.remove(offset);
                return Some(airborne);
            }
            let p = caster.knockback_position(tick, origin)?;
            let mut projected = batch.clone();
            projected[offset] = Message::position(wire_id(source), p.x, p.y);
            Some(projected)
        });
    }
}

fn targeted_sight(recipient: Option<Kind>) -> Sight {
    if matches!(recipient, Some(Kind::Hero | Kind::Tower | Kind::Crystal)) {
        Sight::Global
    } else {
        Sight::Reveal
    }
}
