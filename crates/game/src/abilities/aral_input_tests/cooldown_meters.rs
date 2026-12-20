use super::*;
use crate::modes::aral::fixtures::bytes;
use crate::replication::hero_progress;
use halcyon_protocol::{ActorResource, ResourceChange};

mod reboot;
mod vanguard_hits;

#[tokio::test]
async fn blood_for_blood_grants_update_capacity_and_fill_once() {
    aral(EntityTemplate::Ardan, |room, _| {
        room.world.entities.set_skill_points(0, 5);
        assert_eq!(room.world.actor_secondary_resource(1), Some((0., 10.)));
        let request = Message::known(Opcode::RequestUpgradeAbility, [1, 0, 0, 0, 0, 0]);
        // ARAL 04 #1838, #1847, #1872, #24956, #32501.
        for (index, (level, attribute)) in [
            (4, "000005dcffffffff41a000002b000100000000000000"),
            (4, "000005dcffffffff419800002b000100000000000000"),
            (4, "000005dcffffffff419000002b000100000000000000"),
            (7, "000005dcffffffff418800002b000100000000000000"),
            (8, "000005dcffffffff418000002b000100000000000000"),
        ]
        .into_iter()
        .enumerate()
        {
            room.world.tick += 2;
            room.world.entities.set_level(0, level);
            let mut reply = room.receive(0, 0, request.clone()).unwrap();
            assert_eq!(reply.len(), if index == 0 { 4 } else { 3 });
            assert_eq!(reply[0], request);
            for message in &mut reply[1..] {
                message.pad_transport_body();
            }
            assert!(reply[1].is(Opcode::GrantAbility));
            assert_eq!(reply[1].body[..], bytes("000005dc00000001000000000000"));
            assert!(reply[2].is(Opcode::ModifyActorAttribute));
            assert_eq!(reply[2].body[..], bytes(attribute));
            if index == 0 {
                assert!(reply[3].is(Opcode::ModifyActorResource));
                assert_eq!(reply[3].body[..], bytes("000005dc41a00000030101000000"));
            }
            let capacity = 20. - index as f32;
            assert_eq!(
                room.world.actor_secondary_resource(1),
                Some((capacity, capacity))
            );
            room.world.tick += 1;
            if index == 2 {
                // Level four still cannot take a fourth point.
                assert!(room.receive(0, 0, request.clone()).unwrap().is_empty());
                assert_eq!(room.world.entities.skill_points(0), 2);
            }
            for e in room.world.step() {
                assert!(!matches!(
                    e,
                    Event::Progression(ProgressionEvent::SecondaryResource { id: 1, .. })
                ));
            }
        }
    });
}

#[test]
fn cooldown_resource_deltas_preserve_the_recorded_modes() {
    use halcyon_sim::World;
    let mut world = World::new(5, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    let queue = Some(KnownQueue::CasualAral);
    // ARAL 00 #11807, #12592, #31400 and ARAL 04 #3573.
    for (template, id, current, delta, hex) in [
        (
            EntityTemplate::Alpha,
            2,
            97.14286,
            -100. / 35.,
            "000005ddc036db6e030001000000",
        ),
        (
            EntityTemplate::Alpha,
            2,
            f32::from_bits(0x3e70_0bc4),
            0.12,
            "000005dd3e700bc4030101000000",
        ),
        (
            EntityTemplate::Alpha,
            2,
            100.,
            0.068,
            "000005dd42c80000030101000000",
        ),
        (
            EntityTemplate::Ardan,
            1,
            18. - 18.1,
            -18.1,
            "000005dcbdcccd00030101000000",
        ),
    ] {
        world.entities[(id - 1) as usize].type_id = template.as_raw();
        let e = ProgressionEvent::SecondaryResource {
            origin: halcyon_sim::SecondaryOrigin::Effect,
            id,
            current,
            max: if id == 1 { 18. } else { 100. },
            delta,
        }
        .into();
        let (_, message) = hero_progress::secondary_update(&world, queue, &e).unwrap();
        assert_eq!(
            ResourceChange::read(&message).unwrap().resource(),
            ActorResource::SecondaryResource
        );
        assert_eq!(message.body[..], bytes(hex));
    }
}

#[test]
fn blood_for_blood_attack_reduction_uses_the_current_rank() {
    let mut world = halcyon_sim::World::new(11, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    world.entities[0].type_id = EntityTemplate::Ardan.as_raw();
    for (duration, hex) in [
        (18., "000005dcd875fe29bf6666670000"),
        (17., "000005dcd875fe29bf59999a0000"),
        (16., "000005dcd875fe29bf4ccccd0000"),
    ] {
        let event = HeroAbilityEvent::BloodForBloodReduction {
            source: 1,
            seconds: duration * 0.05,
        }
        .into();
        let mut out = Vec::new();
        hero_progress::append(&world, &mut out, &event, |_| false);
        assert!(out.is_empty());
        hero_progress::append(&world, &mut out, &event, |id| id == 1);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].body[..], bytes(hex));
    }
}
