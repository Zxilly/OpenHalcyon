use super::*;
use halcyon_protocol::Opcode;
use halcyon_sim::map_5v5::{TreantBarrier, TreantOrb};

const HERO: u32 = 1517 - 1499;
const TREANT: u32 = 9208 - 1499;

fn hex(message: &Message) -> String {
    message.body.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn c65272bb_healing_orb_landing_matches_the_recorded_bodies() {
    let before = ActorShieldState::default();
    let shields = ActorShieldState {
        barrier: f32::from_bits(0x42e3_45d1),
        ..before
    };
    let mut out = Vec::new();
    let mut write = |change| {
        append(&mut out, HERO, TREANT, change, |out, current| {
            out.push(
                ResourceChange {
                    actor: 1517,
                    value: current.barrier - before.barrier,
                    index: ActorResource::Barrier.raw(),
                    set_mode: 0,
                    flags: [1, 0],
                }
                .message(),
            );
        });
    };
    write(TreantRewardChange::Launched {
        orb: TreantOrb::HealingBarrier,
    });
    write(TreantRewardChange::Granted {
        recovery: 0x355c - 1499,
        barrier: Some(TreantBarrier {
            instance: 0x355d - 1499,
            shields,
        }),
    });
    write(TreantRewardChange::Pulse {
        hp: f32::from_bits(0x4107_c1f0),
        energy: f32::from_bits(0x40cb_a2e9),
    });
    let [recovery, barrier, shield, heal, energy] = &out[..] else {
        panic!("unexpected landing {out:?}")
    };
    // #42456 and #42457.
    assert!(recovery.is(Opcode::ApplyBuffCompact));
    assert_eq!(
        hex(recovery),
        "000005ed000023f84b800000355c00dc000000000000"
    );
    assert_eq!(hex(barrier), "000005ed000023f84b800000355d00dd000000000000");
    let read = |m| {
        let change = ResourceChange::read(m).unwrap();
        (
            change.actor,
            change.resource(),
            change.value.to_bits(),
            change.set_mode,
            change.flags,
        )
    };
    assert_eq!(
        read(shield),
        (1517, ActorResource::Barrier, 0x42e3_45d1, 0, [1, 0])
    );
    assert_eq!(
        *heal,
        Message::health_impact(1517, 9208, f32::from_bits(0x4107_c1f0), 5, 0, 0)
    );
    assert_eq!(
        read(energy),
        (1517, ActorResource::Energy, 0x40cb_a2e9, 0, [1, 0])
    );
}

#[test]
fn snapshots_keep_one_stack_and_the_defeated_treant_as_source() {
    let message = |buff, instance: u32| {
        active(
            HERO,
            ActiveTreantBuff {
                source: TREANT,
                instance: instance - 1499,
                buff,
                remaining_ticks: 160,
            },
        )
    };
    let zeros = "00000000".repeat(4);
    for (buff, instance, definition) in [
        (TreantBuff::Recovery, 0x355c, "00dc"),
        (TreantBuff::Barrier, 0x355d, "00dd"),
    ] {
        let message = message(buff, instance);
        assert!(message.is(Opcode::ApplyBuffExtended));
        assert_eq!(
            hex(&message),
            format!("000005ed000023f84800{instance:08x}{definition}0001{zeros}")
        );
    }
}
