//! Witnessed clocks in independently seekable Fold openings. A masked
//! unit needs its last 03F2 before any stack mutation can be interpreted.
use super::*;
use crate::abilities::hero_wire::packets::apply_buff;
use halcyon_protocol::BuffStack;

#[derive(Clone, Copy, PartialEq)]
enum Boundary {
    Running,
    Cancelled,
    Expired,
}

fn mutation(target: u32, instance: u32, change: BuffChange) -> Message {
    BuffMutation {
        target,
        instance,
        change,
        padding: &[],
    }
    .to_message()
    .unwrap()
}

fn hidden_hero(def: Def, boundary: Boundary) {
    let adrenaline = def == Def::KestrelAdrenaline;
    let mut d = Duel::with_setup(SoloBotsFold, "Magnus", 2., |w| {
        w.select_hero(1, "Kestrel", GameData::builtin()).unwrap();
    })
    .0;
    let (source, id, seconds) = if adrenaline {
        (ENEMY, 19770, 6.)
    } else {
        (OWNER, 25887, 3.)
    };
    let grant = apply_buff(ENEMY, source, id, def, seconds).unwrap();
    let mut history = d.seat.history.clone();
    history.push((701, vec![grant]));
    hide(&mut d);
    history.extend_from_slice(&d.seat.history[history.len() - 1..]);
    // Adrenaline was extended five seconds into its original six second clock.
    let end = if adrenaline {
        history.push((801, vec![mutation(ENEMY, id, BuffChange::Duration(6.))]));
        921
    } else {
        761
    };
    if boundary == Boundary::Cancelled {
        history.push((end - 21, vec![mutation(ENEMY, id, BuffChange::Cancel)]));
    }
    let tick = if boundary == Boundary::Expired {
        end
    } else {
        end - 20
    };
    let r = d.seat.room.lock().unwrap();
    assert!(!r.world.visible_index(r.world.entities[0].team, 1));
    let opening = keyframe::Snapshot::capture(&r, 0, tick).render_timeline(&history);
    let mut model = WireClientModel::default();
    model.ingest(&opening, tick);
    let grants: Vec<_> = opening
        .iter()
        .filter_map(application)
        .filter(|g| g.definition == def.as_raw())
        .collect();
    if boundary == Boundary::Running {
        assert_eq!(
            grants,
            [BuffPrefix {
                source,
                target: ENEMY,
                instance: id,
                definition: def.as_raw(),
                duration_bits: 0x3c00
            }]
        );
        let g = active(&model, ENEMY, def).unwrap();
        assert_eq!((g.wire_instance, g.expires), (id, Some(end)));
        model.ingest(&[mutation(ENEMY, id, BuffChange::Cancel)], tick + 1);
    } else {
        assert!(grants.is_empty());
    }
    assert!(active(&model, ENEMY, def).is_none());
}

fn masked_lane(boundary: Boundary) {
    let mut d = Duel::new(SoloBotsFold, "Fortress", 2.);
    // Fold +1009. Seed the last witnessed 03F2 independently of the
    // hidden unit's current coordinates. The seat still owns its slot.
    let (actor, spawn) = {
        let mut room = d.seat.room.lock().unwrap();
        let w = &mut room.world;
        w.practice_spawn_wave();
        let index = w
            .entities
            .iter()
            .position(|e| e.kind == Kind::Minion && e.team != w.entities[0].team)
            .unwrap();
        w.entities.set_position(index, Position { x: 42., y: 0. });
        assert!(!w.visible_index(w.entities[0].team, index));
        let unit = &w.entities[index];
        let actor = u32::from(wire_id(unit.id));
        let mut spawn = EntitySpawnBody::new(
            u32::from(unit.type_id),
            EntitySpawnBody::MINION_SKIN,
            actor,
            127,
            unit.team + 1,
        );
        spawn.position = [9., 0., 4.];
        spawn.hp = 99.;
        spawn.max_hp = 250.;
        let id = unit.id;
        let row = spawn.encode();
        let view = &mut room.scene_views[0];
        view.declarations_at(std::slice::from_ref(&row), 701);
        assert!(view.registered(id, 127));
        d.seat.history.push((701, vec![row]));
        (actor, spawn)
    };
    let stack = |count| {
        BuffStack {
            target: actor,
            instance: 20360,
            count,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };
    let bleed = apply_buff(actor, OWNER, 20360, Def::FortressBleeding, 4.).unwrap();
    d.seat.history.push((702, vec![bleed, stack(3)]));
    if boundary == Boundary::Cancelled {
        d.seat
            .history
            .push((710, vec![mutation(actor, 20360, BuffChange::Cancel)]));
    }
    let tick = if boundary == Boundary::Expired {
        782
    } else {
        722
    };
    let room = d.seat.room.lock().unwrap();
    let opening = keyframe::Snapshot::capture(&room, 0, tick).render_timeline(&d.seat.history);
    let declarations: Vec<_> = opening
        .iter()
        .enumerate()
        .filter(|(_, m)| m.is(Opcode::EntitySpawn))
        .filter_map(|(i, m)| {
            EntitySpawnBody::read_body(&m.body)
                .ok()
                .filter(|s| s.actor == actor)
                .map(|s| (i, s))
        })
        .collect();
    let grants: Vec<_> = opening
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            application(m)
                .filter(|g| g.instance == 20360)
                .map(|g| (i, g))
        })
        .collect();
    if boundary != Boundary::Running {
        assert!(declarations.is_empty() && grants.is_empty());
        return;
    }
    assert_eq!((declarations.len(), grants.len()), (1, 1));
    let (before, s) = &declarations[0];
    assert!(*before < grants[0].0);
    assert_eq!(s.visibility_mask[1], 0);
    assert_eq!(opening[grants[0].0 + 1], stack(3));
    assert_eq!(
        (
            s.slot,
            s.template,
            s.hp.to_bits(),
            s.position.map(f32::to_bits)
        ),
        (
            spawn.slot,
            spawn.template,
            spawn.hp.to_bits(),
            spawn.position.map(f32::to_bits)
        )
    );
    assert_eq!(
        grants[0].1,
        BuffPrefix {
            target: actor,
            source: OWNER,
            instance: 20360,
            definition: 557,
            duration_bits: 0x4200
        }
    );
    let mut model = WireClientModel::default();
    model.ingest(&opening, tick);
    for count in 3..=6 {
        if count > 3 {
            model.ingest(&[stack(count)], tick + u64::from(count));
        }
        let g = active(&model, actor, Def::FortressBleeding).unwrap();
        assert_eq!(
            (g.wire_instance, g.stacks, g.expires),
            (20360, count, Some(782))
        );
    }
}

macro_rules! clocks {
    ($module:ident,$state:ident) => {
        mod $module {
            use super::*;
            #[tokio::test]
            async fn adrenaline() {
                hidden_hero(Def::KestrelAdrenaline, Boundary::$state);
            }
            #[tokio::test]
            async fn mortal_wound() {
                hidden_hero(Def::MortalWound, Boundary::$state);
            }
            #[tokio::test]
            async fn bleeding() {
                masked_lane(Boundary::$state);
            }
        }
    };
}
clocks!(running, Running);
clocks!(cancelled, Cancelled);
clocks!(expired, Expired);

#[path = "../../../tests/sync_equivalence/witnessed_sight.rs"]
mod witnessed_sight;
