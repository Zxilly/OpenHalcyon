//! Decode the owner stream for captured releases and elevation checks.
use super::*;
use halcyon_protocol::ModifyCooldownBody;
use rank_delivery::rank_two;
use rank_transitions::place;

#[derive(Debug, PartialEq)]
pub(super) enum Step {
    Point(u8, u32, u32),
    Target(u8, u32),
    Cooldown(u32, f32),
    Adjust(u32, f32),
    Energy(u32, u8),
    Secondary(u32, u8),
    Barrier(u32, u8),
    FortifiedHealth(u32, u8),
    Compact(u32, u16, u32, u16),
    Extended(u32, u16, u32, u16),
    Impact(u32, u32, u16, u8, u8),
    Spawn(u32, u32, [u32; 3]),
    Push(u32, u32, [u32; 3]),
    Anchor(u32, u32),
}
use Step::*;

pub(super) fn actions(d: &Duel, start: usize) -> Vec<(u64, Step)> {
    let victim = u32::from(wire_id(d.victim));
    let mut out = Vec::new();
    for (t, batch) in &d.seat.history[start..] {
        for m in batch {
            let action = match m.known_opcode() {
                Some(Opcode::PlayPointAbility) => {
                    let p = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
                    if p.actor != OWNER {
                        continue;
                    }
                    let [x, y, z] = p.coordinates.map(f32::to_bits);
                    assert_eq!(z, 0);
                    Point(p.selector, x, y)
                }
                Some(Opcode::PlayTargetAbility) => {
                    let p = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
                    if p.actor != OWNER {
                        continue;
                    }
                    Target(p.selector, p.target)
                }
                Some(Opcode::ModifyCooldown) => {
                    let p = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
                    if p.owner != OWNER {
                        continue;
                    }
                    match p.cooldown_mode().unwrap() {
                        halcyon_protocol::CooldownMode::Set => Cooldown(p.key, p.value),
                        halcyon_protocol::CooldownMode::Adjust => Adjust(p.key, p.value),
                    }
                }
                Some(Opcode::ModifyActorResource) => {
                    let r = ResourceChange::read(m).unwrap();
                    if r.actor != OWNER {
                        continue;
                    }
                    let change = match r.resource() {
                        ActorResource::Energy => Energy,
                        ActorResource::SecondaryResource => Secondary,
                        ActorResource::Barrier => Barrier,
                        ActorResource::FortifiedHealth => FortifiedHealth,
                        _ => continue,
                    };
                    assert_eq!(r.flags, [1, 0]);
                    change(r.value.to_bits(), r.set_mode)
                }
                Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
                    let g = application(m).unwrap();
                    if g.source != OWNER {
                        continue;
                    }
                    let grant = if m.is(Opcode::ApplyBuffCompact) {
                        Compact
                    } else {
                        Extended
                    };
                    grant(g.target, g.definition, g.instance, g.duration_bits)
                }
                Some(Opcode::HealthImpact) => {
                    let h = hit(m).unwrap();
                    if h.source != OWNER {
                        continue;
                    }
                    Impact(h.target, h.operand.to_bits(), h.word, h.byte, h.flag)
                }
                Some(Opcode::EntitySpawn) => {
                    let (p, _) = EntitySpawnBody::read_padded(&m.body).unwrap();
                    if !matches!(p.template, 433 | 437 | 394) {
                        continue;
                    }
                    Spawn(p.actor, p.template, p.position.map(f32::to_bits))
                }
                Some(Opcode::AutoMoveTo) => {
                    let p = m.forced_move().unwrap();
                    if p.actor != victim {
                        continue;
                    }
                    assert_eq!(p.mode, ForcedMoveMode::Knockback);
                    Push(p.actor, p.speed.to_bits(), p.destination.map(f32::to_bits))
                }
                Some(Opcode::MoveToCorrection) => {
                    let p = PositionBody::read_body(&m.body).unwrap();
                    if p.actor != OWNER {
                        continue;
                    }
                    Anchor(p.x.to_bits(), p.y.to_bits())
                }
                _ => continue,
            };
            out.push((*t, action));
        }
    }
    out
}

async fn fold_attack_elevation(path: Route) {
    use crate::replication::mirror::ClientActorMirror;
    let mut d = rank_two(SoloBotsFold, "Kestrel");
    place(&d, d.enemy, 3.);
    let start = d.seat.history.len();
    d.order(Command::Attack(d.victim));
    walk(&mut d, 5);
    assert_eq!(
        actions(&d, start),
        [
            (702, Target(7, ENEMY)),
            (702, Anchor(0, 0)),
            (702, Compact(OWNER, 61, 100000, 0x4066))
        ]
    );
    let (opening, mut handler) = view(&mut d, path).await;
    assert_eq!(
        handler.actors[&OWNER].position.map(f32::to_bits),
        [0, FLOOR, 0]
    );
    let declaration = opening
        .iter()
        .find(|m| {
            m.is(Opcode::HeroSpawn)
                && HeroSpawnBody::read_unpadded_or_padded(&m.body)
                    .unwrap()
                    .actor
                    == OWNER
        })
        .unwrap();
    let mut mirror = ClientActorMirror::default();
    mirror.observe_declaration(declaration, d.tick(), true);
    let position = |m: &ClientActorMirror| m.get(1).unwrap().hero.as_ref().unwrap().position;
    let initial = position(&mirror);
    let values = [30.625f32, 0.007, 4.596];
    assert_ne!(initial[1].to_bits(), values[1].to_bits());
    let face = MoveAndFaceBody {
        actor: OWNER,
        reference: ENEMY,
        values,
    }
    .encode_padded();
    // A mismatched planar correction must not import the preceding height.
    for other in [
        Message::position(1501, values[0], values[2]),
        Message::position(1500, 31., values[2]),
    ] {
        mirror.observe_flush(&[face.clone(), other], 708);
        assert_eq!(position(&mirror)[1].to_bits(), initial[1].to_bits());
    }
    let pair = [face, Message::position(1500, values[0], values[2])];
    mirror.observe_flush(&pair, 709);
    assert_eq!(
        position(&mirror).map(f32::to_bits),
        values.map(f32::to_bits)
    );
    handler.ingest(&pair, 709);
    let hero = &handler.actors[&OWNER];
    assert_eq!(
        (hero.fixed_at, hero.position[0], hero.position[2]),
        (709, values[0], values[2])
    );
}

#[path = "release_contacts.rs"]
mod release_contacts;

delivery_routes!(fold_attack_elevation);
