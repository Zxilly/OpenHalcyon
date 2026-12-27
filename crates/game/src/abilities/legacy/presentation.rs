//! Per-cast presentation for the legacy ARAL adapter. The simulation chooses
//! when the play is owed. This module turns that one decision into one
//! ordered delivery, regardless of player or AI control.
use super::super::{catalog, hero_wire, publish_projected};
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
    Varya(f32),
    Karas,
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

    /// 8033dd36 #4723..27. Winter Spire pays at release. Reserve the
    /// interrupted route until then, otherwise movement sends 03FB on the
    /// first windup tick. Prepaid and free starts already own their stop.
    pub(super) fn reserve_stop(&self, room: &mut Room) {
        let index = self.index;
        let actor = &room.world.entities[index];
        let Some(seat) = room.seats.get_mut(index) else {
            return;
        };
        // Native Chakram retains the departure point on the accepted
        // request (ff8a37e1 #7104). The catalog stores only its aim.
        let chakram = actor.type_id == Hero::Idris.as_raw()
            && self.slot == AbilitySlot::B
            && seat.native_abilities.cast.as_ref().is_some_and(|p| {
                p.slot == self.slot && p.target == self.target && p.interrupted_walk.is_some()
            });
        let anchored = matches!(
            self.cue(Hero::from_raw(actor.type_id), None),
            Cue::Play(Motion::StopAndPosition, Sight::Reveal)
        );
        if !matches!(self.target, CastTarget::Point(_))
            || !(anchored || chakram)
            || room
                .world
                .entities
                .movement_step(index, room.world.tick.saturating_sub(1))
                .is_none()
        {
            return;
        }
        if chakram {
            // Only the teammate batch owns Chakram's stop. The issuer and
            // opponents still need the ordinary movement projection.
            if super::chakram_motion::observed_extent(room.world.entities.position(index)) {
                for (view, viewer) in room.scene_views.iter_mut().zip(&room.world.entities) {
                    if viewer.id != actor.id && viewer.team == actor.team {
                        view.movement.remove(actor.id);
                    }
                }
            }
        } else {
            seat.native_abilities.release_stop = Some(self.slot);
            for view in &mut room.scene_views {
                view.movement.remove(actor.id);
            }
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
            // 36d93919 #20951..55. Suppressing Fire anchors the channel
            // after the point play even when a teleport preceded payment.
            (Some(Hero::Saw), B, CastTarget::Point(_)) => Play(Position, Reveal),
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
            // Walking releases in 36d93919 #5389/#6350/#4569, 8454884c
            // #22313 and 8033dd36 #5038 all own the same stop and anchor.
            // Select the same cue at windup so movement waits for payment.
            (Some(Hero::Baptiste | Hero::Celeste), A, CastTarget::Point(_))
            | (Some(Hero::Magnus), A | B, _)
            | (Some(Hero::Karas), B, _) => Play(StopAndPosition, Reveal),
            (Some(Hero::Magnus), C, _) => Play(Position, Sight::None),
            (Some(Hero::Celeste), _, _) => Cue::Celeste,
            (Some(Hero::Glaive), A, _) => Cue::Afterburn,
            (Some(Hero::Glaive), _, _) | (Some(Hero::Skaarf), A, _) => Play(Keep, Reveal),
            // All 50 Foesplitter plays in ARAL 04 have an anchor and 61.
            // Only the 35 hero or structure targets add global sight (66).
            (Some(Hero::Rona), B, _) => Play(Position, targeted_sight(recipient)),
            (Some(Hero::Rona), A, _) => Play(Position, Reveal),
            // 2becf48d #9542..46 stops a walk after paying for Goop.
            // Stationary casts (#21190) still anchor and reveal.
            (Some(Hero::Skaarf), B, _) => Play(StopAndPosition, Reveal),
            // ARAL 00 #9953..9955 (Lyra A) and #38577..38580 (Lyra C): a moving Lyra stops
            // between the energy debit and PlayPointAbility.
            (Some(Hero::Lyra), A | C, CastTarget::Point(_)) => Play(StopAndPosition, Sight::None),
            (Some(Hero::Karas), _, _) => Cue::Karas,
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
            ) | (Some(Hero::Magnus), AbilitySlot::A | AbilitySlot::B)
                | (Some(Hero::Gwen), AbilitySlot::C)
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
                    let reserved = room
                        .seats
                        .get(index)
                        .is_some_and(|seat| seat.native_abilities.release_stop == Some(slot));
                    if reserved {
                        hero_wire::field::stop_walk(room, index, &mut batch);
                    } else {
                        hero_wire::field::stop_for_cast(room, index, &mut batch);
                    }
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
                let foesplitter = hero == Some(Hero::Rona)
                    && slot == AbilitySlot::B
                    && catalog::reply_selector(&play)
                        == catalog::primary_selector(Hero::Rona.as_raw(), slot);
                batch.push(play);
                if matches!(motion, Motion::Position | Motion::StopAndPosition) {
                    if matches!(motion, Motion::Position)
                        || matches!(hero, Some(Hero::Lyra | Hero::Skaarf))
                    {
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
                if hero == Some(Hero::Karas) {
                    hero_wire::karas::mistral(
                        &mut room.ability_wire,
                        source,
                        room.world.tick,
                        &mut batch,
                    );
                }
                if foesplitter {
                    hero_wire::red_mist::foesplitter(room, source, &mut batch);
                }
                if matches!(
                    (hero, slot, self.target),
                    (Some(Hero::Saw), AbilitySlot::B, CastTarget::Point(_))
                ) {
                    batch.push(hero_wire::field::suppressing_fire_sound(
                        source,
                        &mut room.ability_wire,
                    ));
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
            Cue::Karas => {
                // 8454884c #5468..71 and #18211..15. A moving Devil's
                // Dust also corrects the stop position before playing.
                if matches!(slot, AbilitySlot::A | AbilitySlot::C) {
                    let start = batch.len();
                    let at = hero_wire::field::stop_for_cast(room, index, &mut batch);
                    if slot == AbilitySlot::C && batch.len() > start {
                        batch.push(Message::position(wire_id(source), at.x, at.y));
                    }
                }
                batch.push(play);
                hero_wire::karas::cast(
                    &mut room.ability_wire,
                    &room.world,
                    index,
                    slot,
                    &mut batch,
                );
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
        // Movement may already have stopped during the three-tick windup.
        // Immediate delivery bypasses the deferred ARAL frame's stop repair.
        const GOOP_WINDUP_TICKS: u64 = 3;
        let goop_stop = (hero == Some(Hero::Skaarf)
            && slot == AbilitySlot::B
            && cost.is_some()
            && room.ability_wire.defer_legacy_event.is_none()
            && !batch.iter().any(|m| m.is(Opcode::StopActor)))
        .then(|| crate::replication::slots::point_move::stop(&room.world, source, origin));
        publish_projected(room, visible, &batch, |view| {
            let offset = anchor?;
            let caster = view.mirror.get(source)?;
            if fold && caster.leap_covers(tick, origin) {
                let mut airborne = batch.clone();
                airborne.remove(offset);
                return Some(airborne);
            }
            let mut projected = caster.knockback_position(tick, origin).map(|p| {
                let mut frames = batch.clone();
                frames[offset] = Message::position(wire_id(source), p.x, p.y);
                frames
            });
            if let Some(stop) = &goop_stop
                && caster
                    .last_stop_tick
                    .is_some_and(|at| tick.saturating_sub(at) < GOOP_WINDUP_TICKS)
            {
                projected
                    .get_or_insert_with(|| batch.clone())
                    .insert(offset - 1, stop.clone());
            }
            projected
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abilities::tests::aral_streams;
    use halcyon_protocol::{BuffDefinition, Fields};
    use halcyon_sim::{CombatEvent, Command, Position};

    #[tokio::test]
    async fn suppressing_fire_anchors_reveals_then_grants_one_self_sound() {
        // 36d93919 #20951..55, before the first projectile. The fixture
        // ending at #20954 only checks through Reveal.
        let (_rooms, shared, caster, mut streams) = aral_streams(Hero::Saw);
        let mut room = shared.lock().unwrap();
        room.world.use_aral_lane().unwrap();
        room.world.set_external_bot_driver(true);
        room.world.tick = 30 * halcyon_sim::TICK_HZ;
        room.world.entities.set_position(
            0,
            Position {
                x: 77.39094,
                y: 2.5087738,
            },
        );
        room.scene_views[0].declarations(&[caster]);
        room.visible[0].insert(1);
        energy::publish(
            &mut room,
            &CombatEvent::CastReleased {
                source: 1,
                slot: AbilitySlot::B,
                target: CastTarget::Point(Position {
                    x: 70.30851,
                    y: 4.5488515,
                }),
                energy_spent: Some(50.),
            }
            .into(),
        );
        let batch = streams[0].try_recv().unwrap().into_records();
        assert_eq!(batch.len(), 5);
        assert_eq!(batch[0], energy::payment(1, 50.));
        assert!(batch[1].is(Opcode::PlayPointAbility));
        assert!(batch[2].is(Opcode::MoveToCorrection));
        let grant = |i: usize| {
            assert!(batch[i].is(Opcode::ApplyBuffCompact));
            let Fields::BuffApplication(b) = batch[i].fields().unwrap() else {
                panic!()
            };
            b.prefix
        };
        let reveal = grant(3);
        let sound = grant(4);
        assert_eq!(reveal.definition, BuffDefinition::Revealed.as_raw());
        assert_eq!((sound.definition, sound.duration_bits), (448, 0x4200));
        assert_eq!((sound.target, sound.source), (1500, 1500));
        assert_ne!(reveal.instance, sound.instance);
    }

    #[tokio::test]
    async fn karas_gust_and_devils_dust_stop_only_a_walking_caster_before_play() {
        for (slot, cost) in [(AbilitySlot::A, 65.), (AbilitySlot::C, 120.)] {
            for walking in [true, false] {
                let (_rooms, shared, caster, mut streams) = aral_streams(Hero::Karas);
                let mut room = shared.lock().unwrap();
                room.world.use_aral_lane().unwrap();
                room.world.set_external_bot_driver(true);
                room.world.tick = 30 * halcyon_sim::TICK_HZ;
                room.world
                    .entities
                    .set_position(0, Position { x: 0., y: 4. });
                let aim = Position { x: 7., y: 4. };
                if walking {
                    room.world.command(1, Command::MoveTo(aim)).unwrap();
                    room.world.step();
                    room.world.command(1, Command::Stop).unwrap();
                }
                room.world.step();
                room.scene_views[0].declarations(&[caster]);
                room.visible[0].insert(1);
                energy::publish(
                    &mut room,
                    &CombatEvent::CastReleased {
                        source: 1,
                        slot,
                        target: CastTarget::Point(aim),
                        energy_spent: Some(cost),
                    }
                    .into(),
                );
                let batch = streams[0].try_recv().unwrap().into_records();
                assert_eq!(batch[0], energy::payment(1, cost));
                let mut expected = vec![];
                if walking {
                    expected.push(Opcode::StopActor);
                    if slot == AbilitySlot::C {
                        expected.push(Opcode::MoveToCorrection);
                    }
                }
                expected.extend([
                    Opcode::PlayPointAbility,
                    Opcode::MoveToCorrection,
                    Opcode::ApplyBuffCompact,
                ]);
                if slot == AbilitySlot::C {
                    expected.push(Opcode::ApplyBuffCompact);
                }
                expected.push(Opcode::ApplyBuffCompact);
                assert_eq!(
                    batch[1..]
                        .iter()
                        .map(|m| m.known_opcode().unwrap())
                        .collect::<Vec<_>>(),
                    expected
                );
            }
        }
    }

    #[tokio::test]
    async fn immediate_goop_pays_before_stopping_a_walk_and_anchors_after_play() {
        for walking in [false, true] {
            let (_rooms, shared, caster, mut streams) = aral_streams(Hero::Skaarf);
            let mut room = shared.lock().unwrap();
            room.world.use_aral_lane().unwrap();
            room.world.set_external_bot_driver(true);
            room.world.tick = 30 * halcyon_sim::TICK_HZ;
            room.world
                .entities
                .set_position(0, Position { x: 0., y: 4. });
            let aim = Position { x: 7., y: 4. };
            if walking {
                room.world.command(1, Command::MoveTo(aim)).unwrap();
                room.world.step();
                assert!(
                    room.world
                        .entities
                        .movement_step(0, room.world.tick)
                        .is_some()
                );
                // The immediate release interrupts movement on the next step.
                room.world.command(1, Command::Stop).unwrap();
            }
            room.world.step();
            assert_eq!(
                room.world
                    .entities
                    .movement_step(0, room.world.tick - 1)
                    .is_some(),
                walking
            );
            room.scene_views[0].declarations(&[caster]);
            room.visible[0].insert(1);
            energy::publish(
                &mut room,
                &CombatEvent::CastReleased {
                    source: 1,
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(aim),
                    energy_spent: Some(50.),
                }
                .into(),
            );
            let batch = streams[0].try_recv().unwrap().into_records();
            assert_eq!(batch[0], energy::payment(1, 50.));
            let play = 1 + usize::from(walking);
            if walking {
                assert!(batch[1].is(Opcode::StopActor));
            }
            assert!(batch[play].is(Opcode::PlayPointAbility));
            assert!(batch[play + 1].is(Opcode::MoveToCorrection));
            assert!(
                matches!(batch[play + 2].fields(), Ok(Fields::BuffApplication(b))
                if b.prefix.definition == BuffDefinition::Revealed.as_raw())
            );
            assert_eq!(batch.len(), play + 3);
        }
    }

    #[tokio::test]
    async fn goop_release_after_windup_repeats_the_witnessed_walk_stop_after_payment() {
        crate::abilities::aral_input_tests::aral(Hero::Skaarf, |room, rx| {
            room.world.entities.set_ability_ranks(0, [3, 2, 0]);
            room.world
                .command(1, Command::MoveTo(Position { x: 10., y: 4. }))
                .unwrap();
            for _ in 0..2 {
                room.tick();
            }
            assert!(room.world.entities.position(0).x > 0.);
            let request = halcyon_protocol::RequestPointAbilityBody {
                coordinates: [7., 0., 4.],
                selector: 1,
            }
            .encode_padded();
            room.receive(0, 0, request).unwrap();
            for _ in 0..5 {
                room.tick();
            }
            let packets = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(crate::transport::Delivery::into_records)
                .collect::<Vec<_>>();
            let play = packets
                .iter()
                .position(|m| m.is(Opcode::PlayPointAbility))
                .unwrap();
            assert_eq!(packets[play - 2], energy::payment(1, 50.), "{packets:?}");
            assert!(packets[play - 1].is(Opcode::StopActor));
            assert!(packets[play + 1].is(Opcode::MoveToCorrection));
            assert!(
                matches!(packets[play + 2].fields(), Ok(Fields::BuffApplication(b))
                if b.prefix.definition == BuffDefinition::Revealed.as_raw())
            );
        });
    }
}
