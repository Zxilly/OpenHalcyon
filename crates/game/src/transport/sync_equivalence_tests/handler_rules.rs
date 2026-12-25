//! One test per client handler rule read from `libGameKindred.so`.
//! `scripts/audit_client_handlers.py` prints the handler addresses.
use super::*;
use halcyon_protocol::BuffMutation;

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
