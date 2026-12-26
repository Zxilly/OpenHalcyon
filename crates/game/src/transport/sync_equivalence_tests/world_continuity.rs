//! Non-hero declarations and the handles that outlive their owners.
use super::*;
use halcyon_data::ability_profiles::CombatChildTemplate;

fn declaration(b: &[Message], actor: u32) -> EntitySpawnBody {
    let mut spawns = b
        .iter()
        .filter(|m| m.is(Opcode::EntitySpawn))
        .map(|m| EntitySpawnBody::read_padded(&m.body).unwrap().0)
        .filter(|s| s.actor == actor);
    let s = spawns.next().unwrap();
    assert!(spawns.next().is_none());
    s
}

async fn neutral(
    q: KnownQueue,
    seconds: u64,
    template: EntityTemplate,
    actor: u32,
    slot: u8,
    hp: f32,
) {
    let mut d = Duel::new(q, "Glaive", 4.);
    if seconds > 35 {
        d.seat.room.lock().unwrap().world.tick = seconds * TICK_HZ - 1;
        walk(&mut d, 1);
    }
    let s = declaration(&d.seat.history.last().unwrap().1, actor);
    assert_eq!(
        (s.template, s.slot, s.hp, s.max_hp),
        (u32::from(template.as_raw()), slot, hp, hp)
    );
    // A late seat can only restore a neutral in sight. Walk into the camp
    // before taking the checkpoint instead of relying on global announcements.
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_position(
            0,
            Position {
                x: s.position[0] + 2.,
                y: s.position[2],
            },
        );
    }
    walk(&mut d, 1);
    for m in snapshots(&mut d).await {
        let a = &m.actors[&actor];
        assert_eq!(
            (a.template, a.hp, a.life, a.hero),
            (s.template, hp, ClientLifeState::Alive, false)
        );
        assert_eq!(
            (a.position[0], a.position[2]),
            (s.position[0], s.position[2])
        );
    }
}

#[tokio::test]
async fn rise_ghostwing_keeps_its_nine_minute_declaration() {
    neutral(SoloBots, 540, EntityTemplate::Ghostwing, 2182, 52, 8750.).await;
}

#[tokio::test]
async fn rise_blackclaw_enters_as_the_uncaptured_neutral() {
    neutral(
        SoloBots,
        900,
        EntityTemplate::BlackclawUncaptured,
        2182,
        52,
        15250.,
    )
    .await;
}

#[tokio::test]
async fn fold_kraken_occupies_the_next_slot_after_the_miners() {
    neutral(
        SoloBotsFold,
        900,
        EntityTemplate::HfKrakenJungle,
        2098,
        66,
        16500.,
    )
    .await;
}

#[tokio::test]
async fn fold_treant_survives_the_first_camp_reveal() {
    neutral(SoloBotsFold, 35, EntityTemplate::HfTreant, 2084, 52, 750.).await;
}

fn pack() -> Duel {
    let mut d = Duel::new(CasualAral, "Fortress", 3.);
    d.order(Command::Cast {
        slot: AbilitySlot::C,
        target: CastTarget::SelfCast,
    });
    d
}

#[tokio::test]
async fn attack_of_the_pack_declares_three_independent_wolves() {
    let mut d = pack();
    let b = batch(&d.seat, 702);
    let wolves: Vec<_> = b
        .iter()
        .filter(|m| m.is(Opcode::EntitySpawn))
        .map(|m| EntitySpawnBody::read_padded(&m.body).unwrap().0)
        .filter(|s| s.template == u32::from(CombatChildTemplate::FortressMinion.as_raw()))
        .map(|s| (s.actor, s.slot, s.hp))
        .collect();
    assert_eq!(
        wolves,
        [(2084, 22, 1200.), (2085, 23, 1200.), (2086, 24, 1200.)]
    );
    walk(&mut d, 10);
    for m in snapshots(&mut d).await {
        for id in 2084..=2086 {
            let a = &m.actors[&id];
            assert_eq!(
                (a.template, a.hp, a.life),
                (284, 1200., ClientLifeState::Alive)
            );
        }
    }
}

#[tokio::test]
async fn second_wolf_bite_increments_the_original_hero_owned_bleed() {
    let mut d = pack();
    walk(&mut d, 10);
    for m in snapshots(&mut d).await {
        let bleed = active(&m, ENEMY, Def::FortressBleeding).unwrap();
        assert_eq!(
            (bleed.prefix.source, bleed.stacks, bleed.expires),
            (OWNER, 1, Some(812))
        );
    }
    walk(&mut d, 10);
    assert_eq!(
        impacts(&d.seat, 2084, ENEMY),
        [(712, -13.793103, 5, 4, 0), (722, -13.793103, 5, 4, 0)]
    );
    let first = batch(&d.seat, 712);
    let i = first
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == 2084))
        .unwrap();
    secondary_tick(&first[i + 1]);
    assert_eq!(
        assert_grant(&first[i + 2], Def::FortressBleeding, OWNER, ENEMY, 5.),
        4194865
    );
    let second = batch(&d.seat, 722);
    let s = second.iter().find_map(Message::buff_stack).unwrap();
    assert_eq!((s.target, s.instance, s.count), (ENEMY, 4194865, 2));
    for m in snapshots(&mut d).await {
        let bleed = active(&m, ENEMY, Def::FortressBleeding).unwrap();
        assert_eq!((bleed.prefix.source, bleed.stacks), (OWNER, 2));
    }
}

fn sprout() -> Duel {
    let mut d = Duel::new(CasualAral, "Petal", 3.);
    d.order(point(AbilitySlot::A, 0.));
    walk(&mut d, 21);
    d
}

#[tokio::test]
async fn petal_seed_yields_one_munion_after_one_second() {
    let mut d = sprout();
    let seed = declaration(batch(&d.seat, 703), 40000);
    assert_eq!((seed.template, seed.slot, seed.hp), (248, 150, 0.));
    let b = batch(&d.seat, 723);
    let pet = declaration(b, 2085);
    assert_eq!((pet.template, pet.slot, pet.hp), (247, 22, 150.));
    let i = b.iter().position(|m| m.is(Opcode::EntitySpawn)).unwrap();
    assert!(b[i + 1].is(Opcode::CancelBuff));
    let cancel = b[i + 1].buff_mutation().unwrap();
    assert_eq!((cancel.target, cancel.instance), (40000, 30000));
    assert!(b[i + 2].is(Opcode::DestroyEntity));
    assert_eq!(
        DestroyEntityBody::read_body(&b[i + 2].body).unwrap().actor,
        40000
    );
    for m in snapshots(&mut d).await {
        assert!(!m.actors.contains_key(&40000));
        let a = &m.actors[&2085];
        assert_eq!(
            (a.template, a.life, a.hp),
            (247, ClientLifeState::Alive, 150.)
        );
    }
}

#[tokio::test]
async fn petal_combustion_reseeds_before_retirement_and_debits_one_charge() {
    let mut d = sprout();
    walk(&mut d, 19);
    d.order(Command::Cast {
        slot: AbilitySlot::C,
        target: CastTarget::SelfCast,
    });
    walk(&mut d, 3);
    let b = batch(&d.seat, 746);
    let seed = declaration(b, 40001);
    assert_eq!((seed.template, seed.slot), (248, 151));
    let i = b.iter().position(|m| m.is(Opcode::ActorDeath)).unwrap();
    secondary_tick(&b[i - 1]);
    assert_eq!(
        assert_grant(&b[i - 2], Def::PetalSeedLandMine, OWNER, 40001, 12.),
        30002
    );
    let death = DeathBody::read_body(&b[i].body).unwrap();
    assert_eq!((death.victim, death.source), (2085, OWNER));
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(746, -137.498, 10, 1, 0)]);
    let debit = b
        .iter()
        .position(|m| m.is(Opcode::ModifyAbilityCharges))
        .unwrap();
    assert!(debit > i);
    charges(&b[debit], 2, 2);
    assert_eq!(d.seat.model.actors[&OWNER].charges[&2], 2);
}

#[tokio::test]
async fn final_vain_turret_decrements_the_original_crystal_guard_once() {
    let b = replay_observer("aral_ringo_final_guard");
    let ops: Vec<_> = b
        .iter()
        .filter_map(|m| match m.known_opcode()? {
            Opcode::ActorDeath => {
                let d = DeathBody::read_body(&m.body).unwrap();
                Some((Opcode::ActorDeath, d.victim, d.source, 0))
            }
            Opcode::DecrementBuffStack => {
                let s = DecrementBuffStackBody::read_exact_or_padded(&m.body).unwrap();
                Some((Opcode::DecrementBuffStack, s.target, s.instance, s.count))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        ops,
        [
            (Opcode::ActorDeath, 2011, 1504, 0),
            (Opcode::DecrementBuffStack, 2009, 2056, 1)
        ]
    );
}

#[tokio::test]
async fn ramped_outer_death_unwinds_both_layers_before_releasing_the_next_guard() {
    let b = replay_observer("aral_varya_outer_ramp");
    let changes: Vec<_> = b
        .iter()
        .filter_map(|m| match m.known_opcode()? {
            Opcode::ActorDeath => {
                let d = DeathBody::read_body(&m.body).unwrap();
                assert_eq!((d.victim, d.source), (2015, 1502));
                Some(Opcode::ActorDeath)
            }
            Opcode::ModifyActorAttribute if AttributeChange::read(m).unwrap().actor == 2015 => {
                Some(Opcode::ModifyActorAttribute)
            }
            Opcode::DecrementBuffStack => {
                let s = DecrementBuffStackBody::read_exact_or_padded(&m.body).unwrap();
                assert_eq!((s.target, s.instance, s.count), (2014, 2080, 1));
                Some(Opcode::DecrementBuffStack)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        changes,
        [
            Opcode::ActorDeath,
            Opcode::ModifyActorAttribute,
            Opcode::ModifyActorAttribute,
            Opcode::DecrementBuffStack
        ]
    );
    let deltas: Vec<_> = b
        .iter()
        .filter_map(AttributeChange::read)
        .filter(|c| c.actor == 2015)
        .map(|c| (c.source, c.index, c.layer, c.set_mode, c.value.to_bits()))
        .collect();
    assert_eq!(
        deltas,
        [13, 14].map(|attr| (u32::MAX, attr, 1, 0, (-0.625f32).to_bits()))
    );
}

#[tokio::test]
async fn scout_trap_broadcast_consumes_the_activating_instance_after_spawn() {
    let b = replay_observer("aral_petal_scout_trap");
    let ops: Vec<_> = b
        .iter()
        .filter_map(Message::known_opcode)
        .filter(|op| {
            matches!(
                op,
                Opcode::ItemActivated | Opcode::EntitySpawn | Opcode::ConsumeItem
            )
        })
        .collect();
    assert_eq!(
        ops,
        [
            Opcode::ItemActivated,
            Opcode::EntitySpawn,
            Opcode::ConsumeItem
        ]
    );
    let m = b.iter().find(|m| m.is(Opcode::ItemActivated)).unwrap();
    let Fields::Live(halcyon_protocol::LiveFields::Item(ItemAction::Activation {
        instance, ..
    })) = m.fields().unwrap()
    else {
        panic!()
    };
    assert_eq!(instance, 2003);
    let s = declaration(&b, 2084);
    assert_eq!(
        (s.template, s.slot, s.team_index, s.position),
        (388, 150, 1, [0., f32::from_bits(0x3d192e1f), 0.])
    );
    let m = b.iter().find(|m| m.is(Opcode::ConsumeItem)).unwrap();
    assert_eq!(
        ConsumeItemBody::read_exact_or_padded(&m.body).unwrap(),
        ConsumeItemBody {
            actor: OWNER,
            instance,
            flags: 1
        }
    );
}

#[tokio::test]
async fn third_cam_contact_preserves_the_first_shred_as_attribute_source() {
    let (mut c, cam, handles) = shredded_cam();
    assert_eq!((cam, handles), (2084, [30002, 30003]));
    let device = c
        .room
        .lock()
        .unwrap()
        .world
        .vision_devices()
        .find(|v| v.owner == 2)
        .unwrap()
        .id;
    c.step(&[(1, Command::HitScoutCam { device })]);
    let b = &c.history.last().unwrap().1;
    let h = hit(&b[0]).unwrap();
    assert_eq!(
        (h.target, h.source, h.operand, h.word, h.byte, h.flag),
        (cam, OWNER, -1., 5, 2, 0)
    );
    assert_eq!(
        assert_grant(&b[1], Def::ItemBonesawArmorShred, OWNER, cam, 3.),
        30006
    );
    let a = AttributeChange::read(&b[2]).unwrap();
    assert_eq!(
        (a.actor, a.source, a.index, a.layer, a.value, a.set_mode),
        (cam, handles[0], 7, 2, -0.1, 0)
    );
    let (live, seek) = c.keyframe_models();
    c.disconnect();
    c.connect();
    for m in [&live, &seek, &c.model] {
        let layers: Vec<_> = m.actors[&cam]
            .buffs
            .values()
            .filter(|g| g.prefix.definition == Def::ItemBonesawArmorShred.as_raw())
            .map(|g| g.prefix.instance)
            .collect();
        assert_eq!(layers, [30002, 30003, 30006]);
    }
}

// Lance regenerates between the two phases of the pet contact.
fn secondary_tick(m: &Message) {
    let r = ResourceChange::read(m).unwrap();
    assert_eq!(
        (r.actor, r.resource(), r.set_mode, r.value),
        (1503, ActorResource::SecondaryResource, 0, 2.5)
    );
}
