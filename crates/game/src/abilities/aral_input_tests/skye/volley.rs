//! ARAL 08. One stationary child per cast, never a 217 projectile. The
//! locked actor in #39321 has already dashed past the requested point.
use super::*;
use crate::transport::recording::is_recordable_message;
use halcyon_protocol::{EntitySpawnBody, ResourceChange};

fn volley(m: &Message) -> Option<EntitySpawnBody> {
    if !m.is(Opcode::EntitySpawn) {
        return None;
    }
    let (spawn, _) = EntitySpawnBody::read_padded(&m.body).ok()?;
    matches!(
        halcyon_data::CombatChildTemplate::from_raw(u16::try_from(spawn.template).ok()?),
        Some(
            halcyon_data::CombatChildTemplate::SkyeMissileVolley
                | halcyon_data::CombatChildTemplate::SkyeLineMissileVolley
        )
    )
    .then_some(spawn)
}

fn near<const N: usize>(a: [f32; N], b: [f32; N]) {
    for (x, y) in a.into_iter().zip(b) {
        assert!((x - y).abs() < 0.001, "{a:?} vs {b:?}");
    }
}

#[tokio::test]
async fn aral_death_from_above_replays_cluster_line_and_posthumous_child_removal() {
    let rows = fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/death_from_above.tsv"
    ))
    .map(|(_, j, m)| (j, m))
    .collect::<BTreeMap<_, _>>();
    let mut total = 0;
    for (request, play, fx, fire, death, dead, remove) in [
        (18800, 18803, 18994, 19026, 19600, 20073, 20079),
        (23876, 23878, 24069, 24105, 24553, 25377, 25393),
        (29613, 29617, 29798, 29840, 30148, 30867, 30878),
        (39319, 39321, 39592, 39679, 40332, 41099, 41128),
    ] {
        let original = volley(&rows[&(play + 2)]).unwrap();
        let center = Position {
            x: original.position[0],
            y: original.position[2],
        };
        let line = play == 39321;
        let (warning, zone) = if line {
            (Def::SkyeLineDelay, Def::SkyeLineVolley)
        } else {
            (Def::SkyeClusterDelay, Def::SkyeClusterVolley)
        };
        let target = if line {
            let moved = rows[&39286].forced_move().unwrap().destination;
            Position {
                x: moved[0],
                y: moved[2],
            }
        } else {
            center
        };
        let expected = rows
            .range(fire..death)
            .filter_map(|(_, m)| impact(m))
            .collect::<Vec<_>>();
        aral(EntityTemplate::Skye, |r, rx| {
            setup(r, 3);
            r.world.entities.set_ability_ranks(0, [3, 2, 1]);
            lock_target(r, rx);
            let caster = Position {
                x: center.x - 2.,
                y: center.y + 1.,
            };
            r.world.entities.set_position(0, caster);
            r.world.entities.set_position(1, target);
            if play == 18803 {
                r.world.entities.set_position(
                    3,
                    Position {
                        x: center.x + 1.6,
                        y: center.y,
                    },
                );
                declare_victim(r, 3, 19);
            }
            let away = Position {
                x: center.x + 6.,
                y: center.y + 4.,
            };
            r.receive(0, 0, rows[&request].clone()).unwrap();
            let mut sent = Vec::new();
            let mut snapshot = Vec::new();
            let mut removed = Vec::new();
            for t in 0..146 {
                // Isolate the sampled exposure for each target, including
                // a miss on #29617 and a miss on the line after a dash.
                if t == 1 && matches!(play, 29617 | 39321) {
                    r.world.entities.set_position(1, away);
                }
                if t == 49 && play == 18803 {
                    r.world.entities.set_position(3, away);
                }
                if t == 53 && play == 18803 || t == 41 && play == 23878 {
                    r.world.entities.set_position(1, away);
                }
                r.tick();
                while let Ok(batch) = rx.try_recv() {
                    sent.extend(batch.into_records().into_iter().map(|m| (t, m)));
                }
                if t == 31 {
                    snapshot = r
                        .ability_wire
                        .reconnect_frames(&r.world, &r.scene_views[0], 0);
                }
                if t == 68 {
                    removed = r
                        .ability_wire
                        .reconnect_frames(&r.world, &r.scene_views[0], 0);
                }
            }
            let births = sent
                .iter()
                .filter_map(|(t, m)| Some((*t, m, volley(m)?)))
                .collect::<Vec<_>>();
            assert_eq!(births.len(), 1, "#{play}");
            let (start, birth, mut got) = births[0].clone();
            assert_eq!(start, 0);
            let id = got.actor;
            assert!(is_recordable_message(birth.clone()), "#{play} {got:?}");
            let restored = snapshot.iter().find_map(volley).unwrap();
            assert_eq!((restored.actor, restored.slot), (got.actor, got.slot));
            assert!(removed.iter().all(|m| volley(m).is_none()));
            near(got.position, original.position);
            near(got.forward, original.forward);
            assert_eq!(got.owner_actor(), Some(1500));
            got.set_owner_actor(original.owner_actor());
            got.actor = original.actor;
            got.slot = original.slot;
            got.position = original.position;
            got.forward = original.forward;
            // Only the low visibility bit is defined. Do not emit the
            // opaque high bits of the original sender's required mask.
            let mut normalized = original.clone();
            normalized.visibility_required = normalized.visibility_required.map(|v| v & 1);
            assert!(got.bit_eq(&normalized), "#{play} {got:?} {normalized:?}");
            assert!(!sent.iter().any(|(_,m)|matches!(m.fields(),Ok(Fields::Projectile(ProjectileAction::FirePoint(p)))if p.operand==217)));
            let mut ids = BTreeSet::new();
            for (row, tick, def) in [
                (play + 3, 0, Def::Revealed),
                (play + 4, 0, warning),
                (play + 5, 0, Def::SkyeMissilePfxDelay),
                (fx, 20, Def::SkyeMissilePfx),
                (fire, 24, zone),
                (death + 1, 66, Def::Revealed),
            ] {
                let grants = sent
                    .iter()
                    .filter_map(|(t, m)| {
                        if *t != tick {
                            return None;
                        }
                        grant(m, def).filter(|b| b.prefix.target == id)
                    })
                    .collect::<Vec<_>>();
                assert_eq!(grants.len(), 1, "#{row} {def:?}");
                let b = &grants[0];
                assert!(ids.insert(b.prefix.instance));
                assert_eq!(b.prefix.source, if tick == 66 { id } else { 1500 });
                let expected = grant(&rows[&row], def).unwrap();
                assert_eq!(
                    b.prefix.duration_bits, expected.prefix.duration_bits,
                    "#{row}"
                );
                assert_eq!(b.extras, expected.extras, "#{row}");
                if def == zone {
                    let remaining = snapshot.iter().find_map(|m| grant(m, zone)).unwrap();
                    assert_eq!(remaining.prefix.instance, b.prefix.instance);
                    assert!(remaining.prefix.duration_bits < b.prefix.duration_bits);
                }
            }
            let mut impacts = Vec::new();
            let mut slows = Vec::new();
            let mut stuns = Vec::new();
            for (tick, m) in &sent {
                if let Some(b) = grant(m, Def::Stunned)
                    && b.prefix.source == 1500
                {
                    assert_eq!(*tick, 24);
                    assert_eq!(b.prefix.duration_bits, 0x3800);
                    stuns.push(b.prefix.target);
                }
                if let Some(b) = grant(m, Def::SkyeVolleySlow) {
                    assert_eq!(b.prefix.duration_bits, 0x2e66);
                    assert!(ids.insert(b.prefix.instance));
                    slows.push((*tick, b.prefix.target));
                }
                if let Some(h) = impact(m)
                    && h.source == 1500
                    && h.operand < 0.
                {
                    impacts.push((*tick, h));
                }
            }
            assert_eq!(
                stuns.len(),
                rows.range(fire..death)
                    .filter(|(_, m)| grant(m, Def::Stunned).is_some())
                    .count(),
                "#{play} {stuns:?}"
            );
            assert_eq!(impacts.len(), expected.len(), "#{play} {impacts:?}");
            assert_eq!(slows.len(), impacts.len());
            for ((tick, h), wanted) in impacts.iter().zip(&expected) {
                assert_eq!(
                    (h.word, h.byte, h.flag),
                    (wanted.word, wanted.byte, wanted.flag)
                );
                assert!(slows.contains(&(*tick, h.target)));
                assert_eq!((*tick - 26) % 2, 0);
                let index = if h.target == 1501 { 1 } else { 3 };
                let scaled = h.operand * (100. + r.world.entities[index].shield())
                    / (100. + 20. + 5. * 3.182);
                assert!(
                    (scaled - wanted.operand).abs() < 0.001,
                    "#{play} {h:?} {wanted:?}"
                );
                total += 1;
            }
            let mut lifetime = Vec::new();
            for (t, m) in &sent {
                if m.body.starts_with(&id.to_be_bytes())
                    && (m.is(Opcode::ActorDeath)
                        || m.is(Opcode::ActorDead)
                        || m.is(Opcode::DestroyEntity)
                        || m.is(Opcode::ModifyActorResource))
                {
                    lifetime.push((*t, m));
                }
            }
            assert_eq!(lifetime.len(), 4, "#{play} {lifetime:?}");
            for ((tick, m), (time, row)) in
                lifetime
                    .into_iter()
                    .zip([(66, death - 1), (66, death), (142, dead), (142, remove)])
            {
                assert_eq!(tick, time);
                let reference = if time == 66 && row != death {
                    rows.range(fire..death)
                        .find(|(_, m)| m.is(Opcode::ModifyActorResource))
                        .unwrap()
                        .1
                } else {
                    &rows[&row]
                };
                assert_eq!(m.opcode, reference.opcode);
                if m.is(Opcode::ModifyActorResource) {
                    let mut end = ResourceChange::read_exact_or_padded(&m.body).unwrap();
                    end.actor = original.actor;
                    assert_eq!(
                        end,
                        ResourceChange::read_exact_or_padded(&reference.body).unwrap()
                    );
                } else {
                    let mut padded = m.clone();
                    padded.pad_transport_body();
                    assert_eq!(padded.body[4..], reference.body[4..]);
                }
            }
        });
    }
    assert_eq!(total, 34);
}
