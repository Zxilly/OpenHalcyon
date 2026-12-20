//! Spin Up has a persistent controller and separate, locally expiring
//! refresh grants. The cap only limits the two attribute changes.
use crate::replication::{Batch, SeatTickFrame, messages};
use crate::{Message, Room};
use halcyon_protocol::{AttributeChange, BuffApplication, BuffDefinition as Buff, BuffPrefix};
use halcyon_sim::{
    CombatEvent, Event, NativeItemStat, SPIN_UP_ATTACK_SPEED, SPIN_UP_MOVE_SPEED, SimBuffKind,
};

pub(super) fn reset(id: u32, out: &mut Batch) {
    let actor = u32::from(messages::wire_id(id));
    out.push(super::scene::hero_passives::controller_stack(
        id,
        Buff::SawHeroicPerkSpinUp,
        0,
    ));
    out.push(messages::modifier(
        actor,
        NativeItemStat::AttackSpeed,
        -SPIN_UP_ATTACK_SPEED,
    ));
    out.push(messages::modifier(
        actor,
        NativeItemStat::MoveSpeedFlat,
        -SPIN_UP_MOVE_SPEED,
    ));
}

fn grant(actor: u32, instance: u32, seconds: f32) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(actor, instance, Buff::SawHeroicPerkSpinUp, seconds),
        extras: None,
        suffix: &[],
    }
    .to_message()
    .expect("Spin Up refresh")
}

fn insert(out: &mut Batch, actor: u32, message: Message) {
    let i = out
        .iter()
        .position(|m| {
            AttributeChange::read(m).is_some_and(|v| {
                v.actor == actor
                    && (v.index == NativeItemStat::AttackSpeed.wire_index()
                        || v.index == NativeItemStat::MoveSpeedFlat.wire_index())
            })
        })
        .unwrap_or(out.len());
    // 36d93919 #3803..3806: refresh, attack and movement deltas,
    // then the projectile release. At cap the two deltas disappear.
    out.insert(i, message);
}

pub(crate) fn collect(room: &mut Room, events: &[Event], frames: &mut [SeatTickFrame]) {
    for event in events {
        let Event::Combat(CombatEvent::BuffApplied { buff, .. }) = event else {
            continue;
        };
        if buff.kind != SimBuffKind::SawSpinUp {
            continue;
        }
        let actor = u32::from(messages::wire_id(buff.target));
        let message = grant(
            actor,
            room.allocate_combat_buff_instance(),
            buff.remaining_seconds,
        );
        for (seat, frame) in frames.iter_mut().enumerate() {
            let team = usize::from(room.world.entities[seat].team);
            if room.seats[seat].scene_events_ready()
                && room.seats[seat].gameplay_peer().is_some()
                && room.scene_views[seat].knows(buff.target)
                && room.visible[team].contains(&buff.target)
            {
                insert(&mut frame.phase1_declare_aoi, actor, message.clone());
            }
        }
        room.publish_observer_actors(&[buff.target], &[message]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::aral::fixtures;
    use halcyon_protocol::Opcode;

    #[test]
    fn controller_resets_once_then_each_shot_gets_a_compact_refresh() {
        // The original stream contains 34 increments, 27 refreshes at cap,
        // individually decayed stacks, and a full Roadie Run consumption.
        let mut opening = Vec::new();
        reset(6, &mut opening);
        assert_eq!(opening.len(), 3);
        let rows = include_str!("fixtures/saw_spin_up.tsv")
            .lines()
            .skip(1)
            .map(|line| {
                let parts = line.split_whitespace().collect::<Vec<_>>();
                let [packet, _, opcode, body] = parts[..] else {
                    panic!("{line}")
                };
                (
                    packet,
                    Message::new(
                        u16::from_str_radix(opcode, 16).unwrap(),
                        fixtures::bytes(body),
                    ),
                )
            })
            .collect::<Vec<_>>();
        let stack = opening[0].buff_stack().unwrap();
        assert_eq!(stack.target, 1505);
        assert_eq!(
            stack.instance,
            super::super::scene::spawn_stage::periodic_instance(Buff::SawHeroicPerkSpinUp, 6)
        );
        let mut native = rows[0].1.body.clone();
        native[4..8].copy_from_slice(&stack.instance.to_be_bytes());
        opening[0].pad_transport_body();
        assert_eq!(opening[0].body, native);
        for (message, (_, want)) in opening.iter_mut().skip(1).zip(&rows[1..3]) {
            message.pad_transport_body();
            assert_eq!(message, want);
        }
        let mut count = 0;
        let mut shots = 0;
        let mut cap = 0;
        let mut i = 3;
        while i < rows.len() {
            let (packet, ref message) = rows[i];
            if message.is(Opcode::ApplyBuffCompact) {
                let instance = u32::from_be_bytes(message.body[10..14].try_into().unwrap());
                let mut got = grant(1505, instance, 3.5);
                got.pad_transport_body();
                assert_eq!(got, *message, "#{packet}");
                shots += 1;
                i += 1;
                if count == 12 {
                    cap += 1;
                    continue;
                }
                let mut phase = vec![rows[i].1.clone(), rows[i + 1].1.clone()];
                insert(&mut phase, 1505, got);
                assert_eq!(phase[0], *message);
            }
            let speed = AttributeChange::read(&rows[i].1).unwrap();
            let movement = AttributeChange::read(&rows[i + 1].1).unwrap();
            let diff = (speed.value / SPIN_UP_ATTACK_SPEED).round() as i32;
            assert_eq!((speed.index, movement.index), (15, 18));
            assert!((movement.value - diff as f32 * SPIN_UP_MOVE_SPEED).abs() < 1e-5);
            assert!(matches!(diff, 1 | -1 | -12), "#{packet}");
            count += diff;
            assert!((0..=12).contains(&count), "#{packet}");
            i += 2;
        }
        assert_eq!((shots, cap, count), (61, 27, 12));
    }
}
