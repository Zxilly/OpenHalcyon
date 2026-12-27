//! Rank-two contacts at the measured edge of each effect. Compare the full
//! ordered stream of caster plays, cooldowns, energy, grants and impacts, then
//! read back bars from the actual handler at the end of the effect window.
use super::*;
use halcyon_protocol::ModifyCooldownBody;
use rank_delivery::rank_two;
use rank_transitions::{place, self_order};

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

async fn check_cast(
    d: &mut Duel,
    path: Route,
    start: usize,
    expected: &[(u64, Step)],
    energy: u32,
    hp: u32,
) -> WireClientModel {
    assert_eq!(actions(d, start), expected);
    let (_, m) = view(d, path).await;
    let victim = u32::from(wire_id(d.victim));
    assert_eq!(m.actors[&OWNER].energy.to_bits(), energy);
    assert_eq!(m.actors[&victim].hp.to_bits(), hp);
    m
}

const ARAL_FLOOR: u32 = 0x3d19_2e1f;
const RISE_FLOOR: u32 = 0x3d75_be29;

async fn holy_nova(path: Route) {
    let mut d = rank_two(SoloBots, "Grace");
    place(&d, d.enemy, 3.5);

    let start = d.seat.history.len();
    self_order(&mut d, B);
    walk(&mut d, 17);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Energy(0xc2b40000, 0)),
            (702, Target(1, u32::MAX)),
            (713, Cooldown(0x2885e4fb, 10.)),
            (714, Compact(OWNER, 61, 100050, 0x4066)),
            (714, Compact(RISE_ENEMY, 22, 4195844, 0x3c00)),
            (714, Impact(RISE_ENEMY, 0xc371aaab, 10, 1, 0)),
        ],
        0x43320000,
        0x43f32aaa,
    )
    .await;
}

async fn chill_winds(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Reim");
    place(&d, d.enemy, 4.5);

    let start = d.seat.history.len();
    self_order(&mut d, B);
    walk(&mut d, 6);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Target(1, u32::MAX)),
            (702, Cooldown(0x56e6b50c, 11.5)),
            (702, Energy(0x431b0000, 1)),
            (703, Compact(OWNER, 61, 100000, 0x4066)),
            (703, Compact(ENEMY, 654, 4194821, 0x3c00)),
            (703, Impact(ENEMY, 0xc2a6aaab, 10, 1, 0)),
            (703, FortifiedHealth(0x41c80001, 0)),
        ],
        0x431b0000,
        0x4423eaab,
    )
    .await;
}

async fn overwhelm(path: Route) {
    let mut d = rank_two(CasualAral, "Yates");
    place(&d, d.enemy, 3.5);

    let start = d.seat.history.len();
    self_order(&mut d, B);
    walk(&mut d, 42);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Energy(0xc2820000, 0)),
            (702, Target(2, u32::MAX)),
            (720, Energy(0x40678d50, 0)),
            (732, Compact(OWNER, 61, 100001, 0x4066)),
            (732, Compact(ENEMY, 22, 587, 0x3a66)),
            (732, Impact(ENEMY, 0xc2f470de, 10, 1, 0)),
            (740, Energy(0x40678d50, 0)),
        ],
        0x43453c6a,
        0x44839f06,
    )
    .await;
}

async fn outside_holy_nova(path: Route) {
    let mut d = rank_two(SoloBots, "Grace");
    place(&d, d.enemy, 3.51);

    let start = d.seat.history.len();
    self_order(&mut d, B);
    walk(&mut d, 17);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Energy(0xc2b40000, 0)),
            (702, Target(1, u32::MAX)),
            (713, Cooldown(0x2885e4fb, 10.)),
        ],
        0x43320000,
        0x44360000,
    )
    .await;
}

async fn outside_chill_winds(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Reim");
    place(&d, d.enemy, 4.51);

    let start = d.seat.history.len();
    self_order(&mut d, B);
    walk(&mut d, 6);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Target(1, u32::MAX)),
            (702, Cooldown(0x56e6b50c, 11.5)),
            (702, Energy(0x431b0000, 1)),
        ],
        0x431b0000,
        0x4438c000,
    )
    .await;
}

async fn binding_mine_trigger_edge(path: Route) {
    let mut d = rank_two(CasualAral, "Ylva");
    place(&d, d.enemy, 4.5);

    let start = d.seat.history.len();
    cast(&mut d, C, 2.);
    walk(&mut d, 75);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Energy(0xc2700000, 0)),
            (702, Point(3, 0x40000000, ARAL_FLOOR)),
            (702, Anchor(0, 0)),
            (702, Spawn(2084, 437, [0x40000000, ARAL_FLOOR, 0])),
            (702, Compact(2084, 1051, 30000, 0xbc00)),
            (702, Compact(2084, 1052, 30001, 0x4000)),
            (720, Energy(0x4087a5e3, 0)),
            (740, Energy(0x4087a5e3, 0)),
            (742, Compact(2084, 1053, 30002, 0xbc00)),
            (742, Compact(2084, 28, 30003, 0xbc00)),
            (742, Compact(2084, 28, 30004, 0xbc00)),
            (756, Compact(ENEMY, 1055, 4194821, 0x3f33)),
            (756, Compact(OWNER, 1057, 30006, 0x4200)),
            (756, Compact(ENEMY, 1056, 30007, 0x2e66)),
            (756, Compact(ENEMY, 62, 30008, 0x3e00)),
            (756, Impact(ENEMY, 0xc3abdf5c, 1034, 1, 0)),
            (760, Energy(0x4087a5e3, 0)),
        ],
        0x43855bc8,
        0x444fdc7b,
    )
    .await;
}

async fn outside_binding_mine_trigger(path: Route) {
    let mut d = rank_two(CasualAral, "Ylva");
    place(&d, d.enemy, 4.51);

    let start = d.seat.history.len();
    cast(&mut d, C, 2.);
    walk(&mut d, 75);
    let m = check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Energy(0xc2700000, 0)),
            (702, Point(3, 0x40000000, ARAL_FLOOR)),
            (702, Anchor(0, 0)),
            (702, Spawn(2084, 437, [0x40000000, ARAL_FLOOR, 0])),
            (702, Compact(2084, 1051, 30000, 0xbc00)),
            (702, Compact(2084, 1052, 30001, 0x4000)),
            (720, Energy(0x4087a5e3, 0)),
            (740, Energy(0x4087a5e3, 0)),
            (742, Compact(2084, 1053, 30002, 0xbc00)),
            (760, Energy(0x4087a5e3, 0)),
        ],
        0x43855bc8,
        0x44926000,
    )
    .await;
    let (id, wire) = path.ids(30002, 7028);
    let armed = &m.actors[&2084].buffs[&id];
    assert_eq!(
        (
            armed.prefix.definition,
            armed.wire_instance,
            armed.prefix.duration_bits,
            armed.expires
        ),
        (1053, wire, 0xbc00, None)
    );
}

async fn stake_maximum_range(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Silvernail");

    let start = d.seat.history.len();
    cast(&mut d, A, 8.5);
    walk(&mut d, 15);
    let m = check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Point(2, 0x41080000, FLOOR)),
            (702, Spawn(40000, 433, [0x41080000, RISE_FLOOR, 0])),
            (702, Cooldown(0x5f70e4bf, 0.5)),
            (702, Energy(0x43280000, 1)),
        ],
        0x43280000,
        0x4438c000,
    )
    .await;
    assert_eq!(
        m.actors[&40000].position.map(f32::to_bits),
        [8.5f32.to_bits(), RISE_FLOOR, 0]
    );
}

async fn rebuke_minimum_push(path: Route) {
    let mut d = rank_two(BlitzBotsSolo, "Silvernail");
    place(&d, d.enemy, 3.);

    let start = d.seat.history.len();
    cast(&mut d, C, 7.);
    walk(&mut d, 12);
    cast(&mut d, A, 0.);
    walk(&mut d, 22);
    let m = check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Point(4, 0x40e00000, FLOOR)),
            (704, Cooldown(0x6170e7e5, 45.)),
            (704, Energy(0x43d68000, 1)),
            (706, Push(ENEMY, 12f32.to_bits(), [0x40a66666, FLOOR, 0])),
            (706, Compact(OWNER, 61, 100000, 0x4066)),
            (706, Impact(ENEMY, 0xc3194a17, 5, 0, 0)),
            (715, Point(2, 0, FLOOR)),
            (715, Spawn(40000, 433, [0, RISE_FLOOR, 0])),
            (715, Cooldown(0x5f70e4bf, 0.5)),
            (715, Energy(0x43c50000, 1)),
            (720, Energy(0x408e1480, 0)),
        ],
        0x43c73852,
        0x44dc6805,
    )
    .await;
    assert_eq!(
        m.actors[&ENEMY].position[0].to_bits(),
        if path == Live { 3f32 } else { 5.2f32 }.to_bits()
    );
}

async fn big_red_button_channel(path: Route) {
    let mut d = rank_two(BlitzBotsSolo, "Joule");
    place(&d, d.enemy, 3.);

    let start = d.seat.history.len();
    cast(&mut d, C, 6.);
    walk(&mut d, 46);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Point(2, 0x40c00000, FLOOR)),
            (713, Cooldown(0xc76237b, 70.)),
            (713, Energy(0x43c08000, 1)),
            (714, Compact(OWNER, 61, 100004, 0x4066)),
            (714, Impact(ENEMY, 0xc2c9366f, 10, 1, 0)),
            (717, Compact(OWNER, 61, 100005, 0x4066)),
            (717, Impact(ENEMY, 0xc2c9366f, 10, 1, 0)),
            (720, Compact(OWNER, 61, 100006, 0x4066)),
            (720, Impact(ENEMY, 0xc2c9366f, 10, 1, 0)),
            (720, Energy(0x410dc280, 0)),
            (724, Compact(OWNER, 61, 100011, 0x4066)),
            (724, Impact(ENEMY, 0xc2c9366f, 10, 1, 0)),
            (727, Compact(OWNER, 61, 100012, 0x4066)),
            (727, Impact(ENEMY, 0xc2c9366f, 10, 1, 0)),
            (730, Compact(OWNER, 61, 100013, 0x4066)),
            (730, Impact(ENEMY, 0xc2c9366f, 10, 1, 0)),
            (734, Compact(OWNER, 61, 100018, 0x4066)),
            (734, Impact(ENEMY, 0xc2c9366f, 10, 1, 0)),
            (737, Compact(OWNER, 61, 100019, 0x4066)),
            (737, Impact(ENEMY, 0xc2c9366f, 10, 1, 0)),
            (740, Compact(OWNER, 61, 100020, 0x4066)),
            (740, Impact(ENEMY, 0xc2c9366f, 10, 1, 0)),
            (740, Energy(0x410dc280, 0)),
        ],
        0x43c95c28,
        0x448193f1,
    )
    .await;
}

async fn suppressing_fire_channel(path: Route) {
    let mut d = rank_two(SoloBotsFold, "SAW");
    place(&d, d.enemy, 3.);

    let start = d.seat.history.len();
    cast(&mut d, B, 6.);
    walk(&mut d, 50);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Point(2, 0x40c00000, FLOOR)),
            (707, Cooldown(0xc2bc7f74, 15.)),
            (707, Energy(0x42c80000, 1)),
            (707, Compact(OWNER, 445, 4194602, 0x4480)),
            (708, Compact(OWNER, 61, 100000, 0x4066)),
            (708, Compact(ENEMY, 35, 4194822, 0x3666)),
            (708, Impact(ENEMY, 0xc24271c7, 10, 1, 0)),
            (714, Compact(OWNER, 61, 100009, 0x4066)),
            (714, Impact(ENEMY, 0xc24271c7, 10, 1, 0)),
            (720, Energy(0x40000000, 0)),
            (721, Compact(OWNER, 61, 100018, 0x4066)),
            (721, Impact(ENEMY, 0xc24271c7, 10, 1, 0)),
            (721, Compact(ENEMY, 35, 4194822, 0x3733)),
            (728, Compact(OWNER, 61, 100019, 0x4066)),
            (728, Impact(ENEMY, 0xc24271c7, 10, 1, 0)),
            (734, Compact(OWNER, 61, 100028, 0x4066)),
            (734, Impact(ENEMY, 0xc24271c7, 10, 1, 0)),
            (734, Compact(ENEMY, 35, 4194822, 0x3733)),
            (740, Energy(0x40000000, 0)),
            (741, Compact(OWNER, 61, 100037, 0x4066)),
            (741, Impact(ENEMY, 0xc24271c7, 10, 1, 0)),
        ],
        0x42d00000,
        0x43e30bf6,
    )
    .await;
}

async fn dragon_breath_channel_and_burn(path: Route) {
    let mut d = rank_two(BlitzBotsSolo, "Hero010");
    place(&d, d.enemy, 3.);

    let start = d.seat.history.len();
    cast(&mut d, C, 6.);
    walk(&mut d, 95);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Point(2, 0x40c00000, FLOOR)),
            (731, Cooldown(0x4f996396, 75.)),
            (731, Energy(0x43858000, 1)),
            (731, Compact(OWNER, 21, 4194579, 0x4400)),
            (731, Compact(OWNER, 495, 4194581, 0x4400)),
            (731, FortifiedHealth(0x435c0000, 0)),
            (732, Compact(OWNER, 61, 100012, 0x4066)),
            (732, Compact(ENEMY, 488, 4194822, 0x3400)),
            (732, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (732, Compact(ENEMY, 493, 30000, 0x4400)),
            (735, Compact(OWNER, 61, 100013, 0x4066)),
            (735, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (735, Extended(ENEMY, 493, 30001, 0x4400)),
            (738, Compact(OWNER, 61, 100014, 0x4066)),
            (738, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (738, Extended(ENEMY, 493, 30002, 0x4400)),
            (738, Compact(ENEMY, 488, 4194822, 0x34cd)),
            (740, Energy(0x40670a00, 0)),
            (742, Compact(OWNER, 61, 100019, 0x4066)),
            (742, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (742, Extended(ENEMY, 493, 30003, 0x4400)),
            (742, Impact(ENEMY, 0xc1163d20, 16, 1, 0)),
            (745, Compact(OWNER, 61, 100020, 0x4066)),
            (745, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (745, Extended(ENEMY, 493, 30004, 0x4400)),
            (745, Compact(ENEMY, 488, 4194822, 0x3400)),
            (748, Compact(OWNER, 61, 100021, 0x4066)),
            (748, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (748, Extended(ENEMY, 493, 30005, 0x4400)),
            (752, Compact(OWNER, 61, 100026, 0x4066)),
            (752, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (752, Extended(ENEMY, 493, 30006, 0x4400)),
            (752, Impact(ENEMY, 0xc1163d20, 16, 1, 0)),
            (752, Compact(ENEMY, 488, 4194822, 0x3400)),
            (755, Compact(OWNER, 61, 100027, 0x4066)),
            (755, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (755, Extended(ENEMY, 493, 30007, 0x4400)),
            (758, Compact(OWNER, 61, 100028, 0x4066)),
            (758, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (758, Extended(ENEMY, 493, 30008, 0x4400)),
            (758, Compact(ENEMY, 488, 4194822, 0x34cd)),
            (760, Energy(0x40670a00, 0)),
            (762, Compact(OWNER, 61, 100033, 0x4066)),
            (762, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (762, Extended(ENEMY, 493, 30009, 0x4400)),
            (762, Impact(ENEMY, 0xc1163d20, 16, 1, 0)),
            (765, Compact(OWNER, 61, 100034, 0x4066)),
            (765, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (765, Extended(ENEMY, 493, 30010, 0x4400)),
            (765, Compact(ENEMY, 488, 4194822, 0x3400)),
            (768, Compact(OWNER, 61, 100035, 0x4066)),
            (768, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (768, Extended(ENEMY, 493, 30011, 0x4400)),
            (772, Compact(OWNER, 61, 100040, 0x4066)),
            (772, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (772, Extended(ENEMY, 493, 30012, 0x4400)),
            (772, Impact(ENEMY, 0xc1163d20, 16, 1, 0)),
            (772, Compact(ENEMY, 488, 4194822, 0x3400)),
            (775, Compact(OWNER, 61, 100041, 0x4066)),
            (775, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (775, Extended(ENEMY, 493, 30013, 0x4400)),
            (778, Compact(OWNER, 61, 100042, 0x4066)),
            (778, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (778, Extended(ENEMY, 493, 30014, 0x4400)),
            (778, Compact(ENEMY, 488, 4194822, 0x34cd)),
            (780, Energy(0x40670a00, 0)),
            (782, Compact(OWNER, 61, 100047, 0x4066)),
            (782, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (782, Extended(ENEMY, 493, 30015, 0x4400)),
            (782, Impact(ENEMY, 0xc1163d20, 16, 1, 0)),
            (785, Compact(OWNER, 61, 100048, 0x4066)),
            (785, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (785, Extended(ENEMY, 493, 30016, 0x4400)),
            (785, Compact(ENEMY, 488, 4194822, 0x3400)),
            (788, Compact(OWNER, 61, 100049, 0x4066)),
            (788, Impact(ENEMY, 0xc26e75c4, 10, 1, 0)),
            (788, Extended(ENEMY, 493, 30017, 0x4400)),
            (792, Compact(OWNER, 61, 100054, 0x4066)),
            (792, Impact(ENEMY, 0xc1163d20, 16, 1, 0)),
        ],
        0x438aea3c,
        0x44518d80,
    )
    .await;
}

async fn binding_light_last_pulse(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Flicker");
    place(&d, d.enemy, 3.);

    let start = d.seat.history.len();
    cast(&mut d, A, 3.);
    walk(&mut d, 47);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Point(0, 0x40400000, FLOOR)),
            (707, Spawn(40000, 394, [0x40400000, RISE_FLOOR, 0])),
            (707, Compact(40000, 794, 30000, 0x4000)),
            (707, Cooldown(0x2c5dd12e, 5.5)),
            (707, Energy(0x437f0000, 1)),
            (708, Compact(OWNER, 61, 100000, 0x4066)),
            (708, Impact(ENEMY, 0xc2480000, 10, 1, 0)),
            (718, Compact(OWNER, 61, 100009, 0x4066)),
            (718, Impact(ENEMY, 0xc2480000, 10, 1, 0)),
            (720, Energy(0x403c2900, 0)),
            (728, Compact(OWNER, 61, 100018, 0x4066)),
            (728, Impact(ENEMY, 0xc2480000, 10, 1, 0)),
            (738, Compact(OWNER, 61, 100027, 0x4066)),
            (738, Impact(ENEMY, 0xc2480000, 10, 1, 0)),
            (740, Energy(0x403c2900, 0)),
            (747, Compact(ENEMY, 795, 4194821, 0x3c00)),
        ],
        0x438270a4,
        0x440870a4,
    )
    .await;
}

async fn support_cloud_pulses(path: Route) {
    // Hero057 is outside the draft. Keep the seeded Blitz attributes.
    let mut d = Duel::with_setup(BlitzBotsSolo, "Ringo", 2., |w| {
        w.entities[0].type_id = EntityTemplate::Hero057.as_raw()
    })
    .0;
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_ability_ranks(0, [2; 3]);

    let start = d.seat.history.len();
    self_order(&mut d, C);
    walk(&mut d, 42);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Target(3, u32::MAX)),
            (707, Cooldown(0xb9359f94, 59.85)),
            (707, Energy(0x43ad0000, 1)),
            (707, Compact(OWNER, 4, 4194578, 0x4500)),
            (707, Compact(OWNER, 21, 4194579, 0x4500)),
            (717, Compact(OWNER, 61, 100004, 0x4066)),
            (717, Impact(ENEMY, 0xc206244a, 10, 1, 0)),
            (720, Energy(0x3f800000, 0)),
            (727, Compact(OWNER, 61, 100009, 0x4066)),
            (727, Impact(ENEMY, 0xc206244a, 10, 1, 0)),
            (737, Compact(OWNER, 61, 100014, 0x4066)),
            (737, Impact(ENEMY, 0xc206244a, 10, 1, 0)),
        ],
        0x43ad8000,
        0x44e62f2a,
    )
    .await;
}

async fn forward_barrage_ten_shots_per_second(path: Route) {
    let mut d = rank_two(CasualAral, "Skye");
    place(&d, d.enemy, 3.);

    let start = d.seat.history.len();
    cast(&mut d, A, 5.);
    walk(&mut d, 35);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Energy(0xc2480000, 0)),
            (702, Point(0, 0x40a00000, ARAL_FLOOR)),
            (702, Compact(OWNER, 61, 30000, 0x4066)),
            (702, Extended(OWNER, 607, 30001, 0x4200)),
            (704, Compact(OWNER, 61, 100000, 0x4066)),
            (704, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (704, Compact(ENEMY, 608, 2084, 0x3266)),
            (706, Compact(OWNER, 61, 100001, 0x4066)),
            (706, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (706, Compact(ENEMY, 608, 2085, 0x3266)),
            (708, Compact(OWNER, 61, 100003, 0x4066)),
            (708, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (708, Compact(ENEMY, 608, 2086, 0x3266)),
            (710, Compact(OWNER, 61, 100004, 0x4066)),
            (710, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (710, Compact(ENEMY, 608, 2087, 0x3266)),
            (712, Compact(OWNER, 61, 100005, 0x4066)),
            (712, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (712, Compact(ENEMY, 608, 2088, 0x3266)),
            (714, Compact(OWNER, 61, 100006, 0x4066)),
            (714, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (714, Compact(ENEMY, 608, 2090, 0x3266)),
            (716, Compact(OWNER, 61, 100007, 0x4066)),
            (716, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (716, Compact(ENEMY, 608, 2091, 0x3266)),
            (718, Compact(OWNER, 61, 100008, 0x4066)),
            (718, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (718, Compact(ENEMY, 608, 2092, 0x3266)),
            (720, Compact(OWNER, 61, 100009, 0x4066)),
            (720, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (720, Compact(ENEMY, 608, 2093, 0x3266)),
            (720, Energy(0x40b3b645, 0)),
            (722, Compact(OWNER, 61, 100010, 0x4066)),
            (722, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (722, Compact(ENEMY, 608, 2094, 0x3266)),
            (724, Compact(OWNER, 61, 100011, 0x4066)),
            (724, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (724, Compact(ENEMY, 608, 2095, 0x3266)),
            (726, Compact(OWNER, 61, 100012, 0x4066)),
            (726, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (726, Compact(ENEMY, 608, 2096, 0x3266)),
            (728, Compact(OWNER, 61, 100013, 0x4066)),
            (728, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (728, Compact(ENEMY, 608, 2098, 0x3266)),
            (730, Compact(OWNER, 61, 100014, 0x4066)),
            (730, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (730, Compact(ENEMY, 608, 2099, 0x3266)),
            (732, Compact(OWNER, 61, 100015, 0x4066)),
            (732, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (732, Compact(ENEMY, 608, 2100, 0x3266)),
            (734, Compact(OWNER, 61, 100016, 0x4066)),
            (734, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (734, Compact(ENEMY, 608, 2101, 0x3266)),
            (736, Compact(OWNER, 61, 100017, 0x4066)),
            (736, Impact(ENEMY, 0xc15bff2e, 10, 1, 0)),
            (736, Compact(ENEMY, 608, 2102, 0x3266)),
        ],
        0x43d7ced9,
        0x446b5c65,
    )
    .await;
}

async fn gift_of_fire_heals_before_burn(path: Route) {
    let mut d = rank_two(SoloBots, "Adagio");
    d.seat.room.lock().unwrap().world.entities.set_hp(0, 200.);
    let start = d.seat.history.len();
    self_order(&mut d, A);
    walk(&mut d, 33);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Energy(0xc3070000, 0)),
            (702, Target(0, u32::MAX)),
            (702, Compact(RISE_ENEMY, 387, 30000, 0x4580)),
            (702, Cooldown(0xdd767e13, 11.)),
            (702, Compact(RISE_ENEMY, 389, 4195846, 0x3b33)),
            (702, Impact(OWNER, 0x42700000, 5, 0, 0)),
            (702, Compact(RISE_ENEMY, 387, 4195923, 0x4580)),
            (712, Compact(OWNER, 61, 100050, 0x4066)),
            (712, Impact(OWNER, 0x41200000, 5, 0, 0)),
            (712, Impact(RISE_ENEMY, 0xc1055555, 10, 1, 0)),
            (712, Energy(0x40055580, 0)),
            (720, Energy(0x406a3d71, 0)),
            (722, Compact(OWNER, 61, 100071, 0x4066)),
            (722, Impact(OWNER, 0x41200000, 5, 0, 0)),
            (722, Impact(RISE_ENEMY, 0xc1055555, 10, 1, 0)),
            (722, Energy(0x40055580, 0)),
            (732, Compact(OWNER, 61, 100088, 0x4066)),
            (732, Impact(OWNER, 0x41200000, 5, 0, 0)),
            (732, Impact(RISE_ENEMY, 0xc1055555, 10, 1, 0)),
            (732, Energy(0x40055580, 0)),
        ],
        0x4389747c,
        0x4430899b,
    )
    .await;
}

async fn shroudstep_blink_delay(path: Route) {
    let mut d = Duel::with_setup(CasualAral, "Idris", 2., |w| {
        w.entities.set_gold(0, 20000);
        w.purchase(1, halcyon_sim::BasicItem::Sorrowblade).unwrap();
    })
    .0;
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_ability_ranks(0, [2; 3]);

    let start = d.seat.history.len();
    cast(&mut d, A, 4.);
    for tick in 702..708 {
        assert_eq!(d.tick(), tick);
        let window = d.seat.room.lock().unwrap().world.idris_post_ability(0);
        assert_eq!(window, (tick >= 704).then_some((728, 0.1910828)));
        d.seat.step(&[]);
    }
    let m = check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Secondary(0xc28c0000, 0)),
            (702, Point(2, 0x40800000, ARAL_FLOOR)),
            (702, Compact(OWNER, 827, 4194580, 0x4000)),
            (702, Compact(OWNER, 828, 4194583, 0x4400)),
            (702, Secondary(0x3f400000, 0)),
            (702, Barrier(0x43c50f5d, 0)),
            (704, Compact(OWNER, 825, 30001, 0x3ccc)),
        ],
        0x0,
        0x44926000,
    )
    .await;
    assert_eq!(
        m.actors[&OWNER].position.map(f32::to_bits),
        [4f32.to_bits(), ARAL_FLOOR, 0]
    );
}

async fn merciless_pursuit_chase_anchors(path: Route) {
    let mut d = rank_two(CasualAral, "Catherine");
    place(&d, d.enemy, 16.);

    let start = d.seat.history.len();
    self_order(&mut d, A);
    d.order(Command::Attack(d.victim));
    walk(&mut d, 25);
    let m = check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Energy(0xc2200000, 0)),
            (702, Target(1, u32::MAX)),
            (707, Anchor(0x3feb19a2, 0xbd5b4d74)),
            (712, Anchor(0x406b19a1, 0xbddb4d73)),
            (717, Anchor(0x40b05339, 0xbe247a18)),
            (720, Energy(0x4072c8b4, 0)),
            (722, Anchor(0x40eb19a1, 0xbe5b4d76)),
            (727, Anchor(0x4112f005, 0xbe891069)),
        ],
        0x436bcb23,
        0x44926000,
    )
    .await;
    let (x, z) = if path == Live {
        (0x4112f005, 0xbe891069)
    } else {
        (0x4118d0a9, 0xbe8e8bf2)
    };
    assert_eq!(
        m.actors[&OWNER].position.map(f32::to_bits),
        [x, ARAL_FLOOR, z]
    );
}

async fn fold_red_mist_edge(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Hero016");
    place(&d, d.enemy, 1.9);
    // Build rage with real swings and stop before starting the channel.
    d.order(Command::Attack(d.victim));
    walk(&mut d, 106);
    d.order(Command::Stop);
    place(&d, d.enemy, 1.9);
    let start = d.seat.history.len();
    self_order(&mut d, C);
    walk(&mut d, 25);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (810, Target(2, u32::MAX)),
            (811, Cooldown(0xf3ad2edc, 10.)),
            (811, Compact(OWNER, 56, 4194586, 0x4200)),
            (811, FortifiedHealth(0x43480000, 0)),
            (811, Compact(OWNER, 579, 30000, 0xbc00)),
            (811, Compact(OWNER, 580, 30001, 0xbc00)),
            (812, Compact(OWNER, 61, 100102, 0x4066)),
            (812, Secondary(0xc1480000, 0)),
            (812, Impact(ENEMY, 0xc338f628, 5, 0, 0)),
            (822, Compact(OWNER, 61, 100111, 0x4066)),
            (822, Secondary(0xc1480000, 0)),
            (822, Impact(ENEMY, 0xc338f628, 5, 0, 0)),
            (832, Compact(OWNER, 61, 100120, 0x4066)),
            (832, Secondary(0xc1480000, 0)),
            (832, Impact(ENEMY, 0xc181a020, 5, 0, 0)),
            (832, FortifiedHealth(0x42c80000, 0)),
        ],
        0x0,
        0x0,
    )
    .await;
}

async fn aral_red_mist_prepayment(path: Route) {
    let mut d = rank_two(CasualAral, "Hero016");
    place(&d, d.enemy, 1.9);
    // Build rage with real swings and stop before starting the channel.
    d.order(Command::Attack(d.victim));
    walk(&mut d, 106);
    d.order(Command::Stop);
    place(&d, d.enemy, 1.9);
    let start = d.seat.history.len();
    self_order(&mut d, C);
    walk(&mut d, 25);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (811, Target(2, u32::MAX)),
            (811, Compact(OWNER, 61, 30000, 0x4066)),
            (811, Compact(OWNER, 579, 30001, 0xbc00)),
            (811, Cooldown(0x1a1a5c73, 1.)),
            (811, Compact(OWNER, 580, 30002, 0xbc00)),
            (811, Compact(OWNER, 56, 4194586, 0x4200)),
            (811, FortifiedHealth(0x42c80000, 0)),
            (811, FortifiedHealth(0x42c80000, 0)),
            (811, Secondary(0xc1480000, 0)),
            (821, Secondary(0xc1480000, 0)),
            (821, Compact(ENEMY, 62, 30004, 0x3e00)),
            (821, Impact(ENEMY, 0xc2f1611a, 74, 0, 0)),
            (831, FortifiedHealth(0x42c80000, 0)),
            (831, Secondary(0xc1480000, 0)),
            (831, Compact(ENEMY, 62, 30006, 0x3e00)),
            (831, Impact(ENEMY, 0xc2f1611a, 74, 0, 0)),
        ],
        0x0,
        0x44039716,
    )
    .await;
}

async fn mine_blast_edge(path: Route) {
    let mut d = rank_two(CasualAral, "Ylva");
    place(&d, d.enemy, 4.5);

    let start = d.seat.history.len();
    cast(&mut d, C, 2.);
    walk(&mut d, 40);
    place(&d, d.enemy, 8.);
    walk(&mut d, 35);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Energy(0xc2700000, 0)),
            (702, Point(3, 0x40000000, ARAL_FLOOR)),
            (702, Anchor(0, 0)),
            (702, Spawn(2084, 437, [0x40000000, ARAL_FLOOR, 0])),
            (702, Compact(2084, 1051, 30000, 0xbc00)),
            (702, Compact(2084, 1052, 30001, 0x4000)),
            (720, Energy(0x4087a5e3, 0)),
            (740, Energy(0x4087a5e3, 0)),
            (742, Compact(2084, 1053, 30002, 0xbc00)),
            (742, Compact(2084, 28, 30003, 0xbc00)),
            (742, Compact(2084, 28, 30004, 0xbc00)),
            (756, Compact(ENEMY, 1055, 4194821, 0x3f33)),
            (756, Compact(OWNER, 1057, 30006, 0x4200)),
            (756, Compact(ENEMY, 1056, 30007, 0x2e66)),
            (756, Compact(ENEMY, 62, 30008, 0x3e00)),
            (756, Impact(ENEMY, 0xc3abdf5c, 1034, 1, 0)),
            (760, Energy(0x4087a5e3, 0)),
        ],
        0x43855bc8,
        0x444fdc7b,
    )
    .await;
}

async fn outside_mine_blast(path: Route) {
    let mut d = rank_two(CasualAral, "Ylva");
    place(&d, d.enemy, 4.5);

    let start = d.seat.history.len();
    cast(&mut d, C, 2.);
    walk(&mut d, 40);
    place(&d, d.enemy, 8.01);
    walk(&mut d, 35);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Energy(0xc2700000, 0)),
            (702, Point(3, 0x40000000, ARAL_FLOOR)),
            (702, Anchor(0, 0)),
            (702, Spawn(2084, 437, [0x40000000, ARAL_FLOOR, 0])),
            (702, Compact(2084, 1051, 30000, 0xbc00)),
            (702, Compact(2084, 1052, 30001, 0x4000)),
            (720, Energy(0x4087a5e3, 0)),
            (740, Energy(0x4087a5e3, 0)),
            (742, Compact(2084, 1053, 30002, 0xbc00)),
            (742, Compact(2084, 28, 30003, 0xbc00)),
            (742, Compact(2084, 28, 30004, 0xbc00)),
            (760, Energy(0x4087a5e3, 0)),
        ],
        0x43855bc8,
        0x44926000,
    )
    .await;
}

async fn untriggered_mine_expiry(path: Route) {
    let mut d = rank_two(CasualAral, "Ylva");
    place(&d, d.enemy, 4.5);

    let start = d.seat.history.len();
    cast(&mut d, C, -4.);
    walk(&mut d, 40);
    // Skip idle time after arming and cross the 60 s deadline one tick at a time.
    d.seat.room.lock().unwrap().world.tick = 1900;
    walk(&mut d, 4);
    let lifecycle: Vec<_> = d.seat.history[start..]
        .iter()
        .filter(|(t, _)| *t >= 1901)
        .flat_map(|(t, b)| {
            b.iter()
                .filter(|m| m.body.starts_with(&2084u32.to_be_bytes()))
                .map(move |m| (*t, m.known_opcode().unwrap()))
        })
        .collect();
    assert_eq!(
        lifecycle,
        [
            (1902, Opcode::ModifyActorResource),
            (1902, Opcode::CancelBuff),
            (1902, Opcode::ApplyBuffCompact),
            (1902, Opcode::ActorDeath),
            (1902, Opcode::ApplyBuffCompact),
            (1902, Opcode::ActorDead),
            (1904, Opcode::DestroyEntity)
        ]
    );
    let m = check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Energy(0xc2700000, 0)),
            (702, Point(3, 0xc0800000, ARAL_FLOOR)),
            (702, Anchor(0, 0)),
            (702, Spawn(2084, 437, [0xc0800000, ARAL_FLOOR, 0])),
            (702, Compact(2084, 1051, 30000, 0xbc00)),
            (702, Compact(2084, 1052, 30001, 0x4000)),
            (720, Energy(0x4087a5e3, 0)),
            (740, Energy(0x4087a5e3, 0)),
            (742, Compact(2084, 1053, 30002, 0xbc00)),
            (1902, Compact(2084, 1054, 30003, 0x4500)),
        ],
        0x43833d30,
        0x44926000,
    )
    .await;
    assert!(!m.actors.contains_key(&2084));
}

async fn tripwire_full_span_and_expiry(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Silvernail");

    let start = d.seat.history.len();
    cast(&mut d, A, 8.);
    walk(&mut d, 12);
    cast(&mut d, A, -8.);
    walk(&mut d, 111);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Point(2, 0x41000000, FLOOR)),
            (702, Spawn(40000, 433, [0x41000000, RISE_FLOOR, 0])),
            (702, Cooldown(0x5f70e4bf, 0.5)),
            (702, Energy(0x43280000, 1)),
            (715, Point(2, 0xc1000000, FLOOR)),
            (715, Spawn(40001, 433, [0xc1000000, RISE_FLOOR, 0])),
            (715, Cooldown(0x5f70e4bf, 0.5)),
            (715, Energy(0x43050000, 1)),
            (720, Energy(0x40170a40, 0)),
            (723, Compact(OWNER, 61, 100016, 0x4066)),
            (723, Compact(ENEMY, 35, 4194822, 0x3c00)),
            (723, Compact(ENEMY, 32, 4194823, 0x3e00)),
            (723, Impact(ENEMY, 0xc2c80000, 10, 1, 0)),
            (740, Energy(0x40170a40, 0)),
            (743, Compact(OWNER, 61, 100033, 0x4066)),
            (743, Compact(ENEMY, 35, 30000, 0x3c00)),
            (743, Impact(ENEMY, 0xc2c80000, 10, 1, 0)),
            (760, Energy(0x40170a40, 0)),
            (763, Compact(OWNER, 61, 100050, 0x4066)),
            (763, Compact(ENEMY, 35, 30001, 0x3c00)),
            (763, Impact(ENEMY, 0xc2c80000, 10, 1, 0)),
            (780, Energy(0x40170a40, 0)),
            (783, Compact(OWNER, 61, 100067, 0x4066)),
            (783, Compact(ENEMY, 35, 30002, 0x3c00)),
            (783, Impact(ENEMY, 0xc2c80000, 10, 1, 0)),
            (800, Energy(0x40170a40, 0)),
            (803, Compact(OWNER, 61, 100084, 0x4066)),
            (803, Compact(ENEMY, 35, 30003, 0x3c00)),
            (803, Impact(ENEMY, 0xc2c80000, 10, 1, 0)),
            (820, Energy(0x40170a40, 0)),
        ],
        0x431328f6,
        0x437fe668,
    )
    .await;
}

async fn outside_tripwire_span(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Silvernail");

    let start = d.seat.history.len();
    cast(&mut d, A, 8.25);
    walk(&mut d, 12);
    cast(&mut d, A, -8.);
    walk(&mut d, 111);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (702, Point(2, 0x41040000, FLOOR)),
            (702, Spawn(40000, 433, [0x41040000, RISE_FLOOR, 0])),
            (702, Cooldown(0x5f70e4bf, 0.5)),
            (702, Energy(0x43280000, 1)),
            (715, Point(2, 0xc1000000, FLOOR)),
            (715, Spawn(40001, 433, [0xc1000000, RISE_FLOOR, 0])),
            (715, Cooldown(0x5f70e4bf, 0.5)),
            (715, Energy(0x43050000, 1)),
            (720, Energy(0x40170a40, 0)),
            (740, Energy(0x40170a40, 0)),
            (760, Energy(0x40170a40, 0)),
            (780, Energy(0x40170a40, 0)),
            (800, Energy(0x40170a40, 0)),
            (820, Energy(0x40170a40, 0)),
        ],
        0x431328f6,
        0x4438c000,
    )
    .await;
}

async fn outside_fold_red_mist(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Hero016");
    place(&d, d.enemy, 1.9);
    d.order(Command::Attack(d.victim));
    walk(&mut d, 106);
    d.order(Command::Stop);
    place(&d, d.enemy, 1.91);
    let start = d.seat.history.len();
    self_order(&mut d, C);
    walk(&mut d, 25);
    check_cast(
        &mut d,
        path,
        start,
        &[
            (810, Target(2, u32::MAX)),
            (811, Cooldown(0xf3ad2edc, 10.)),
            (811, Compact(OWNER, 56, 4194586, 0x4200)),
            (811, FortifiedHealth(0x43480000, 0)),
            (811, Compact(OWNER, 579, 30000, 0xbc00)),
            (811, Compact(OWNER, 580, 30001, 0xbc00)),
            (812, Secondary(0xc1480000, 0)),
            (822, Secondary(0xc1480000, 0)),
            (832, Secondary(0xc1480000, 0)),
            (832, FortifiedHealth(0x42c80000, 0)),
        ],
        0x0,
        0x43c1102a,
    )
    .await;
}

delivery_routes!(
    fold_attack_elevation,
    holy_nova,
    chill_winds,
    overwhelm,
    outside_holy_nova,
    outside_chill_winds,
    binding_mine_trigger_edge,
    outside_binding_mine_trigger,
    stake_maximum_range,
    rebuke_minimum_push,
    big_red_button_channel,
    suppressing_fire_channel,
    dragon_breath_channel_and_burn,
    binding_light_last_pulse,
    support_cloud_pulses,
    forward_barrage_ten_shots_per_second,
    gift_of_fire_heals_before_burn,
    shroudstep_blink_delay,
    merciless_pursuit_chase_anchors,
    fold_red_mist_edge,
    aral_red_mist_prepayment,
    mine_blast_edge,
    outside_mine_blast,
    untriggered_mine_expiry,
    tripwire_full_span_and_expiry,
    outside_tripwire_span,
    outside_fold_red_mist,
);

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

#[path = "../../../tests/sync_equivalence/control_windows.rs"]
mod control_windows;
