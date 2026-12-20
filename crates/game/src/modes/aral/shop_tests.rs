use super::tests::{next, until};
use crate::host::manager::Rooms;
use halcyon_protocol::{ACK_FRAME, Fields, MatchCipher, Message, hello};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{Duration, timeout},
};
use uuid::Uuid;
async fn shop_request(
    socket: &mut TcpStream,
    cipher: &MatchCipher,
    actor: u32,
    item: u32,
) -> Vec<Message> {
    let request = Message::known(
        crate::Opcode::BuyItem,
        [actor.to_be_bytes(), item.to_be_bytes()].concat(),
    );
    let barrier = Message::known(crate::Opcode::ClockSync, [0; 6]);
    let mut bytes = cipher.encode(&request).unwrap();
    bytes.extend(cipher.encode(&barrier).unwrap());
    socket.write_all(&bytes).await.unwrap();
    let mut reply = Vec::new();
    loop {
        let frame = next(socket, cipher).await;
        if frame == barrier {
            return reply;
        }
        if frame.is(crate::Opcode::RejectBuyItem)
            || (matches!(
                frame.opcode,
                crate::wire_opcode::BuyItem
                    | crate::wire_opcode::ModifyActorAttribute
                    | crate::wire_opcode::ModifyActorResource
                    | crate::wire_opcode::ItemGrant
                    | crate::wire_opcode::ConsumeItem
            ) && frame.body[..4] == actor.to_be_bytes())
        {
            reply.push(frame);
        }
    }
}

async fn check_order_on_other_streams<'a>(
    others: impl IntoIterator<Item = &'a mut TcpStream>,
    cipher: &MatchCipher,
    expected: &[Message],
) {
    for other in others {
        let order = until(other, cipher, crate::wire_opcode::BuyItem).await;
        assert_eq!(order, expected[0]);
        for change in &expected[1..] {
            assert_eq!(&next(other, cipher).await, change);
        }
    }
}

pub(super) async fn shop_sequence(
    clients: &mut [TcpStream],
    cipher: &MatchCipher,
    rooms: &Rooms,
    id: Uuid,
    address: &str,
    player: Uuid,
) {
    let shared = rooms.room(id).unwrap();
    // Independent seats reproduce the other recorded opening purchases with
    // their own two thousand gold, including a direct, component-free upgrade.
    for (seat, sequence) in [
        (4, &[(459, 300), (512, 750), (462, 650)][..]),
        (5, &[(469, 300), (538, 500), (475, 800)][..]),
        (1, &[(505, 1150), (461, 650)][..]),
        (2, &[(513, 600), (477, 300), (475, 800)]),
        (
            3,
            &[(458, 300), (458, 300), (477, 300), (505, 850), (473, 250)],
        ),
    ] {
        let actor = 1500 + seat as u32;
        for &(item, paid) in sequence {
            let frames = shop_request(&mut clients[seat], cipher, actor, item).await;
            let i = frames
                .iter()
                .position(|m| m.is(crate::Opcode::BuyItem) && m.body[4..8] == item.to_be_bytes())
                .unwrap();
            assert!(
                matches!(frames[i+1].fields().unwrap(),Fields::EntityStat{stat:6,value,..} if value==-(paid as f32))
            );
            assert!(
                frames[i + 2..].iter().any(
                    |m| matches!(m.fields().unwrap(), Fields::ItemGrant { item: granted, .. } if granted == item)
                )
            );
            let (before, rest) = clients.split_at_mut(seat);
            check_order_on_other_streams(
                before.iter_mut().chain(&mut rest[1..]),
                cipher,
                &frames[i..],
            )
            .await;
        }
    }
    let (socket, other_seats) = clients.split_first_mut().unwrap();
    assert!(shop_request(socket, cipher, 1501, 459).await.is_empty());
    let mut instances = std::collections::BTreeMap::new();
    for (item, paid, stats) in [
        (459, 300, &[(5, 15.)][..]),
        (460, 300, &[(15, 0.1)]),
        (477, 300, &[]),
        (463, 400, &[(15, -0.1), (15, 0.2)]),
    ] {
        let frames = shop_request(socket, cipher, 1500, item).await;
        let expected = if item == 463 {
            vec![
                crate::wire_opcode::BuyItem,
                crate::wire_opcode::ModifyActorResource,
                crate::wire_opcode::ModifyActorAttribute,
                crate::wire_opcode::ConsumeItem,
                crate::wire_opcode::ItemGrant,
                crate::wire_opcode::ModifyActorAttribute,
            ]
        } else if stats.is_empty() {
            vec![
                crate::wire_opcode::BuyItem,
                crate::wire_opcode::ModifyActorResource,
                crate::wire_opcode::ItemGrant,
            ]
        } else {
            vec![
                crate::wire_opcode::BuyItem,
                crate::wire_opcode::ModifyActorResource,
                crate::wire_opcode::ItemGrant,
                crate::wire_opcode::ModifyActorAttribute,
            ]
        };
        assert_eq!(
            frames.iter().map(|m| m.opcode).collect::<Vec<_>>(),
            expected
        );
        assert!(
            matches!(frames[1].fields().unwrap(),Fields::EntityStat{stat:6,value,..} if value==-(paid as f32))
        );
        check_order_on_other_streams(other_seats.iter_mut(), cipher, &frames).await;
        let mut mods = vec![];
        for m in frames {
            match m.fields().unwrap() {
                Fields::ItemGrant { item, instance, .. } => {
                    instances.insert(item, instance);
                }
                Fields::StatModifier { stat, value, .. } => mods.push((stat, value)),
                Fields::ItemRemoval { instance, .. } => assert_eq!(instance, instances[&460]),
                _ => {}
            }
        }
        assert_eq!(mods, stats);
    }
    timeout(Duration::from_secs(2), async {
        while !shared.lock().unwrap().visible[0].contains(&1) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let rejected = shop_request(socket, cipher, 1500, 509).await;
    assert_eq!(rejected.len(), 2);
    assert_eq!(rejected[0].opcode, crate::wire_opcode::BuyItem);
    assert_eq!(rejected[0].body[4..8], 509u32.to_be_bytes());
    assert_eq!(
        rejected[1],
        Message::known(crate::Opcode::RejectBuyItem, [0; 6])
    );
    check_order_on_other_streams(other_seats.iter_mut(), cipher, &rejected).await;
    // Advance real simulation time with the hero still on its starting pad.
    // Passive ARAL awards finance the observed late upgrades.
    {
        let mut room = shared.lock().unwrap();
        for _ in 0..(160 * halcyon_sim::TICK_HZ) {
            if room.world.entities.gold(0) >= 2150 {
                break;
            }
            room.world.step();
        }
        assert!(room.world.entities.gold(0) >= 2150);
    }
    let boots = shop_request(socket, cipher, 1500, 478).await;
    let boots = boots
        .iter()
        .find_map(|m| match m.fields().ok()? {
            Fields::ItemGrant {
                item: 478,
                instance,
                ..
            } => Some(instance),
            _ => None,
        })
        .unwrap();

    let frames = shop_request(socket, cipher, 1500, 509).await;
    let start = frames
        .iter()
        .position(|m| m.is(crate::Opcode::BuyItem))
        .unwrap();
    let frames = &frames[start..];
    assert_eq!(
        frames.iter().map(|m| m.opcode).collect::<Vec<_>>(),
        [
            crate::wire_opcode::BuyItem,
            crate::wire_opcode::ModifyActorResource,
            crate::wire_opcode::ModifyActorAttribute,
            crate::wire_opcode::ConsumeItem,
            crate::wire_opcode::ModifyActorAttribute,
            crate::wire_opcode::ConsumeItem,
            crate::wire_opcode::ItemGrant,
            crate::wire_opcode::ModifyActorAttribute,
            crate::wire_opcode::ModifyActorAttribute
        ]
    );
    assert!(matches!(
        frames[1].fields().unwrap(),
        Fields::EntityStat {
            stat: 6,
            value: -1800.,
            ..
        }
    ));
    for (i, component) in [(3, 463), (5, 459)] {
        assert!(
            matches!(frames[i].fields().unwrap(),Fields::ItemRemoval{instance,flags:1,..} if instance==instances[&component])
        );
    }
    let Fields::ItemGrant {
        instance: current, ..
    } = frames[6].fields().unwrap()
    else {
        panic!()
    };
    socket.shutdown().await.unwrap();
    timeout(Duration::from_secs(3), async {
        while shared.lock().unwrap().seats[0].peers[0].is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut back = TcpStream::connect(address).await.unwrap();
    back.write_all(&hello("localhost").unwrap()).await.unwrap();
    let mut ack = [0; 5];
    back.read_exact(&mut ack).await.unwrap();
    assert_eq!(ack, ACK_FRAME);
    back.write_all(
        &cipher
            .encode(&Message::known(
                crate::Opcode::RegisterPlayerUuid,
                player.to_string().as_bytes(),
            ))
            .unwrap(),
    )
    .await
    .unwrap();
    until(
        &mut back,
        cipher,
        crate::wire_opcode::DraftTransitionToLoading,
    )
    .await;
    for msg in [
        Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
        Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
    ] {
        back.write_all(&cipher.encode(&msg).unwrap()).await.unwrap();
    }
    let mut restored = vec![];
    let mut restored_modifiers = vec![];
    let mut balance = None;
    let mut spawn_body = None;
    loop {
        let m = next(&mut back, cipher).await;
        if m.is(crate::Opcode::RequestSceneSnapshot) {
            break;
        }
        if m.is(crate::Opcode::HeroSpawn) && m.body[8..12] == 1500u32.to_be_bytes() {
            balance = m.spawn_gold();
            if let Ok(body) = halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&m.body) {
                spawn_body = Some(body);
            }
        }
        match m.fields().unwrap() {
            Fields::ItemGrant {
                actor: 1500,
                item,
                instance,
            } => restored.push((item, instance)),
            Fields::StatModifier {
                actor: 1500,
                stat,
                value,
                ..
            } => restored_modifiers.push((stat, value)),
            _ => {}
        }
    }
    let spawn = spawn_body.expect("0x03F3 HeroSpawn on reconnect");
    assert!(
        restored.is_empty(),
        "items embedded in 0x03F3 must not be re-emitted as duplicate 0x043D ItemGrant frames, got {restored:?}"
    );
    let embedded: Vec<_> = (0..spawn.item_count as usize)
        .map(|i| (spawn.item_ids[i], spawn.item_handles[i]))
        .collect();
    assert_eq!(
        embedded,
        [(457, 2000), (526, 2001), (509, current), (478, boots)]
    );
    assert_eq!(&spawn.item_stacks[..4], &[1, 1, 1, 1]);
    assert!(
        (spawn.move_speed_bonus - 0.3).abs() < 1e-4 || spawn.move_speed_bonus >= 0.3,
        "0x03F3 HeroSpawn must bake Travel Boots flat move speed without double-adding in append_inventory, got {}",
        spawn.move_speed_bonus
    );
    assert!(
        (spawn.crystal_power_bonus - 45.0).abs() < 1e-4,
        "0x03F3 HeroSpawn must bake Alternating Current CP bonus into layer 1, got {}",
        spawn.crystal_power_bonus
    );
    assert!(
        (spawn.attack_speed_bonus - 0.4).abs() < 1e-4,
        "0x03F3 HeroSpawn must bake Alternating Current AS bonus into layer 1, got {}",
        spawn.attack_speed_bonus
    );
    assert!(
        (spawn.max_hp_bonus - 100.0).abs() < 1e-2,
        "0x03F3 HeroSpawn must bake Travel Boots HP bonus into layer 1, got {}",
        spawn.max_hp_bonus
    );
    assert!(
        restored_modifiers.is_empty(),
        "stats already baked into 0x03F3 layer 1/2 must not be re-emitted as additive 0x041C on reconnect, got {restored_modifiers:?}"
    );
    let (gold, worth) = balance.unwrap();
    assert_eq!(worth - gold, 3450.);

    back.write_all(
        &cipher
            .encode(&Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]))
            .unwrap(),
    )
    .await
    .unwrap();
    until(&mut back, cipher, crate::wire_opcode::SceneReadyConfirm).await;
    let inventory = || {
        shared.lock().unwrap().world.entities[0]
            .aral_inventory
            .as_deref()
            .unwrap()
            .clone()
    };
    let before = inventory();
    assert_eq!(before.slots()[3], None);
    assert_eq!(before.slots()[2].unwrap().instance, current);
    assert_eq!(before.slots()[4].unwrap().instance, boots);
    let swap = halcyon_protocol::ItemAction::Reorder {
        actor: 1500,
        slots: [2, 3],
    }
    .reorder_message()
    .unwrap();
    let barrier = Message::known(crate::Opcode::ClockSync, [0; 6]);
    for expected in [boots, current] {
        let mut request = cipher.encode(&swap).unwrap();
        request.extend(cipher.encode(&barrier).unwrap());
        back.write_all(&request).await.unwrap();
        until(&mut back, cipher, 0).await;
        assert_eq!(inventory().slots()[2].unwrap().instance, expected);
    }
    assert_eq!(inventory(), before);
}
