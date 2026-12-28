//! Connection-scoped in-match pings and text presets for authenticated seats.
use crate::Room;
use crate::replication::{Batch, messages::wire_id};
use crate::transport;
use halcyon_protocol::{
    HudQuickMessage, HudQuickSelector as Quick, LiveFields, MapPing, MapPingSelector,
};
use halcyon_sim::{AbilitySlot, BasicItem, TICK_HZ};
use std::time::{Duration, Instant};

const MAX_MAP_COORDINATE: f32 = 512.;
// The shortest observed same-actor interval is 368 ms.
const MIN_INTERVAL: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuickRejection {
    RateLimited,
    ActorMismatch,
    Unsupported,
    InvalidOperands,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuickOutcome {
    Accepted,
    RateLimited,
    ActorMismatch,
    Unsupported,
    InvalidOperands,
    Unavailable,
}

impl From<&Result<(Quick, Option<u32>), QuickRejection>> for QuickOutcome {
    fn from(result: &Result<(Quick, Option<u32>), QuickRejection>) -> Self {
        match result {
            Ok(_) => Self::Accepted,
            Err(QuickRejection::RateLimited) => Self::RateLimited,
            Err(QuickRejection::ActorMismatch) => Self::ActorMismatch,
            Err(QuickRejection::Unsupported) => Self::Unsupported,
            Err(QuickRejection::InvalidOperands) => Self::InvalidOperands,
            Err(QuickRejection::Unavailable) => Self::Unavailable,
        }
    }
}

fn quick_selector_label(raw: u8) -> &'static str {
    match Quick::from_raw(raw) {
        Some(Quick::RecommendItem) => "RecommendItem",
        Some(Quick::ItemCooldown) => "ItemCooldown",
        Some(Quick::AbilityCooldown) => "AbilityCooldown",
        Some(Quick::Missing) => "Missing",
        Some(Quick::NotReady) => "NotReady",
        Some(Quick::Together) => "Together",
        Some(Quick::Careful) => "Careful",
        Some(Quick::Teamfight) => "Teamfight",
        Some(Quick::Vision) => "Vision",
        Some(Quick::NeedHelp) => "NeedHelp",
        Some(Quick::Sorry) => "Sorry",
        Some(Quick::DontGiveUp) => "DontGiveUp",
        Some(Quick::GoodLuck) => "GoodLuck",
        Some(Quick::GoodGame) => "GoodGame",
        None => "Unknown",
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Audience {
    Team,
    All,
    Visible,
}

impl Room {
    pub(crate) fn room_hud_connection(&self, index: usize, ch: usize) -> bool {
        let seat = &self.seats[index];
        let connected = if seat.peers[1].is_some() {
            ch == 1
        } else {
            ch == 0
                && seat.peers[0].is_some()
                && seat.world_actor_written
                && (self.legacy_aral()
                    || self.solo_scene()
                    || (self.shared_scene() && seat.control_world && seat.preamble.confirmed()))
        };
        connected && self.scene_views[index].knows(self.world.entities[index].id)
    }
}

pub(crate) fn submit(room: &mut Room, seat: usize, message: LiveFields<'_>) -> Batch {
    let now = Instant::now();
    let limited = room.seats[seat]
        .last_hud
        .is_some_and(|at| now.duration_since(at) < MIN_INTERVAL);
    let sender = room.world.entities.view(seat);
    let actor = u32::from(wire_id(sender.id));
    let team = sender.team;
    let (message, target, audience) = match message {
        LiveFields::MapPing(ping) if !limited && ping.actor == actor => {
            let Some((ping, target, audience)) = check_ping(room, seat, team, ping) else {
                return Vec::new();
            };
            (ping.message(), target, audience)
        }
        LiveFields::HudQuickMessage(mut quick) => {
            let result = check_quick(&quick, actor, limited).and_then(|selector| {
                quick_state(room, seat, selector, &mut quick).map(|target| (selector, target))
            });
            let selector_label = quick_selector_label(quick.selector);
            let outcome = QuickOutcome::from(&result);
            tracing::debug!(
                target: "openhalcyon::client_message",
                selector = %selector_label,
                ?outcome,
                "hud quick message"
            );
            let Ok((selector, target)) = result else {
                return Vec::new();
            };
            quick.padding = None;
            (
                quick.message(),
                target,
                if selector.visible_to_opponents() {
                    Audience::All
                } else {
                    Audience::Team
                },
            )
        }
        _ => return Vec::new(),
    };
    room.seats[seat].last_hud = Some(now);
    let mut shared = None;
    for (index, other) in room.seats.iter().enumerate() {
        let view = &room.scene_views[index];
        let viewer_team = room.world.entities[index].team;
        if index != seat
            && (viewer_team == team
                || match audience {
                    Audience::All => true,
                    Audience::Team => false,
                    Audience::Visible => room.world.visible(viewer_team, &sender),
                })
            && view.knows(sender.id)
            && target.is_none_or(|id| view.knows(id))
            && let Some(peer) = other.gameplay_peer()
        {
            peer.send(transport::Delivery::Team(
                shared
                    .get_or_insert_with(|| transport::TeamBatch::new(vec![message.clone()]))
                    .clone(),
            ));
        }
    }
    vec![message]
}

fn check_ping(
    room: &Room,
    seat: usize,
    team: u8,
    mut ping: MapPing,
) -> Option<(MapPing, Option<u32>, Audience)> {
    let selector = MapPingSelector::from_raw(ping.selector)?;
    if !(1..=3).contains(&ping.qualifier)
        || !ping.position.iter().all(|v| v.abs() <= MAX_MAP_COORDINATE)
    {
        return None;
    }
    if selector.social() {
        return (ping.target == Some(ping.actor)).then_some((
            ping,
            Some(room.world.entities[seat].id),
            Audience::Visible,
        ));
    }
    let Some(target) = ping.target else {
        return Some((ping, None, Audience::Team));
    };
    let actor = room
        .world
        .entities
        .iter_views()
        .find(|e| u32::from(wire_id(e.id)) == target)?;
    if actor.hp() <= 0.
        || !room.scene_views[seat].knows(actor.id)
        || !room.world.visible(team, &actor)
    {
        return None;
    }
    // Targeted tactical pings use the actor reference alone in all 13 captures.
    ping.position = [0.; 3];
    Some((ping, Some(actor.id), Audience::Team))
}

fn check_quick(
    quick: &HudQuickMessage,
    actor: u32,
    limited: bool,
) -> Result<Quick, QuickRejection> {
    if limited {
        return Err(QuickRejection::RateLimited);
    }
    if quick.actor != actor {
        return Err(QuickRejection::ActorMismatch);
    }
    let selector = Quick::from_raw(quick.selector).ok_or(QuickRejection::Unsupported)?;
    let valid = match selector {
        Quick::RecommendItem => {
            quick.target != Some(actor)
                && quick
                    .item_template()
                    .and_then(BasicItem::from_template)
                    .is_some()
        }
        Quick::ItemCooldown => quick.item_template().is_some(),
        Quick::AbilityCooldown => {
            quick.target.is_none()
                && quick.value.is_finite()
                && quick.value > 0.
                && ability_slot(quick.operand).is_some()
        }
        _ => quick.target.is_none() && quick.value == 0. && quick.operand == 0,
    };
    if !valid || quick.padding.is_some_and(|pad| pad != [0; 5]) {
        return Err(QuickRejection::InvalidOperands);
    }
    Ok(selector)
}

fn ability_slot(operand: u32) -> Option<AbilitySlot> {
    [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C]
        .get(operand as usize)
        .copied()
}

fn quick_state(
    room: &Room,
    seat: usize,
    selector: Quick,
    quick: &mut HudQuickMessage,
) -> Result<Option<u32>, QuickRejection> {
    let unavailable = QuickRejection::Unavailable;
    let world = &room.world;
    let sender = world.entities.view(seat);
    let remaining = match selector {
        Quick::RecommendItem => {
            let target = quick.target.ok_or(unavailable)?;
            let ally = world
                .entities
                .iter_views()
                .take(room.seats.len())
                .find(|e| e.team == sender.team && u32::from(wire_id(e.id)) == target)
                .ok_or(unavailable)?;
            return room.scene_views[seat]
                .knows(ally.id)
                .then_some(Some(ally.id))
                .ok_or(unavailable);
        }
        Quick::ItemCooldown => {
            world
                .hero_item_wire_slots(seat)
                .into_iter()
                .find(|s| s.item_id == quick.operand && s.charges == 0 && s.cooldown_remaining > 0.)
                .ok_or(unavailable)?
                .cooldown_remaining
        }
        Quick::AbilityCooldown => {
            let slot = ability_slot(quick.operand).ok_or(unavailable)?;
            if sender.ability_ranks()[slot as usize] == 0 {
                return Err(unavailable);
            }
            let mut ticks = world.actor_cooldowns(sender.id).ok_or(unavailable)?[slot as usize]
                .saturating_sub(world.tick);
            if let Some((0, recharge)) = world.ability_charge_state(sender.id, slot) {
                ticks = ticks.max(recharge);
            }
            ticks as f32 / TICK_HZ as f32
        }
        _ => return Ok(None),
    };
    quick.value = remaining;
    (remaining > 0.).then_some(None).ok_or(unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::manager::Rooms;
    use crate::replication::messages;
    use crate::{Message, Peer};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    #[test]
    fn quick_diagnostics_distinguish_unsupported_selectors_and_relay_outcomes() {
        let mut quick = HudQuickMessage {
            actor: 1500,
            selector: 0,
            target: None,
            value: 0.,
            operand: 0,
            padding: Some([0; 5]),
        };
        for value in [0, 1, 2, 14, 255] {
            quick.selector = value;
            let err = if value > Quick::GoodGame as u8 {
                QuickRejection::Unsupported
            } else {
                QuickRejection::InvalidOperands
            };
            assert_eq!(check_quick(&quick, 1500, false), Err(err));
        }
        for selector in 3..=13 {
            quick.selector = selector;
            assert_eq!(check_quick(&quick, 1500, false).unwrap() as u8, selector);
        }
        assert_eq!(
            check_quick(&quick, 1500, true),
            Err(QuickRejection::RateLimited)
        );
        assert_eq!(
            check_quick(&quick, 1501, false),
            Err(QuickRejection::ActorMismatch)
        );
        quick.padding = Some([1; 5]);
        assert_eq!(
            check_quick(&quick, 1500, false),
            Err(QuickRejection::InvalidOperands)
        );
    }

    #[test]
    fn archived_hud_messages_preserve_target_forms_and_unaligned_operands() {
        use crate::modes::aral::fixtures::indexed;
        use halcyon_protocol::Fields;
        let mut counts = [0; 7];
        for (game, packet, m) in indexed(include_str!("aral/fixtures/hud.tsv")) {
            let mut canonical = match m.fields().unwrap() {
                Fields::Live(LiveFields::MapPing(p)) => {
                    let sel = MapPingSelector::from_raw(p.selector).unwrap();
                    assert!((1..=3).contains(&p.qualifier));
                    if sel.social() {
                        assert_eq!(p.target, Some(p.actor));
                        counts[0] += 1;
                    } else if let Some(t) = p.target {
                        assert_ne!(p.actor, t);
                        assert_eq!(p.position, [0.; 3]);
                        counts[1] += 1;
                    } else {
                        counts[2] += 1;
                    }
                    p.message()
                }
                Fields::Live(LiveFields::HudQuickMessage(mut q)) => {
                    let sel = check_quick(&q, q.actor, false).unwrap();
                    counts[match sel {
                        Quick::RecommendItem => 3,
                        Quick::ItemCooldown => 4,
                        Quick::AbilityCooldown => 5,
                        _ => 6,
                    }] += 1;
                    q.padding = None;
                    q.message()
                }
                _ => panic!("{game} #{packet}"),
            };
            canonical.pad_transport_body();
            assert_eq!(canonical, m, "{game} #{packet}");
        }
        assert_eq!(counts, [30, 13, 41, 6, 4, 5, 33]);
    }

    #[tokio::test]
    async fn hud_enforces_actor_binding_visibility_audience_and_pacing() {
        let data = halcyon_data::GameData::builtin();
        let rooms = Rooms::new(
            "127.0.0.1".parse().unwrap(),
            "127.0.0.1".into(),
            1,
            Some(data.clone()),
        );
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: (0..6).map(|_| Uuid::new_v4()).collect(),
                mode: "casual_aral".into(),
                teams: vec![0, 0, 1, 0, 1, 1],
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world.select_hero(0, "Gwen", data).unwrap();
        let mut streams = Vec::new();
        let mut sender_spawn = messages::spawn(room.world.entities.view(0), &room.picks, None);
        sender_spawn.body[745] = 16;
        for i in 0..3 {
            let (tx, rx) = mpsc::channel(8);
            room.seats[i].peers[0] = Some(Peer {
                wire_buffs: room.wire_buff_instances.clone(),
                tx,
                generation: 1,
                stalled: watch::channel(false).0,
            });
            let mut own_spawn = messages::spawn(room.world.entities.view(i), &room.picks, None);
            own_spawn.body[745] = 16 + i as u8;
            room.scene_views[i].declarations(std::slice::from_ref(&sender_spawn));
            room.scene_views[i].declarations(std::slice::from_ref(&own_spawn));
            room.seats[i].world_actor_written = true;
            let mut owner = u32::from(wire_id(room.world.entities[i].id))
                .to_be_bytes()
                .to_vec();
            owner.extend([1, 0]);
            let preamble = &mut room.seats[i].preamble;
            for message in [
                Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
                Message::known(crate::Opcode::ConfirmSceneOwner, owner),
                Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
            ] {
                preamble.observe(&message, 1500 + i as u32);
            }
            streams.push(rx);
        }
        room.phase(crate::RoomPhase::Running);
        let mut ping = MapPing {
            actor: 1500,
            target: None,
            position: [3., 0., 2.],
            selector: 2,
            qualifier: 1,
        };
        assert!(room.receive(1, 0, ping.message()).unwrap().is_empty());
        ping.target = Some(1502);
        assert!(room.receive(0, 0, ping.message()).unwrap().is_empty());
        ping.target = None;
        ping.position[0] = f32::INFINITY;
        assert!(room.receive(0, 0, ping.message()).unwrap().is_empty());
        ping.position[0] = 3.;
        assert_eq!(
            room.receive(0, 0, ping.message()).unwrap(),
            [ping.message()]
        );
        assert_eq!(
            streams[1].try_recv().unwrap().into_records(),
            [ping.message()]
        );
        assert!(room.receive(0, 0, ping.message()).unwrap().is_empty());
        assert!(streams.iter_mut().all(|stream| stream.try_recv().is_err()));
        room.seats[0].last_hud = None;
        let mut teammate = messages::spawn(room.world.entities.view(1), &room.picks, None);
        teammate.body[745] = 17;
        room.scene_views[0].declarations(&[teammate]);
        ping.target = Some(1501);
        let mut canonical = ping;
        canonical.position = [0.; 3];
        assert_eq!(
            room.receive(0, 0, ping.message()).unwrap(),
            [canonical.message()]
        );
        assert_eq!(
            streams[1].try_recv().unwrap().into_records(),
            [canonical.message()]
        );
        assert!(streams[2].try_recv().is_err());
        for (selector, cross_team) in [
            (Quick::Vision, false),
            (Quick::GoodGame, true),
            (Quick::GoodLuck, true),
        ] {
            room.seats[0].last_hud = None;
            let quick = HudQuickMessage {
                actor: 1500,
                selector: selector as u8,
                target: None,
                value: 0.,
                operand: 0,
                padding: None,
            };
            assert_eq!(
                room.receive(0, 0, quick.message()).unwrap(),
                [quick.message()]
            );
            assert_eq!(
                streams[1].try_recv().unwrap().into_records(),
                [quick.message()]
            );
            if cross_team {
                assert_eq!(
                    streams[2].try_recv().unwrap().into_records(),
                    [quick.message()]
                );
            }
            assert!(streams.iter_mut().all(|stream| stream.try_recv().is_err()));
        }

        room.seats[0].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            tx: room.seats[0].peers[0].as_ref().unwrap().tx.clone(),
            generation: 2,
            stalled: watch::channel(false).0,
        });
        room.seats[0].world_actor_written = false;
        room.seats[0].last_hud = None;
        ping.selector = MapPingSelector::ThumbsUp as u8;
        assert!(room.receive(0, 1, ping.message()).unwrap().is_empty());
        ping.target = Some(ping.actor);
        ping.position = [0.; 3];
        assert!(room.receive(0, 0, ping.message()).unwrap().is_empty());
        assert_eq!(
            room.receive(0, 1, ping.message()).unwrap(),
            [ping.message()]
        );
        assert_eq!(
            streams[1].try_recv().unwrap().into_records(),
            [ping.message()]
        );
        assert!(streams[2].try_recv().is_err());

        room.seats[0].last_hud = None;
        let mut q = HudQuickMessage {
            actor: 1500,
            selector: Quick::RecommendItem as u8,
            target: Some(1502),
            value: 0.,
            operand: 539,
            padding: None,
        };
        assert!(room.receive(0, 1, q.message()).unwrap().is_empty());
        q.target = Some(1501);
        assert_eq!(room.receive(0, 1, q.message()).unwrap(), [q.message()]);
        assert_eq!(streams[1].try_recv().unwrap().into_records(), [q.message()]);
        assert!(streams[2].try_recv().is_err());

        room.seats[0].last_hud = None;
        q.target = None;
        q.selector = Quick::ItemCooldown as u8;
        q.value = 999.;
        let flask = halcyon_sim::AralStarter::HealingFlask.grant();
        q.operand = flask.template;
        assert!(room.receive(0, 1, q.message()).unwrap().is_empty());
        room.world
            .activate_healing_flask(1, flask.instance)
            .unwrap();
        let result = room.receive(0, 1, q.message()).unwrap();
        q.value = room.world.flask_cooldown_ticks().unwrap() as f32 / TICK_HZ as f32;
        assert_eq!(result, [q.message()]);
        assert_eq!(streams[1].try_recv().unwrap().into_records(), result);

        room.seats[0].last_hud = None;
        q.selector = Quick::AbilityCooldown as u8;
        q.value = 999.;
        q.operand = AbilitySlot::B as u32;
        assert!(room.receive(0, 1, q.message()).unwrap().is_empty());
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        room.world
            .command(
                1,
                halcyon_sim::Command::Cast {
                    slot: AbilitySlot::B,
                    target: halcyon_sim::CastTarget::SelfCast,
                },
            )
            .unwrap();
        room.world.step();
        let result = room.receive(0, 1, q.message()).unwrap();
        let deadline = room.world.actor_cooldowns(1).unwrap()[AbilitySlot::B as usize];
        q.value = (deadline - room.world.tick) as f32 / TICK_HZ as f32;
        assert_eq!(result, [q.message()]);
        assert_eq!(streams[1].try_recv().unwrap().into_records(), result);
        assert!(streams[2].try_recv().is_err());
    }
}
