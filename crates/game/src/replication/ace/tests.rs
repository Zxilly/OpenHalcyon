use super::*;
use crate::Opcode;

#[test]
fn both_aral_wipes_match_all_94_buff_modifier_and_level_frames() {
    let mut observed = Vec::new();
    let mut authored = Vec::new();
    for line in include_str!("../../modes/aral/fixtures/aral_ace.tsv")
        .lines()
        .skip(1)
    {
        let mut fields = line.split_whitespace();
        let frame = fields.next().unwrap();
        let opcode = u16::from_str_radix(fields.next().unwrap(), 16).unwrap();
        let level = fields.next().unwrap();
        let body = fields.next().unwrap();
        let bytes = crate::modes::aral::fixtures::bytes(body);
        if opcode == crate::wire_opcode::ApplyBuffCompact {
            let target = u32::from_str_radix(&body[..8], 16).unwrap();
            let instance = u32::from_str_radix(&body[20..28], 16).unwrap();
            let buff = if target <= 1505 {
                AceBuff::Regeneration
            } else {
                AceBuff::Minion
            };
            let base = u32::from(wire_id(0));
            append(
                &mut authored,
                target - base,
                AceEffect {
                    instance: instance - base,
                    buff,
                    remaining_ticks: buff.duration(),
                },
                buff.on_grant(level.parse().unwrap_or_default()),
            );
        }
        observed.push((frame, opcode, bytes));
    }
    assert_eq!(observed.len(), 94);
    assert_eq!(authored.len(), observed.len());
    for (mut m, (frame, opcode, body)) in authored.into_iter().zip(observed) {
        assert!(
            crate::transport::recording::is_recordable_message(m.clone()),
            "#{frame}"
        );
        m.pad_transport_body();
        assert_eq!((m.opcode, m.body), (opcode, body), "#{frame}");
    }
}

#[test]
fn restore_and_refresh_preserve_the_instance_without_releveling_or_restacking() {
    let mut out = Vec::new();
    let target = 8000;
    let effect = AceEffect {
        instance: 8333,
        buff: AceBuff::Minion,
        remaining_ticks: 100,
    };
    append(
        &mut out,
        target,
        effect,
        AceChange::Apply { level_up: false },
    );
    assert_eq!(out.len(), 4);
    let halcyon_protocol::Fields::BuffApplication(buff) = out[0].fields().unwrap() else {
        panic!("missing ace")
    };
    assert_eq!(buff.prefix.duration(), 5.);
    let instance = buff.prefix.instance;
    let modifiers = out
        .iter()
        .filter_map(AttributeChange::read)
        .collect::<Vec<_>>();
    assert_eq!(modifiers.len(), 3);
    out.clear();
    append(
        &mut out,
        target,
        AceEffect {
            remaining_ticks: 900,
            ..effect
        },
        AceChange::Refresh,
    );
    assert_eq!(out.len(), 1);
    let mutation = out[0].buff_mutation().unwrap();
    assert_eq!(mutation.instance, instance);
    assert_eq!(mutation.change, BuffChange::Duration(45.));
    out.clear();
    append(&mut out, target, effect, AceChange::Remove);
    assert_eq!(out.len(), 3);
    for (m, before) in out.iter().zip(modifiers) {
        assert!(m.is(Opcode::ModifyActorAttribute));
        assert_eq!(
            AttributeChange::read(m),
            Some(AttributeChange {
                value: -before.value,
                ..before
            })
        );
    }
}

#[tokio::test]
async fn native_witnesses_share_ordered_first_blood_kill_streak_and_ace_without_replay() {
    use crate::{Opcode, RoomPhase, Rooms, transport::Delivery};
    use halcyon_protocol::{
        ActorResource, AnnouncementBody, AnnouncementKey as Key, Fields, ResourceChange,
    };
    use halcyon_sim::{Command, Event, LifecycleEvent, Position};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::mpsc;
    use uuid::Uuid;
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 0, 0, 1, 1, 1],
            talent_levels: vec![],
            match_id: id,
            mode: "casual_aral".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    shared.lock().unwrap().phase(RoomPhase::Running);
    let (_, grant) = rooms.observe(id, Uuid::new_v4()).unwrap();
    let mut room = shared.lock().unwrap();
    let (tx, mut observer) = mpsc::channel(128);
    room.observers.get_mut(&grant).unwrap().live = Some(tx);
    let mut streams = [0, 3].map(|seat| crate::replication::aral_tests::connect(&mut room, seat));
    room.world.tick = halcyon_sim::ARAL_PREP_TICKS - 1;
    for i in 0..6 {
        room.world.entities.set_position(
            i,
            Position {
                x: if i < 3 { 0. } else { 1. },
                y: 0.,
            },
        );
    }
    room.tick();
    let read = |rx: &mut mpsc::Receiver<Delivery>| {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect::<Vec<_>>()
    };
    let keys = |messages: &[Message]| {
        messages
            .iter()
            .filter(|m| m.is(Opcode::MakeAnnouncement))
            .map(|m| AnnouncementBody::read_exact_or_padded(&m.body).unwrap().key)
            .collect::<Vec<_>>()
    };
    for rx in &mut streams {
        assert_eq!(keys(&read(rx)), [Key::Welcome; 7]);
    }
    while observer.try_recv().is_ok() {}
    for id in 4..=6 {
        room.world.entities.set_hp(id as usize - 1, 0.1);
        room.world.command(1, Command::Attack(id)).unwrap();
        let mut death = false;
        for _ in 0..80 {
            let events = room.tick_capturing_events();
            let observed = std::iter::from_fn(|| observer.try_recv().ok())
                .flatten()
                .collect::<Vec<_>>();
            let players = streams.each_mut().map(&read);
            if !events.contains(&Event::Lifecycle(LifecycleEvent::Death { id, killer: 1 })) {
                continue;
            }
            death = true;
            for batch in players.iter().chain([&observed]) {
                let dead = batch
                    .iter()
                    .position(|m| {
                        m.is(Opcode::ActorDeath)
                            && m.body.starts_with(&u32::from(wire_id(id)).to_be_bytes())
                    })
                    .unwrap();
                let reveal = &batch[dead + 1];
                let Fields::BuffApplication(buff) = reveal.fields().unwrap() else {
                    panic!("expected reveal")
                };
                assert_eq!(buff.prefix.definition, BuffDefinition::Revealed.as_raw());
                assert_eq!(buff.prefix.duration_bits, 0x4066);
                assert!(batch[dead + 2].is(Opcode::ActorRespawnTimer));
                assert_eq!(
                    AttributeChange::read(&batch[dead + 3]).unwrap().index,
                    AttributeChange::HERO_DEATHS_INDEX
                );
                let killer = batch
                    .iter()
                    .position(|m| {
                        AttributeChange::read(m).is_some_and(|a| {
                            a.index == AttributeChange::HERO_KILLS_INDEX && a.actor == 1500
                        })
                    })
                    .unwrap();
                let payment = ResourceChange::read(&batch[killer - 1]).unwrap();
                assert_eq!(payment.resource(), ActorResource::SpendableGold);
                assert_eq!(
                    ResourceChange::read(&batch[killer + 1]).unwrap().resource(),
                    ActorResource::KillStreak
                );
                match id {
                    4 => {
                        assert_eq!(keys(batch), [Key::FirstBlood; 7]);
                        assert!(
                            batch[dead + 4..dead + 11]
                                .iter()
                                .all(|m| m.is(Opcode::MakeAnnouncement))
                        );
                        assert_eq!(payment.value, 375.);
                    }
                    5 => assert!(keys(batch).is_empty()),
                    _ => {
                        assert_eq!(
                            keys(batch),
                            [[Key::HeroKillsImpressive; 7], [Key::Ace; 7]].concat()
                        );
                        assert!(
                            batch[killer + 2..killer + 9]
                                .iter()
                                .all(|m| m.is(Opcode::MakeAnnouncement))
                        );
                        let effects = batch
                            .iter()
                            .enumerate()
                            .filter_map(|(index, m)| match m.fields() {
                                Ok(Fields::BuffApplication(buff))
                                    if buff.prefix.definition == BuffDefinition::Ace.as_raw() =>
                                {
                                    Some((index, buff.prefix.target))
                                }
                                _ => None,
                            })
                            .collect::<Vec<_>>();
                        assert_eq!(
                            effects
                                .iter()
                                .map(|(_, target)| *target)
                                .collect::<Vec<_>>(),
                            [1502, 1501, 1500]
                        );
                        assert!(effects[0].0 > killer + 8);
                        let ace = batch
                            .iter()
                            .rposition(|m| m.is(Opcode::MakeAnnouncement))
                            .unwrap()
                            - 6;
                        assert!(ace > effects[2].0);
                    }
                }
            }
            break;
        }
        assert!(death, "missing credited death of {id}");
    }
    let mut joined = crate::replication::aral_tests::connect(&mut room, 1);
    room.tick();
    let snapshot = read(&mut joined);
    assert!(keys(&snapshot).is_empty());
    let restored = snapshot
        .iter()
        .filter_map(|m| match m.fields() {
            Ok(Fields::BuffApplication(b))
                if b.prefix.definition == BuffDefinition::Ace.as_raw() =>
            {
                Some((b.prefix.target, b.prefix.duration()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(restored.len(), 3);
    assert!(
        restored
            .iter()
            .all(|(_, seconds)| *seconds > 9. && *seconds < 10.)
    );
}
