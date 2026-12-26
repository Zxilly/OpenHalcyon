use super::*;

#[tokio::test]
async fn rise_hits_leave_the_permanent_frostguard_controller_alone() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Reim.as_raw(),
        EntityTemplate::Glaive.as_raw(),
        EntityTemplate::Sayoc.as_raw(),
    );
    let mut guard = shared.lock().unwrap();
    let room = &mut *guard;
    let reim = room.world.entities[0].id;
    // Retail 8033dd36 #631: one extended self controller, duration -1.
    let mut scene = Vec::new();
    crate::modes::scene::hero_passives::append(
        &room.world,
        room.world.entities.view(0),
        &mut scene,
    );
    let controllers: Vec<_> = scene
        .iter()
        .filter_map(|message| match message.fields().ok()? {
            Fields::BuffApplication(buff) if buff.prefix.definition == 652 => Some(buff),
            _ => None,
        })
        .collect();
    let [controller] = controllers.as_slice() else {
        panic!("expected exactly one Frostguard controller");
    };
    assert_eq!(controller.prefix.target, 1500);
    assert_eq!(controller.prefix.source, controller.prefix.target);
    assert_eq!(controller.prefix.duration(), -1.);
    assert_eq!(controller.extras.unwrap().stacks, 1);

    let pool = ActiveSimBuff {
        source: reim,
        target: reim,
        kind: SimBuffKind::FortifiedHealth,
        instance: 1,
        remaining_seconds: 2.5,
        stacks: 1,
    };
    assert_eq!(
        resolve_sim_buff_for_actor(&room.world, &mut pool.clone()),
        None
    );

    // Chilling hits change the fortified pool, not the controller lifetime.
    let events = [
        CombatEvent::BuffApplied {
            projectile: None,
            buff: pool,
        }
        .into(),
        CombatEvent::BuffUpdated {
            target: reim,
            instance: pool.instance,
            remaining_seconds: Some(pool.remaining_seconds),
            stacks: None,
        }
        .into(),
    ];
    let frames = collect_tick_frames(
        &room.world,
        &mut room.ability_wire,
        &room.seats,
        &room.scene_views,
        &events,
    );
    assert!(
        frames
            .impact_and_cleanup
            .iter()
            .flat_map(|(_, batch)| batch)
            .all(|message| !message.is(Opcode::ModifyBuffDuration)
                && !matches!(message.fields(), Ok(Fields::BuffApplication(buff))
                    if buff.prefix.definition == BuffDefinition::ReimPerkFrost.as_raw()))
    );
}
