//! Retail release sight and restored buff lifetimes. The opening for a
//! new observer has no history of the original team-wide sight grant.
use super::*;
use crate::abilities::hero_wire::packets::apply_buff;
use measurements::{Step::*, actions};

fn captured(id: &str) -> (Duel, usize) {
    let (seat, start) = replay_client(id);
    (
        Duel {
            seat,
            source: 1,
            victim: 2,
            enemy: 1,
        },
        start,
    )
}

struct Strike {
    id: &'static str,
    release: u64,
    selector: u8,
    hits: &'static [(u64, u32, u16, u8)],
    hp: u32,
    // Original logical reveal, live, spectator and rejoining reservations.
    sight: [u32; 4],
}

async fn hero_release(path: Route, case: Strike) {
    let (mut d, start) = captured(case.id);
    let [logical, wire, spectator, rejoin] = case.sight;
    let t = case.release;
    let mut expected = vec![
        (t, Target(case.selector, ENEMY)),
        (t, Compact(OWNER, 61, logical, 0x4066)),
        (t, Compact(OWNER, 66, logical - 1, 0x4066)),
    ];
    for &(tick, bits, word, flag) in case.hits {
        expected.push((tick, Impact(ENEMY, bits, word, flag, 0)));
    }
    let observed: Vec<_> = actions(&d, start)
        .into_iter()
        .filter(|(_, step)| {
            matches!(
                step,
                Target(..) | Impact(..) | Compact(_, 61 | 66, ..) | Extended(_, 61 | 66, ..)
            )
        })
        .collect();
    assert_eq!(observed, expected);
    assert_eq!(d.tick(), t + 12);
    let (_, model) = view(&mut d, path).await;
    assert_eq!(model.actors[&ENEMY].hp.to_bits(), case.hp);
    let check = |def: Def, (instance, wire_instance)| {
        let b = active(&model, OWNER, def).unwrap();
        assert_eq!(
            b.prefix,
            BuffPrefix {
                target: OWNER,
                source: OWNER,
                definition: def.as_raw(),
                instance,
                duration_bits: if path == Live { 0x4066 } else { 0x3e66 }
            }
        );
        assert_eq!((b.wire_instance, b.expires), (wire_instance, Some(t + 44)));
    };
    match path {
        Live | Seek => {
            check(Def::Revealed, path.ids(logical, wire));
            check(Def::GloballyVisible, path.ids(logical - 1, wire + 1));
        }
        Observer | Reconnect => {
            let fresh = if path == Observer { spectator } else { rejoin };
            check(Def::Revealed, path.ids(4194576, fresh));
            assert!(active(&model, OWNER, Def::GloballyVisible).is_none());
        }
    }
}

macro_rules! releases {
    ($($case:ident, $fixture:literal,$release:literal,$selector:literal,$hits:expr,$hp:literal,$sight:expr;)+)=>{
        $(async fn $case(path:Route) {
            hero_release(path,Strike{id:$fixture,release:$release,selector:$selector,hits:$hits,hp:$hp,sight:$sight}).await;
        })+
    };
}

releases! {
    ylva_amael, "aral_ylva_release_at_amael_5180_impact", 12, 11,
        &[(18, 0xc2c11a7c, 5, 0)], 0x44956bc9, [100063, 7098, 7155, 7161];
    lance_alpha, "aral_lance_alternate_alpha_10306_impact", 12, 9,
        &[(17, 0xc29869ee, 5, 0)], 0x4492cb9e, [100063, 7099, 7156, 7162];
    amael_inara, "aral_amael_alternate_inara_6580_impact", 16, 9,
        &[(20, 0xc2a4234f, 5, 0)], 0x448e5e1d, [100067, 7102, 7161, 7167];
    ringo_karas, "aral_ringo_reveal_karas_6261_impact", 13, 8,
        &[(19, 0xc284b841, 5, 0)], 0x447e10a6, [100067, 7101, 7153, 7159];
    vox_krul, "aral_vox_alternate_hero009_10260_impact", 14, 11,
        &[(20, 0xc259ee58, 5, 0), (20, 0xc1cfc656, 1, 1)], 0x449300d1, [100068, 7106, 7162, 7167];
    ylva_skye, "aral_ylva_opens_skye_8376_impact", 15, 11,
        &[(21, 0xc2ad1cdb, 5, 0)], 0x443a3230, [100068, 7105, 7156, 7161];
}

#[tokio::test]
async fn ylva_charge() {
    let (mut d, start) = captured("aral_8033_ylva_charge_13213");
    assert_eq!(
        actions(&d, start),
        [
            (5, Anchor(0, 0)),
            (8, Energy(0xc20c0000, 0)),
            (8, Target(0, u32::MAX)),
            (8, Compact(OWNER, 1047, 4194653, 0x4600)),
            (8, Compact(OWNER, 1048, 4194611, 0x3e66))
        ]
    );
    for (path, m) in openings(&mut d).await {
        for (def, slot, wire, bits, end) in [
            (1047, 4194653, 7059, 0x4600, 128),
            (1048, 4194611, 7060, 0x3e66, 40),
        ] {
            controller(&m, path, def, (slot, wire), bits, end);
        }
    }
}

#[tokio::test]
async fn tony_jawbreaker() {
    let (mut d, start) = captured("rise_tony_jawbreaker_12464");
    assert_eq!(
        actions(&d, start),
        [
            (3, Energy(0xc2200000, 0)),
            (3, Target(0, u32::MAX)),
            (3, Compact(OWNER, 61, 30000, 0x4066)),
            (3, Compact(OWNER, 860, 4194656, 0x4400)),
            (3, Compact(OWNER, 863, 4194659, 0x4400))
        ]
    );
    for (path, m) in openings(&mut d).await {
        assert_eq!(m.actors[&OWNER].energy.to_bits(), 0x43700000);
        for (def, slot, wire) in [(860, 4194656, 7039), (863, 4194659, 7040)] {
            controller(
                &m,
                path,
                def,
                (slot, wire),
                if path == Live { 0x4400 } else { 0x43e6 },
                83,
            );
        }
        if matches!(path, Live | Seek) {
            controller(
                &m,
                path,
                61,
                (30000, 7038),
                if path == Live { 0x4066 } else { 0x404c },
                47,
            );
        } else {
            assert!(active(&m, OWNER, Def::Revealed).is_none());
        }
    }
}

fn controller(
    m: &WireClientModel,
    path: Route,
    definition: u16,
    handles: (u32, u32),
    duration_bits: u16,
    end: u64,
) {
    let (instance, wire) = path.ids(handles.0, handles.1);
    let buff = active(m, OWNER, Def::from_raw(definition).unwrap()).unwrap();
    assert_eq!(
        buff.prefix,
        BuffPrefix {
            source: OWNER,
            target: OWNER,
            instance,
            definition,
            duration_bits
        }
    );
    assert_eq!((buff.wire_instance, buff.expires), (wire, Some(end)));
}

// dafbeff4 chunk 120 row 1446, then chunk 121 row 39. The shop extends
// down the ramp, beyond the flat respawn pads.
async fn fold_ramp(path: Route) {
    let mut d = Duel::new(SoloBotsFold, "Leo", 2.);
    let point = Position {
        x: f32::from_bits(0xc293da43),
        y: f32::from_bits(0x3fde2dc2),
    };
    let expected = [0xc293da43, 0x3e69e877, 0x3fde2dc2];
    {
        let mut r = d.seat.room.lock().unwrap();
        let w = &mut r.world;
        assert!(w.on_fold_spawn_ramp(point));
        assert_eq!(
            crate::replication::messages::movement_point(w, point).map(f32::to_bits),
            expected
        );
        w.entities.set_position(0, point);
    }
    d.seat.disconnect();
    d.seat.connect();
    let (opening, m) = view(&mut d, path).await;
    let spawn = opening
        .iter()
        .rev()
        .filter(|p| p.is(Opcode::HeroSpawn))
        .map(|p| HeroSpawnBody::read_unpadded_or_padded(&p.body).unwrap())
        .find(|h| h.actor == OWNER)
        .unwrap();
    assert_eq!(spawn.position.map(f32::to_bits), expected);
    assert_eq!(m.actors[&OWNER].position.map(f32::to_bits), expected);
}

delivery_routes!(
    ylva_amael,
    lance_alpha,
    amael_inara,
    ringo_karas,
    vox_krul,
    ylva_skye,
    fold_ramp
);

// A duration mutation carries no definition. It can extend a witnessed
// shield, but must never create a new one on a hidden roster entry.
fn masked_shields(at: u64, witnessed: bool, expected: &[(u32, u32, u16, u64)]) {
    const CASTER: u32 = 1503;
    const ALLY: u32 = 1505;
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED,
        ["Ylva", "Reim", "Skye", "Viola", "Lance", "Ringo"],
    );
    let seat = Client::from_room(CasualAral, rooms, room);
    let mut history = seat.history.clone();
    if witnessed {
        history.push((
            613 * TICK_HZ + 8,
            vec![
                apply_buff(CASTER, CASTER, 31751, Def::ViolaAShield, 10.).unwrap(),
                apply_buff(ALLY, CASTER, 31754, Def::ViolaAShield, 10.).unwrap(),
            ],
        ));
    }
    let mutation = |change| {
        BuffMutation {
            target: CASTER,
            instance: 31751,
            change,
            padding: &[],
        }
        .to_message()
        .unwrap()
    };
    history.push((
        620 * TICK_HZ - 10,
        vec![mutation(BuffChange::Duration(8.15))],
    ));
    let r = seat.room.lock().unwrap();
    for i in [3, 5] {
        assert!(!r.world.visible_index(r.world.entities[0].team, i));
    }
    let opening = keyframe::Snapshot::capture(&r, 0, at).render_timeline(&history);
    let mut model = WireClientModel::default();
    model.ingest(&opening, at);
    let shields: Vec<_> = opening
        .iter()
        .filter_map(application)
        .filter(|g| g.definition == 1324)
        .collect();
    assert_eq!(shields.len(), expected.len());
    for &(target, instance, duration_bits, end) in expected {
        let g = active(&model, target, Def::ViolaAShield).unwrap();
        assert_eq!(
            g.prefix,
            BuffPrefix {
                target,
                source: CASTER,
                definition: 1324,
                instance,
                duration_bits
            }
        );
        assert!(shields.contains(&g.prefix));
        assert_eq!((g.wire_instance, g.expires), (instance, Some(end)));
    }
    for actor in [CASTER, ALLY] {
        assert_eq!(
            active(&model, actor, Def::ViolaAShield).is_some(),
            expected.iter().any(|e| e.0 == actor)
        );
    }
    if expected.iter().any(|e| e.0 == CASTER) {
        model.ingest(&[mutation(BuffChange::Cancel)], at + 1);
        assert!(active(&model, CASTER, Def::ViolaAShield).is_none());
        assert_eq!(
            active(&model, ALLY, Def::ViolaAShield).is_some(),
            expected.len() == 2
        );
    }
}

#[tokio::test]
async fn masked_viola_two_clocks() {
    masked_shields(
        12400,
        true,
        &[(1503, 31751, 0x47a6, 12553), (1505, 31754, 0x42cd, 12469)],
    );
}
#[tokio::test]
async fn masked_viola_after_ally_timeout() {
    masked_shields(12468, true, &[(1503, 31751, 0x4440, 12553)]);
}
#[tokio::test]
async fn masked_viola_after_refresh_timeout() {
    masked_shields(12553, true, &[]);
}
#[tokio::test]
async fn masked_viola_unknown_refresh() {
    masked_shields(12400, false, &[]);
}
