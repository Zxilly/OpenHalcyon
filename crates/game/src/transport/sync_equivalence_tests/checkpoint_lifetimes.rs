//! Checkpoint lifetimes at the last witnessed refresh and the first tick
//! after expiry. Exercise the same client decoder as a fresh replay seek.
use super::*;
use crate::abilities::hero_wire::packets::apply_buff;
use crate::replication::wire_buffs::SharedWireBuffInstances;
use halcyon_data::ability_profiles::CombatChildTemplate;
use halcyon_protocol::EntityStatMask;

fn change(target: u32, instance: u32, change: BuffChange) -> Message {
    BuffMutation {
        target,
        instance,
        change,
        padding: &[],
    }
    .to_message()
    .unwrap()
}

fn projected(d: &Duel, history: &[(u64, Batch)], at: u64) -> (Batch, WireClientModel) {
    let r = d.seat.room.lock().unwrap();
    let batch = keyframe::Snapshot::capture(&r, 0, at).render_timeline(history);
    let mut model = WireClientModel::default();
    model.ingest(&batch, at);
    (batch, model)
}

fn timer(queue: KnownQueue, hero: &str, definition: Def, duration: f32, handle: u32) {
    let mut d = Duel::new(queue, hero, 2.);
    let mut timeline = d.seat.history.clone();
    let grant = apply_buff(ENEMY, OWNER, handle, definition, duration).unwrap();
    timeline.push((702, vec![grant]));
    hide(&mut d);
    timeline.push(d.seat.history.last().unwrap().clone());
    let original = 702 + (duration * TICK_HZ as f32) as u64;
    let renewed = original + 60;
    timeline.push((
        original - 20,
        vec![change(ENEMY, handle, BuffChange::Duration(4.))],
    ));
    for at in [original, renewed - 20, renewed - 1, renewed] {
        let (batch, mut model) = projected(&d, &timeline, at);
        let effects: Vec<_> = batch
            .iter()
            .filter_map(application)
            .filter(|p| p.definition == definition.as_raw())
            .collect();
        if at == renewed {
            assert!(effects.is_empty());
            assert!(active(&model, ENEMY, definition).is_none());
        } else {
            let remaining = (renewed - at) as f32 / TICK_HZ as f32;
            assert_eq!(
                effects,
                [
                    application(&apply_buff(ENEMY, OWNER, handle, definition, remaining).unwrap())
                        .unwrap()
                ]
            );
            let b = active(&model, ENEMY, definition).unwrap();
            assert_eq!((b.wire_instance, b.expires), (handle, Some(renewed)));
            model.ingest(&[change(ENEMY, handle, BuffChange::Cancel)], at + 1);
            assert!(active(&model, ENEMY, definition).is_none());
        }
    }
    timeline.push((original, vec![change(ENEMY, handle, BuffChange::Cancel)]));
    assert!(active(&projected(&d, &timeline, original + 1).1, ENEMY, definition).is_none());
}

#[tokio::test]
async fn heartthrob_across_original_expiry() {
    timer(
        CasualAral,
        "Blackfeather",
        Def::BlackfeatherHeartThrob,
        11.,
        15168,
    );
}

#[tokio::test]
async fn renewed_spectral_smite_across_original_expiry() {
    timer(
        SoloBotsFold,
        "Hero009",
        Def::KrulSpectralSmiteDebuff,
        4.,
        18852,
    );
}

fn masked(hero: &str, def: Def, duration: f32) {
    let mut d = Duel::with_setup(SoloBotsFold, "Magnus", 2., |w| {
        w.select_hero(1, hero, GameData::builtin()).unwrap();
    })
    .0;
    let mut timeline = d.seat.history.clone();
    // Gwen already opened ready. Keep the instance witnessed at declaration.
    let handle = if def == Def::GwenPerkReady {
        let original = active(&d.seat.model, ENEMY, def).unwrap().prefix.instance;
        assert_eq!(original, 30000);
        original
    } else {
        let grant = apply_buff(ENEMY, ENEMY, 7903, def, duration).unwrap();
        timeline.push((701, vec![grant]));
        7903
    };
    hide(&mut d);
    timeline.push(d.seat.history.last().unwrap().clone());
    let (opening, mut model) = projected(&d, &timeline, 706);
    let grants: Vec<_> = opening
        .iter()
        .filter_map(application)
        .filter(|p| p.target == ENEMY && p.definition == def.as_raw())
        .collect();
    let remaining = if duration > 0. {
        duration - 0.25
    } else {
        duration
    };
    assert_eq!(
        grants,
        [application(&apply_buff(ENEMY, ENEMY, handle, def, remaining).unwrap()).unwrap()]
    );
    let active_grant = active(&model, ENEMY, def).unwrap();
    assert_eq!(active_grant.wire_instance, handle);
    assert_eq!(
        active_grant.expires,
        (duration > 0.).then_some(701 + (duration * TICK_HZ as f32) as u64)
    );
    let cancel = change(ENEMY, handle, BuffChange::Cancel);
    model.ingest(std::slice::from_ref(&cancel), 707);
    assert!(active(&model, ENEMY, def).is_none());
    timeline.push((707, vec![cancel]));
    assert!(active(&projected(&d, &timeline, 708).1, ENEMY, def).is_none());
}

#[tokio::test]
async fn masked_skye_lock() {
    masked("Skye", Def::SkyeLockedOnSkye, -1.);
}

#[tokio::test]
async fn masked_skye_pending() {
    masked("Skye", Def::SkyeJumpJetsPending, 0.5);
}

#[tokio::test]
async fn masked_gwen_ready() {
    masked("Gwen", Def::GwenPerkReady, -1.);
}

#[tokio::test]
async fn masked_ringo_double_down() {
    masked("Ringo", Def::RingoDoubleDownCritNext, -1.);
}

#[tokio::test]
async fn shop_countdown_does_not_start_a_second_visit() {
    let d = Duel::new(CasualAral, "Gwen", 2.);
    let mut history = d.seat.history.clone();
    let delay = |seconds| {
        BuffApplication::shopping_delay(ENEMY, 7033, seconds)
            .to_message()
            .unwrap()
    };
    history.push((702, vec![delay(15.)]));
    // The pre-tick frame at unlock must declare the original handle so
    // the live cancellation can consume it. Zero is not a valid wire delay.
    for (at, remaining) in [(902, 5.), (1002, 15.), (1003, 0.)] {
        let (batch, mut model) = projected(&d, &history, at);
        let def = Def::SpawnStageMatchStartShoppingDelay;
        let grants: Vec<_> = batch
            .iter()
            .filter_map(application)
            .filter(|g| g.target == ENEMY && g.definition == def.as_raw())
            .collect();
        if remaining > 0. {
            assert_eq!(grants, [application(&delay(remaining)).unwrap()]);
            // The indefinite controller carries its countdown in word zero.
            let controller = active(&model, ENEMY, def).unwrap();
            assert_eq!(controller.expires, None);
            assert_eq!(
                controller.extras,
                Some(BuffExtras {
                    stacks: 1,
                    words: [remaining.to_bits(), 0, 0, 0]
                })
            );
            if at == 1002 {
                model.ingest(&[change(ENEMY, 7033, BuffChange::Cancel)], at);
                assert!(active(&model, ENEMY, def).is_none());
            }
        } else {
            assert!(grants.is_empty());
            assert!(active(&model, ENEMY, def).is_none());
        }
    }
}

fn field(template: CombatChildTemplate, actor: u32, defs: [Def; 2], duration: f32) {
    let mut d = opponents(match template {
        CombatChildTemplate::KestrelTrap => "Kestrel",
        CombatChildTemplate::LyraSigil => "Lyra",
        _ => unreachable!(),
    });
    hide(&mut d);
    let mut body = EntitySpawnBody::new(
        u32::from(template.as_raw()),
        template.default_skin_hash(),
        actor,
        155,
        2,
    );
    body.position = [
        7.,
        f32::from_bits(EntitySpawnBody::ARAL_FIELD_HEIGHT_BITS),
        2.,
    ];
    body.forward = [1., 0., 0.];
    body.set_owner_actor(Some(ENEMY));
    body.visibility_required = EntitySpawnBody::VISIBILITY_ALL_REQUIRED;
    body.visibility_mask[..3].fill(EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
    body.set_stat_mask(EntityStatMask::Pristine);
    let mut birth = body.encode();
    birth.pad_transport_body();
    let mut history = d.seat.history.clone();
    let grants = |time| {
        defs.into_iter()
            .zip([13720, 13721])
            .map(|(def, id)| apply_buff(actor, ENEMY, id, def, time).unwrap())
            .collect::<Vec<_>>()
    };
    let mut rows = vec![birth];
    rows.extend(grants(duration));
    history.push((703, rows));
    let (opening, model) = projected(&d, &history, 903);
    {
        let r = d.seat.room.lock().unwrap();
        let last = r.scene_views[0].mirror.get(d.victim).unwrap();
        assert!(!last.visible);
        assert!(!r.world.visible_index(r.world.entities[0].team, d.enemy));
        let [x, _, z] = model.actors[&ENEMY].position;
        assert_eq!([x, z], [last.last_known_pos.x, last.last_known_pos.y]);
        assert_ne!(x, r.world.entities.position(d.enemy).x);
    }
    let declarations: Vec<_> = opening
        .iter()
        .filter(|m| m.is(Opcode::EntitySpawn))
        .map(|m| EntitySpawnBody::read_padded(&m.body).unwrap().0)
        .filter(|v| v.actor == actor)
        .collect();
    // A seek materializes the pristine birth with the field's template
    // stats and the recording team's sight mask.
    body.set_stat_mask(EntityStatMask::Full);
    body.visibility_mask[..3].copy_from_slice(&[
        0,
        halcyon_protocol::VISIBILITY_BIT_NORMAL,
        EntitySpawnBody::VISIBILITY_ACTIVE_MASK,
    ]);
    body.word84 = 1.;
    body.hp = match template {
        CombatChildTemplate::KestrelTrap => {
            body.word64 = 1.;
            body.radius = 1.;
            150_000.
        }
        CombatChildTemplate::LyraSigil => 1_000.,
        _ => unreachable!(),
    };
    body.max_hp = body.hp;
    assert_eq!(declarations, [body]);
    let actual: Vec<_> = opening
        .iter()
        .filter_map(application)
        .filter(|g| g.target == actor)
        .collect();
    let remaining = if duration > 0. {
        duration - 10.
    } else {
        duration
    };
    assert_eq!(
        actual,
        grants(remaining)
            .iter()
            .filter_map(application)
            .collect::<Vec<_>>()
    );
    history.push((904, vec![DestroyEntityBody { actor }.encode_padded()]));
    let (after, model) = projected(&d, &history, 905);
    assert!(!model.actors.contains_key(&actor));
    assert!(
        !after
            .iter()
            .filter_map(application)
            .any(|g| g.target == actor)
    );
}

#[tokio::test]
async fn kestrel_trap_keeps_both_clocks() {
    field(
        CombatChildTemplate::KestrelTrap,
        40028,
        [Def::KestrelTrapPerkStealth, Def::KestrelTrapPerkArming],
        12.,
    );
}

#[tokio::test]
async fn sigil_keeps_flame_and_reveal() {
    field(
        CombatChildTemplate::LyraSigil,
        40276,
        [Def::Revealed, Def::LyraSpiritFlame],
        -1.,
    );
}

fn handles(batch: &[Message]) -> Vec<u32> {
    batch
        .iter()
        .map(|m| application(m).map_or_else(|| m.buff_mutation().unwrap().instance, |p| p.instance))
        .collect()
}

#[tokio::test]
async fn equipped_travel_across_death_and_delayed_encoding() {
    let table = SharedWireBuffInstances::default();
    let defs = [Def::ItemTravelBoots, Def::ItemTravel];
    let grants =
        defs.map(|def| apply_buff(OWNER, OWNER, periodic_instance(def, 1), def, -1.).unwrap());
    let live = table.reserve(&grants);
    let original = handles(&live.rewritten(&grants).unwrap());
    assert_ne!(original[0], original[1]);
    table.set_tick(100);
    table.reserve(&[Message::actor_death(OWNER, ENEMY)]);
    table.set_tick(205);
    let mut upgrade = defs
        .map(|def| change(OWNER, periodic_instance(def, 1), BuffChange::Cancel))
        .to_vec();
    upgrade.extend(grants.clone());
    let reservation = table.reserve(&upgrade);
    table.set_tick(206);
    let delivered = reservation.rewritten(&upgrade).unwrap().into_owned();
    assert_eq!(handles(&delivered), original.repeat(2));
    assert_eq!(handles(&live.rewritten(&grants).unwrap()), original);
    reservation.rewrite(&mut upgrade).unwrap();
    assert_eq!(handles(&upgrade), [original[0], original[0], original[1]]);
    assert_eq!(
        upgrade,
        [
            delivered[0].clone(),
            delivered[2].clone(),
            delivered[3].clone()
        ]
    );
}

#[tokio::test]
async fn nonterminal_timeout_releases_only_the_producer() {
    let table = SharedWireBuffInstances::default();
    let grant = apply_buff(OWNER, OWNER, 7913, Def::Withdraw, 3.).unwrap();
    let send = |viewer, batch: &[Message]| {
        table
            .reserve_for(viewer, batch)
            .rewritten(batch)
            .unwrap()
            .into_owned()
    };
    let peer = Viewer::Peer(2);
    let witness = Viewer::Observer(Uuid::nil());
    let old = send(peer, std::slice::from_ref(&grant));
    assert_eq!(send(witness, std::slice::from_ref(&grant)), old);
    table.set_tick(60);
    let timeout = change(OWNER, 7913, BuffChange::Timeout);
    let cancel = change(OWNER, 7913, BuffChange::Cancel);
    let expired = send(peer, std::slice::from_ref(&timeout));
    assert_eq!(handles(&expired), handles(&old));
    assert_eq!(send(witness, &[timeout]), expired);
    table.set_tick(61);
    let new = send(peer, &[grant]);
    assert_ne!(handles(&new), handles(&old));
    let late = send(witness, std::slice::from_ref(&cancel));
    assert_eq!(handles(&late), handles(&old));
    table.set_tick(62);
    assert!(send(witness, std::slice::from_ref(&cancel)).is_empty());
    assert_eq!(handles(&send(peer, &[cancel])), handles(&new));
}

fn steering(seed: u64, heroes: [&str; 6], until: u64) {
    let (rooms, _, room, _, _) = confirm_seeded_solo_room(
        BlitzBotsSolo.as_str(),
        Some(heroes),
        Some(halcyon_types::BotDifficulty::Medium),
        Some(seed),
    );
    let mut client = Client::from_room(BlitzBotsSolo, rooms, room);
    {
        let mut r = client.room.lock().unwrap();
        for i in 0..6 {
            r.world.entities[i].bot = true;
        }
    }
    let mut headings = BTreeMap::new();
    let mut checkpoint = None;
    for tick in 1..=until {
        client.step(&[]);
        let r = client.room.lock().unwrap();
        let w = &r.world;
        assert_eq!(w.tick, tick);
        for (i, unit) in w.entities.iter_views().enumerate() {
            if unit.kind != Kind::Minion || unit.owner.is_some() {
                continue;
            }
            let (Some(from), Some(to), Some((goal, _))) = (
                unit.walk_origin(tick),
                w.entities.walked_position(i, tick),
                unit.lane_step(),
            ) else {
                continue;
            };
            let (x, z) = (to.x - from.x, to.y - from.y);
            let (gx, gz) = (goal.x - from.x, goal.y - from.y);
            if let Some((at, dx, dz)) = headings.insert(unit.id, (tick, x, z))
                && tick - at <= 10
            {
                assert!(
                    dx * x + dz * z >= -0.25 * dx.hypot(dz) * x.hypot(z),
                    "{seed} {} at {tick}",
                    unit.id
                );
                assert!(x * gx + z * gz >= 0., "{seed} {} at {tick}", unit.id);
                let wire = u32::from(wire_id(unit.id));
                if checkpoint.is_none()
                    && (x * gz - z * gx).abs() > 0.001
                    && w.visible_index(w.entities[0].team, i)
                    && client.model.actors.contains_key(&wire)
                {
                    let snap =
                        keyframe::Snapshot::capture(&r, 0, tick).render_timeline(&client.history);
                    let mut model = WireClientModel::default();
                    model.ingest(&snap, tick);
                    let actor = &model.actors[&wire];
                    assert_eq!(actor.template, client.model.actors[&wire].template);
                    assert_eq!(
                        [actor.position[0], actor.position[2]],
                        [unit.position().x, unit.position().y]
                    );
                    checkpoint = Some((tick, wire));
                }
            }
        }
    }
    assert!(
        checkpoint.is_some(),
        "no visible off-axis step for seed {seed}"
    );
}

#[tokio::test]
async fn blitz_pursuit_checkpoint() {
    steering(
        20261536,
        ["Sanfeng", "Tony", "Lyra", "Grace", "Ozo", "Ardan"],
        4263,
    );
}

#[tokio::test]
async fn blitz_return_checkpoint() {
    steering(
        20261539,
        ["Ylva", "Alpha", "Anka", "Fortress", "Amael", "Glaive"],
        1459,
    );
}
