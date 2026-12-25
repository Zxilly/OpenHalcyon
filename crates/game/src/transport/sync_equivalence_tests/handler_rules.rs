//! One test per client handler rule read from `libGameKindred.so`.
//! `scripts/audit_client_handlers.py` prints the handler addresses.
use super::*;
use halcyon_protocol::{
    ActorUndeadBody, BuffMutation, BuffStack, CooldownMode, ForcedMoveMode, ItemAction,
    ItemActivationMode,
};

const HERO: u32 = FIRST_HERO_ACTOR;

fn hero(model: &mut WireClientModel) -> &mut WireActorView {
    model.actors.get_mut(&HERO).unwrap()
}

fn impact(operand: f32) -> Message {
    let mut body = [0; ImpactBody::BODY_LEN];
    ImpactBody {
        target: HERO,
        source: HERO + 1,
        operand,
        word: 0,
        byte: 0,
        flag: 0,
    }
    .write_body(&mut body)
    .unwrap();
    Message::known(Opcode::HealthImpact, body)
}

fn resource(resource: ActorResource, value: f32, set_mode: u8) -> Message {
    ResourceChange {
        actor: HERO,
        value,
        index: resource.raw(),
        set_mode,
        flags: [0; 2],
    }
    .message()
}

fn attribute(stat: NativeItemStat, layer: u8, value: f32, set_mode: u8) -> Message {
    let mut body = [0; AttributeChange::BODY_LEN];
    AttributeChange {
        actor: HERO,
        source: HERO,
        value,
        index: stat.wire_index(),
        layer,
        set_mode,
    }
    .write_body(&mut body)
    .unwrap();
    Message::known(Opcode::ModifyActorAttribute, body)
}

fn dead() -> Message {
    ActorDeadBody { actor: HERO }.encode_padded()
}

fn death() -> Message {
    Message::actor_death(HERO, HERO + 1)
}

fn stop(position: [f32; 3]) -> Message {
    let mut body = [0; StopActorBody::BODY_LEN];
    StopActorBody {
        actor: HERO,
        values: position,
        flag: 0,
    }
    .write_body(&mut body)
    .unwrap();
    Message::known(Opcode::StopActor, body)
}

#[test]
fn attribute_gain_keeps_the_filled_share_and_loss_only_clamps() {
    // Base 100, flat 50, amplification 0.5: maximum 225.
    let layers = StatLayers([100., 50., 0.5, 0.]);
    for (layer, value, set_mode, expected) in [
        (1, 50., 0, 90. + 90. * (75. / 225.)),
        (2, 0.5, 0, 90. + 90. * (75. / 225.)),
        (1, -50., 0, 90.),
        (0, -90., 0, 90.),
        (0, 0., 1, 75.),
    ] {
        let mut model = declared_hero();
        hero(&mut model).hp = 90.;
        hero(&mut model).pools.as_mut().unwrap().health = layers;
        model.ingest(
            &[attribute(NativeItemStat::Health, layer, value, set_mode)],
            1,
        );
        let hp = hero(&mut model).hp;
        assert!((hp - expected).abs() < 0.01, "layer {layer}: {hp}");
    }
}

#[test]
fn fortified_health_never_absorbs_more_than_current_hp() {
    let mut model = declared_hero();
    (hero(&mut model).hp, hero(&mut model).fortified) = (10., 100.);
    model.ingest(&[impact(-60.)], 1);
    assert_eq!((hero(&mut model).hp, hero(&mut model).fortified), (0., 90.));
}

#[test]
fn an_empty_bar_ignores_impacts_and_health_deltas() {
    let mut model = declared_hero();
    (hero(&mut model).hp, hero(&mut model).barrier) = (0., 30.);
    model.ingest(
        &[
            impact(50.),
            impact(-20.),
            resource(ActorResource::Hp, 25., 0),
        ],
        1,
    );
    assert_eq!((hero(&mut model).hp, hero(&mut model).barrier), (0., 30.));
    model.ingest(&[resource(ActorResource::Hp, 25., 1)], 2);
    assert_eq!(hero(&mut model).hp, 25.);
}

#[test]
fn a_dead_actor_ignores_energy_deltas_but_accepts_an_absolute_value() {
    let mut model = declared_hero();
    hero(&mut model).pools.as_mut().unwrap().energy = StatLayers([100., 0., 0., 0.]);
    model.ingest(&[death(), resource(ActorResource::Energy, 40., 0)], 1);
    assert_eq!(hero(&mut model).energy, 0.);
    model.ingest(&[resource(ActorResource::Energy, 400., 1)], 2);
    assert_eq!(hero(&mut model).energy, 100.);
}

#[test]
fn fortified_health_has_no_upper_clamp_and_no_negative_balance() {
    let mut model = declared_hero();
    model.ingest(&[resource(ActorResource::FortifiedHealth, 5000., 0)], 1);
    assert_eq!(hero(&mut model).fortified, 5000.);
    model.ingest(&[resource(ActorResource::FortifiedHealth, -5.0, 1)], 2);
    assert_eq!(hero(&mut model).fortified, 0.);
}

#[test]
fn only_a_gold_gain_counts_as_earned() {
    let mut model = declared_hero();
    let gold = |value| resource(ActorResource::SpendableGold, value, 0);
    model.ingest(&[gold(300.), gold(-250.), gold(-100.)], 1);
    let actor = hero(&mut model);
    assert_eq!((actor.gold, actor.earned_gold), (0., 300.));
}

#[test]
fn life_follows_alive_dying_dead_and_a_corpse_ignores_stop() {
    let mut model = declared_hero();
    let start = hero(&mut model).position;
    model.ingest(&[dead()], 1);
    assert_eq!(hero(&mut model).life, ClientLifeState::Alive);
    model.ingest(&[death(), stop([5., 0., 5.])], 2);
    assert_eq!(hero(&mut model).life, ClientLifeState::Dying);
    assert_eq!(hero(&mut model).position, start);
    model.ingest(&[dead(), death(), stop([5., 0., 5.])], 3);
    assert_eq!(hero(&mut model).life, ClientLifeState::Dead);
    assert_eq!(hero(&mut model).position, start);
}

#[test]
fn respawn_keeps_shields_granted_to_the_corpse() {
    let mut model = declared_hero();
    let respawn = ActorRespawnBody {
        actor: HERO,
        position: [1., 0., 2.],
    };
    model.ingest(
        &[
            death(),
            resource(ActorResource::Barrier, 40., 0),
            respawn.encode_padded(),
        ],
        1,
    );
    let actor = hero(&mut model);
    assert_eq!((actor.life, actor.hp), (ClientLifeState::Alive, 100.));
    assert_eq!(actor.barrier, 40.);
}

#[test]
fn level_up_scales_the_gain_and_raises_the_respawn_refill() {
    let growth = hero_growth(EntityTemplate::Idris.as_raw().into()).hp;
    assert!(growth > 0.);
    let level = |operand| {
        LevelUpBody {
            actor: HERO,
            operand,
        }
        .encode_padded()
    };
    let mut model = declared_hero();
    hero(&mut model).hp = 50.;
    hero(&mut model).level = 10.;
    // Only two of the five levels fit below the cap of 12.
    model.ingest(&[level(5)], 1);
    let actor = hero(&mut model);
    assert_eq!(actor.level, 12.);
    assert!((actor.hp - (50. + growth)).abs() < 0.01);
    assert!((actor.full().unwrap().hp - (100. + 2. * growth)).abs() < 0.01);
    let respawn = ActorRespawnBody {
        actor: HERO,
        position: [0.; 3],
    };
    model.ingest(&[death(), respawn.encode_padded()], 2);
    assert!((hero(&mut model).hp - (100. + 2. * growth)).abs() < 0.01);
}

#[test]
fn a_forced_move_ignores_corrections() {
    let mut model = declared_hero();
    let mut body = [0; PositionBody::BODY_LEN];
    PositionBody {
        actor: HERO,
        x: 8.,
        y: 9.,
    }
    .write_body(&mut body)
    .unwrap();
    let fix = Message::known(Opcode::MoveToCorrection, body);
    let start = hero(&mut model).position;
    hero(&mut model).dashing = true;
    model.ingest(std::slice::from_ref(&fix), 1);
    assert_eq!(hero(&mut model).position, start);
    hero(&mut model).dashing = false;
    model.ingest(&[fix], 2);
    assert_eq!(hero(&mut model).position, [8., start[1], 9.]);
}

#[test]
fn a_cooldown_keeps_its_first_configuration() {
    const KEY: u32 = 77;
    let init = |value, config_value| {
        InitCooldownBody {
            owner: HERO,
            key: KEY,
            value,
            config_value,
            flags: [0; 6],
        }
        .encode_padded()
    };
    let mut model = declared_hero();
    model.ingest(&[init(4., 9.), init(2., 30.)], 0);
    let slot = hero(&mut model).cooldowns[&KEY];
    assert_eq!(slot.max_duration, 9.);
    assert_eq!(slot.ends_at, expiry(2., 0));
    model.ingest(&[init(0., 9.)], 1);
    assert_eq!(hero(&mut model).cooldowns[&KEY].ends_at, None);
}

#[test]
fn ability_charges_add_or_set_by_mode() {
    const KEY: u32 = 9;
    let charge = |operand, mode| {
        ModifyAbilityChargesBody {
            owner: HERO,
            ability_slot: KEY,
            operand,
            mode,
        }
        .encode_padded()
    };
    let mut model = declared_hero();
    model.ingest(&[charge(3, 1), charge(2, 0)], 1);
    assert_eq!(hero(&mut model).charges[&KEY], 5);
    model.ingest(&[charge(1, 1)], 2);
    assert_eq!(hero(&mut model).charges[&KEY], 1);
}

#[test]
fn visibility_and_inventory_follow_their_records() {
    let mut model = declared_hero();
    let grant = |item, instance| {
        ItemGrantBody {
            actor: HERO,
            item,
            instance,
        }
        .encode_padded()
    };
    model.ingest(
        &[
            Message::actor_visibility(HERO, 1, 2, [3, 4]),
            grant(40, 900),
            grant(40, ItemGrantBody::STACK_EXISTING),
        ],
        1,
    );
    let actor = hero(&mut model);
    assert_eq!(actor.visibility[&1], (2, [3, 4]));
    assert_eq!(actor.inventory(), BTreeMap::from([(40, 2)]));
}

#[test]
fn timeout_spares_a_buff_that_waits_for_its_cancel() {
    let end = |change, instance| {
        BuffMutation {
            target: HERO,
            instance,
            change,
            padding: &[],
        }
        .to_message()
        .unwrap()
    };
    let expires =
        |definition: BuffDefinition| definition.native_flags().client_expires_on_timeout();
    // The table lets both expire. Only the stay-alive bit that the client sets
    // at run time keeps Withdraw.
    assert!(expires(BuffDefinition::Withdraw) && expires(BuffDefinition::Stunned));
    let mut model = declared_hero();
    model.ingest(
        &[
            grant(BuffDefinition::Withdraw, 1, 8.),
            grant(BuffDefinition::Stunned, 2, 3.),
            end(BuffChange::Timeout, 1),
            end(BuffChange::Timeout, 2),
        ],
        1,
    );
    assert!(hero(&mut model).buffs.keys().eq(&[1]));
    model.ingest(&[end(BuffChange::Cancel, 1)], 2);
    assert!(hero(&mut model).buffs.is_empty());
}

#[test]
fn forced_move_packet_starts_dash_blocks_corrections_and_move_order_clears_it() {
    let mut model = declared_hero();
    let start = hero(&mut model).position;
    let dash = ForcedMove {
        actor: HERO,
        speed: 14.,
        destination: [12., 0., 6.],
        mode: ForcedMoveMode::Dash,
    }
    .message();
    let fix = Message::position(HERO as u16, 8., 9.);
    model.ingest(&[dash, fix.clone()], 1);
    let actor = hero(&mut model);
    assert!(actor.dashing);
    assert!(!actor.settled);
    assert_eq!(actor.position, start);
    assert_eq!(actor.fixed_at, 0);
    assert_eq!(model.moments, 1);

    let move_to = MoveToBody {
        selector: 16,
        x: 3.,
        y: 4.,
    }
    .encode();
    model.ingest(&[move_to, fix.clone()], 2);
    let actor = hero(&mut model);
    assert!(!actor.dashing);
    assert!(!actor.settled);
    assert_eq!(actor.position, [8., start[1], 9.]);
    assert_eq!(actor.fixed_at, 2);

    let server_move = ServerMoveBody {
        selector: 16,
        values: [4., 0., 5.],
        flag: 0,
    }
    .encode();
    let move_and_face = MoveAndFaceBody {
        actor: HERO,
        reference: HERO + 1,
        values: [5., 0., 6.],
    }
    .encode();
    model.ingest(
        &[
            ForcedMove {
                actor: HERO,
                speed: 10.,
                destination: [1., 0., 1.],
                mode: ForcedMoveMode::Knockback,
            }
            .message(),
            server_move,
        ],
        3,
    );
    assert!(!hero(&mut model).dashing);
    assert!(!hero(&mut model).settled);

    model.ingest(&[stop([2., 1., 3.])], 4);
    assert!(hero(&mut model).settled);
    assert_eq!(hero(&mut model).position, [2., 1., 3.]);

    model.ingest(&[move_and_face], 5);
    assert!(!hero(&mut model).settled);
}

#[test]
fn teleport_keeps_elevation_on_respawn_approach_and_replaces_it_otherwise() {
    let mut model = declared_hero();
    hero(&mut model).position = [1., 2.5, 3.];
    let dash = ForcedMove {
        actor: HERO,
        speed: 12.,
        destination: [4., 2.5, 5.],
        mode: ForcedMoveMode::Dash,
    }
    .message();
    let approach = Message::actor_relocation(HERO, [10., 0., 20.], RESPAWN_APPROACH);
    model.ingest(&[dash, approach], 2);
    let actor = hero(&mut model);
    assert_eq!(actor.position, [10., 2.5, 20.]);
    assert_eq!(actor.fixed_at, 2);
    assert!(actor.settled);
    assert!(!actor.dashing);

    let relocation = Message::actor_relocation(HERO, [15., 4.25, 25.], 0);
    model.ingest(&[relocation], 3);
    assert_eq!(hero(&mut model).position, [15., 4.25, 25.]);
}

#[test]
fn ability_overrides_insert_replace_clear_and_drop_with_buff_end() {
    let override_msg = |key, replacement, flag| {
        OverrideAbilityBody {
            actor: HERO,
            key,
            replacement,
            flag,
        }
        .encode()
    };
    let clear_msg = |key| ClearAbilityOverrideBody { actor: HERO, key }.encode();
    let cancel = |instance| {
        BuffMutation {
            target: HERO,
            instance,
            change: BuffChange::Cancel,
            padding: &[],
        }
        .to_message()
        .unwrap()
    };
    let mut model = declared_hero();
    model.ingest(
        &[
            override_msg(8, 101, 1),
            override_msg(9, 102, 0),
            override_msg(10, 103, 1),
            override_msg(8, 201, 1),
        ],
        1,
    );
    assert_eq!(
        hero(&mut model).ability_overrides,
        BTreeMap::from([(8, 201), (9, 102), (10, 103)])
    );

    model.ingest(&[clear_msg(9)], 2);
    assert_eq!(
        hero(&mut model).ability_overrides,
        BTreeMap::from([(8, 201), (10, 103)])
    );

    // Lance's empowered-attack buff clears override keys 8, 9, 10 when cancelled.
    model.ingest(
        &[
            grant(BuffDefinition::LanceEmpoweredAutoattackAvailable, 50, 5.),
            cancel(50),
        ],
        3,
    );
    assert!(hero(&mut model).ability_overrides.is_empty());

    // Rona's second-hit buff clears override keys 10, 11, 12 when cancelled.
    model.ingest(
        &[
            override_msg(10, 310, 1),
            override_msg(11, 311, 1),
            override_msg(12, 312, 1),
            override_msg(7, 307, 1),
            grant(BuffDefinition::RonaSecondHitAvailable, 51, 5.),
            cancel(51),
        ],
        4,
    );
    assert_eq!(
        hero(&mut model).ability_overrides,
        BTreeMap::from([(7, 307)])
    );
}

#[test]
fn visibility_tracks_each_index_independently_and_ignores_unknown_actors() {
    let mut model = declared_hero();
    model.ingest(
        &[
            Message::actor_visibility(HERO, 0, 1, [0x01, 0x02]),
            Message::actor_visibility(HERO, 1, 2, [0x03, 0x04]),
            Message::actor_visibility(HERO, 0, 3, [0x05, 0x06]),
            Message::actor_visibility(HERO + 99, 0, 7, [0xFF, 0xFF]),
        ],
        1,
    );
    assert_eq!(
        hero(&mut model).visibility,
        BTreeMap::from([(0, (3, [0x05, 0x06])), (1, (2, [0x03, 0x04]))])
    );
    assert!(!model.actors.contains_key(&(HERO + 99)));
}

#[test]
fn buff_compact_extended_duration_refresh_and_stack_modes_follow_native_rules() {
    let mutate = |change, instance| {
        BuffMutation {
            target: HERO,
            instance,
            change,
            padding: &[],
        }
        .to_message()
        .unwrap()
    };
    let stack = |instance, count, mode: u8| {
        BuffStack {
            target: HERO,
            instance,
            count,
            suffix: &[mode, 0],
        }
        .to_message()
        .unwrap()
    };
    assert!(
        !BuffDefinition::TakaHeroicPerkKi
            .native_flags()
            .client_expires_on_timeout()
    );

    let mut model = declared_hero();
    let extended = grant_with_extras(
        BuffDefinition::Stunned,
        2,
        4.,
        Some(BuffExtras {
            stacks: 3,
            words: [0; 4],
        }),
    );
    let caine_ammo = grant_with_extras(
        BuffDefinition::CaineAmmoPerk,
        4,
        -1.,
        Some(BuffExtras {
            stacks: 4,
            words: [0; 4],
        }),
    );
    model.ingest(
        &[
            grant(BuffDefinition::Stunned, 1, 2.),
            extended,
            grant(BuffDefinition::TakaHeroicPerkKi, 3, 4.),
            caine_ammo,
        ],
        1,
    );
    assert_eq!(hero(&mut model).buffs[&1].stacks, 1);
    assert_eq!(hero(&mut model).buffs[&2].stacks, 3);

    // 0x0441 duration refresh protects against an earlier 0x0446 timeout.
    model.ingest(&[mutate(BuffChange::Duration(10.), 1)], 5);
    assert_eq!(hero(&mut model).buffs[&1].refreshed_at, Some(5));
    assert_eq!(hero(&mut model).buffs[&1].expires, expiry(10., 5));
    model.ingest(
        &[
            mutate(BuffChange::Timeout, 1),
            mutate(BuffChange::Timeout, 3),
        ],
        6,
    );
    assert!(hero(&mut model).buffs.contains_key(&1));
    assert!(hero(&mut model).buffs.contains_key(&3));

    // 0x0443 stack updates: mode 0 adds (signed delta), non-zero sets absolute,
    // and Caine ammo count 0 removes the instance.
    model.ingest(
        &[
            stack(2, 2, 0),
            stack(2, (-10i32) as u32, 0),
            stack(2, 7, 1),
            stack(4, 0, 1),
        ],
        7,
    );
    assert_eq!(hero(&mut model).buffs[&2].stacks, 7);
    assert!(!hero(&mut model).buffs.contains_key(&4));

    // Explicit 0x0445 CancelBuff unconditionally removes stay-alive buffs.
    model.ingest(&[mutate(BuffChange::Cancel, 3)], 8);
    assert!(!hero(&mut model).buffs.contains_key(&3));
}

#[test]
fn actor_death_clears_mortal_buffs_and_preserves_death_survivors() {
    assert!(!BuffDefinition::Stunned.native_flags().survives_death());
    assert!(BuffDefinition::SkaarfBurn.native_flags().survives_death());
    assert!(BuffDefinition::AttachCamera.native_flags().survives_death());

    let unknown_extension = BuffApplication {
        prefix: BuffPrefix {
            target: HERO,
            source: HERO,
            duration_bits: BuffApplication::INFINITE_DURATION_BITS,
            instance: 4,
            definition: u16::MAX,
        },
        extras: None,
        suffix: &[],
    }
    .to_message()
    .unwrap();
    let cancel = |instance| {
        BuffMutation {
            target: HERO,
            instance,
            change: BuffChange::Cancel,
            padding: &[],
        }
        .to_message()
        .unwrap()
    };

    let mut model = declared_hero();
    (hero(&mut model).barrier, hero(&mut model).fortified) = (25., 35.);
    model.ingest(
        &[
            grant(BuffDefinition::Stunned, 1, 5.),
            grant(BuffDefinition::SkaarfBurn, 2, 5.),
            grant(BuffDefinition::AttachCamera, 3, -1.),
            unknown_extension,
        ],
        1,
    );
    model.ingest(&[death()], 2);
    let actor = hero(&mut model);
    assert_eq!((actor.hp, actor.barrier, actor.fortified), (0., 0., 0.));
    assert!(actor.buffs.keys().eq(&[2, 3, 4]));

    model.ingest(&[cancel(2), cancel(3), cancel(4)], 3);
    assert!(hero(&mut model).buffs.is_empty());
}

#[test]
fn actor_undead_uses_alternate_hp_bar_until_recovery_or_death() {
    let mut model = declared_hero();
    let mut body = [0; AttributeChange::BODY_LEN];
    AttributeChange {
        actor: HERO,
        source: HERO,
        value: 250.,
        index: crate::replication::hero_progress::ATTRIBUTE_MAX_ALT_HP,
        layer: 0,
        set_mode: 0,
    }
    .write_body(&mut body)
    .unwrap();
    let set_alt_max = Message::known(Opcode::ModifyActorAttribute, body);
    let undead = ActorUndeadBody { actor: HERO }.encode_padded();

    model.ingest(&[set_alt_max, undead], 1);
    let actor = hero(&mut model);
    assert!(actor.rebooting);
    assert_eq!((actor.hp, actor.max_alt_hp), (250., 250.));

    // While rebooting, impacts cap at max_alt_hp and negative absolute HP sets are ignored.
    model.ingest(
        &[
            impact(-100.),
            impact(500.),
            resource(ActorResource::Hp, -1., 1),
        ],
        2,
    );
    let actor = hero(&mut model);
    assert!(actor.rebooting);
    assert_eq!(actor.hp, 250.);

    // Positive absolute HP set exits rebooting; ActorDeath also clears rebooting.
    model.ingest(&[resource(ActorResource::Hp, 80., 1)], 3);
    assert!(!hero(&mut model).rebooting);
    assert_eq!(hero(&mut model).hp, 80.);

    model.ingest(
        &[ActorUndeadBody { actor: HERO }.encode_padded(), death()],
        4,
    );
    assert!(!hero(&mut model).rebooting);
    assert_eq!(hero(&mut model).life, ClientLifeState::Dying);
}

#[test]
fn item_consumption_self_infusions_and_redeclaration_preserve_inventory() {
    const WEAPON_INFUSION: u32 = 493;
    let grant_item = |item, instance| {
        ItemGrantBody {
            actor: HERO,
            item,
            instance,
        }
        .encode_padded()
    };
    let consume = |instance| {
        ConsumeItemBody {
            actor: HERO,
            instance,
            flags: 0,
        }
        .encode_padded()
    };
    let activate = |instance, target_word, mode| {
        ItemAction::Activation {
            actor: HERO,
            instance,
            target_word,
            coordinate_bits: [0; 2],
            mode,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };

    let mut model = declared_hero();
    model.ingest(
        &[
            grant_item(40, 900),
            grant_item(40, ItemGrantBody::STACK_EXISTING),
            grant_item(WEAPON_INFUSION, 901),
        ],
        1,
    );
    assert_eq!(
        hero(&mut model).inventory(),
        BTreeMap::from([(40, 2), (WEAPON_INFUSION, 1)])
    );

    // 0x044B consumes one unit at a time, keeping the handle until the last unit.
    model.ingest(&[consume(900)], 2);
    assert_eq!(hero(&mut model).items[&900].count, 1);
    model.ingest(&[consume(900)], 3);
    assert!(!hero(&mut model).items.contains_key(&900));

    // Only mode 0 targeting self auto-consumes an infusion on 0x044C.
    model.ingest(
        &[
            activate(901, HERO + 1, ItemActivationMode::Target),
            activate(901, HERO, ItemActivationMode::Untargeted),
        ],
        4,
    );
    assert!(hero(&mut model).items.contains_key(&901));
    model.ingest(&[activate(901, HERO, ItemActivationMode::Target)], 5);
    assert!(!hero(&mut model).items.contains_key(&901));

    // A second 0x03F3 hero declaration keeps the client's live inventory.
    model.ingest(&[grant_item(42, 902)], 6);
    let redeclare = HeroSpawnBody::new(EntityTemplate::Idris.as_raw().into(), 0, HERO, 1, 16);
    model.ingest(&[redeclare.encode()], 7);
    assert_eq!(hero(&mut model).inventory(), BTreeMap::from([(42, 1)]));
}

#[test]
fn kestrel_point_ability_spends_one_glimmershot_charge() {
    let mut model = WireClientModel::default();
    let mut spawn = HeroSpawnBody::new(EntityTemplate::Kestrel.as_raw().into(), 0, HERO, 1, 16);
    spawn.ability_count = 2;
    spawn.ability_slots[0] = u32::from(GLIMMERSHOT_SELECTOR);
    spawn.ability_cooldown_flags[0] = 4;
    spawn.ability_slots[1] = 1;
    spawn.ability_cooldown_flags[1] = 1;
    model.ingest(&[spawn.encode()], 0);

    let cast = |selector| {
        PlayPointAbilityBody {
            actor: HERO,
            coordinates: [5., 0., 2.],
            selector,
        }
        .encode_padded()
    };
    model.ingest(&[cast(GLIMMERSHOT_SELECTOR), cast(1)], 1);
    assert_eq!(
        hero(&mut model).charges[&u32::from(GLIMMERSHOT_SELECTOR)],
        3
    );
    assert_eq!(hero(&mut model).charges[&1], 1);
}

#[test]
fn entity_spawn_and_destroy_manage_actor_and_slot_bindings() {
    const MINION: u32 = 2400;
    const SLOT: u8 = 42;
    let spawn = EntitySpawnBody {
        template: 500,
        actor: MINION,
        position: [3., 0., 4.],
        hp: 120.,
        max_hp: 120.,
        slot: SLOT,
        ..EntitySpawnBody::default()
    };
    let mut model = WireClientModel::default();
    model.ingest(&[spawn.encode()], 1);
    let view = &model.actors[&MINION];
    assert!(!view.hero);
    assert!(view.pools.is_none());
    assert_eq!(view.hp, 120.);
    assert_eq!(model.slots[&SLOT], MINION);

    model.ingest(
        &[
            DestroyEntityBody { actor: MINION }.encode(),
            Message::actor_visibility(MINION, 0, 1, [1, 2]),
        ],
        2,
    );
    assert!(!model.actors.contains_key(&MINION));
    assert!(!model.slots.contains_key(&SLOT));
}

#[test]
fn modify_cooldown_ignores_missing_key_and_applies_adjust_or_set_mode() {
    const KEY: u32 = 88;
    const MISSING: u32 = 89;
    let init = |value, config_value| {
        InitCooldownBody {
            owner: HERO,
            key: KEY,
            value,
            config_value,
            flags: [0; 6],
        }
        .encode_padded()
    };
    let modify =
        |key, value, mode| ModifyCooldownBody::from_mode(HERO, key, value, mode).encode_padded();

    let mut model = declared_hero();
    // Missing cooldown key is a no-op (FindCooldown 0xc9f258 returns NULL).
    model.ingest(&[modify(MISSING, 5., CooldownMode::Set)], 0);
    assert!(!hero(&mut model).cooldowns.contains_key(&MISSING));

    // Start 4s cooldown with 9s max_duration at tick 0.
    model.ingest(&[init(4., 9.)], 0);
    assert_eq!(hero(&mut model).cooldowns[&KEY].ends_at, expiry(4., 0));

    // At tick 10 (1s elapsed -> 3s remaining), delta +10s clamps to max_duration (9s).
    model.ingest(&[modify(KEY, 10., CooldownMode::Adjust)], TICK_HZ);
    assert_eq!(
        hero(&mut model).cooldowns[&KEY].ends_at,
        expiry(9., TICK_HZ)
    );

    // At tick 20 (1s later -> 8s remaining), delta -3s drops remaining to 5s.
    model.ingest(&[modify(KEY, -3., CooldownMode::Adjust)], 2 * TICK_HZ);
    assert_eq!(
        hero(&mut model).cooldowns[&KEY].ends_at,
        expiry(5., 2 * TICK_HZ)
    );

    // Delta subtracting past 0 clears the running cooldown.
    model.ingest(&[modify(KEY, -10., CooldownMode::Adjust)], 2 * TICK_HZ);
    assert_eq!(hero(&mut model).cooldowns[&KEY].ends_at, None);

    // Absolute Set replaces remaining duration directly, and 0 clears it.
    model.ingest(&[modify(KEY, 6., CooldownMode::Set)], 3 * TICK_HZ);
    assert_eq!(
        hero(&mut model).cooldowns[&KEY].ends_at,
        expiry(6., 3 * TICK_HZ)
    );
    model.ingest(&[modify(KEY, 0., CooldownMode::Set)], 3 * TICK_HZ);
    assert_eq!(hero(&mut model).cooldowns[&KEY].ends_at, None);
}

#[test]
fn decrement_buff_stack_saturates_at_zero_and_ignores_missing_instance() {
    let dec = |instance, count| {
        DecrementBuffStackBody {
            target: HERO,
            instance,
            count,
        }
        .encode_padded()
    };

    let mut model = declared_hero();
    model.ingest(
        &[
            grant_with_extras(
                BuffDefinition::Stunned,
                10,
                5.,
                Some(BuffExtras {
                    stacks: 5,
                    words: [0; 4],
                }),
            ),
            dec(999, 1),
            dec(10, 2),
        ],
        1,
    );
    assert_eq!(hero(&mut model).buffs[&10].stacks, 3);

    // Subtracting more than the remaining stacks saturates at zero without removing the buff.
    model.ingest(&[dec(10, 10)], 2);
    assert_eq!(hero(&mut model).buffs[&10].stacks, 0);
}

#[test]
fn actor_undead_is_ignored_while_dying_or_dead() {
    let mut model = declared_hero();
    hero(&mut model).max_alt_hp = 200.;
    let undead = ActorUndeadBody { actor: HERO }.encode_padded();

    // Dying (native state 3) ignores 0x042F ActorUndead.
    model.ingest(&[death(), undead.clone()], 1);
    let actor = hero(&mut model);
    assert_eq!(actor.life, ClientLifeState::Dying);
    assert!(!actor.rebooting);
    assert_eq!(actor.hp, 0.);

    // Dead (native state 4) also ignores 0x042F ActorUndead.
    model.ingest(&[dead(), undead], 2);
    let actor = hero(&mut model);
    assert_eq!(actor.life, ClientLifeState::Dead);
    assert!(!actor.rebooting);
    assert_eq!(actor.hp, 0.);
}

#[test]
fn grant_ability_requires_skill_points_and_level_thresholds_and_spends_point() {
    let mut model = WireClientModel::default();
    let mut spawn = HeroSpawnBody::new(EntityTemplate::Idris.as_raw().into(), 0, HERO, 1, 16);
    spawn.hp = 100.;
    spawn.max_hp = 100.;
    spawn.level = 1.;
    spawn.skill_points = 1.;
    spawn.ability_count = 3;
    spawn.ability_slots = [1, 2, 3];
    spawn.ability_levels = [0, 0, 0];
    model.ingest(&[spawn.encode()], 0);

    let grant = |slot| Message::ability_learned(HERO, slot);
    let level_up = |levels| {
        LevelUpBody {
            actor: HERO,
            operand: levels,
        }
        .encode_padded()
    };

    // Ultimate (slot 3, index 2) requires level 6; at level 1 it is ignored and keeps the point.
    model.ingest(&[grant(3)], 1);
    assert_eq!(hero(&mut model).ability_ranks[&3], 0);
    assert_eq!(hero(&mut model).skill_points, 1.);

    // Basic ability A (slot 1) succeeds at level 1 and consumes the sole skill point.
    model.ingest(&[grant(1)], 2);
    assert_eq!(hero(&mut model).ability_ranks[&1], 1);
    assert_eq!(hero(&mut model).skill_points, 0.);

    // With 0 skill points left, even a level-eligible rank-up is ignored.
    model.ingest(&[grant(2)], 3);
    assert_eq!(hero(&mut model).ability_ranks[&2], 0);

    // Leveling to 6 grants 5 skill points (`0xc56aa4` stat[29] += gained) and unlocks C rank 1.
    model.ingest(&[level_up(5), grant(3), grant(3)], 4);
    assert_eq!(hero(&mut model).level, 6.);
    assert_eq!(hero(&mut model).ability_ranks[&3], 1);
    assert_eq!(hero(&mut model).skill_points, 4.);

    // Basic ability rank 2 (lv2), rank 3 (lv4), rank 4 (lv6) succeed; rank 5 needs level 8.
    model.ingest(&[grant(1), grant(1), grant(1), grant(1)], 5);
    assert_eq!(hero(&mut model).ability_ranks[&1], 4);
    assert_eq!(hero(&mut model).skill_points, 1.);

    // Leveling to 12 unlocks basic rank 5 (capped at 5) and ultimate ranks 2..=3 (capped at 3).
    model.ingest(
        &[
            level_up(6),
            grant(1),
            grant(1),
            grant(3),
            grant(3),
            grant(3),
        ],
        6,
    );
    assert_eq!(hero(&mut model).ability_ranks[&1], 5);
    assert_eq!(hero(&mut model).ability_ranks[&3], 3);

    // Malene's C (`ult_from_level_one`, native `[def + 0x8d] == 0`) uses the 5-rank basic curve.
    let mut malene_model = WireClientModel::default();
    let mut malene = HeroSpawnBody::new(EntityTemplate::Malene.as_raw().into(), 0, HERO, 1, 16);
    malene.level = 1.;
    malene.skill_points = 1.;
    malene.ability_count = 3;
    malene.ability_slots = [0, 2, 4];
    malene.ability_levels = [0, 0, 0];
    malene_model.ingest(&[malene.encode(), grant(4)], 0);
    assert_eq!(hero(&mut malene_model).ability_ranks[&4], 1);
    assert_eq!(hero(&mut malene_model).skill_points, 0.);
}

#[test]
fn respawn_timer_creates_overwrites_and_clears_on_respawn() {
    let mut model = declared_hero();
    let timer = |seconds| {
        RespawnTimerBody {
            actor: HERO,
            seconds,
        }
        .encode_padded()
    };
    let respawn = ActorRespawnBody {
        actor: HERO,
        position: [4., 0., 5.],
    }
    .encode_padded();

    // `0xc07630` creates or updates RespawnTimerComponent regardless of life state.
    model.ingest(&[timer(12.)], 10);
    assert_eq!(hero(&mut model).respawn_ends_at, expiry(12., 10));

    // A second `0x0433` overwrites `[comp + 0x28]` via `0xc79b60`.
    model.ingest(&[death(), timer(5.)], 20);
    assert_eq!(hero(&mut model).respawn_ends_at, expiry(5., 20));

    // Non-positive timer clears active countdown, and `0x0432 ActorRespawn` clears it too.
    model.ingest(&[timer(0.)], 25);
    assert_eq!(hero(&mut model).respawn_ends_at, None);
    model.ingest(&[timer(8.), respawn], 30);
    assert_eq!(hero(&mut model).respawn_ends_at, None);
    assert_eq!(hero(&mut model).life, ClientLifeState::Alive);
}

#[test]
fn auto_orbit_keeps_first_attachment_and_cancel_only_snaps_while_orbiting() {
    let mut model = declared_hero();
    let start_pos = hero(&mut model).position;
    let center_pos = halcyon_protocol::OrbitPosition {
        x_bits: 10_f32.to_bits(),
        y_bits: 1_f32.to_bits(),
        z_bits: 20_f32.to_bits(),
    };
    let snap_pos = halcyon_protocol::OrbitPosition {
        x_bits: 7_f32.to_bits(),
        y_bits: 2_f32.to_bits(),
        z_bits: 9_f32.to_bits(),
    };
    let orbit_start = |center| {
        OrbitAction::Start {
            actor: HERO,
            unknown: [1_f32.to_bits(), 2_f32.to_bits()],
            center,
            parameter: 0,
            position: center_pos,
            padding: None,
        }
        .to_message()
    };
    let orbit_cancel = OrbitAction::Cancel {
        actor: HERO,
        position: snap_pos,
        padding: None,
    }
    .to_message();

    // `0xc00908` checks `is_orbiting` (`0xc57d58`): cancelling while not orbiting does NOT snap.
    model.ingest(std::slice::from_ref(&orbit_cancel), 1);
    assert_eq!(hero(&mut model).position, start_pos);
    assert_eq!(hero(&mut model).orbit, None);

    // Point-anchored orbit when center actor is missing (`0xc62a04`).
    model.ingest(&[orbit_start(HERO + 99)], 2);
    assert_eq!(
        hero(&mut model).orbit.map(|o| o.anchor),
        Some(WireOrbitAnchor::Point([10., 1., 20.]))
    );
    assert!(!hero(&mut model).settled);

    // `0xc57e60` ignores a second `0x0406` while already orbiting (does not replace anchor).
    model.ingest(&[orbit_start(HERO)], 3);
    assert_eq!(
        hero(&mut model).orbit.map(|o| o.anchor),
        Some(WireOrbitAnchor::Point([10., 1., 20.]))
    );

    // `0x0407` while orbiting clears the orbit and snaps position via `0xc58004`.
    model.ingest(&[orbit_cancel], 4);
    let actor = hero(&mut model);
    assert_eq!(actor.orbit, None);
    assert_eq!(actor.position, [7., 2., 9.]);
    assert!(actor.settled);
    assert_eq!(actor.fixed_at, 4);

    // Actor-anchored orbit when center actor exists (`0xc62af8`).
    model.ingest(&[orbit_start(HERO)], 5);
    assert_eq!(
        hero(&mut model).orbit.map(|o| o.anchor),
        Some(WireOrbitAnchor::Actor(HERO))
    );
}

#[test]
fn auto_actor_bounce_replaces_existing_bounce_and_ignores_enabled_word() {
    let mut model = declared_hero();
    let bounce = |height, duration, enabled| {
        ActorBounceBody {
            actor: HERO,
            height,
            duration,
            enabled,
        }
        .encode_padded()
    };

    // `0xbfeeec` -> `0xc57dd0` ignores `enabled` (even 0) and cancels movement (`0xca2cc4`).
    model.ingest(&[bounce(6., 0.8, 0)], 3);
    let actor = hero(&mut model);
    assert!(!actor.settled);
    assert!(!actor.dashing);
    assert_eq!(
        actor.bounce,
        Some(WireBounce {
            height: 6.,
            duration: 0.8,
            started_at: 3,
        })
    );

    // A second `0x0402` replaces the previous bounce component.
    model.ingest(&[bounce(3., 0.4, 1)], 5);
    assert_eq!(
        hero(&mut model).bounce,
        Some(WireBounce {
            height: 3.,
            duration: 0.4,
            started_at: 5,
        })
    );
}

#[test]
fn play_target_ability_and_cancel_ability_enforce_life_state_and_native_byte_order() {
    let mut model = declared_hero();
    let cast_target = |target, selector| Message::ability_target_used(HERO, target, selector);
    let cancel = |reference, cancel_shared, is_item| {
        CancelAbilityBody {
            actor: HERO,
            reference,
            cancel_shared,
            is_item,
        }
        .encode_padded()
    };

    // `0x0415` sets active cast while alive; `u32::MAX` means untargeted (`0xbfdbdc`).
    model.ingest(&[cast_target(u32::MAX, 2)], 1);
    assert_eq!(
        hero(&mut model).active_cast,
        Some(WireActiveCast {
            selector: 2,
            target: None,
            started_at: 1,
        })
    );

    // Native `0x82a5ec` -> `0xc5a0ac` (and `Vainglory.exe` `0x94ce50`): byte 9 (`is_item`)
    // routes to `ItemInventory` (`0xc73828`), leaving the active ability cast untouched.
    let item_cancel = cancel(2, 0, 1);
    assert_eq!((item_cancel.body[8], item_cancel.body[9]), (0, 1));
    model.ingest(&[item_cancel], 2);
    assert!(hero(&mut model).active_cast.is_some());

    // Mismatched ability selector with byte 8 == 0 (`cancel_shared = 0`) leaves active cast intact.
    model.ingest(&[cancel(1, 0, 0)], 3);
    assert!(hero(&mut model).active_cast.is_some());

    // Matching ability selector with byte 9 == 0 (`is_item = 0`) cancels the active cast.
    model.ingest(&[cancel(2, 0, 0)], 4);
    assert_eq!(hero(&mut model).active_cast, None);

    // Byte 8 != 0 (`cancel_shared = 1`) cancels shared ability cast even on another selector.
    let shared_cancel = cancel(0, 1, 0);
    assert_eq!((shared_cancel.body[8], shared_cancel.body[9]), (1, 0));
    model.ingest(&[cast_target(HERO + 1, 1), shared_cancel], 5);
    assert_eq!(hero(&mut model).active_cast, None);

    // Dying (`3`) and Dead (`4`) actors ignore both `0x0415` (`0xbfdd94`) and `0x043C` (`0xc007b8`).
    model.ingest(&[death(), cast_target(HERO + 1, 1)], 6);
    assert_eq!(hero(&mut model).active_cast, None);
    model.ingest(&[dead(), cast_target(HERO + 1, 1)], 7);
    assert_eq!(hero(&mut model).active_cast, None);
}

#[test]
fn zones_projectiles_mode_vars_camp_visibility_minimap_phase_talent_and_aggro() {
    let mut model = declared_hero();
    let mut enemy = HeroSpawnBody::new(EntityTemplate::Baron.as_raw().into(), 0, HERO + 1, 2, 17);
    enemy.hp = 100.;
    enemy.max_hp = 100.;
    model.ingest(&[enemy.encode()], 0);

    // `0x03E9 MatchSettings` sets local team (`team & 0x0f`), filtering `0x042C CampVisibility`.
    let settings = MatchSettingsBody::world(HERO, "*GameMode_5v5_SoloBots*").encode();
    model.ingest(
        &[
            settings,
            Message::camp_visibility(2001, 2, CampVisibilityState::PopulatedVisible),
            Message::camp_visibility(2001, 1, CampVisibilityState::Unknown(0b1111_0010)),
        ],
        1,
    );
    assert_eq!(model.local_team, Some(1));
    assert_eq!(
        model.camp_visibility.get(&2001),
        Some(&CampVisibilityState::PopulatedHidden)
    );

    // `0x041F ModifyGameModeVar` sets global mode vars (`0x82ccc0` forces mode 0 = Set).
    let set_var = |key, value| ModifyGameModeVarBody { key, value }.encode_padded();
    model.ingest(&[set_var(0x1122_3344, 5), set_var(0x1122_3344, 9)], 2);
    assert_eq!(model.game_mode_vars.get(&0x1122_3344), Some(&9));

    // `0x0421 CreateZoneOfControl` requires anchor actor to exist unless anchor == u32::MAX,
    // masks flag to low 2 bits (`0xc7e158`), and `0x0423 DestroyZoneOfControl` removes by id.
    let create_zone = |id, anchor, flag| {
        ZoneAction::Create {
            id,
            source: HERO,
            anchor,
            parameters: [5_f32.to_bits(), 0, 0],
            flag,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };
    let destroy_zone = |id| {
        ZoneAction::Destroy { id, suffix: &[] }
            .to_message()
            .unwrap()
    };
    model.ingest(
        &[
            create_zone(500, HERO + 99, 0xFF),
            create_zone(501, HERO, 0xFE),
            create_zone(502, u32::MAX, 0x05),
        ],
        3,
    );
    assert!(!model.zones.contains_key(&500));
    assert_eq!(model.zones[&501].anchor, Some(HERO));
    assert_eq!(model.zones[&501].flags, 2);
    assert_eq!(model.zones[&502].anchor, None);
    assert_eq!(model.zones[&502].flags, 1);
    model.ingest(&[destroy_zone(501), destroy_zone(999)], 4);
    assert!(!model.zones.contains_key(&501));
    assert!(model.zones.contains_key(&502));

    // `0x040D`..=`0x040F` register projectiles only when slots resolve (`0x7ff584`);
    // `0x0410 DetonateProjectile` removes them (`0xc01274`).
    let fire_missing = ProjectileAction::FireTracked(halcyon_protocol::ProjectileFire {
        projectile: 700,
        profile_word: 0,
        values: [1.],
        operand: 10,
        slots: [16, 16, 99],
        padding: &[],
    })
    .message()
    .unwrap();
    let fire_ok = ProjectileAction::FireTracked(halcyon_protocol::ProjectileFire {
        projectile: 701,
        profile_word: 0,
        values: [1.],
        operand: 10,
        slots: [16, 16, 17],
        padding: &[],
    })
    .message()
    .unwrap();
    let detonate = ProjectileAction::Detonate {
        projectile: 701,
        position: [1., 0., 2.],
        flag: 1,
        padding: &[],
    }
    .message()
    .unwrap();
    model.ingest(&[fire_missing, fire_ok], 5);
    assert!(!model.projectiles.contains_key(&700));
    assert_eq!(model.projectiles[&701].target_slot, Some(17));
    model.ingest(&[detonate], 6);
    assert!(!model.projectiles.contains_key(&701));

    // `0x0478 SetMinimapSpawnPhase` masks phase to low 2 bits and arms timer only for Countdown (2).
    model.ingest(
        &[
            Message::minimap_spawn_phase(3001, 30., MinimapSpawnPhase::Unknown(0b1111_0010)),
            Message::minimap_spawn_phase(3002, 30., MinimapSpawnPhase::Active),
        ],
        10,
    );
    assert_eq!(
        model.minimap_spawn_phases[&3001],
        (MinimapSpawnPhase::Countdown, expiry(30., 10))
    );
    assert_eq!(
        model.minimap_spawn_phases[&3002],
        (MinimapSpawnPhase::Active, None)
    );

    // `0x0481 EquipTalent` equips a slot+level and `NoTalent` (255) clears it (`0xc5a0f0`).
    model.ingest(
        &[EquippedTalent {
            actor: HERO,
            selection: TalentSelection::Slot1,
            level: 5,
        }
        .message()
        .unwrap()],
        11,
    );
    assert_eq!(
        hero(&mut model).equipped_talent,
        Some((TalentSelection::Slot1, 5))
    );
    model.ingest(
        &[EquippedTalent {
            actor: HERO,
            selection: TalentSelection::NoTalent,
            level: 0,
        }
        .message()
        .unwrap()],
        12,
    );
    assert_eq!(hero(&mut model).equipped_talent, None);

    // `0x048C SendAggroState` resolves slots via `0x7ff584` and `target_slot == 255` clears aggro.
    let aggro_set = halcyon_protocol::TowerAggro {
        tower_slot: 16,
        target_slot: Some(17),
    }
    .message()
    .unwrap();
    let aggro_clear = halcyon_protocol::TowerAggro {
        tower_slot: 16,
        target_slot: None,
    }
    .message()
    .unwrap();
    model.ingest(&[aggro_set], 13);
    assert_eq!(hero(&mut model).aggro_target, Some(HERO + 1));
    model.ingest(&[aggro_clear], 14);
    assert_eq!(hero(&mut model).aggro_target, None);
}
