//! Mode variables (`0x041F`), Blitz flyouts/talents, and tick updates for
//! 3v3 Halcyon Fold and `Blitz`.

use super::setup::is_blitz;
use crate::RoomPhase;
use crate::modes::scene::mode_variables::{
    COUNTDOWN_DO_ROUNDING_KEY, COUNTDOWN_DURATION_KEY, COUNTDOWN_PAUSED_KEY, COUNTDOWN_START_KEY,
    TEAM_1_SCORE_KEY, TEAM_2_SCORE_KEY,
};
use crate::replication::{Batch, messages};
use crate::room::{Room, Seat, authorize_talent_level};
use crate::transport;
use halcyon_protocol::{AttributeChange, Flyout, FlyoutText, Message};
use halcyon_sim::{ActorView, BlitzTalentSlot, Event, Kind, TICK_HZ, World};
use halcyon_sim::{LifecycleEvent, ObjectiveEvent};
use halcyon_types::KnownQueue;

pub(crate) fn mode_var_message(key: u32, word: u32) -> Message {
    halcyon_protocol::ModifyGameModeVarBody { key, value: word }.encode_padded()
}

pub(crate) fn blitz_mode_var_snapshot(world: &World) -> Vec<Message> {
    let Some(blitz) = world.blitz_state() else {
        return Vec::new();
    };
    let start_seconds = (blitz.variant.prep_ticks() / TICK_HZ) as u32;
    let duration_seconds = (blitz.variant.duration_ticks() / TICK_HZ) as u32;
    let paused = u32::from(world.blitz_prep_active() || blitz.sudden_death);
    vec![
        mode_var_message(COUNTDOWN_START_KEY, start_seconds),
        mode_var_message(COUNTDOWN_DURATION_KEY, duration_seconds),
        mode_var_message(COUNTDOWN_PAUSED_KEY, paused),
        mode_var_message(COUNTDOWN_DO_ROUNDING_KEY, 0),
        mode_var_message(TEAM_1_SCORE_KEY, blitz.team_points[0]),
        mode_var_message(TEAM_2_SCORE_KEY, blitz.team_points[1]),
    ]
}

fn blitz_player_score(actor: u32, points: u32, set: bool) -> Message {
    AttributeChange {
        actor: u32::from(messages::wire_id(actor)),
        source: u32::MAX,
        value: points as f32,
        index: AttributeChange::BLITZ_POINTS_INDEX,
        layer: AttributeChange::BLITZ_POINTS_LAYER,
        set_mode: u8::from(set),
    }
    .message()
}

pub(crate) fn append_blitz_score_snapshot(out: &mut Batch, actor: ActorView<'_>) {
    if actor.kind == Kind::Hero && actor.mode_score() > 0 {
        out.push(blitz_player_score(actor.id, actor.mode_score(), true));
    }
}

/// Publishes the completed scoreboard independently of earlier score deltas.
pub(crate) fn append_blitz_settlement_scores(out: &mut Batch, world: &World) {
    if world.blitz_state().is_some() {
        out.extend(
            world
                .entities
                .iter_views()
                .filter(|actor| actor.kind == Kind::Hero)
                .map(|actor| blitz_player_score(actor.id, actor.mode_score(), true)),
        );
    }
}

/// Emits live `0x041F` team score / pause updates and `0x0440` Blitz score/gameover flyouts.
pub(crate) fn publish_tick(room: &mut Room, events: &[Event]) {
    if super::is_managed(room.known_queue) {
        for event in events {
            let Event::Lifecycle(LifecycleEvent::Death { id, .. }) = *event else {
                continue;
            };
            for index in 0..room.world.entities.len() {
                let tower = room.world.entities.view(index);
                if room.world.protecting_outer_turret(&tower) != Some(id) {
                    continue;
                }
                let slot = room
                    .world
                    .halcyon_fold_structure_slot(tower.id)
                    .or_else(|| room.world.blitz_structure_slot(tower.id));
                if let Some(message) = slot
                    .and_then(|s| {
                        crate::replication::structure_effects::Opening::fold_blitz(s, true)
                    })
                    .and_then(|o| o.unlock())
                {
                    let actor = tower.id;
                    crate::abilities::publish_visible(room, &[actor], &[message]);
                }
            }
        }
    }
    if !is_blitz(room.known_queue) || room.world.blitz_state().is_none() {
        return;
    }
    let mut frames = Vec::new();
    let mut visible_score_flyouts = Vec::new();
    for ev in events {
        match *ev {
            Event::Objective(ObjectiveEvent::BlitzPoints {
                team,
                points,
                source,
                target,
                total,
            }) => {
                let hero_scorer = (1..=6).contains(&source)
                    && room
                        .world
                        .entities
                        .gameplay_index(source)
                        .is_some_and(|idx| {
                            let actor = &room.world.entities[idx];
                            actor.kind == Kind::Hero && actor.team == team
                        });
                let text = match points {
                    1 => Some(FlyoutText::OnePoint),
                    2 => Some(FlyoutText::TwoPoints),
                    3 => Some(FlyoutText::ThreePoints),
                    _ => None,
                };
                if let Some(text) = text
                    && hero_scorer
                    && room.world.blitz_state().is_some_and(|b| {
                        b.variant == halcyon_sim::map_blitz::BlitzVariant::Standard
                    })
                {
                    // In Standard Blitz the label is anchored to the defeated actor
                    // and the parameter identifies the credited hero.
                    visible_score_flyouts.push((
                        [target, source],
                        Flyout::new(
                            u32::from(messages::wire_id(target)),
                            text,
                            u32::from(messages::wire_id(source)),
                        )
                        .to_message(),
                    ));
                } else if let Some(text) = text {
                    let anchor = if source > 0 { source } else { 1 };
                    frames.push(
                        Flyout::new(u32::from(messages::wire_id(anchor)), text, total).to_message(),
                    );
                }
                let key = if team == 0 {
                    TEAM_1_SCORE_KEY
                } else {
                    TEAM_2_SCORE_KEY
                };
                frames.push(mode_var_message(key, total));
                if hero_scorer {
                    frames.push(blitz_player_score(source, u32::from(points), false));
                }
            }
            Event::Objective(ObjectiveEvent::BlitzPrepEnded) => {
                frames.push(mode_var_message(COUNTDOWN_PAUSED_KEY, 0));
            }
            Event::Objective(ObjectiveEvent::BlitzSuddenDeath) => {
                frames.push(mode_var_message(COUNTDOWN_PAUSED_KEY, 1));
            }
            Event::Lifecycle(LifecycleEvent::End { winner }) => {
                frames.push(
                    Flyout::new(
                        u32::from(messages::wire_id(1)),
                        FlyoutText::GameOver,
                        u32::from(winner) + 1,
                    )
                    .to_message(),
                );
            }
            _ => {}
        }
    }
    if frames.is_empty() {
        return;
    }
    let batch = transport::TeamBatch::new(frames.clone());
    for peer in room.seats.iter().filter_map(Seat::gameplay_peer) {
        peer.send(transport::Delivery::Team(batch.clone()));
    }
    room.publish_observers(&frames);
    for (actors, flyout) in visible_score_flyouts {
        crate::abilities::publish_visible(room, &actors, &[flyout]);
    }
}

/// Authorizes and applies a Blitz, Practice, or solo-ARAL `0x0481` -> `0x0484` talent equip on
/// either channel.
pub(crate) fn talent_response(
    room: &mut Room,
    seat: usize,
    selection: halcyon_protocol::TalentSelection,
) -> Batch {
    use halcyon_protocol::{EquippedTalent, TalentSelection};
    if !(is_blitz(room.known_queue)
        || matches!(
            room.known_queue,
            Some(KnownQueue::Practice | KnownQueue::BattleRoyaleBotsSolo)
        ))
        || room.phase != RoomPhase::Running
        || room.seats[seat].gameplay_peer().is_none()
    {
        return Vec::new();
    }
    let hero = &room.world.entities[seat];
    let Some(level) = authorize_talent_level(room, seat, hero.type_id, selection) else {
        return Vec::new();
    };
    let actor = hero.id;
    let hero_type_id = hero.type_id;
    if room.world.blitz_state().is_some() {
        let slot = match selection {
            TalentSelection::Slot0 => BlitzTalentSlot::Slot0,
            TalentSelection::Slot1 => BlitzTalentSlot::Slot1,
            TalentSelection::Slot2 => BlitzTalentSlot::Slot2,
            TalentSelection::NoTalent => BlitzTalentSlot::NoTalent,
        };
        if room
            .world
            .equip_blitz_talent(actor, slot, level, room.data.as_deref())
            .is_err()
        {
            return Vec::new();
        }
    } else if let Some(data) = room.data.as_deref() {
        let resolved = selection
            .slot()
            .and_then(|slot| halcyon_sim::World::hero_talent_id(hero_type_id, slot, Some(data)))
            .zip(std::num::NonZeroU8::new(level));
        if room.world.set_named_talent(actor, resolved, data).is_err() {
            return Vec::new();
        }
    }
    let equipped = EquippedTalent {
        actor: u32::from(messages::wire_id(actor)),
        selection,
        level,
    };
    let mut batch = vec![
        selection.request(),
        equipped.message().expect("validated Blitz talent equip"),
    ];
    let restored = std::mem::take(&mut room.seats[seat].talent_invalidated);
    if room.seats[seat].equipped_talent.replace(equipped) != Some(equipped) || restored {
        crate::room::apply_talent_wire_effects(
            room,
            seat,
            hero_type_id,
            equipped.actor,
            selection,
            level,
            &mut batch,
        );
        let tick = room.world.tick;
        if let Some(view) = room.scene_views.get_mut(seat) {
            view.mirror.observe_batch(&batch, tick);
        }
        let shared = transport::TeamBatch::new(batch.clone());
        for (i, other) in room.seats.iter().enumerate() {
            if i != seat
                && let Some(peer) = other.gameplay_peer()
            {
                if let Some(view) = room.scene_views.get_mut(i) {
                    view.mirror.observe_batch(&batch, tick);
                }
                peer.send(transport::Delivery::Team(shared.clone()));
            }
        }
        room.publish_observers(&batch);
    }
    batch
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn standard_blitz_hero_score_flyout_names_victim_and_scorer() {
        let (_rooms, _, shared, mut receiver, _) =
            crate::protocol_invariants_tests::confirm_seeded_solo_room(
                "blitz_bots_solo",
                Some(["Alpha", "Gwen", "Grace", "Petal", "Ozo", "Lyra"]),
                None,
                Some(83),
            );
        let mut room = shared.lock().unwrap();
        for peer in 1..6 {
            room.world.entities[peer].bot = false;
        }
        let origin = room.world.entities.position(0);
        room.world.entities.set_position(3, origin);
        room.world.entities.set_hp(3, 1.0);
        let victim = room.world.entities[3].id;
        let scorer = room.world.entities[0].id;
        room.world.tick = halcyon_sim::map_blitz::BLITZ_PREP_TICKS;
        room.tick();
        while receiver.try_recv().is_ok() {}
        room.world
            .command(scorer, halcyon_sim::Command::Attack(victim))
            .unwrap();
        // Alpha's first ordinary hit lands two ticks after its play event.
        for _ in 0..6 {
            room.tick();
        }
        assert_eq!(room.world.blitz_state().unwrap().team_points, [1, 0]);
        let mut score_flyouts = Vec::new();
        while let Ok(delivery) = receiver.try_recv() {
            score_flyouts.extend(
                delivery
                    .into_records()
                    .iter()
                    .filter_map(Message::flyout)
                    .filter(|flyout| flyout.text() == Some(FlyoutText::OnePoint)),
            );
        }
        assert_eq!(
            score_flyouts,
            [Flyout::new(
                u32::from(messages::wire_id(victim)),
                FlyoutText::OnePoint,
                u32::from(messages::wire_id(scorer)),
            )]
        );
    }

    #[tokio::test]
    async fn practice_populates_hero_talents_and_handles_equip_and_unequip() {
        use halcyon_protocol::{
            Fields, HeroSpawnBody, LiveFields, TalentSelection, UnequipTalentBody,
        };

        let (_rooms, _, shared, _, _) = crate::protocol_invariants_tests::confirm_seeded_solo_room(
            "5v5_practice",
            None,
            None,
            Some(1),
        );
        let mut room = shared.lock().unwrap();
        room.unlock_all_talents = true;
        assert!(room.talent_mode_enabled());
        let actor = room.world.entities.view(0);
        let wire_actor = u32::from(messages::wire_id(actor.id));
        let mut body = HeroSpawnBody::new(u32::from(actor.type_id), 0, wire_actor, 1, 14);
        crate::room::populate_hero_spawn_body(&room, actor, &mut body);
        let encoded = body.encode();
        // Every talent slot in 5v5_practice must carry a positive CE level so the stock
        // Windows 4.13 client renders valid talent cards instead of Level 0 / OOB garbage.
        assert!(
            encoded.body[597..705].iter().any(|&b| b != 0),
            "5v5_practice 0x03F3 must populate talent descriptors"
        );
        let equip = room
            .receive(0, 0, TalentSelection::Slot0.request())
            .unwrap();
        assert!(equip.iter().any(|m| {
            matches!(
                m.fields(),
                Ok(Fields::Live(LiveFields::TalentEquipped(eq)))
                    if eq.actor == wire_actor
                        && eq.selection == TalentSelection::Slot0
                        && eq.level > 0
            )
        }));
        let unequip = room
            .receive(0, 0, UnequipTalentBody { actor: wire_actor }.encode())
            .unwrap();
        assert!(unequip.iter().any(|m| {
            matches!(
                m.fields(),
                Ok(Fields::Live(LiveFields::TalentEquipped(eq)))
                    if eq.actor == wire_actor
                        && eq.selection == TalentSelection::NoTalent
                        && eq.level == 0
            )
        }));
    }
}
