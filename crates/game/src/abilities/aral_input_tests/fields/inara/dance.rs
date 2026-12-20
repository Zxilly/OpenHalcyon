//! Dance of Leaves. ARAL 02 records the plays but no client 0411 requests.
//! Reconstruct the requests from the plays. Keep the real draft, origins,
//! towers, talent, item grants and level transitions. Moving units use
//! controlled positions in range, not interpolated guesses at their paths.
use super::*;

fn start(r: &mut Room, f: &Samples) -> mpsc::Receiver<Delivery> {
    let mut rx = lineup(r, f);
    // Obtain real lane units of each team and type without simulating fights.
    for start in [15 * TICK_HZ, 38 * TICK_HZ + 1] {
        for second in 0..4 {
            r.world.tick = start + second * TICK_HZ - 1;
            advance(r, &mut rx, 2);
        }
    }
    rx
}

fn index_for(r: &Room, f: &Samples, actor: u32, used: &BTreeMap<u32, usize>) -> usize {
    if actor < 2000 {
        return r
            .world
            .entities
            .iter()
            .position(|e| u32::from(wire_id(e.id)) == actor)
            .unwrap();
    }
    let spawn = f
        .values()
        .filter(|m| m.is(Opcode::EntitySpawn))
        .map(|m| EntitySpawnBody::read_padded(&m.body).unwrap().0)
        .find(|row| row.actor == actor)
        .unwrap();
    r.world
        .entities
        .iter()
        .enumerate()
        .find_map(|(index, e)| {
            (u32::from(e.type_id) == spawn.template
                && e.team + 1 == spawn.team_index
                && (e.kind == Kind::Minion || u32::from(wire_id(e.id)) == actor)
                && !used.values().any(|&i| i == index))
            .then_some(index)
        })
        .unwrap_or_else(|| {
            panic!(
                "missing actor {actor} type {} team {}",
                spawn.template, spawn.team_index
            )
        })
}

fn place(
    r: &mut Room,
    f: &Samples,
    play: usize,
    hits: &[ImpactBody],
    killed: Option<u32>,
) -> BTreeMap<u32, usize> {
    let origin = correction(&f[&(play + 1)]);
    let mut used = BTreeMap::new();
    for hit in hits {
        let actor = hit.target;
        let i = index_for(r, f, actor, &used);
        assert!(used.insert(actor, i).is_none());
        assert_eq!(
            r.world.entities[i].team == r.world.entities[CASTER].team,
            hit.operand > 0.
        );
    }
    for i in 0..r.world.entities.len() {
        if r.world.entities[i].kind == Kind::Minion && !used.values().any(|&k| k == i) {
            r.world.entities.set_position(i, Position { x: 42., y: 2. });
        }
    }
    for (offset, (&actor, &i)) in used.iter().enumerate() {
        if r.world.entities[i].kind != Kind::Tower {
            let pos = if actor == INARA {
                origin
            } else {
                let angle = offset as f32 * 0.65;
                Position {
                    x: origin.x + 2. * angle.cos(),
                    y: origin.y + 2. * angle.sin(),
                }
            };
            r.world.entities.set_order(i, Command::Stop);
            r.world.entities.set_position(i, pos);
        }
        // The two 0430s establish lethality but not the prior health balance.
        if killed == Some(actor) {
            r.world.entities.set_hp(i, 10.);
        }
        let e = &r.world.entities[i];
        let local = u32::from(wire_id(e.id));
        if e.kind == Kind::Minion {
            let decl =
                EntitySpawnBody::new(e.type_id.into(), 0, local, 40 + offset as u8, e.team + 1)
                    .encode();
            r.scene_views[CASTER].declarations(&[decl]);
        }
        r.visible[usize::from(r.world.entities[CASTER].team)].insert(e.id);
    }
    used
}

fn relevant(m: &Message) -> bool {
    match m.known_opcode() {
        Some(Opcode::ModifyActorResource) => {
            ResourceChange::read(m).is_some_and(|c| c.actor == INARA && c.value < 0.)
        }
        Some(Opcode::PlayTargetAbility) => {
            PlayTargetAbilityBody::read_body(&m.body).is_ok_and(|p| p.actor == INARA)
        }
        Some(Opcode::StopActor) => {
            StopActorBody::read_body(&m.body).is_ok_and(|p| p.actor == INARA)
        }
        Some(Opcode::MoveToCorrection) => {
            PositionBody::read_body(&m.body).is_ok_and(|p| p.actor == INARA)
        }
        Some(Opcode::HealthImpact) => {
            ImpactBody::read_body(&m.body).is_ok_and(|h| h.source == INARA)
        }
        Some(Opcode::ActorDeath) => {
            matches!(m.fields(), Ok(Fields::ActorDeath { source: INARA, .. }))
        }
        Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => grant(m).is_some_and(|g| {
            (g.prefix.target == INARA || g.prefix.source == INARA)
                && matches!(
                    Def::from_raw(g.prefix.definition),
                    Some(
                        Def::Revealed
                            | Def::RevealToBestowersTeam
                            | Def::InaraASlow
                            | Def::TurretAttackableTarget
                    )
                )
        }),
        _ => false,
    }
}

fn contact(m: &Message) -> Option<u32> {
    if m.is(Opcode::HealthImpact) {
        return Some(ImpactBody::read_body(&m.body).unwrap().target);
    }
    let buff = grant(m)?;
    (buff.prefix.definition == Def::InaraASlow.as_raw()).then_some(buff.prefix.target)
}

fn check_order<'a>(packets: impl Iterator<Item = &'a Message> + Clone) {
    let damage: Vec<_> = packets
        .clone()
        .filter(|m| m.is(Opcode::HealthImpact))
        .map(|m| ImpactBody::read_body(&m.body).unwrap())
        .filter_map(|h| (h.operand < 0.).then_some(h.target))
        .collect();
    let slow: Vec<_> = packets
        .filter(|m| m.is(Opcode::ApplyBuffCompact))
        .filter_map(contact)
        .collect();
    assert_eq!(slow, damage);
}

#[tokio::test]
async fn all_eight_dances_keep_damage_slow_heal_and_death_in_order() {
    let f = primary_samples();
    let mut count = (0, 0, 0, 0);
    for (lo, play, hi) in [
        (6743, 6744, 6752),
        (7795, 7796, 7822),
        (9342, 9343, 9360),
        (10962, 10963, 10976),
        (13691, 13692, 13702),
        (14959, 14961, 14977),
        (27135, 27136, 27172),
        (28456, 28458, 28497),
    ] {
        let mut expected = f
            .range(lo..=hi)
            .filter(|(_, m)| relevant(m))
            .collect::<Vec<_>>();
        let hits: Vec<_> = expected
            .iter()
            .filter(|(_, m)| m.is(Opcode::HealthImpact))
            .map(|(_, m)| ImpactBody::read_body(&m.body).unwrap())
            .collect();
        let killed = expected.iter().find_map(|(_, m)| match m.fields().ok()? {
            Fields::ActorDeath { victim, .. } => Some(victim),
            _ => None,
        });
        check_order(expected.iter().map(|(_, m)| *m));
        let shared = reserved_aral(Uuid::from_u128(0xb98d_3255));
        let r = &mut *shared.lock().unwrap();
        let mut rx = start(r, &f);
        // A placement from spawn needs its own correction tick.
        r.world
            .entities
            .set_position(CASTER, correction(&f[&(play + 1)]));
        advance(r, &mut rx, 1);
        if f[&(play - 1)].is(Opcode::StopActor) {
            r.world
                .command(
                    r.world.entities[CASTER].id,
                    Command::MoveTo(Position { x: 0., y: 5. }),
                )
                .unwrap();
            advance(r, &mut rx, 2);
            assert!(
                r.world
                    .entities
                    .movement_step(CASTER, r.world.tick)
                    .is_some()
            );
        }
        progression(r, &f, play);
        let used = place(r, &f, play, &hits, killed);
        // Freeze actor IDs before the tick can reclaim a defeated unit.
        let ids: BTreeMap<_, _> = used
            .iter()
            .map(|(&actor, &i)| (actor, u32::from(wire_id(r.world.entities[i].id))))
            .collect();
        // Original class order and hit-to-slow permutation must survive.
        // Within each minion group the client only records the outcome,
        // so use the local simulation traversal on both passes.
        let minion = |m: &Message| {
            contact(m)
                .map(|id| used[&id])
                .filter(|&i| r.world.entities[i].kind == Kind::Minion)
        };
        for group in expected.chunk_by_mut(|(_, a), (_, b)| {
            a.opcode == b.opcode && minion(a).is_some() && minion(b).is_some()
        }) {
            group.sort_by_key(|(_, m)| minion(m));
        }
        let p = PlayTargetAbilityBody::read_exact_or_padded(&f[&play].body).unwrap();
        assert_eq!((p.actor, p.selector, p.target), (INARA, 0, u32::MAX));
        let request = RequestTargetAbilityBody {
            selector: p.selector,
            target: p.target,
        }
        .encode_padded();
        assert!(r.receive(CASTER, 0, request).unwrap().is_empty());
        assert!(r.seats[CASTER].native_abilities.catalog_cast.is_some());
        let sent = advance(r, &mut rx, 1);
        let actual: Vec<_> = sent.iter().filter(|m| relevant(m)).collect();
        assert_eq!(
            actual.len(),
            expected.len(),
            "#{play}: {:?}",
            actual
                .iter()
                .map(|m| (m.known_opcode(), contact(m)))
                .collect::<Vec<_>>()
        );
        check_order(actual.iter().copied());
        for (actual, (&n, sample)) in actual.into_iter().zip(expected) {
            check_mapped(actual, sample, |id| ids[&id], n);
        }
        count.0 += 1;
        count.1 += hits.iter().filter(|h| h.operand < 0.).count();
        count.2 += hits.iter().filter(|h| h.operand > 0.).count();
        count.3 += usize::from(killed.is_some());
    }
    assert_eq!(count, (8, 25, 33, 2));
}
