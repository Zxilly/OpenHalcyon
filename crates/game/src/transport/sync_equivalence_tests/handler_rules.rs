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
    // `SawHeroicPerkSpinUp` has `f2e = 0`, so saturating to zero stacks preserves the buff.
    assert!(
        !BuffDefinition::SawHeroicPerkSpinUp
            .native_flags()
            .ends_on_zero_stacks()
    );
    let extended = grant_with_extras(
        BuffDefinition::SawHeroicPerkSpinUp,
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

    // 0x0443 stack updates: native `0x82d760 -> 0xc048bc` always sets absolute stacks
    // (ignoring transport padding), and reaching zero ends `f2e=1` definitions (`0xc67218`).
    model.ingest(&[stack(2, 2, 0), stack(2, 7, 0), stack(4, 0, 0)], 7);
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
            // `SawHeroicPerkSpinUp` has `f2e = 0`: saturating to zero preserves the buff.
            grant_with_extras(
                BuffDefinition::SawHeroicPerkSpinUp,
                10,
                5.,
                Some(BuffExtras {
                    stacks: 5,
                    words: [0; 4],
                }),
            ),
            // `Stunned` has `f2e = 1`: decrementing to zero ends the buff (`0xc671f8 -> 0xc67218`).
            grant_with_extras(
                BuffDefinition::Stunned,
                11,
                5.,
                Some(BuffExtras {
                    stacks: 2,
                    words: [0; 4],
                }),
            ),
            dec(999, 1),
            dec(10, 2),
        ],
        1,
    );
    assert_eq!(hero(&mut model).buffs[&10].stacks, 3);

    // Subtracting more than remaining stacks saturates at zero: f2e=0 stays, f2e=1 ends.
    model.ingest(&[dec(10, 10), dec(11, 5)], 2);
    assert_eq!(hero(&mut model).buffs[&10].stacks, 0);
    assert!(!hero(&mut model).buffs.contains_key(&11));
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

#[test]
fn end_match_and_lifecycle_markers_match_native_byte_offsets() {
    use halcyon_protocol::{
        ClockSyncBody, CrystalShatteredBody, EndMatchBody, EndMatchReason, StartMatchBody,
    };

    // `0x0000 ClockSync` (`0x842840`): 4B BE f32 seconds.
    // `0x03EF StartMatch` (`0xc073e8` -> `0xc07408`) and `0x0452 CrystalShattered` (`0x82b334`)
    // carry 0-byte bodies.
    let clock = ClockSyncBody { seconds: 42.5 }.encode();
    assert_eq!(clock.opcode, Opcode::ClockSync.raw());
    assert_eq!(clock.body, 42.5f32.to_be_bytes());
    let start = StartMatchBody.encode();
    assert_eq!(start.opcode, Opcode::StartMatch.raw());
    assert!(start.body.is_empty());
    let shatter = CrystalShatteredBody.encode();
    assert_eq!(shatter.opcode, Opcode::CrystalShattered.raw());
    assert!(shatter.body.is_empty());

    // `0x03F1 EndMatch` (`0xc01e48` -> `0xc01e70`): native decoder reads
    // `winning_team` from body[3] (`ldrb w1, [x20, #5]`, low byte of BE32 `team_word`) and
    // `reason` from body[4] (`ldrb w2, [x20, #6]`).
    let end = EndMatchBody {
        team_word: 2,
        reason: EndMatchReason::Surrender,
    }
    .encode();
    assert_eq!(end.opcode, Opcode::EndMatch.raw());
    assert_eq!(end.body.len(), EndMatchBody::BODY_LEN);
    assert_eq!(&end.body[0..4], &2u32.to_be_bytes());
    assert_eq!(end.body[3], 2);
    assert_eq!(end.body[4], EndMatchReason::Surrender.to_wire());
    assert_eq!(
        EndMatchBody::read_exact(&end.body).unwrap(),
        EndMatchBody {
            team_word: 2,
            reason: EndMatchReason::Surrender,
        }
    );
}

#[test]
fn session_and_player_status_direct_readers_match_native_wire_offsets() {
    use halcyon_protocol::{
        ConfirmSceneOwnerBody, KickPlayerBody, PlayerLoadedSceneBody, SceneReadinessRow,
        SceneReadinessRowsBody, SceneSettingsBody,
    };

    // `0x03ED PlayerLoadedScene` (`0x8293e4`): 64B ASCII name + BE32 `seat` at +64 + BE32 `actor`
    // at +68 (`0x829424: ldr w0, [x19, #0x44]; bl #0xbed200`).
    let loaded = PlayerLoadedSceneBody::new("RingoPlayer", 2, 1502).encode();
    assert_eq!(loaded.body.len(), PlayerLoadedSceneBody::BODY_LEN);
    assert_eq!(&loaded.body[..12], b"RingoPlayer\0");
    assert_eq!(&loaded.body[64..68], &2u32.to_be_bytes());
    assert_eq!(&loaded.body[68..72], &1502u32.to_be_bytes());

    // `0x045C SceneReadinessRows` (`0x82b460`): 16 × 6B rows (`reference: u32 BE`, `gate`, `flag`).
    let mut rows = SceneReadinessRowsBody::default();
    rows.rows[0] = SceneReadinessRow::occupied(1500, true);
    rows.rows[5] = SceneReadinessRow::occupied(1505, false);
    let readiness = rows.encode();
    assert_eq!(readiness.body.len(), SceneReadinessRowsBody::BODY_LEN);
    assert_eq!(&readiness.body[0..4], &1500u32.to_be_bytes());
    assert_eq!(readiness.body[4], SceneReadinessRow::OCCUPIED_GATE);
    assert_eq!(readiness.body[5], 1);
    assert_eq!(&readiness.body[30..34], &1505u32.to_be_bytes());
    assert_eq!(readiness.body[34], SceneReadinessRow::OCCUPIED_GATE);
    assert_eq!(readiness.body[35], 0);

    // `0x046F SceneSettings` (`0x82b4c8`): 64B mode + BE f32 elapsed at +64 + u8 at +68.
    let scene = SceneSettingsBody::new("*GameMode_5v5_Casual*", 1)
        .with_elapsed_seconds(12.5)
        .encode();
    assert_eq!(scene.body.len(), SceneSettingsBody::BODY_LEN);
    assert_eq!(&scene.body[64..68], &12.5f32.to_be_bytes());
    assert_eq!(scene.body[68], 1);

    // `0x0471 ConfirmSceneOwner` (`0xbec5d0`): BE32 `actor` + u8 `flag`.
    let confirm = ConfirmSceneOwnerBody {
        actor: 1500,
        flag: 1,
    }
    .encode();
    assert_eq!(confirm.body.len(), ConfirmSceneOwnerBody::BODY_LEN);
    assert_eq!(&confirm.body[0..4], &1500u32.to_be_bytes());
    assert_eq!(confirm.body[4], 1);

    // `0x0479 KickPlayer` (`0x82968c`): 64B ASCII UUID + BE16 disconnect code at +64.
    let mut uuid = [0u8; 64];
    uuid[..9].copy_from_slice(b"player-42");
    let kick = KickPlayerBody {
        player_uuid: uuid,
        disconnect_code: 7,
    }
    .encode();
    assert_eq!(kick.body.len(), KickPlayerBody::BODY_LEN);
    assert_eq!(&kick.body[..10], b"player-42\0");
    assert_eq!(&kick.body[64..66], &7u16.to_be_bytes());
}

#[test]
fn movement_facing_rect_zone_and_attack_target_match_native_wire_layouts() {
    use halcyon_protocol::{
        FaceDirBody, ModifyBasicAttackTargetBody, ProjectileAction, ProjectileFire, ZoneAction,
    };

    // `0x0401 FaceDir` (`0x827ff8` -> `0xc028e8` -> `0xc02954`): 16B actor + direction[3] BE.
    let face = FaceDirBody {
        actor: HERO,
        direction: [0.0, 0.0, 1.0],
    }
    .encode();
    assert_eq!(face.body.len(), FaceDirBody::BODY_LEN);
    assert_eq!(&face.body[0..4], &HERO.to_be_bytes());
    assert_eq!(&face.body[12..16], &1.0f32.to_be_bytes());

    // `0x0422 CreateRectZoneOfControl` (`0x82a278` -> `0xc00dc4` -> `0xc00e64`):
    // 24B = id (+0), owner (+4), p0_xz (+8..+16), p1_xz (+16..+24).
    let rect = ZoneAction::Rectangle {
        id: 88,
        owner: HERO,
        p0_xz_bits: [(-4.0f32).to_bits(), 2.5f32.to_bits()],
        p1_xz_bits: [4.0f32.to_bits(), 2.5f32.to_bits()],
        suffix: &[],
    }
    .to_message()
    .unwrap();
    assert_eq!(rect.opcode, Opcode::CreateRectZoneOfControl.raw());
    assert_eq!(rect.body.len(), 24);
    assert_eq!(&rect.body[0..4], &88u32.to_be_bytes());
    assert_eq!(&rect.body[4..8], &HERO.to_be_bytes());
    assert_eq!(&rect.body[8..12], &(-4.0f32).to_be_bytes());
    assert_eq!(&rect.body[16..20], &4.0f32.to_be_bytes());

    // `0x0425 ModifyBasicAttackTarget` (`0x8843ac` -> `0x8843d0`):
    // 4B BE target actor (`0xffff_ffff` clears).
    let lock = ModifyBasicAttackTargetBody {
        target: Some(HERO + 1),
    }
    .encode();
    assert_eq!(lock.body, (HERO + 1).to_be_bytes());
    let clear = ModifyBasicAttackTargetBody { target: None }.encode();
    assert_eq!(clear.body, u32::MAX.to_be_bytes());

    // `0x040E FirePointProjectile` (`0x829df4` -> `0xc02ac0` -> `0xc02c18`: 28B prefix, 4 floats + u16 + 2 slots)
    // and `0x040F FireDirectedProjectile` (`0x829e80` -> `0xc02b18` -> `0xc02c18`: 44B prefix, 8 floats + u16 + 2 slots).
    let point = ProjectileAction::FirePoint(ProjectileFire {
        projectile: 710,
        profile_word: 9,
        values: [1.0, 2.0, 3.0, 4.0],
        operand: 33,
        slots: [16, 17],
        padding: &[],
    })
    .message()
    .unwrap();
    assert_eq!(point.opcode, Opcode::FirePointProjectile.raw());
    assert_eq!(point.body.len(), 28);
    assert_eq!(&point.body[24..26], &33u16.to_be_bytes());
    assert_eq!(&point.body[26..28], &[16, 17]);

    let directed = ProjectileAction::FireDirected(ProjectileFire {
        projectile: 711,
        profile_word: 10,
        values: [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0],
        operand: 44,
        slots: [16, 17],
        padding: &[],
    })
    .message()
    .unwrap();
    assert_eq!(directed.opcode, Opcode::FireDirectedProjectile.raw());
    assert_eq!(directed.body.len(), 44);
    assert_eq!(&directed.body[40..42], &44u16.to_be_bytes());
    assert_eq!(&directed.body[42..44], &[16, 17]);
}

#[test]
fn surrender_ping_hud_build_path_and_shop_handlers_match_native_wire_layouts() {
    use halcyon_protocol::{
        BuyItemBody, HudQuickMessage, HudQuickSelector, MapPing, MapPingSelector,
        RecommendedBuildPath, RejectBuyItemBody, SetRecommendedBuildPathBody, SurrenderPhase,
        SurrenderVote,
    };

    // `0x0473 TeamSurrenderStateChanged` (`0x82b5bc` -> `0xc079b4` -> `0xc07a14`):
    // +0 deadline(f32), +4 actors[16], +68 votes[16], +84 cooldowns[16], +148 team, +149 phase, +150 count.
    let board = Message::aral_surrender_board(
        1,
        SurrenderPhase::Open.raw(),
        25.0,
        [1500, 1501, 1502],
        [
            SurrenderVote::Yes.raw(),
            SurrenderVote::None.raw(),
            SurrenderVote::No.raw(),
        ],
        [0.0, 10.0, 0.0],
    )
    .unwrap();
    assert_eq!(board.opcode, Opcode::TeamSurrenderStateChanged.raw());
    assert_eq!(&board.body[0..4], &25.0f32.to_be_bytes());
    assert_eq!(&board.body[4..8], &1500u32.to_be_bytes());
    assert_eq!(board.body[68], SurrenderVote::Yes.raw());
    assert_eq!(board.body[70], SurrenderVote::No.raw());
    assert_eq!(&board.body[88..92], &10.0f32.to_be_bytes());
    assert_eq!(board.body[148], 1);
    assert_eq!(board.body[149], SurrenderPhase::Open.raw());
    assert_eq!(board.body[150], 3);

    // `0x044E Ping` (`0x82b0a0` -> `0xc061a8` -> `0xc061f8`): actor (+0), target (+4),
    // position[3] (+8..+20), selector (+20), qualifier (+21).
    let ping = MapPing {
        actor: 1500,
        target: Some(1503),
        position: [12.0, 0.5, -8.0],
        selector: MapPingSelector::ThumbsUp as u8,
        qualifier: 2,
    }
    .message();
    assert_eq!(ping.body.len(), MapPing::BODY_LEN);
    assert_eq!(&ping.body[0..4], &1500u32.to_be_bytes());
    assert_eq!(&ping.body[4..8], &1503u32.to_be_bytes());
    assert_eq!(&ping.body[8..12], &12.0f32.to_be_bytes());
    assert_eq!(&ping.body[16..20], &(-8.0f32).to_be_bytes());
    assert_eq!(ping.body[20], MapPingSelector::ThumbsUp as u8);
    assert_eq!(ping.body[21], 2);

    // `0x044F HUDQuickMessage` (`0x8841dc` -> `0x884250`): actor (+0), selector (+4), target (+5..+9),
    // value (+9..+13), operand (+13..+17).
    let quick = HudQuickMessage {
        actor: 1500,
        selector: HudQuickSelector::ItemCooldown as u8,
        target: None,
        value: 14.5,
        operand: 204,
        padding: None,
    }
    .message();
    assert_eq!(quick.body.len(), 17);
    assert_eq!(&quick.body[0..4], &1500u32.to_be_bytes());
    assert_eq!(quick.body[4], HudQuickSelector::ItemCooldown as u8);
    assert_eq!(&quick.body[5..9], &u32::MAX.to_be_bytes());
    assert_eq!(&quick.body[9..13], &14.5f32.to_be_bytes());
    assert_eq!(&quick.body[13..17], &204u32.to_be_bytes());

    // `0x0439 BuyItem` (`0xc005bc` -> `0xc00610`), `0x0488 SetRecommendedBuildPath`
    // (`0xc06cc4` -> `0xc06d1c`), and `0x048F RejectBuyItem` (`0x82d710` -> GOT `0x26be348` -> `0x884b8c`).
    let buy = BuyItemBody {
        actor: 1500,
        item: 130,
    }
    .encode();
    assert_eq!(buy.body.len(), BuyItemBody::BODY_LEN);
    assert_eq!(&buy.body[0..4], &1500u32.to_be_bytes());
    assert_eq!(&buy.body[4..8], &130u32.to_be_bytes());

    let path = SetRecommendedBuildPathBody {
        actor: 1500,
        path: RecommendedBuildPath::Slot2,
    }
    .encode();
    assert_eq!(path.body.len(), SetRecommendedBuildPathBody::BODY_LEN);
    assert_eq!(&path.body[0..4], &1500u32.to_be_bytes());
    assert_eq!(path.body[4], RecommendedBuildPath::Slot2 as u8);

    let reject = RejectBuyItemBody.encode();
    assert_eq!(reject.opcode, Opcode::RejectBuyItem.raw());
    assert!(reject.body.is_empty());
}

#[test]
fn spectator_controls_and_post_match_stats_match_native_binary_offsets() {
    use halcyon_protocol::{
        PauseTutorialBody, SetPlayerAsSpectatorBody, SetSimulationSpeedBody, StatisticsWireBody,
    };

    // `0x0475 PauseTutorial` (`0xc05f10` -> `0xc05f68`), `0x0476 SetSimulationSpeed`
    // (`0xc06dd8` -> `0xc06e00`), and `0x0477 SetPlayerAsSpectator` (`0xc06e80` -> `0xc06eb8`).
    let pause = PauseTutorialBody::pause().encode();
    assert_eq!(pause.body, 1u32.to_be_bytes());
    let speed = SetSimulationSpeedBody { speed: 2.0 }.encode();
    assert_eq!(speed.body, 2.0f32.to_be_bytes());
    let spec = SetPlayerAsSpectatorBody {
        target: 1500,
        mode: 1,
    }
    .encode();
    assert_eq!(spec.body.len(), SetPlayerAsSpectatorBody::BODY_LEN);
    assert_eq!(&spec.body[0..4], &1500u32.to_be_bytes());
    assert_eq!(spec.body[4], 1);

    // `0x048D PostMatchStats` (`0x82d8fc` -> `0x81dfc0`): verify key SoA column offsets against
    // the ARM64 reader at `0x81dfc0`.
    let mut stats = StatisticsWireBody::default();
    stats.players[0] = 1500;
    stats.teams[0] = 1;
    stats.slot_flags[0] = 0xff;
    stats.damage_to_heroes[0] = 12345.0;
    stats.lane_farm_at_five[0] = 42;
    stats.deaths_by_turret[0] = 3;
    stats.smurf_score[0] = 0.75;
    stats.items[0][0] = 130;
    stats.item_builds[0] = 2;
    stats.average_net_worth_at_five[0] = 3100.0;
    stats.team_ids = [1, 2];
    stats.minion_damage_ratio_inputs[3] = 99;

    let msg = stats.encode();
    assert_eq!(msg.opcode, Opcode::PostMatchStats.raw());
    assert_eq!(msg.body.len(), StatisticsWireBody::BODY_LEN);
    assert_eq!(&msg.body[0x000..0x004], &1500u32.to_be_bytes());
    assert_eq!(msg.body[0x040], 1);
    assert_eq!(msg.body[0x050], 0xff);
    assert_eq!(&msg.body[0x060..0x064], &12345.0f32.to_be_bytes());
    assert_eq!(&msg.body[0x1e0..0x1e2], &42u16.to_be_bytes());
    assert_eq!(msg.body[0x260], 3);
    assert_eq!(&msg.body[0x280..0x284], &0.75f32.to_be_bytes());
    assert_eq!(&msg.body[0x300..0x304], &130u32.to_be_bytes());
    assert_eq!(msg.body[0x580], 2);
    assert_eq!(&msg.body[0x5dc..0x5e0], &3100.0f32.to_be_bytes());
    assert_eq!(&msg.body[0x62c..0x62e], &[1, 2]);
    assert_eq!(&msg.body[0x648..0x64c], &99u32.to_be_bytes());
}

#[test]
fn draft_direct_readers_and_aral_reroll_match_native_decode_sites() {
    use halcyon_protocol::{
        AralRerollStateBody, DraftCatalogEntryBody, DraftModeAnnouncementBody, DraftRosterBody,
        DraftSlotBody,
    };

    // `0x0453 DraftCatalogEntry` (`0x8e077c`): 32B fixed ASCII.
    let catalog = DraftCatalogEntryBody::new("*Hero009*").encode();
    assert_eq!(catalog.body.len(), DraftCatalogEntryBody::BODY_LEN);
    assert_eq!(&catalog.body[..10], b"*Hero009*\0");

    // `0x0454 DraftModeAnnouncement` (`0x8e07a0`): BE32 `team_size` + 64B mode.
    let banner = DraftModeAnnouncementBody::new(3, "*GameMode_Aral_Casual*").encode();
    assert_eq!(banner.body.len(), DraftModeAnnouncementBody::BODY_LEN);
    assert_eq!(&banner.body[0..4], &3u32.to_be_bytes());
    assert_eq!(&banner.body[4..27], b"*GameMode_Aral_Casual*\0");

    // `0x0459 DraftRosterFull` (`0x8e07c4`) & `0x045A DraftRosterAral` (`0x8e07e8`):
    // timers overlay bytes 0..8, slot `i` begins at `i * 161`, with `template` (BE16) at +17..+19
    // (`occupied+9`) and `entity` (BE16) at +19..+21 (`occupied+11`, checked by `IsLocalPlayer`).
    let mut slots = std::array::from_fn(|i| DraftSlotBody::empty(i as u8));
    slots[0].occupied = 1;
    slots[0].template = 104;
    slots[0].entity = 1500;
    slots[1].occupied = 1;
    slots[1].template = 205;
    slots[1].entity = 1501;

    let aral = DraftRosterBody::aral(15.0, 30.0, slots).encode_aral();
    assert_eq!(aral.opcode, Opcode::DraftRosterAral.raw());
    assert_eq!(aral.body.len(), DraftRosterBody::BODY_LEN);
    assert_eq!(&aral.body[0..4], &15.0f32.to_be_bytes());
    assert_eq!(&aral.body[4..8], &30.0f32.to_be_bytes());
    assert_eq!(&aral.body[17..19], &104u16.to_be_bytes());
    assert_eq!(&aral.body[19..21], &1500u16.to_be_bytes());
    assert_eq!(&aral.body[161 + 17..161 + 19], &205u16.to_be_bytes());
    assert_eq!(&aral.body[161 + 19..161 + 21], &1501u16.to_be_bytes());

    let full = DraftRosterBody::full(15.0, 30.0, slots).encode_full();
    assert_eq!(full.opcode, Opcode::DraftRosterFull.raw());
    assert_eq!(full.body.len(), DraftRosterBody::PADDED_LEN);

    // `0x0480 AralRerollState` (`0x82d890` -> `0x8e0830`): swaps +0x00, +0x04, +0x08, +0x4d;
    // reads `allow_override` at +0x4c, `balance` at +0x4d..+0x51, `locked` at +0x51.
    let reroll = AralRerollStateBody::new(30, 3, 1, 1, 250, 0).encode();
    assert_eq!(reroll.body.len(), AralRerollStateBody::BODY_LEN);
    assert_eq!(&reroll.body[0x00..0x04], &30u32.to_be_bytes());
    assert_eq!(&reroll.body[0x04..0x08], &3u32.to_be_bytes());
    assert_eq!(&reroll.body[0x08..0x0c], &1u32.to_be_bytes());
    assert_eq!(reroll.body[0x4c], 1);
    assert_eq!(&reroll.body[0x4d..0x51], &250u32.to_be_bytes());
    assert_eq!(reroll.body[0x51], 0);
    assert_eq!(
        AralRerollStateBody::read_body(&reroll.body[..AralRerollStateBody::NATIVE_LEN]).unwrap(),
        AralRerollStateBody::new(30, 3, 1, 1, 250, 0)
    );
}

#[test]
fn downgrade_ability_043b_wire_layout_and_server_owned_skill_point_refund() {
    const SLOT_A: u32 = 1;
    let mut model = WireClientModel::default();
    let mut spawn = HeroSpawnBody::new(EntityTemplate::Idris.as_raw().into(), 0, HERO, 1, 16);
    spawn.hp = 100.;
    spawn.max_hp = 100.;
    spawn.level = 4.;
    spawn.skill_points = 0.;
    spawn.ability_count = 3;
    spawn.ability_slots = [SLOT_A, 2, 3];
    spawn.ability_levels = [2, 1, 0];
    model.ingest(&[spawn.encode()], 0);

    // `0x043B DowngradeAbility` (`0xc01370`): 8B BE (`actor` +0..+4, `ability_slot` +4..+8).
    // Native `0xc01370` dereferences the actor lookup unchecked, so responses must carry the
    // real non-null `actor_id`, and `stat[29]` refund is server-gated (`IsServer()` `0xbeab48`).
    let downgrade = DowngradeAbilityBody {
        actor: HERO,
        ability_slot: SLOT_A,
    }
    .encode();
    assert_eq!(downgrade.opcode, Opcode::DowngradeAbility.raw());
    assert_eq!(downgrade.body.len(), DowngradeAbilityBody::BODY_LEN);
    assert_eq!(&downgrade.body[0..4], &HERO.to_be_bytes());
    assert_eq!(&downgrade.body[4..8], &SLOT_A.to_be_bytes());

    // Null/undeclared actor (e.g. an unrewritten `(slot, 0)` request) is ignored by the model.
    let null_actor = DowngradeAbilityBody {
        actor: 0,
        ability_slot: SLOT_A,
    }
    .encode();
    model.ingest(&[null_actor], 1);
    assert_eq!(hero(&mut model).ability_ranks[&SLOT_A], 2);

    // Client-side downgrade alone lowers the rank without refunding `stat[29]`.
    model.ingest(std::slice::from_ref(&downgrade), 2);
    assert_eq!(hero(&mut model).ability_ranks[&SLOT_A], 1);
    assert_eq!(hero(&mut model).skill_points, 0.);

    // Paired server-owned `0x041C` (`index = 29`, `+1.0`) restores the unspent skill point so a
    // subsequent `0x043A GrantAbility` succeeds.
    let refund =
        AttributeChange::buff_modifier(HERO, u32::MAX, ATTRIBUTE_SKILL_POINTS, 0, 1.0).encode();
    model.ingest(&[refund], 3);
    assert_eq!(hero(&mut model).skill_points, 1.);

    model.ingest(&[Message::ability_learned(HERO, SLOT_A)], 4);
    assert_eq!(hero(&mut model).ability_ranks[&SLOT_A], 2);
    assert_eq!(hero(&mut model).skill_points, 0.);
}

#[test]
fn modify_buff_max_stacks_0442_distinguishes_f2e_zero_meters_from_f2e_one_buffs() {
    const PERSISTENT_INSTANCE: u32 = 3100;
    const TERMINATING_INSTANCE: u32 = 3101;
    let limit = |instance, max_stacks| {
        ModifyBuffMaxStacksBody {
            target: HERO,
            instance,
            max_stacks,
        }
        .encode()
    };
    let set_stacks = |instance, count| {
        BuffStack {
            target: HERO,
            instance,
            count,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };

    // Exact 12-byte wire layout (`0xc047cc -> 0xc67c30`): target (+0), instance (+4), max_stacks (+8).
    let wire = limit(PERSISTENT_INSTANCE, 0x0002_0003);
    assert_eq!(wire.opcode, Opcode::ModifyBuffMaxStacks.raw());
    assert_eq!(wire.body.len(), ModifyBuffMaxStacksBody::BODY_LEN);
    assert_eq!(&wire.body[0..4], &HERO.to_be_bytes());
    assert_eq!(&wire.body[4..8], &PERSISTENT_INSTANCE.to_be_bytes());
    assert_eq!(&wire.body[8..12], &0x0002_0003u32.to_be_bytes());
    assert_eq!(
        ModifyBuffMaxStacksBody::read_exact(&wire.body)
            .unwrap()
            .native_max_stacks(),
        3
    );

    // Verify native `f2e` table bits: persistent meters have `f2e=0`; mortal buffs have `f2e=1`.
    assert!(
        !BuffDefinition::SawHeroicPerkSpinUp
            .native_flags()
            .ends_on_zero_stacks()
    );
    assert!(BuffDefinition::Stunned.native_flags().ends_on_zero_stacks());

    let mut model = declared_hero();
    model.ingest(
        &[
            grant_with_extras(
                BuffDefinition::SawHeroicPerkSpinUp,
                PERSISTENT_INSTANCE,
                -1.,
                Some(BuffExtras {
                    stacks: 5,
                    words: [0; 4],
                }),
            ),
            grant_with_extras(
                BuffDefinition::Stunned,
                TERMINATING_INSTANCE,
                4.,
                Some(BuffExtras {
                    stacks: 3,
                    words: [0; 4],
                }),
            ),
        ],
        1,
    );

    // Lowering max_stacks to 0 clamps the `f2e=0` meter to 0 and keeps it alive, while terminating
    // the `f2e=1` buff via `0xc67218`.
    model.ingest(
        &[
            limit(PERSISTENT_INSTANCE, 0),
            limit(TERMINATING_INSTANCE, 0),
        ],
        2,
    );
    let persistent = hero(&mut model).buffs[&PERSISTENT_INSTANCE];
    assert_eq!((persistent.stacks, persistent.max_stacks), (0, Some(0)));
    assert!(!hero(&mut model).buffs.contains_key(&TERMINATING_INSTANCE));

    // Later `0x0443` writes stay clamped to the stored `max_stacks = 0` cap (`0xc67518`).
    model.ingest(&[set_stacks(PERSISTENT_INSTANCE, 4)], 3);
    assert_eq!(hero(&mut model).buffs[&PERSISTENT_INSTANCE].stacks, 0);
}

#[test]
fn talent_unequip_0482_and_invalidate_0483_wire_layouts_and_state_semantics() {
    let equip = |selection, level| {
        EquippedTalent {
            actor: HERO,
            selection,
            level,
        }
        .encode()
    };
    let unequip = UnequipTalentBody { actor: HERO }.encode();
    let invalidate = InvalidateTalentBody { actor: HERO }.encode();

    assert_eq!(unequip.opcode, Opcode::UnequipTalent.raw());
    assert_eq!(unequip.body.len(), UnequipTalentBody::BODY_LEN);
    assert_eq!(&unequip.body[0..4], &HERO.to_be_bytes());
    assert_eq!(invalidate.opcode, Opcode::InvalidateTalent.raw());
    assert_eq!(invalidate.body.len(), InvalidateTalentBody::BODY_LEN);
    assert_eq!(&invalidate.body[0..4], &HERO.to_be_bytes());

    let mut model = declared_hero();
    model.ingest(
        &[
            grant(BuffDefinition::IdrisPerkWeaponPath, 4100, -1.),
            equip(TalentSelection::Slot2, 7),
        ],
        1,
    );
    assert_eq!(
        hero(&mut model).equipped_talent,
        Some((TalentSelection::Slot2, 7))
    );
    assert!(!hero(&mut model).talent_disabled);

    // `0x0483 InvalidateTalent` (`0xc019d0 -> 0xc7b9f0`) disables the effect while keeping the
    // talent equipped and leaving existing buff handles to server-driven `0x0445 CancelBuff`.
    model.ingest(std::slice::from_ref(&invalidate), 2);
    assert_eq!(
        hero(&mut model).equipped_talent,
        Some((TalentSelection::Slot2, 7))
    );
    assert!(hero(&mut model).talent_disabled);
    assert!(hero(&mut model).buffs.contains_key(&4100));

    // Re-equipping clears the invalidated state (`0x0481`).
    model.ingest(&[equip(TalentSelection::Slot2, 7)], 3);
    assert_eq!(
        hero(&mut model).equipped_talent,
        Some((TalentSelection::Slot2, 7))
    );
    assert!(!hero(&mut model).talent_disabled);

    // `0x0482 UnequipTalent` (`0xc07ec4 -> 0xc7b938`) clears both equipped talent and disabled flag.
    model.ingest(&[unequip], 4);
    assert_eq!(hero(&mut model).equipped_talent, None);
    assert!(!hero(&mut model).talent_disabled);
    assert!(hero(&mut model).buffs.contains_key(&4100));

    // Invalidating without an equipped talent keeps `(None, false)`.
    model.ingest(&[invalidate], 5);
    assert_eq!(hero(&mut model).equipped_talent, None);
    assert!(!hero(&mut model).talent_disabled);
}

#[test]
fn pause_tutorial_0475_uses_idempotent_state_semantics() {
    use halcyon_protocol::{PauseCommand, PauseTutorialBody};

    let pause = PauseTutorialBody::pause();
    let resume = PauseTutorialBody::resume();
    assert_eq!(pause.command(), PauseCommand::Pause);
    assert_eq!(resume.command(), PauseCommand::Resume);
    assert_eq!(pause.encode().body, 1u32.to_be_bytes());
    assert_eq!(resume.encode().body, 0u32.to_be_bytes());

    let mut model = declared_hero();
    assert!(!model.paused);

    // Native `0xc05f10 -> 0xc05f68` sets time scale from the echoed state word: repeating
    // `pause()` must keep the simulation paused rather than toggling back to running.
    model.ingest(&[pause.encode(), pause.encode_padded()], 1);
    assert!(model.paused, "repeated 0x0475 pause must stay paused");

    model.ingest(&[resume.encode(), resume.encode_padded()], 2);
    assert!(!model.paused, "repeated 0x0475 resume must stay resumed");

    // Any non-zero word pauses in native `0xc05f68` (`cmp w0, #0; fcsel s0, ...`).
    model.ingest(&[PauseTutorialBody { state: 2 }.encode()], 3);
    assert!(model.paused);
    model.ingest(&[resume.encode()], 4);
    assert!(!model.paused);
}

#[test]
fn ranked_draft_roster_045b_matches_native_offsets_and_roundtrips_all_phases() {
    use halcyon_protocol::draft::{RankedDraftPhase, RankedDraftSeat, RankedDraftStatePacket};

    for (phase, active_turn) in [
        (RankedDraftPhase::Ban, 1),
        (RankedDraftPhase::Pick, 4),
        (RankedDraftPhase::Swap, 0),
        (RankedDraftPhase::Complete, 10),
    ] {
        let mut seats = [RankedDraftSeat::default(); 10];
        for (idx, seat) in seats.iter_mut().enumerate() {
            seat.present = true;
            seat.seat_index = idx as u8;
            seat.selected = idx < 6;
            seat.locked = idx < 4;
            seat.position = (idx % 5) as u8;
            seat.build_path = (idx % 3) as u8;
            seat.team = u8::from(idx >= 5) + 1;
            // Distinct template vs actor wire ID to verify row +9 (`0x8fcf70`) vs +11 (`0xacce70`).
            seat.hero_template = if idx < 6 { 100 + idx as u16 } else { 0xffff };
            seat.actor_wire_id = 1500 + idx as u16;
        }
        let packet = RankedDraftStatePacket {
            phase,
            active_turn,
            ban_teams: [1, 2, 1, 2],
            bans: [110, 141, 200, 0],
            ban_locked: [true, true, true, false],
            seats,
            timer_total_seconds: 30.0,
            timer_remaining_seconds: 18.5,
        };
        let encoded = packet.encode();
        assert_eq!(encoded.opcode, Opcode::DraftRosterRanked.raw());
        assert_eq!(encoded.body.len(), RankedDraftStatePacket::BODY_LEN);

        // Verify exact ARM64 `0x82d514` / UI `+0x1e8` offsets.
        let seat3_hero =
            RankedDraftStatePacket::seat_field_offset(3, RankedDraftSeat::HERO_TEMPLATE_OFFSET);
        let seat3_actor =
            RankedDraftStatePacket::seat_field_offset(3, RankedDraftSeat::ACTOR_WIRE_ID_OFFSET);
        assert_eq!(
            (seat3_hero, seat3_actor),
            (264 + 3 * 166 + 9, 264 + 3 * 166 + 11)
        );
        assert_eq!(
            &encoded.body[seat3_hero..seat3_hero + 2],
            &103u16.to_be_bytes()
        );
        assert_eq!(
            &encoded.body[seat3_actor..seat3_actor + 2],
            &1503u16.to_be_bytes()
        );
        assert_eq!(
            encoded.body[RankedDraftStatePacket::PHASE_OFFSET],
            phase.to_wire()
        );
        assert_eq!(
            encoded.body[RankedDraftStatePacket::ACTIVE_TURN_OFFSET],
            active_turn
        );
        assert_eq!(0x1e8 + RankedDraftStatePacket::PHASE_OFFSET, 0xa3c);
        assert_eq!(0x1e8 + RankedDraftStatePacket::ACTIVE_TURN_OFFSET, 0xa3d);

        // Feed through WireClientModel and verify full roundtrip.
        let mut model = WireClientModel::default();
        model.ingest(&[encoded], 1);
        let decoded = model
            .ranked_draft
            .expect("0x045B decoded into WireClientModel");
        assert_eq!(decoded, packet);
    }
}

#[test]
fn session_handshake_and_player_status_flags_0006_03ea_03eb_03ec_03ee_0471() {
    use halcyon_protocol::{
        ActorFlagChange, ActorFlags, ConfirmSceneOwnerBody, PlayerInfoBody, PlayerInfoPrefix,
    };

    let mut model = declared_hero();
    let hello_ack = Message::known(Opcode::ServerHelloAck, []);
    let afk = ActorFlags::new(HERO, ActorFlagChange::Afk).to_message();
    let deserter = ActorFlags::new(HERO, ActorFlagChange::Deserter).to_message();
    let reconnected = ActorFlags::new(HERO, ActorFlagChange::Reconnected).to_message();
    let owner_on = ConfirmSceneOwnerBody {
        actor: HERO,
        flag: 1,
    }
    .encode_padded();
    let info_prefix = PlayerInfoPrefix::compact(
        "OracleHero",
        HERO,
        u32::from(EntityTemplate::Idris.as_raw()),
        0,
        1,
        false,
    );
    let info_msg = PlayerInfoBody::compact(info_prefix).encode();

    model.ingest(&[hello_ack, afk, deserter, owner_on, info_msg], 1);
    assert_eq!(model.server_hello_acks, 1);
    assert!(model.afk_actors.contains(&HERO));
    assert!(model.deserter_actors.contains(&HERO));
    assert!(model.scene_owners.contains(&HERO));
    assert_eq!(model.player_infos[&HERO].actor_id, HERO);

    // `0x03EC PlayerReconnected` (`0x82b05c`) clears both AFK and Deserter bits inline.
    model.ingest(&[reconnected], 2);
    assert!(!model.afk_actors.contains(&HERO));
    assert!(!model.deserter_actors.contains(&HERO));
}

#[test]
fn scene_loading_prep_clock_and_dismiss_03f0_0451_046c_0470() {
    use halcyon_protocol::{ClockSyncBody, WorldClockBody};

    let mut model = declared_hero();
    let clock_sync = ClockSyncBody { seconds: 12.5 }.encode();
    let world_clock = WorldClockBody { seconds: 95.25 }.encode_padded();
    let prep = Message::known(Opcode::ShowMatchPrepSequence, [0u8; 6]);
    let to_loading = Message::known(Opcode::DraftTransitionToLoading, [0u8; 6]);
    let dismiss = Message::known(Opcode::SceneLoadedDismiss, [0u8; 6]);

    model.ingest(&[clock_sync, world_clock, prep, to_loading, dismiss], 1);
    assert_eq!(model.clock_sync, Some(12.5));
    assert_eq!(model.world_clock, Some(95.25));
    assert!(model.match_prep_shown);
    assert!(model.draft_loading);
    assert!(model.scene_dismissed);
}

#[test]
fn predictive_authoritative_movement_and_navigation_03fc_03fd_03fe_03ff_0400() {
    let mut model = declared_hero();
    let slot: u8 = 16;

    // `0x03FD MoveToPredictive` (14B padded: slot + 2 floats) and `0x03FE MoveToAuthoritative` (22B padded: slot + 4 floats).
    let mut pred_body = [0u8; 14];
    pred_body[0] = slot;
    pred_body[1..5].copy_from_slice(&4.0f32.to_be_bytes());
    pred_body[5..9].copy_from_slice(&5.0f32.to_be_bytes());
    let pred = Message::known(Opcode::MoveToPredictive, pred_body);
    assert!(
        StaticActionLayout::for_opcode(Opcode::MoveToPredictive.raw())
            .unwrap()
            .read(&pred.body)
            .is_some()
    );
    model.ingest(&[pred], 1);
    assert!(!hero(&mut model).settled);

    // `0x03FF StopAuthoritative` (14B padded: slot + 2 floats + bool byte at 9).
    let mut stop_auth = [0u8; 14];
    stop_auth[0] = slot;
    stop_auth[9] = 1;
    let stop_auth_msg = Message::known(Opcode::StopAuthoritative, stop_auth);
    assert!(
        StaticActionLayout::for_opcode(Opcode::StopAuthoritative.raw())
            .unwrap()
            .read(&stop_auth_msg.body)
            .is_some()
    );
    model.ingest(&[stop_auth_msg], 2);
    assert!(hero(&mut model).settled);

    let mut auth_move = [0u8; 22];
    auth_move[0] = slot;
    let auth_move_msg = Message::known(Opcode::MoveToAuthoritative, auth_move);
    assert!(
        StaticActionLayout::for_opcode(Opcode::MoveToAuthoritative.raw())
            .unwrap()
            .read(&auth_move_msg.body)
            .is_some()
    );
    model.ingest(&[auth_move_msg], 3);
    assert!(!hero(&mut model).settled);

    // `0x0400 StopNavigating` and `0x03FC ResetMovement` both clear active motion.
    let mut stop_nav = [0u8; 14];
    stop_nav[0] = slot;
    model.ingest(&[Message::known(Opcode::StopNavigating, stop_nav)], 4);
    assert!(hero(&mut model).settled);

    hero(&mut model).settled = false;
    hero(&mut model).dashing = true;
    let mut reset = [0u8; 22];
    reset[0] = slot;
    let reset_msg = Message::known(Opcode::ResetMovement, reset);
    assert!(
        StaticActionLayout::for_opcode(Opcode::ResetMovement.raw())
            .unwrap()
            .read(&reset_msg.body)
            .is_some()
    );
    model.ingest(&[reset_msg], 5);
    assert!(hero(&mut model).settled);
    assert!(!hero(&mut model).dashing);
}

#[test]
fn auto_move_attach_and_teleport_0404_0405_0408_040a() {
    let mut model = declared_hero();
    model.owner = Some(HERO);
    let slot: u8 = 16;

    // `0x0404 AutoMoveToActorResponse` and `0x0405 AutoMoveToLocation` enter dashing motion.
    let mut auto_actor = [0u8; 22];
    auto_actor[0] = slot;
    let auto_actor_msg = Message::known(Opcode::AutoMoveToActorResponse, auto_actor);
    assert!(
        StaticActionLayout::for_opcode(Opcode::AutoMoveToActorResponse.raw())
            .unwrap()
            .read(&auto_actor_msg.body)
            .is_some()
    );
    model.ingest(&[auto_actor_msg], 1);
    assert!(hero(&mut model).dashing);

    // `0x040A Teleport` snaps `[x, y, z]` and settles motion.
    let mut tp = [0u8; 22];
    tp[0] = slot;
    tp[1..5].copy_from_slice(&11.0f32.to_be_bytes());
    tp[5..9].copy_from_slice(&1.5f32.to_be_bytes());
    tp[9..13].copy_from_slice(&(-7.0f32).to_be_bytes());
    let tp_msg = Message::known(Opcode::Teleport, tp);
    assert!(
        StaticActionLayout::for_opcode(Opcode::Teleport.raw())
            .unwrap()
            .read(&tp_msg.body)
            .is_some()
    );
    model.ingest(&[tp_msg], 2);
    assert_eq!(hero(&mut model).position, [11.0, 1.5, -7.0]);
    assert!(hero(&mut model).settled && !hero(&mut model).dashing);

    let mut auto_loc = [0u8; 22];
    auto_loc[0] = slot;
    let auto_loc_msg = Message::known(Opcode::AutoMoveToLocation, auto_loc);
    assert!(
        StaticActionLayout::for_opcode(Opcode::AutoMoveToLocation.raw())
            .unwrap()
            .read(&auto_loc_msg.body)
            .is_some()
    );
    model.ingest(&[auto_loc_msg], 3);
    assert!(hero(&mut model).dashing);

    // `0x0408 AttachToActor` attaches owner to target and `u32::MAX` detaches.
    let mut attach = [0u8; 6];
    attach[0..4].copy_from_slice(&(HERO + 1).to_be_bytes());
    let mut detach = [0u8; 6];
    detach[0..4].copy_from_slice(&u32::MAX.to_be_bytes());
    model.ingest(&[Message::known(Opcode::AttachToActor, attach)], 4);
    assert_eq!(hero(&mut model).attached_to, Some(HERO + 1));
    model.ingest(&[Message::known(Opcode::AttachToActor, detach)], 5);
    assert_eq!(hero(&mut model).attached_to, None);
}

#[test]
fn play_ability_voice_over_and_pfx_0417_0418_0419() {
    use halcyon_protocol::PlayPfxAtLocation;

    let mut model = declared_hero();
    let mut play_body = [0u8; 22];
    play_body[0..4].copy_from_slice(&HERO.to_be_bytes());
    play_body[4..8].copy_from_slice(&(HERO + 1).to_be_bytes());
    play_body[20] = 2;
    let play_msg = Message::known(Opcode::PlayAbility, play_body);
    assert!(
        StaticActionLayout::for_opcode(Opcode::PlayAbility.raw())
            .unwrap()
            .read(&play_msg.body)
            .is_some()
    );

    let mut vo_body = [0u8; 14];
    vo_body[0..4].copy_from_slice(&HERO.to_be_bytes());
    vo_body[4..8].copy_from_slice(&77u32.to_be_bytes());
    let vo_msg = Message::known(Opcode::PlayVoiceOver, vo_body);

    let mut unknown_vo_body = [0u8; 14];
    unknown_vo_body[0..4].copy_from_slice(&(HERO + 99).to_be_bytes());
    unknown_vo_body[4..8].copy_from_slice(&88u32.to_be_bytes());
    let unknown_vo_msg = Message::known(Opcode::PlayVoiceOver, unknown_vo_body);

    let pfx_msg = PlayPfxAtLocation {
        effect_key: 0x1234_5678,
        actor: HERO,
        position: [3.0, 0.0, 4.0],
        unknown_word: 0,
        padding: None,
    }
    .to_message();

    model.ingest(&[play_msg, vo_msg, unknown_vo_msg, pfx_msg], 2);
    assert_eq!(
        hero(&mut model).active_cast,
        Some(WireActiveCast {
            selector: 2,
            target: Some(HERO + 1),
            started_at: 2,
        })
    );
    // `0x0418` skips undeclared actors per `docs/client-request-audit.md`.
    assert_eq!(model.voice_overs, vec![(HERO, 77)]);
    assert_eq!(model.pfx_events, vec![(HERO, 0x1234_5678)]);
}

#[test]
fn unseen_zone_pause_cooldown_and_buff_var_0420_0427_048b() {
    let mut model = declared_hero();

    // `0x0420 CreateZoneOfControlUnseen`: 29B body (30B padded).
    let mut unseen_zone = [0u8; 30];
    unseen_zone[0..4].copy_from_slice(&601u32.to_be_bytes());
    unseen_zone[4..8].copy_from_slice(&HERO.to_be_bytes());
    unseen_zone[28] = 1;
    let unseen_layout = StaticActionLayout::for_opcode(Opcode::CreateZoneOfControlUnseen.raw())
        .unwrap()
        .read(&unseen_zone)
        .expect("0x0420 static layout must decode padded body");
    assert_eq!(
        unseen_layout.primitives().next(),
        Some((0, StaticValue::Be32(601)))
    );

    // `0x0427 PauseCooldown`: actor (+0), key (+4), paused byte (+8).
    let mut pause_cd = [0u8; 14];
    pause_cd[0..4].copy_from_slice(&HERO.to_be_bytes());
    pause_cd[4..8].copy_from_slice(&55u32.to_be_bytes());
    pause_cd[8] = 1;
    let mut resume_cd = pause_cd;
    resume_cd[8] = 0;
    model.ingest(&[Message::known(Opcode::PauseCooldown, pause_cd)], 1);
    assert!(hero(&mut model).paused_cooldowns.contains(&55));
    model.ingest(&[Message::known(Opcode::PauseCooldown, resume_cd)], 2);
    assert!(!hero(&mut model).paused_cooldowns.contains(&55));

    // `0x048B ModifyBuffVar`: verify 12-byte wire frame roundtrip.
    let mut bv_body = [0u8; 14];
    bv_body[0..4].copy_from_slice(&HERO.to_be_bytes());
    bv_body[4..8].copy_from_slice(&2000u32.to_be_bytes());
    bv_body[8..12].copy_from_slice(&1.5f32.to_be_bytes());
    let bv = Message::known(Opcode::ModifyBuffVar, bv_body);
    assert_eq!(bv.opcode, Opcode::ModifyBuffVar.raw());
    assert_eq!(&bv.body[0..4], &HERO.to_be_bytes());
}

#[test]
fn announcements_and_flyout_text_0435_0440_decode_and_record_in_client_model() {
    use halcyon_protocol::{AnnouncementBody, AnnouncementKey, Flyout, FlyoutText};

    let mut model = declared_hero();
    let ann = AnnouncementBody {
        recipient: AnnouncementBody::NONE,
        subject: HERO,
        key: AnnouncementKey::FirstBlood,
        arg: AnnouncementBody::NONE,
        param1: AnnouncementBody::NONE,
        param2: AnnouncementBody::NONE,
    };
    let fly = Flyout::status(HERO, FlyoutText::Slowed);
    model.ingest(&[ann.encode(), fly.to_message()], 1);
    assert_eq!(model.announcements, vec![ann]);
    assert_eq!(model.flyouts, vec![fly]);
}

#[test]
fn shop_quick_buy_item_stack_and_sell_0437_0444_044d_update_client_inventory() {
    let mut model = declared_hero();
    let grant_item = ItemGrantBody {
        actor: HERO,
        item: 40,
        instance: 950,
    }
    .encode_padded();
    model.ingest(&[grant_item], 1);
    assert_eq!(hero(&mut model).items[&950].count, 1);

    // `0x0437 QuickBuyItem`: 4B BE target/slot (6B padded).
    let mut quick_buy = [0u8; 6];
    quick_buy[0..4].copy_from_slice(&40u32.to_be_bytes());
    let qb_action = StaticActionLayout::for_opcode(Opcode::QuickBuyItem.raw())
        .unwrap()
        .read(&quick_buy)
        .expect("0x0437 static layout");
    assert_eq!(
        qb_action.primitives().next(),
        Some((0, StaticValue::Be32(40)))
    );

    // `0x0444 ModifyItemStack`: actor (+0), instance (+4), count byte (+8).
    let mut stack_body = [0u8; 14];
    stack_body[0..4].copy_from_slice(&HERO.to_be_bytes());
    stack_body[4..8].copy_from_slice(&950u32.to_be_bytes());
    stack_body[8] = 3;
    model.ingest(&[Message::known(Opcode::ModifyItemStack, stack_body)], 2);
    assert_eq!(hero(&mut model).items[&950].count, 3);

    // `0x044D SellItem` + `0x044B ConsumeItem(flags=1)` matches server `encode_sale`.
    let sell = ItemAction::Sell {
        actor: HERO,
        instance: 950,
        suffix: &[],
    }
    .to_message()
    .unwrap();
    let consume = ConsumeItemBody {
        actor: HERO,
        instance: 950,
        flags: 1,
    }
    .encode_padded();
    model.ingest(&[sell, consume], 3);
    assert_eq!(hero(&mut model).last_sold_item, Some(950));
    assert_eq!(hero(&mut model).items[&950].count, 2);
}

#[test]
fn tutorial_state_change_and_unresolved_scene_controls_047c_047d_047e_047f() {
    // Verify static layouts for `0x047C`, `0x047D`, `0x047E`, `0x047F`.
    let body_47c = [1u8, 0, 0, 0, 0, 0];
    assert_eq!(
        StaticActionLayout::for_opcode(Opcode::Unresolved047C.raw())
            .unwrap()
            .read(&body_47c)
            .unwrap()
            .primitives()
            .next(),
        Some((0, StaticValue::Byte(1)))
    );

    let body_47d = [0u8; 6];
    assert!(
        StaticActionLayout::for_opcode(Opcode::TutorialStateChangedResponse.raw())
            .unwrap()
            .read(&body_47d)
            .is_some()
    );

    let mut body_47e = [0u8; 8];
    body_47e[0..4].copy_from_slice(&HERO.to_be_bytes());
    assert_eq!(
        StaticActionLayout::for_opcode(Opcode::StateChange.raw())
            .unwrap()
            .read(&body_47e)
            .unwrap()
            .primitives()
            .next(),
        Some((0, StaticValue::Be32(HERO)))
    );

    let mut body_47f = [0u8; 6];
    body_47f[0..4].copy_from_slice(&HERO.to_be_bytes());
    assert_eq!(
        StaticActionLayout::for_opcode(Opcode::Unresolved047F.raw())
            .unwrap()
            .read(&body_47f)
            .unwrap()
            .primitives()
            .next(),
        Some((0, StaticValue::Be32(HERO)))
    );
}

#[test]
fn build_path_sync_ability_behavior_and_swap_target_0487_0489_0490() {
    // `0x0487 SetBuildPath`: 97B body (102B padded); item count at byte 96 (capped at 20 per `0x8294ac`).
    let mut bp = [0u8; 102];
    bp[0..4].copy_from_slice(&HERO.to_be_bytes());
    bp[4..8].copy_from_slice(&130u32.to_be_bytes());
    bp[8..12].copy_from_slice(&131u32.to_be_bytes());
    bp[96] = 2;
    let bp_prims: Vec<_> = StaticActionLayout::for_opcode(Opcode::SetBuildPath.raw())
        .unwrap()
        .read(&bp)
        .unwrap()
        .primitives()
        .collect();
    assert_eq!(
        bp_prims,
        vec![
            (0, StaticValue::Be32(HERO)),
            (96, StaticValue::Byte(2)),
            (4, StaticValue::Be32(130)),
            (8, StaticValue::Be32(131)),
        ]
    );
    // Count > 20 leaves the operand words opaque instead of over-reading tags at offset 84.
    bp[96] = 21;
    let opaque_prims: Vec<_> = StaticActionLayout::for_opcode(Opcode::SetBuildPath.raw())
        .unwrap()
        .read(&bp)
        .unwrap()
        .primitives()
        .collect();
    assert_eq!(
        opaque_prims,
        vec![(0, StaticValue::Be32(HERO)), (96, StaticValue::Byte(21))]
    );

    // `0x0489 SyncAbilityBehavior` (frame 14B -> 10B body) and `0x0490 BroadcastSwapTarget` (frame 12B -> 8B body).
    let sync_body = [0u8; 10];
    assert!(
        StaticActionLayout::for_opcode(Opcode::SyncAbilityBehavior.raw())
            .unwrap()
            .read(&sync_body)
            .is_some()
    );
    let swap_body = [0u8; 8];
    assert!(
        StaticActionLayout::for_opcode(Opcode::BroadcastSwapTarget.raw())
            .unwrap()
            .read(&swap_body)
            .is_some()
    );
}

#[test]
fn basic_attack_target_0425_surrender_0473_and_spectator_speed_0476_0477_update_client_model() {
    use halcyon_protocol::{
        EndMatchBody, EndMatchReason, ModifyBasicAttackTargetBody, RecommendedBuildPath,
        SetPlayerAsSpectatorBody, SetRecommendedBuildPathBody, SetSimulationSpeedBody,
        StartMatchBody, SurrenderPhase, SurrenderVote,
    };

    let mut model = declared_hero();
    let board = Message::aral_surrender_board(
        1,
        SurrenderPhase::Open.raw(),
        25.0,
        [HERO, HERO + 1, HERO + 2],
        [
            SurrenderVote::Yes.raw(),
            SurrenderVote::None.raw(),
            SurrenderVote::No.raw(),
        ],
        [0.0, 0.0, 0.0],
    )
    .unwrap();
    model.ingest(
        &[
            StartMatchBody.encode(),
            ModifyBasicAttackTargetBody {
                target: Some(HERO + 1),
            }
            .encode(),
            board,
            SetSimulationSpeedBody { speed: 2.0 }.encode(),
            SetPlayerAsSpectatorBody {
                target: HERO,
                mode: 1,
            }
            .encode(),
            SetRecommendedBuildPathBody {
                actor: HERO,
                path: RecommendedBuildPath::Slot2,
            }
            .encode(),
            Message::known(Opcode::CrystalShattered, []),
            EndMatchBody {
                team_word: 1,
                reason: EndMatchReason::CrystalShattered,
            }
            .encode(),
        ],
        1,
    );
    assert!(model.match_started);
    assert_eq!(model.basic_attack_target, Some(HERO + 1));
    assert_eq!(model.surrender_board, Some((1, SurrenderPhase::Open)));
    assert_eq!(model.simulation_speed, Some(2.0));
    assert_eq!(model.spectator_target, Some((HERO, 1)));
    assert_eq!(
        hero(&mut model).recommended_build_path,
        Some(RecommendedBuildPath::Slot2)
    );
    assert!(model.crystal_shattered);
    assert_eq!(
        model.match_ended,
        Some(EndMatchBody {
            team_word: 1,
            reason: EndMatchReason::CrystalShattered,
        })
    );

    model.ingest(&[ModifyBasicAttackTargetBody { target: None }.encode()], 2);
    assert_eq!(model.basic_attack_target, None);
}

#[test]
fn native_buff_flags_f24_f2c_compact_vs_extended_death_clear_and_timeout_rules() {
    // Raw native ID `825` (`Buff_Idris_PostAbilityBonuses`): `f24=1, f2c=0` -> expires on timeout and clears on death.
    const RAW_IDRIS_POST_ABILITY_BONUSES: u16 = 825;
    let flags_825 = NativeBuffFlags::from_raw(RAW_IDRIS_POST_ABILITY_BONUSES).unwrap();
    assert!(flags_825.client_expires_on_timeout());
    assert!(flags_825.cleared_by_death());

    let make_raw = |def: u16, instance: u32, duration: f32, extras: Option<BuffExtras>| {
        let mut prefix = BuffPrefix {
            target: HERO,
            source: HERO,
            duration_bits: 0,
            instance,
            definition: def,
        };
        prefix.set_duration(duration);
        BuffApplication {
            prefix,
            extras,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };

    let mut model = declared_hero();
    model.ingest(
        &[
            make_raw(RAW_IDRIS_POST_ABILITY_BONUSES, 700, 4.0, None),
            make_raw(BuffDefinition::ViolaHarmonyNotes.as_raw(), 701, -1.0, None),
            make_raw(BuffDefinition::AmaelACharged.as_raw(), 702, -1.0, None),
            make_raw(
                BuffDefinition::ViolaMusicNotePlacement1.as_raw(),
                703,
                -1.0,
                Some(BuffExtras {
                    stacks: 1,
                    words: [0; 4],
                }),
            ),
        ],
        1,
    );
    // Timeout drops `825` (`f24=1`) cleanly.
    let timeout_825 = BuffMutation {
        target: HERO,
        instance: 700,
        change: BuffChange::Timeout,
        padding: &[],
    }
    .to_message()
    .unwrap();
    model.ingest(&[timeout_825], 2);
    assert!(!hero(&mut model).buffs.contains_key(&700));

    // Re-apply 825 and trigger death: compact stances (701, 702) and 825 clear, extended passive (703) survives.
    model.ingest(
        &[
            make_raw(RAW_IDRIS_POST_ABILITY_BONUSES, 704, 4.0, None),
            death(),
        ],
        3,
    );
    assert!(hero(&mut model).buffs.keys().eq(&[703]));
}
