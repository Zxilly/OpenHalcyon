//! Native rank-two contacts across the four queues and delivery paths.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Skill {
    Prime,
    Termination,
    Feint,
    Swipe,
    Hangry,
    Leap,
    Rim,
    Lotus,
    Guard,
    Kensho,
    Path,
    Hellrazor,
    Nether,
    Kaiten,
    Kaku,
    Retsu,
    Pulse,
    Wave,
    Stake,
}
use Skill::*;
fn setup(q: KnownQueue, skill: Skill) -> (Duel, usize) {
    let (hero, slot, aim, steps) = match skill {
        Prime => ("Alpha", A, 8., 19),
        Termination => ("Alpha", C, 0., 32),
        Feint => ("Blackfeather", A, 0., 9),
        Swipe => ("Grumpjaw", A, 4., 14),
        Hangry => ("Grumpjaw", B, 0., 9),
        Leap => ("Joule", A, 2., 7),
        Rim => ("Joule", A, 5., 7),
        Lotus => ("Kensei", A, 6., 5),
        Guard => ("Kensei", B, 3., 8),
        Kensho => ("Kensei", A, 7., 7),
        Path => ("Kensei", C, 6., 13),
        Hellrazor => ("Hero009", C, 8., 13),
        Nether => ("Reza", C, 4., 15),
        Kaiten => ("Sayoc", A, 0., 16),
        Kaku => ("Sayoc", B, 0., 9),
        Retsu => ("Sayoc", C, 0., 9),
        Pulse => ("Vox", B, 0., 8),
        Wave => ("Vox", C, 8., 26),
        Stake => ("Silvernail", A, 8., 12),
    };
    check_parameters(skill, hero, slot);
    let mut d = rank_two(q, hero);
    if matches!(skill, Kensho | Path) {
        cast(&mut d, B, 3.);
        walk(&mut d, 10);
        place(&d, d.enemy, 5.);
    }
    let start = d.seat.history.len();
    d.seat.wire_history = Some(Vec::new());
    match skill {
        Feint | Hangry | Kaiten | Retsu => {
            let target = CastTarget::Entity(d.victim);
            d.order(Command::Cast { slot, target });
        }
        Termination | Kaku | Pulse => self_order(&mut d, slot),
        _ => cast(&mut d, slot, aim),
    }
    if skill == Stake {
        walk(&mut d, 12);
        cast(&mut d, A, -8.);
    }
    walk(&mut d, steps);
    (d, start)
}

fn transit(walk_first: bool) -> Duel {
    let mut d = rank_two(SoloBotsFold, "Ozo");
    let destination = Position::default();
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world
            .command(d.source, Command::MoveTo(Position { x: 8., y: 0. }))
            .unwrap();
        if walk_first {
            r.world.step();
            r.world.entities.set_position(0, destination);
            r.world.command(d.source, Command::Stop).unwrap();
        }
    }
    publish(
        &mut d.seat,
        vec![
            CombatEvent::ForcedMove {
                actor: d.source,
                source: d.source,
                kind: halcyon_sim::ForcedMoveKind::Portal,
                origin: Position { x: -4., y: 0. },
                destination,
                speed: 0.,
                height: 0.,
                duration_seconds: 0.,
                lock: None,
            }
            .into(),
        ],
    );
    d
}

// The native rows are inputs. Keep them independent of the expected payment,
// contact and remaining duration, even when two ranks have the same effect.
fn check_parameters(skill: Skill, hero: &str, slot: AbilitySlot) {
    use halcyon_data::{AbilitySlot as DataSlot, EntityTemplate, GameData};
    let vars: &[(&str, f32)] = match skill {
        Termination => &[
            ("Explosion Delay", 3.0),
            ("Explosion Radius", 4.5),
            ("Self Speed Boost Amount", 2.0),
            ("Speed/Slow Duration Middle Point", 0.5),
            ("Barrier Amount Level12", 1000.0),
            ("Barrier Amount Level06", 400.0),
            ("Self Slow Amount", 0.5),
            ("Explosion Startup", 0.5),
        ],
        Prime => &[
            ("Slow", 0.5),
            ("Slow Duration", 1.5),
            ("Range", 10.0),
            ("AOE Radius", 4.5),
        ],
        Feint => &[
            ("LungeSpeed", 30.0),
            ("MoveSpeed", 2.2),
            ("SpeedDuration", 3.0),
            ("NumHeartThrobStacksApplied", 2.0),
        ],
        Swipe => &[
            ("Victim Slow Duration", 1.3),
            ("Victim Slow Amount", 0.65),
            ("Damage Radius", 3.5),
            ("Range", 8.0),
            ("Dash Speed", 14.0),
        ],
        Hangry => &[
            ("Buff Duration", 5.0),
            ("Attack Speed Bonus", 0.3),
            ("Dash Speed", 16.0),
        ],
        Leap | Rim => &[
            ("Stun Duration", 0.8),
            ("SLOW_STRENGTH", 0.35),
            ("KNOCK_AWAY_RANGE", 3.9),
            ("Pop Up Range", 2.3),
            ("KNOCK_AWAY_DAMAGE", 0.5),
            ("Knockaway Speed", 8.0),
        ],
        Lotus | Kensho => &[
            ("RANGE", 3.1),
            ("DASH_DURATION", 0.1),
            ("EMPOWERED_DASH_RANGE", 5.5),
            ("EMPOWERED_DASH_DURATION", 0.1),
            ("SLOW_DURATION", 1.2),
            ("SLOW_STRENGTH", 0.35),
            ("ABILITY_TIMEOUT", 7.5),
            ("COOLDOWN_OVERRIDE", 0.1),
        ],
        Guard => &[
            ("FORT_HEALTH_GEN_DURATION", 4.0),
            ("ABIL_EMP_DURATION", 2.5),
            ("DECAYING_SPEED_AFTER_CAST", 1.0),
            ("DECAYING_SPEED_DURATION", 2.5),
            ("RANGE", 3.5),
        ],
        Path => &[("DASH_DURATION", 0.2), ("STUN_DURATION", 0.8)],
        Hellrazor => &[
            ("Stacks Applied", 3.0),
            ("Stun Duration", 1.8),
            ("Slow Duration", 3.3),
            ("Slow Magnitude", 0.45),
        ],
        Nether => &[
            ("RADIUS", 5.0),
            ("DURATION", 6.0),
            ("DECAYING_SPEED_AFTER_CAST", 1.0),
            ("DECAYING_SPEED_DURATION", 6.0),
            ("TELEPORT_HIDDEN_TIME", 0.6),
        ],
        Kaiten => &[("DodgeDuration", 0.6), ("Range", 3.5)],
        Kaku => &[
            ("KakuDuration", 4.5),
            ("SpeedBoostStrength", 1.8),
            ("Grace Period Duration", 0.7),
        ],
        Retsu => &[
            ("PerkStacksGranted", 2.0),
            ("WOUND_DURATION", 3.0),
            ("DashSpeed", 80.0),
        ],
        Pulse => &[
            ("Pulse Max Range Radius", 10.0),
            ("SlowAtCenter", 0.17),
            ("SlowAtEdge", 0.12),
            ("Slow Duration", 1.2),
        ],
        Wave => &[("Silence Duration", 0.8), ("Delay", 1.0)],
        Stake => &[
            ("TRIPWIRE_ARM_TIME", 0.4),
            ("TRIPWIRE_SLOW_STRENGTH", 0.4),
            ("TRIPWIRE_DURATION", 4.5),
            ("TRIPWIRE_ACTIVE_RANGE", 8.0),
            ("RANGE", 8.5),
        ],
    };
    let template = EntityTemplate::from_hero_id(hero).unwrap();
    let data_slot = match slot {
        A => DataSlot::A,
        B => DataSlot::B,
        C => DataSlot::C,
    };
    for &(key, value) in vars {
        let row = GameData::builtin()
            .ability_ranks_for_slot(template, data_slot, key)
            .unwrap_or_else(|| panic!("{hero} {slot:?} {key}"));
        assert_eq!(row[1].to_bits(), value.to_bits(), "{hero} {slot:?} {key}");
    }
}

// One walk step by Fold Ozo after the portal resolves. The launch suppresses
// the regular move order, so both coordinates must already include that step.
// With a previous walk followed by direct placement the exit wins instead.
async fn portal(path: Route, earlier: bool) {
    let mut d = transit(earlier);
    let x = if earlier { 0 } else { 0x3e4ccccd };
    let point = [x, FLOOR, 0];
    let b = batch(&d.seat, d.tick());
    let movement: Vec<_> = b
        .iter()
        .filter(|m| {
            matches!(
                m.known_opcode(),
                Some(
                    Opcode::TeleportTo
                        | Opcode::MoveToCorrection
                        | Opcode::MoveTo
                        | Opcode::MoveToServerAuthoritative
                )
            )
        })
        .cloned()
        .collect();
    assert_eq!(
        movement,
        [
            Message::actor_relocation(OWNER, point.map(f32::from_bits), 0),
            Message::position(OWNER as u16, f32::from_bits(x), 0.),
        ]
    );
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&OWNER].position.map(f32::to_bits), point);
}
async fn portal_then_walk(path: Route) {
    portal(path, false).await;
}
async fn portal_after_walk(path: Route) {
    portal(path, true).await;
}
delivery_routes!(portal_then_walk, portal_after_walk);

// Steps name logical handles. The compact IDs below are reserved at delivery,
// including effects which have expired by the time a spectator attaches.
struct Window {
    actions: &'static [(u64, Step)],
    handles: &'static [u32],
    motion: Option<(u64, ForcedMoveMode, u32, u32)>,
    // Live, seek, fresh declaration. A live dash may still be interpolating.
    x: [u32; 3],
    // Owner energy, victim HP, owner barrier and fortification (binary32).
    balances: [u32; 4],
    effects: &'static [Effect],
}

// Definition, stacks, then (binary16 seconds, expiry tick) by delivery.
struct Effect(u16, u32, [(u16, u64); 3]);

async fn contact(q: KnownQueue, path: Route, skill: Skill, w: Window) {
    let (mut d, start) = setup(q, skill);
    assert_eq!(actions(&d, start), w.actions);
    let victim = u32::from(wire_id(d.victim));
    let ground = match q {
        SoloBots => RISE_FLOOR,
        CasualAral => ARAL_FLOOR,
        _ => FLOOR,
    };
    let route = match path {
        Live => 0,
        Seek => 1,
        Observer | Reconnect => 2,
    };
    let wire = d.seat.wire_history.as_ref().unwrap();
    let moves: Vec<_> = wire
        .iter()
        .flat_map(|(tick, b)| {
            b.iter().filter_map(move |m| {
                if !m.is(Opcode::AutoMoveTo) {
                    return None;
                }
                let movement = m.forced_move().unwrap();
                (movement.actor == OWNER).then_some((
                    *tick,
                    movement.mode,
                    movement.speed.to_bits(),
                    movement.destination.map(f32::to_bits),
                ))
            })
        })
        .collect();
    assert_eq!(
        moves,
        w.motion
            .map(|(t, mode, speed, x)| (t, mode, speed, [x, ground, 0]))
            .into_iter()
            .collect::<Vec<_>>()
    );
    let grants: Vec<_> = wire
        .iter()
        .flat_map(|(t, b)| {
            b.iter().filter_map(move |m| {
                let g = application(m)?;
                (g.source == OWNER).then_some((*t, m.known_opcode().unwrap(), g))
            })
        })
        .collect();
    let logical: Vec<_> = w
        .actions
        .iter()
        .filter_map(|(t, step)| {
            let (opcode, actor, def, id, bits) = match *step {
                Compact(a, d, i, b) => (Opcode::ApplyBuffCompact, a, d, i, b),
                Extended(a, d, i, b) => (Opcode::ApplyBuffExtended, a, d, i, b),
                _ => return None,
            };
            Some((
                *t,
                opcode,
                BuffPrefix {
                    target: actor,
                    source: OWNER,
                    definition: def,
                    instance: id,
                    duration_bits: bits,
                },
            ))
        })
        .collect();
    assert_eq!(grants.len(), logical.len());
    assert_eq!(grants.len(), w.handles.len());
    for ((&(t, op, g), actual), &instance) in logical.iter().zip(&grants).zip(w.handles) {
        assert_eq!(*actual, (t, op, BuffPrefix { instance, ..g }));
    }
    let (_, m) = view(&mut d, path).await;
    let owner = &m.actors[&OWNER];
    assert_eq!(owner.position.map(f32::to_bits), [w.x[route], ground, 0]);
    assert_eq!(
        [
            owner.energy,
            m.actors[&victim].hp,
            owner.barrier,
            owner.fortified
        ]
        .map(f32::to_bits),
        w.balances
    );
    for &Effect(def, stacks, timing) in w.effects {
        let (i, &(_, _, grant)) = logical
            .iter()
            .enumerate()
            .find(|(_, (_, _, g))| g.definition == def && (g.target == OWNER || g.target == victim))
            .unwrap();
        let (instance, handle) = path.ids(grant.instance, w.handles[i]);
        let b = &m.actors[&grant.target].buffs[&instance];
        let (duration_bits, end) = timing[route];
        assert_eq!(
            b.prefix,
            BuffPrefix {
                instance,
                duration_bits,
                ..grant
            }
        );
        assert_eq!(
            (b.wire_instance, b.stacks, b.expires),
            (handle, stacks, Some(end))
        );
    }
    if skill == Stake {
        for (actor, x) in [(40000, 0x41000000), (40001, 0xc1000000)] {
            assert_eq!(
                m.actors[&actor].position.map(f32::to_bits),
                [x, RISE_FLOOR, 0]
            );
        }
    }
}

macro_rules! contacts {
    ($module:ident, $queue:ident, $($case:ident: $skill:ident, $motion:expr, $x:expr, $bars:expr,
        $handles:expr, $effects:expr, $actions:expr;)+) => {
        mod $module {
            use super::*;
            $(async fn $case(path:Route){
                contact($queue,path,$skill,Window{
                    actions:$actions,handles:$handles,motion:$motion,x:$x,balances:$bars,effects:$effects,
                }).await;
            })+
            delivery_routes!($($case),+);
        }
    };
}

contacts!(aral, CasualAral,
    prime_directive: Prime, Some((714, ForcedMoveMode::Dash, 0x419ffe36, 0x407ffa46)), [0, 0x407ffa46, 0x407ffa46],
        [0, 0x44926000, 0, 0], &[7024, 7027, 7028, 7029, 7030, 7031],
        &[Effect(691, 1, [(0x3e00, 742), (0x3c33, 742), (0x3c33, 742)])],
        &[(702, Point(0, 0x41000000, ARAL_FLOOR)),
          (702, Anchor(0, 0)),
          (702, Compact(OWNER, 61, 30000, 0x4066)),
          (711, Compact(OWNER, 692, 30001, 0x36ef)),
          (712, Target(3, ENEMY)),
          (712, Anchor(0, 0)),
          (712, Compact(OWNER, 61, 100001, 0x4066)),
          (712, Compact(OWNER, 66, 100002, 0x4066)),
          (712, Compact(ENEMY, 691, 4194822, 0x3e00)),
          (714, Compact(OWNER, 693, 30002, 0x3266)),
          (714, Anchor(0, 0))];
    termination_protocol: Termination, None, [0, 0, 0],
        [0, 0x44926000, 0x43c80000, 0], &[7024, 7025, 7026, 7029],
        &[Effect(686, 1, [(0x4200, 762), (0x3d9a, 763), (0x3d9a, 763)]),
          Effect(688, 1, [(0x3e00, 762), (0x3d9a, 763), (0x3d9a, 763)])],
        &[(702, Target(2, u32::MAX)),
          (702, Compact(OWNER, 61, 30000, 0x4066)),
          (702, Compact(OWNER, 686, 30001, 0x4200)),
          (702, Compact(OWNER, 687, 4194690, 0x3e00)),
          (702, Barrier(0x43c80000, 0)),
          (732, Compact(OWNER, 688, 4194691, 0x3e00))];
    feint_of_heart: Feint, Some((702, ForcedMoveMode::Dash, 0x41f00000, 0x3e4cccd0)), [0, 0x3e4cccd0, 0x3e4cccd0],
        [0, 0x44807a7c, 0, 0], &[7024, 7025, 7026, 7027, 7028, 7029],
        &[Effect(641, 2, [(0x4700, 843), (0x469a, 844), (0x469a, 844)]),
          Effect(647, 1, [(0x4200, 763), (0x4133, 763), (0x4133, 763)])],
        &[(702, Secondary(0xc2480000, 0)),
          (702, Target(0, ENEMY)),
          (702, Anchor(0, 0)),
          (702, Compact(OWNER, 61, 30000, 0x4066)),
          (702, Compact(OWNER, 66, 30001, 0x4066)),
          (702, Secondary(0x3f800000, 0)),
          (702, Anchor(0, 0)),
          (703, Compact(OWNER, 61, 100000, 0x4066)),
          (703, Impact(ENEMY, 0xc30f2c24, 15, 0, 0)),
          (703, Secondary(0x41200000, 0)),
          (703, Extended(ENEMY, 641, 4194857, 0x4700)),
          (703, Extended(ENEMY, 640, 30002, 0x2e66)),
          (703, Compact(OWNER, 647, 4194579, 0x4200)),
          (703, Cooldown(0xd60c580b, 0.6603774)),
          (704, Secondary(0x3f800000, 0)),
          (706, Secondary(0x3f800000, 0)),
          (708, Secondary(0x3f800000, 0)),
          (710, Secondary(0x3f800000, 0))];
    grumpy: Swipe, Some((711, ForcedMoveMode::Dash, 0x41800000, 0x40800000)), [0, 0x40800000, 0x40800000],
        [0x436d0000, 0x4486707d, 0, 0], &[7025, 7026],
        &[Effect(843, 1, [(0x3d33, 737), (0x3c33, 737), (0x3c33, 737)])],
        &[(711, Energy(0xc2700000, 0)),
          (711, Point(1, 0x40800000, ARAL_FLOOR)),
          (711, Compact(OWNER, 61, 100001, 0x4066)),
          (711, Compact(ENEMY, 843, 4194822, 0x3d33)),
          (711, Impact(ENEMY, 0xc2bef82d, 10, 1, 0))];
    grump_hangry: Hangry, Some((702, ForcedMoveMode::Dash, 0x41800000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0x43808000, 0x44926000, 0, 0], &[7023, 7024],
        &[Effect(845, 1, [(0x4500, 802), (0x448d, 803), (0x448d, 803)]),
          Effect(272, 5, [(0x4500, 802), (0x448d, 803), (0x448d, 803)])],
        &[(702, Energy(0xc2200000, 0)),
          (702, Target(2, ENEMY)),
          (702, Compact(OWNER, 845, 4194578, 0x4500)),
          (702, Compact(OWNER, 272, 4194583, 0x4500))];
    rocket_leap_inner: Leap, Some((702, ForcedMoveMode::Knockback, 0x41900000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0x43a00000, 0x447e8e5e, 0, 0], &[7023, 7024, 585],
        &[Effect(22, 1, [(0x3a66, 718), (0x3733, 718), (0x3733, 718)])],
        &[(702, Energy(0xc2e60000, 0)),
          (702, Point(0, 0x40000000, ARAL_FLOOR)),
          (702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Compact(40000, 459, 30000, 0x3a66)),
          (702, Impact(ENEMY, 0xc318c68a, 10, 1, 0)),
          (702, Compact(ENEMY, 22, 585, 0x3a66))];
    rocket_leap_rim: Rim, Some((702, ForcedMoveMode::Knockback, 0x41900000, 0x40a00000)), [0, 0x40a00000, 0x40a00000],
        [0x43a00000, 0x4488d397, 0, 0], &[7023, 7024, 7025],
        &[Effect(35, 1, [(0x3e00, 732), (0x3c9a, 733), (0x3c9a, 733)])],
        &[(702, Energy(0xc2e60000, 0)),
          (702, Point(0, 0x40a00000, ARAL_FLOOR)),
          (702, Push(ENEMY, 0x41000000, [0xbf800000, ARAL_FLOOR, 0])),
          (702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Compact(40000, 459, 30000, 0x3a66)),
          (702, Compact(ENEMY, 35, 4194822, 0x3e00)),
          (702, Impact(ENEMY, 0xc298c68a, 10, 1, 0))];
    lotus_strike: Lotus, Some((702, ForcedMoveMode::Dash, 0x41800000, 0x40466666)), [0, 0x40466666, 0x40466666],
        [0x43b10000, 0x44899bc2, 0, 0], &[7023],
        &[],
        &[(702, Energy(0xc1c80000, 0)),
          (702, Point(0, 0x40c00000, ARAL_FLOOR)),
          (702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Impact(ENEMY, 0xc28c43d9, 5, 0, 0))];
    kensho_guard: Guard, None, [0, 0, 0],
        [0x43a70000, 0x44872d00, 0, 0x43c2e937], &[7023, 7024, 7025, 7026],
        &[Effect(21, 1, [(0x4100, 752), (0x4033, 752), (0x4033, 752)]),
          Effect(1005, 1, [(0x4400, 782), (0x4333, 782), (0x4333, 782)]),
          Effect(1003, 1, [(0x4100, 752), (0x4033, 752), (0x4033, 752)])],
        &[(702, Energy(0xc2340000, 0)),
          (702, Target(1, u32::MAX)),
          (702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Compact(OWNER, 21, 4194579, 0x4100)),
          (702, Compact(OWNER, 1005, 4194581, 0x4400)),
          (702, Impact(ENEMY, 0xc2b33005, 5, 0, 0)),
          (702, FortifiedHealth(0x43c2e937, 0)),
          (702, Compact(OWNER, 1003, 4194634, 0x4100))];
    empowered_lotus: Kensho, Some((713, ForcedMoveMode::Dash, 0x41800000, 0x40b00000)), [0, 0x40b00000, 0x40b00000],
        [0x439c352f, 0x447dddae, 0, 0x43c2e937], &[7029, 7030],
        &[Effect(1002, 1, [(0x3ccd, 738), (0x3acd, 738), (0x3acd, 738)])],
        &[(713, Energy(0xc1c80000, 0)),
          (713, Point(0, 0x40e00000, ARAL_FLOOR)),
          (713, Compact(OWNER, 61, 100002, 0x4066)),
          (713, Compact(ENEMY, 1002, 4194822, 0x3ccd)),
          (713, Impact(ENEMY, 0xc28c43d9, 5, 0, 0)),
          (720, Energy(0x405a978d, 0))];
    empowered_path: Path, Some((726, ForcedMoveMode::Dash, 0x41800000, 0x40c00000)), [0, 0, 0x40c00000],
        [0x43596a5e, 0x444b4f9a, 0, 0x43c2e937], &[7029, 586, 587, 588],
        &[Effect(22, 1, [(0x3a66, 742), (0x3a66, 742), (0x3a66, 742)])],
        &[(720, Energy(0x405a978d, 0)),
          (726, Energy(0xc2f00000, 0)),
          (726, Point(2, 0x40c00000, ARAL_FLOOR)),
          (726, Compact(OWNER, 61, 100002, 0x4066)),
          (726, Compact(ENEMY, 22, 586, 0x3a66)),
          (726, Impact(ENEMY, 0xc3882d1c, 5, 0, 0)),
          (726, Compact(1503, 22, 587, 0x3a66)),
          (726, Impact(1503, 0xc38148b7, 5, 0, 0)),
          (726, Compact(1505, 22, 588, 0x3a66)),
          (726, Impact(1505, 0xc38e6cdd, 5, 0, 0))];
    hellrazor: Hellrazor, None, [0, 0, 0],
        [0x43640000, 0x4479c829, 0, 0], &[7025, 7026, 585, 7027],
        &[Effect(472, 1, [(0x429a, 770), (0x4167, 770), (0x4166, 769)]),
          Effect(22, 1, [(0x3b33, 721), (0x34cd, 722), (0x34cd, 722)]),
          Effect(474, 3, [(0x4400, 783), (0x42cd, 784), (0x42cd, 784)])],
        &[(702, Energy(0xc28c0000, 0)),
          (702, Point(2, 0x41000000, ARAL_FLOOR)),
          (703, Compact(OWNER, 61, 100000, 0x4066)),
          (703, Compact(ENEMY, 472, 4194822, 0x429a)),
          (703, Impact(ENEMY, 0xc32bdf5c, 10, 1, 0)),
          (703, Compact(ENEMY, 22, 585, 0x3b33)),
          (703, Compact(ENEMY, 474, 4194863, 0x4400))];
    netherform: Nether, Some((705, ForcedMoveMode::Dash, 0x41800000, 0x40800000)), [0, 0x40800000, 0x40800000],
        [0x43968000, 0x446b758c, 0, 0x42c80000], &[7024, 7025, 7026, 7027, 7028, 7029, 7030],
        &[Effect(21, 1, [(0x4600, 825), (0x4566, 825), (0x4566, 825)]),
          Effect(891, 1, [(0x4600, 825), (0x4566, 825), (0x4566, 825)]),
          Effect(889, 1, [(0x4500, 805), (0x4466, 805), (0x4466, 805)])],
        &[(705, Energy(0xc32f0000, 0)),
          (705, Point(2, 0x40800000, ARAL_FLOOR)),
          (705, Compact(OWNER, 61, 100000, 0x4066)),
          (705, Compact(OWNER, 28, 4194573, 0x38cd)),
          (705, Compact(OWNER, 21, 4194579, 0x4600)),
          (705, Compact(OWNER, 891, 4194581, 0x4600)),
          (705, Impact(ENEMY, 0xc36529d0, 10, 1, 0)),
          (705, Impact(1503, 0xc3586411, 10, 1, 0)),
          (705, Impact(1505, 0xc36793f6, 10, 1, 0)),
          (705, FortifiedHealth(0x42c80000, 0)),
          (705, Compact(ENEMY, 889, 4194856, 0x4500)),
          (705, Compact(1503, 889, 4195368, 0x4500)),
          (705, Compact(1505, 889, 4195880, 0x4500))];
    kaiten: Kaiten, Some((709, ForcedMoveMode::Dash, 0x41a00000, 0x40600000)), [0, 0x40600000, 0x40600000],
        [0x433f0000, 0x4486eab6, 0, 0], &[7026, 7027, 7028],
        &[Effect(28, 1, [(0x38cd, 722), (0x30ce, 722), (0x30cd, 722)]),
          Effect(502, 1, [(0x4600, 829), (0x458d, 830), (0x458d, 830)])],
        &[(709, Energy(0xc25c0000, 0)),
          (709, Target(0, ENEMY)),
          (709, Compact(OWNER, 61, 100001, 0x4066)),
          (709, Compact(OWNER, 28, 4194573, 0x38cd)),
          (709, Compact(OWNER, 502, 4194588, 0x4600)),
          (709, Impact(ENEMY, 0xc2b754a6, 10, 1, 0))];
    kaku: Kaku, None, [0, 0, 0],
        [0x43440000, 0x44926000, 0, 0], &[7024],
        &[Effect(507, 1, [(0x4480, 792), (0x440d, 793), (0x440d, 793)])],
        &[(702, Energy(0xc2480000, 0)),
          (702, Target(1, u32::MAX)),
          (702, Compact(OWNER, 507, 4194589, 0x4480))];
    x_retsu: Retsu, Some((711, ForcedMoveMode::Dash, 0x42a00000, 0x40000000)), [0, 0, 0x40000000],
        [0x43120000, 0x445b03ca, 0, 0], &[7026, 7027, 2084, 7028],
        &[Effect(502, 2, [(0x4600, 831), (0x4600, 831), (0x4600, 831)]),
          Effect(506, 1, [(0x4200, 771), (0x4200, 771), (0x4200, 771)])],
        &[(711, Energy(0xc2c80000, 0)),
          (711, Target(2, ENEMY)),
          (711, Compact(OWNER, 61, 100001, 0x4066)),
          (711, Compact(OWNER, 502, 4194588, 0x4600)),
          (711, Impact(ENEMY, 0xc393786d, 5, 1, 0)),
          (711, Compact(ENEMY, 29, 2084, 0x4200)),
          (711, Compact(ENEMY, 506, 4194846, 0x4200))];
    pulse: Pulse, None, [0, 0, 0],
        [0x434a0000, 0x44926000, 0, 0], &[7023, 7025, 7026, 7027, 7028, 7030, 7031],
        &[Effect(545, 1, [(0x4200, 764), (0x4166, 764), (0x4166, 764)]),
          Effect(544, 1, [(0x3ccc, 728), (0x3b32, 728), (0x3b33, 728)])],
        &[(702, Energy(0xc28c0000, 0)),
          (702, Target(1, u32::MAX)),
          (702, Compact(40000, 543, 30000, 0x3c00)),
          (704, Compact(ENEMY, 545, 30001, 0x4200)),
          (704, Extended(ENEMY, 544, 30002, 0x3ccc)),
          (704, Compact(ENEMY, 548, 30003, 0x3b33)),
          (706, Compact(ENEMY, 548, 30004, 0x3a66)),
          (708, Compact(ENEMY, 548, 30005, 0x3999)),
          (710, Compact(ENEMY, 548, 30006, 0x38cc))];
    wait_for_it: Wave, None, [0, 0, 0],
        [0x432fcb23, 0x444189de, 0, 0], &[7023, 7024, 7026, 7028, 7030, 7031, 7033, 7034, 7036, 7038, 7040],
        &[Effect(545, 1, [(0x4200, 767), (0x3fcd, 768), (0x3fcc, 767)]),
          Effect(32, 1, [(0x3a66, 741), (0x3933, 741), (0x3933, 741)])],
        &[(704, Energy(0xc2c80000, 0)),
          (704, Point(2, 0x41000000, ARAL_FLOOR)),
          (704, Anchor(0, 0)),
          (704, Compact(OWNER, 61, 30000, 0x4066)),
          (704, Compact(OWNER, 66, 30001, 0x3a00)),
          (706, Extended(40000, 547, 30002, 0xbc00)),
          (707, Compact(ENEMY, 545, 30003, 0x4200)),
          (707, Compact(ENEMY, 62, 30005, 0x3e00)),
          (707, Impact(ENEMY, 0xc305adb9, 10, 1, 0)),
          (712, Compact(1503, 545, 30006, 0x4200)),
          (712, Compact(1503, 62, 30008, 0x3e00)),
          (712, Impact(1503, 0xc2fc74bf, 10, 1, 0)),
          (712, Compact(1505, 545, 30009, 0x4200)),
          (712, Compact(1505, 62, 30011, 0x3e00)),
          (712, Impact(1505, 0xc3071650, 10, 1, 0)),
          (720, Energy(0x4072c8b4, 0)),
          (725, Compact(ENEMY, 32, 4194823, 0x3a66)),
          (725, Compact(ENEMY, 62, 30014, 0x3e00)),
          (725, Impact(ENEMY, 0xc385adb9, 10, 1, 0))];
    tripwire: Stake, None, [0, 0, 0],
        [0x43783d2f, 0x4486eab6, 0, 0], &[7025, 7026, 7027],
        &[Effect(35, 1, [(0x3c00, 743), (0x3a66, 743), (0x3a66, 743)]),
          Effect(32, 1, [(0x3e00, 753), (0x3d33, 753), (0x3d33, 753)])],
        &[(702, Energy(0xc20c0000, 0)),
          (702, Point(2, 0x41000000, ARAL_FLOOR)),
          (702, Spawn(40000, 433, [0x41000000, RISE_FLOOR, 0])),
          (715, Energy(0xc20c0000, 0)),
          (715, Point(2, 0xc1000000, ARAL_FLOOR)),
          (715, Spawn(40001, 433, [0xc1000000, RISE_FLOOR, 0])),
          (720, Energy(0x4087a5e3, 0)),
          (723, Compact(OWNER, 61, 100001, 0x4066)),
          (723, Compact(ENEMY, 35, 4194822, 0x3c00)),
          (723, Compact(ENEMY, 32, 4194823, 0x3e00)),
          (723, Impact(ENEMY, 0xc2b754a6, 10, 1, 0))];
);

contacts!(fold, SoloBotsFold,
    prime_directive: Prime, Some((709, ForcedMoveMode::Dash, 0x41800000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0, 0x441a62fd, 0, 0], &[7001, 7002],
        &[Effect(691, 1, [(0x3e00, 739), (0x3b33, 739), (0x3b33, 739)])],
        &[(702, Point(0, 0x41000000, FLOOR)),
          (709, Compact(OWNER, 61, 100000, 0x4066)),
          (709, Cooldown(0xb5dc2aea, 7.5)),
          (709, Target(3, ENEMY)),
          (709, Compact(ENEMY, 691, 4194822, 0x3e00)),
          (709, Impact(ENEMY, 0xc2f9aaab, 10, 1, 0))];
    termination_protocol: Termination, None, [0, 0, 0],
        [0, 0x4438c000, 0x43c80000, 0], &[7001, 7002, 7003],
        &[Effect(686, 1, [(0x4200, 762), (0x3d9a, 763), (0x3d9a, 763)])],
        &[(702, Target(2, u32::MAX)),
          (702, Compact(OWNER, 61, 30000, 0x4066)),
          (702, Compact(OWNER, 686, 30001, 0x4200)),
          (702, Cooldown(0xb3dc27c4, 75.0)),
          (702, Compact(OWNER, 687, 4194579, 0x3e00)),
          (702, Barrier(0x43c80000, 0))];
    feint_of_heart: Feint, Some((705, ForcedMoveMode::Dash, 0x41f00000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0, 0x4414fb14, 0, 0], &[7001, 7002, 7003],
        &[Effect(647, 1, [(0x4200, 765), (0x4166, 765), (0x4166, 765)]),
          Effect(641, 2, [(0x4400, 785), (0x4366, 785), (0x4366, 785)])],
        &[(702, Target(0, ENEMY)),
          (702, Secondary(0x42c80000, 1)),
          (704, Secondary(0x42c80000, 1)),
          (705, Compact(OWNER, 61, 100000, 0x4066)),
          (705, Cooldown(0xc23a943a, 8.5)),
          (705, Compact(OWNER, 647, 4194579, 0x4200)),
          (705, Secondary(0x42200000, 1)),
          (705, Impact(ENEMY, 0xc30f13b1, 5, 0, 0)),
          (705, Compact(ENEMY, 641, 4194857, 0x4400)),
          (706, Secondary(0x42240000, 1)),
          (708, Secondary(0x42280000, 1)),
          (710, Secondary(0x422c0000, 1))];
    grumpy: Swipe, Some((711, ForcedMoveMode::Dash, 0x41800000, 0x40800000)), [0, 0x40800000, 0x40800000],
        [0x432e0000, 0x441eb555, 0, 0], &[7009, 7010],
        &[Effect(843, 1, [(0x3d33, 737), (0x3c33, 737), (0x3c33, 737)])],
        &[(702, Point(1, 0x40800000, FLOOR)),
          (711, Compact(OWNER, 61, 100008, 0x4066)),
          (711, Cooldown(0xe5f6713, 11.0)),
          (711, Energy(0x432e0000, 1)),
          (711, Compact(ENEMY, 843, 4194822, 0x3d33)),
          (711, Impact(ENEMY, 0xc2d05555, 10, 1, 0))];
    grump_hangry: Hangry, Some((702, ForcedMoveMode::Dash, 0x41800000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0x43420000, 0x4438c000, 0, 0], &[7001, 7002],
        &[Effect(845, 1, [(0x4500, 802), (0x448d, 803), (0x448d, 803)]),
          Effect(272, 5, [(0x4500, 802), (0x448d, 803), (0x448d, 803)])],
        &[(702, Target(2, ENEMY)),
          (702, Cooldown(0xf5f68a6, 7.0)),
          (702, Energy(0x43420000, 1)),
          (702, Compact(OWNER, 845, 4194578, 0x4500)),
          (702, Compact(OWNER, 272, 4194583, 0x4500))];
    rocket_leap_inner: Leap, Some((702, ForcedMoveMode::Knockback, 0x41900000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0x43898000, 0x440f1555, 0, 0], &[7001, 7002, 7003],
        &[Effect(22, 1, [(0x3a66, 718), (0x3733, 718), (0x3733, 718)])],
        &[(702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Point(0, 0x40000000, FLOOR)),
          (702, Compact(40000, 459, 30000, 0x3a66)),
          (702, Cooldown(0xe7626a1, 14.0)),
          (702, Energy(0x43898000, 1)),
          (702, Compact(ENEMY, 22, 4194820, 0x3a66)),
          (702, Impact(ENEMY, 0xc326aaab, 10, 1, 0))];
    rocket_leap_rim: Rim, Some((702, ForcedMoveMode::Knockback, 0x41900000, 0x40a00000)), [0, 0x40a00000, 0x40a00000],
        [0x43898000, 0x4423eaab, 0, 0], &[7001, 7002, 7003],
        &[Effect(35, 1, [(0x3e00, 732), (0x3c9a, 733), (0x3c9a, 733)])],
        &[(702, Push(ENEMY, 0x41000000, [0xbf800000, FLOOR, 0])),
          (702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Point(0, 0x40a00000, FLOOR)),
          (702, Compact(40000, 459, 30000, 0x3a66)),
          (702, Cooldown(0xe7626a1, 14.0)),
          (702, Energy(0x43898000, 1)),
          (702, Compact(ENEMY, 35, 4194822, 0x3e00)),
          (702, Impact(ENEMY, 0xc2a6aaab, 10, 1, 0))];
    lotus_strike: Lotus, Some((702, ForcedMoveMode::Dash, 0x41800000, 0x40466666)), [0, 0x40466666, 0x40466666],
        [0x437f0000, 0x44274ec5, 0, 0], &[7001],
        &[],
        &[(702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Point(0, 0x40c00000, FLOOR)),
          (702, Cooldown(0x73495d6f, 11.0)),
          (702, Energy(0x437f0000, 1)),
          (702, Impact(ENEMY, 0xc28b89d9, 5, 0, 0))];
    kensho_guard: Guard, None, [0, 0, 0],
        [0x436b0000, 0x442304ec, 0, 0x43b20000], &[7001, 7002, 7003, 7004],
        &[Effect(21, 1, [(0x4100, 752), (0x4033, 752), (0x4033, 752)]),
          Effect(1005, 1, [(0x4400, 782), (0x4333, 782), (0x4333, 782)]),
          Effect(1003, 1, [(0x4100, 752), (0x4033, 752), (0x4033, 752)])],
        &[(702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Target(1, u32::MAX)),
          (702, Cooldown(0x74495f02, 12.0)),
          (702, Energy(0x436b0000, 1)),
          (702, Compact(OWNER, 21, 4194579, 0x4100)),
          (702, Compact(OWNER, 1005, 4194581, 0x4400)),
          (702, Impact(ENEMY, 0xc2add89e, 5, 0, 0)),
          (702, FortifiedHealth(0x43b20000, 0)),
          (702, Compact(OWNER, 1003, 4194634, 0x4100))];
    empowered_lotus: Kensho, Some((713, ForcedMoveMode::Dash, 0x41800000, 0x40b00000)), [0, 0x40b00000, 0x40b00000],
        [0x4353deb8, 0x44126c03, 0, 0x43b20000], &[7013, 7014],
        &[Effect(1002, 1, [(0x3ccd, 738), (0x3acd, 738), (0x3acd, 738)])],
        &[(713, Compact(OWNER, 61, 100009, 0x4066)),
          (713, Point(0, 0x40e00000, FLOOR)),
          (713, Cooldown(0x73495d6f, 11.0)),
          (713, Energy(0x43520000, 1)),
          (713, Compact(ENEMY, 1002, 4194822, 0x3ccd)),
          (713, Impact(ENEMY, 0xc28b89d9, 5, 0, 0)),
          (720, Energy(0x3fef5c00, 0))];
    empowered_path: Path, Some((726, ForcedMoveMode::Dash, 0x41800000, 0x40c00000)), [0, 0, 0x40c00000],
        [0x42e9bd70, 0x43b65806, 0, 0x43b20000], &[7021, 7022],
        &[Effect(22, 1, [(0x3a66, 742), (0x3a66, 742), (0x3a66, 742)])],
        &[(713, Point(2, 0x40c00000, FLOOR)),
          (720, Energy(0x3fef5c00, 0)),
          (726, Compact(OWNER, 61, 100017, 0x4066)),
          (726, Cooldown(0x75496095, 55.0)),
          (726, Energy(0x42e9bd70, 1)),
          (726, Compact(ENEMY, 22, 4194820, 0x3a66)),
          (726, Impact(ENEMY, 0xc3916276, 5, 0, 0))];
    hellrazor: Hellrazor, None, [0, 0, 0],
        [0x43160000, 0x4409e000, 0, 0], &[7001, 7002, 7003, 7004],
        &[Effect(22, 1, [(0x3b33, 721), (0x34cd, 722), (0x34cd, 722)]),
          Effect(472, 1, [(0x429a, 770), (0x4167, 770), (0x4166, 769)]),
          Effect(474, 3, [(0x4400, 783), (0x42cd, 784), (0x42cd, 784)])],
        &[(702, Point(2, 0x41000000, FLOOR)),
          (702, Cooldown(0xee35beb6, 70.0)),
          (702, Energy(0x43160000, 1)),
          (703, Compact(OWNER, 61, 100000, 0x4066)),
          (703, Compact(ENEMY, 22, 4194820, 0x3b33)),
          (703, Compact(ENEMY, 472, 4194822, 0x429a)),
          (703, Impact(ENEMY, 0xc33b8000, 10, 1, 0)),
          (703, Compact(ENEMY, 474, 4194863, 0x4400))];
    netherform: Nether, Some((705, ForcedMoveMode::Dash, 0x41800000, 0x40800000)), [0, 0x40800000, 0x40800000],
        [0x434d0000, 0x43f48000, 0, 0x42c80000], &[7001, 7002, 7003, 7004, 7005],
        &[Effect(21, 1, [(0x4600, 825), (0x4566, 825), (0x4566, 825)]),
          Effect(891, 1, [(0x4600, 825), (0x4566, 825), (0x4566, 825)]),
          Effect(889, 1, [(0x4500, 805), (0x4466, 805), (0x4466, 805)])],
        &[(702, Point(2, 0x40800000, FLOOR)),
          (705, Compact(OWNER, 61, 100000, 0x4066)),
          (705, Cooldown(0xae1bdb5a, 70.0)),
          (705, Energy(0x434d0000, 1)),
          (705, Compact(OWNER, 28, 4194573, 0x38cd)),
          (705, Compact(OWNER, 21, 4194579, 0x4600)),
          (705, Compact(OWNER, 891, 4194581, 0x4600)),
          (705, Impact(ENEMY, 0xc37a0000, 10, 1, 0)),
          (705, FortifiedHealth(0x42c80000, 0)),
          (705, Compact(ENEMY, 889, 4194856, 0x4500))];
    kaiten: Kaiten, Some((709, ForcedMoveMode::Dash, 0x41a00000, 0x40600000)), [0, 0x40600000, 0x40600000],
        [0x42fa0000, 0x441fc000, 0, 0], &[7001, 7002, 7003],
        &[Effect(28, 1, [(0x38cd, 722), (0x30ce, 722), (0x30cd, 722)]),
          Effect(502, 1, [(0x4600, 829), (0x458d, 830), (0x458d, 830)])],
        &[(702, Target(0, ENEMY)),
          (709, Compact(OWNER, 61, 100000, 0x4066)),
          (709, Cooldown(0xf3cf80c5, 9.0)),
          (709, Energy(0x42fa0000, 1)),
          (709, Compact(OWNER, 28, 4194573, 0x38cd)),
          (709, Compact(OWNER, 502, 4194588, 0x4600)),
          (709, Impact(ENEMY, 0xc2c80000, 10, 1, 0))];
    kaku: Kaku, None, [0, 0, 0],
        [0x43020000, 0x4438c000, 0, 0], &[7001],
        &[Effect(507, 1, [(0x4480, 792), (0x440d, 793), (0x440d, 793)])],
        &[(702, Target(1, u32::MAX)),
          (702, Cooldown(0xf0cf7c0c, 12.0)),
          (702, Energy(0x43020000, 1)),
          (702, Compact(OWNER, 507, 4194589, 0x4480))];
    x_retsu: Retsu, Some((711, ForcedMoveMode::Dash, 0x42a00000, 0x40000000)), [0, 0, 0x40000000],
        [0x42a00000, 0x43d75555, 0, 0], &[7009, 7010, 7011, 7012],
        &[Effect(502, 2, [(0x4600, 831), (0x4600, 831), (0x4600, 831)]),
          Effect(29, 1, [(0x4200, 771), (0x4200, 771), (0x4200, 771)]),
          Effect(506, 1, [(0x4200, 771), (0x4200, 771), (0x4200, 771)])],
        &[(702, Target(2, ENEMY)),
          (711, Compact(OWNER, 61, 100008, 0x4066)),
          (711, Cooldown(0xf1cf7d9f, 17.5)),
          (711, Energy(0x42a00000, 1)),
          (711, Compact(OWNER, 502, 4194588, 0x4600)),
          (711, Compact(ENEMY, 29, 4194827, 0x4200)),
          (711, Impact(ENEMY, 0xc39a2aab, 5, 1, 0)),
          (711, Compact(ENEMY, 506, 4194846, 0x4200))];
    pulse: Pulse, None, [0, 0, 0],
        [0x43020000, 0x4438c000, 0, 0], &[7001, 7002],
        &[Effect(35, 1, [(0x3ccd, 727), (0x3a66, 726), (0x3a66, 726)]),
          Effect(545, 1, [(0x4600, 822), (0x459a, 823), (0x459a, 823)])],
        &[(702, Target(1, u32::MAX)),
          (702, Cooldown(0x16616840, 8.0)),
          (702, Energy(0x43020000, 1)),
          (702, Compact(ENEMY, 35, 4194822, 0x3ccd)),
          (702, Compact(ENEMY, 545, 4194855, 0x4600))];
    wait_for_it: Wave, None, [0, 0, 0],
        [0x42cca8f6, 0x439870a5, 0, 0], &[7001, 7002, 7019, 7020, 7021, 7022],
        &[Effect(32, 1, [(0x3a66, 741), (0x3933, 741), (0x3933, 741)])],
        &[(702, Point(2, 0x41000000, FLOOR)),
          (704, Cooldown(0x176169d3, 60.0)),
          (704, Energy(0x42c80000, 1)),
          (705, Compact(OWNER, 61, 100000, 0x4066)),
          (705, Impact(ENEMY, 0xc311d555, 10, 1, 0)),
          (705, Compact(ENEMY, 545, 4194855, 0x4600)),
          (720, Energy(0x40151ec0, 0)),
          (725, Compact(OWNER, 61, 100017, 0x4066)),
          (725, Compact(ENEMY, 32, 4194823, 0x3a66)),
          (725, Impact(ENEMY, 0xc391d555, 10, 1, 0)),
          (725, Compact(ENEMY, 545, 30000, 0x4600)),
          (725, Compact(ENEMY, 545, 30001, 0x4600))];
    tripwire: Stake, None, [0, 0, 0],
        [0x43075c29, 0x441fc000, 0, 0], &[7017, 7018, 7019],
        &[Effect(35, 1, [(0x3c00, 743), (0x3a66, 743), (0x3a66, 743)]),
          Effect(32, 1, [(0x3e00, 753), (0x3d33, 753), (0x3d33, 753)])],
        &[(702, Point(2, 0x41000000, FLOOR)),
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
          (723, Impact(ENEMY, 0xc2c80000, 10, 1, 0))];
);

contacts!(blitz, BlitzBotsSolo,
    prime_directive: Prime, Some((709, ForcedMoveMode::Dash, 0x41800000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0, 0x44e17ab1, 0, 0], &[7086, 7087],
        &[Effect(691, 1, [(0x3e00, 739), (0x3b33, 739), (0x3b33, 739)])],
        &[(702, Point(0, 0x41000000, FLOOR)),
          (709, Compact(OWNER, 61, 100000, 0x4066)),
          (709, Cooldown(0xb5dc2aea, 7.5)),
          (709, Target(3, ENEMY)),
          (709, Compact(ENEMY, 691, 4194822, 0x3e00)),
          (709, Impact(ENEMY, 0xc2e1696c, 10, 1, 0))];
    termination_protocol: Termination, None, [0, 0, 0],
        [0, 0x44ec6000, 0x442f0000, 0], &[7086, 7087, 7088],
        &[Effect(686, 1, [(0x4200, 762), (0x3d9a, 763), (0x3d9a, 763)])],
        &[(702, Target(2, u32::MAX)),
          (702, Compact(OWNER, 61, 30000, 0x4066)),
          (702, Compact(OWNER, 686, 30001, 0x4200)),
          (702, Cooldown(0xb3dc27c4, 75.0)),
          (702, Compact(OWNER, 687, 4194579, 0x3e00)),
          (702, Barrier(0x442f0000, 0))];
    feint_of_heart: Feint, Some((705, ForcedMoveMode::Dash, 0x41f00000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0, 0x44da7697, 0, 0], &[7086, 7087, 7088],
        &[Effect(647, 1, [(0x4200, 765), (0x4166, 765), (0x4166, 765)]),
          Effect(641, 2, [(0x4400, 785), (0x4366, 785), (0x4366, 785)])],
        &[(702, Target(0, ENEMY)),
          (702, Secondary(0x42c80000, 1)),
          (704, Secondary(0x42c80000, 1)),
          (705, Compact(OWNER, 61, 100000, 0x4066)),
          (705, Cooldown(0xc23a943a, 8.5)),
          (705, Compact(OWNER, 647, 4194579, 0x4200)),
          (705, Secondary(0x42200000, 1)),
          (705, Impact(ENEMY, 0xc30f4b4b, 5, 0, 0)),
          (705, Compact(ENEMY, 641, 4194857, 0x4400)),
          (706, Secondary(0x42240000, 1)),
          (708, Secondary(0x42280000, 1)),
          (710, Secondary(0x422c0000, 1))];
    grumpy: Swipe, Some((711, ForcedMoveMode::Dash, 0x41800000, 0x40800000)), [0, 0x40800000, 0x40800000],
        [0x43ab0000, 0x44e1e52a, 0, 0], &[7087, 7088],
        &[Effect(843, 1, [(0x3d33, 737), (0x3c33, 737), (0x3c33, 737)])],
        &[(702, Point(1, 0x40800000, FLOOR)),
          (711, Compact(OWNER, 61, 100004, 0x4066)),
          (711, Cooldown(0xe5f6713, 11.0)),
          (711, Energy(0x43ab0000, 1)),
          (711, Compact(ENEMY, 843, 4194822, 0x3d33)),
          (711, Impact(ENEMY, 0xc2a7ad5c, 10, 1, 0))];
    grump_hangry: Hangry, Some((702, ForcedMoveMode::Dash, 0x41800000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0x43b50000, 0x44ec6000, 0, 0], &[7085, 7086],
        &[Effect(845, 1, [(0x4500, 802), (0x448d, 803), (0x448d, 803)]),
          Effect(272, 5, [(0x4500, 802), (0x448d, 803), (0x448d, 803)])],
        &[(702, Target(2, ENEMY)),
          (702, Cooldown(0xf5f68a6, 7.0)),
          (702, Energy(0x43b50000, 1)),
          (702, Compact(OWNER, 845, 4194578, 0x4500)),
          (702, Compact(OWNER, 272, 4194583, 0x4500))];
    rocket_leap_inner: Leap, Some((702, ForcedMoveMode::Knockback, 0x41900000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0x43c58000, 0x44db9b77, 0, 0], &[7085, 7086, 7087],
        &[Effect(22, 1, [(0x3a66, 718), (0x3733, 718), (0x3733, 718)])],
        &[(702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Point(0, 0x40000000, FLOOR)),
          (702, Compact(40000, 459, 30000, 0x3a66)),
          (702, Cooldown(0xe7626a1, 14.0)),
          (702, Energy(0x43c58000, 1)),
          (702, Compact(ENEMY, 22, 4194820, 0x3a66)),
          (702, Impact(ENEMY, 0xc306244a, 10, 1, 0))];
    rocket_leap_rim: Rim, Some((702, ForcedMoveMode::Knockback, 0x41900000, 0x40a00000)), [0, 0x40a00000, 0x40a00000],
        [0x43c58000, 0x44e3fdbb, 0, 0], &[7085, 7086, 7087],
        &[Effect(35, 1, [(0x3e00, 732), (0x3c9a, 733), (0x3c9a, 733)])],
        &[(702, Push(ENEMY, 0x41000000, [0xbf800000, FLOOR, 0])),
          (702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Point(0, 0x40a00000, FLOOR)),
          (702, Compact(40000, 459, 30000, 0x3a66)),
          (702, Cooldown(0xe7626a1, 14.0)),
          (702, Energy(0x43c58000, 1)),
          (702, Compact(ENEMY, 35, 4194822, 0x3e00)),
          (702, Impact(ENEMY, 0xc286244a, 10, 1, 0))];
    lotus_strike: Lotus, Some((702, ForcedMoveMode::Dash, 0x41800000, 0x40466666)), [0, 0x40466666, 0x40466666],
        [0x4401c000, 0x44e38cf1, 0, 0], &[7085],
        &[],
        &[(702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Point(0, 0x40c00000, FLOOR)),
          (702, Cooldown(0x73495d6f, 11.0)),
          (702, Energy(0x4401c000, 1)),
          (702, Impact(ENEMY, 0xc28d30e9, 5, 0, 0))];
    kensho_guard: Guard, None, [0, 0, 0],
        [0x43f98000, 0x44e0c013, 0, 0x43df1894], &[7085, 7086, 7087, 7088],
        &[Effect(1005, 1, [(0x4400, 782), (0x4333, 782), (0x4333, 782)]),
          Effect(1003, 1, [(0x4100, 752), (0x4033, 752), (0x4033, 752)])],
        &[(702, Compact(OWNER, 61, 100000, 0x4066)),
          (702, Target(1, u32::MAX)),
          (702, Cooldown(0x74495f02, 12.0)),
          (702, Energy(0x43f98000, 1)),
          (702, Compact(OWNER, 21, 4194579, 0x4100)),
          (702, Compact(OWNER, 1005, 4194581, 0x4400)),
          (702, Impact(ENEMY, 0xc2b9fecc, 5, 0, 0)),
          (702, FortifiedHealth(0x43df1894, 0)),
          (702, Compact(OWNER, 1003, 4194634, 0x4100))];
    empowered_lotus: Kensho, Some((713, ForcedMoveMode::Dash, 0x41800000, 0x40b00000)), [0, 0x40b00000, 0x40b00000],
        [0x43eed0a4, 0x44db1e4c, 0, 0x43df1894], &[7091, 7092],
        &[Effect(1002, 1, [(0x3ccd, 738), (0x3acd, 738), (0x3acd, 738)])],
        &[(713, Compact(OWNER, 61, 100005, 0x4066)),
          (713, Point(0, 0x40e00000, FLOOR)),
          (713, Cooldown(0x73495d6f, 11.0)),
          (713, Energy(0x43ed0000, 1)),
          (713, Compact(ENEMY, 1002, 4194822, 0x3ccd)),
          (713, Impact(ENEMY, 0xc28d30e9, 5, 0, 0)),
          (720, Energy(0x40685200, 0))];
    empowered_path: Path, Some((726, ForcedMoveMode::Dash, 0x41800000, 0x40c00000)), [0, 0, 0x40c00000],
        [0x43bf50a4, 0x44c4d532, 0, 0x43df1894], &[7093, 7094],
        &[Effect(22, 1, [(0x3a66, 742), (0x3a66, 742), (0x3a66, 742)])],
        &[(713, Point(2, 0x40c00000, FLOOR)),
          (720, Energy(0x40685200, 0)),
          (726, Compact(OWNER, 61, 100009, 0x4066)),
          (726, Cooldown(0x75496095, 55.0)),
          (726, Energy(0x43bf50a4, 1)),
          (726, Compact(ENEMY, 22, 4194820, 0x3a66)),
          (726, Impact(ENEMY, 0xc378e148, 5, 0, 0))];
    hellrazor: Hellrazor, None, [0, 0, 0],
        [0x43b30000, 0x44d982e6, 0, 0], &[7087, 7088, 7089, 7090],
        &[Effect(22, 1, [(0x3b33, 721), (0x34cd, 722), (0x34cd, 722)]),
          Effect(472, 1, [(0x429a, 770), (0x4167, 770), (0x4166, 769)]),
          Effect(474, 3, [(0x4400, 783), (0x42cd, 784), (0x42cd, 784)])],
        &[(702, Point(2, 0x41000000, FLOOR)),
          (702, Cooldown(0xee35beb6, 70.0)),
          (702, Energy(0x43b30000, 1)),
          (703, Compact(OWNER, 61, 100000, 0x4066)),
          (703, Compact(ENEMY, 22, 4194820, 0x3b33)),
          (703, Compact(ENEMY, 472, 4194822, 0x429a)),
          (703, Impact(ENEMY, 0xc316e8d3, 10, 1, 0)),
          (703, Compact(ENEMY, 474, 4194863, 0x4400))];
    netherform: Nether, Some((705, ForcedMoveMode::Dash, 0x41800000, 0x40800000)), [0, 0x40800000, 0x40800000],
        [0x43e68000, 0x44d33932, 0, 0x42c80000], &[7085, 7086, 7087, 7088, 7089],
        &[Effect(891, 1, [(0x4600, 825), (0x4566, 825), (0x4566, 825)]),
          Effect(889, 1, [(0x4500, 805), (0x4466, 805), (0x4466, 805)])],
        &[(702, Point(2, 0x40800000, FLOOR)),
          (705, Compact(OWNER, 61, 100000, 0x4066)),
          (705, Cooldown(0xae1bdb5a, 70.0)),
          (705, Energy(0x43e68000, 1)),
          (705, Compact(OWNER, 28, 4194573, 0x38cd)),
          (705, Compact(OWNER, 21, 4194579, 0x4600)),
          (705, Compact(OWNER, 891, 4194581, 0x4600)),
          (705, Impact(ENEMY, 0xc349366f, 10, 1, 0)),
          (705, FortifiedHealth(0x42c80000, 0)),
          (705, Compact(ENEMY, 889, 4194856, 0x4500))];
    kaiten: Kaiten, Some((709, ForcedMoveMode::Dash, 0x41a00000, 0x40600000)), [0, 0x40600000, 0x40600000],
        [0x43968000, 0x44e2507a, 0, 0], &[7086, 7087, 7088],
        &[Effect(28, 1, [(0x38cd, 722), (0x30ce, 722), (0x30cd, 722)]),
          Effect(502, 1, [(0x4600, 829), (0x458d, 830), (0x458d, 830)])],
        &[(702, Target(0, ENEMY)),
          (709, Compact(OWNER, 61, 100000, 0x4066)),
          (709, Cooldown(0xf3cf80c5, 9.0)),
          (709, Energy(0x43968000, 1)),
          (709, Compact(OWNER, 28, 4194573, 0x38cd)),
          (709, Compact(OWNER, 502, 4194588, 0x4600)),
          (709, Impact(ENEMY, 0xc2a0f859, 10, 1, 0))];
    kaku: Kaku, None, [0, 0, 0],
        [0x43990000, 0x44ec6000, 0, 0], &[7086],
        &[Effect(507, 1, [(0x4480, 792), (0x440d, 793), (0x440d, 793)])],
        &[(702, Target(1, u32::MAX)),
          (702, Cooldown(0xf0cf7c0c, 12.0)),
          (702, Energy(0x43990000, 1)),
          (702, Compact(OWNER, 507, 4194589, 0x4480))];
    x_retsu: Retsu, Some((711, ForcedMoveMode::Dash, 0x42a00000, 0x40000000)), [0, 0, 0x40000000],
        [0x43800000, 0x44c9c0c6, 0, 0], &[7088, 7089, 7090, 7091],
        &[Effect(502, 2, [(0x4600, 831), (0x4600, 831), (0x4600, 831)]),
          Effect(29, 1, [(0x4200, 771), (0x4200, 771), (0x4200, 771)]),
          Effect(506, 1, [(0x4200, 771), (0x4200, 771), (0x4200, 771)])],
        &[(702, Target(2, ENEMY)),
          (711, Compact(OWNER, 61, 100004, 0x4066)),
          (711, Cooldown(0xf1cf7d9f, 17.5)),
          (711, Energy(0x43800000, 1)),
          (711, Compact(OWNER, 502, 4194588, 0x4600)),
          (711, Compact(ENEMY, 29, 4194827, 0x4200)),
          (711, Impact(ENEMY, 0xc38a7cea, 5, 1, 0)),
          (711, Compact(ENEMY, 506, 4194846, 0x4200))];
    pulse: Pulse, None, [0, 0, 0],
        [0x43a10000, 0x44ec6000, 0, 0], &[7085, 7086],
        &[Effect(35, 1, [(0x3ccd, 727), (0x3a66, 726), (0x3a66, 726)]),
          Effect(545, 1, [(0x4600, 822), (0x459a, 823), (0x459a, 823)])],
        &[(702, Target(1, u32::MAX)),
          (702, Cooldown(0x16616840, 8.0)),
          (702, Energy(0x43a10000, 1)),
          (702, Compact(ENEMY, 35, 4194822, 0x3ccd)),
          (702, Compact(ENEMY, 545, 4194855, 0x4600))];
    wait_for_it: Wave, None, [0, 0, 0],
        [0x4393ce14, 0x44c38d60, 0, 0], &[7085, 7086, 7091, 7092, 7093, 7094],
        &[Effect(32, 1, [(0x3a66, 741), (0x3933, 741), (0x3933, 741)])],
        &[(702, Point(2, 0x41000000, FLOOR)),
          (704, Cooldown(0x176169d3, 60.0)),
          (704, Energy(0x43920000, 1)),
          (705, Compact(OWNER, 61, 100000, 0x4066)),
          (705, Impact(ENEMY, 0xc2eabf81, 10, 1, 0)),
          (705, Compact(ENEMY, 545, 4194855, 0x4600)),
          (720, Energy(0x40670a00, 0)),
          (725, Compact(OWNER, 61, 100009, 0x4066)),
          (725, Compact(ENEMY, 32, 4194823, 0x3a66)),
          (725, Impact(ENEMY, 0xc36abf81, 10, 1, 0)),
          (725, Compact(ENEMY, 545, 30000, 0x4600)),
          (725, Compact(ENEMY, 545, 30001, 0x4600))];
    tripwire: Stake, None, [0, 0, 0],
        [0x43d8b852, 0x44e2507a, 0, 0], &[7089, 7090, 7091],
        &[Effect(35, 1, [(0x3c00, 743), (0x3a66, 743), (0x3a66, 743)]),
          Effect(32, 1, [(0x3e00, 753), (0x3d33, 753), (0x3d33, 753)])],
        &[(702, Point(2, 0x41000000, FLOOR)),
          (702, Spawn(40000, 433, [0x41000000, RISE_FLOOR, 0])),
          (702, Cooldown(0x5f70e4bf, 0.5)),
          (702, Energy(0x43e80000, 1)),
          (715, Point(2, 0xc1000000, FLOOR)),
          (715, Spawn(40001, 433, [0xc1000000, RISE_FLOOR, 0])),
          (715, Cooldown(0x5f70e4bf, 0.5)),
          (715, Energy(0x43d68000, 1)),
          (720, Energy(0x408e1480, 0)),
          (723, Compact(OWNER, 61, 100008, 0x4066)),
          (723, Compact(ENEMY, 35, 4194822, 0x3c00)),
          (723, Compact(ENEMY, 32, 4194823, 0x3e00)),
          (723, Impact(ENEMY, 0xc2a0f859, 10, 1, 0))];
);

contacts!(rise, SoloBots,
    prime_directive: Prime, Some((709, ForcedMoveMode::Dash, 0x41800000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0, 0x44179445, 0, 0], &[7035, 7036],
        &[Effect(691, 1, [(0x3e00, 739), (0x3b33, 739), (0x3b33, 739)])],
        &[(702, Point(0, 0x41000000, 0)),
          (709, Compact(OWNER, 61, 100034, 0x4066)),
          (709, Cooldown(0xb5dc2aea, 7.5)),
          (709, Target(3, RISE_ENEMY)),
          (709, Compact(RISE_ENEMY, 691, 4195846, 0x3e00)),
          (709, Impact(RISE_ENEMY, 0xc2f9aaab, 10, 1, 0))];
    termination_protocol: Termination, None, [0, 0, 0],
        [0, 0x44360000, 0x43c80000, 0], &[7035, 7036, 7037],
        &[Effect(686, 1, [(0x4200, 762), (0x3d9a, 763), (0x3d9a, 763)])],
        &[(702, Target(2, u32::MAX)),
          (702, Compact(OWNER, 61, 30000, 0x4066)),
          (702, Compact(OWNER, 686, 30001, 0x4200)),
          (702, Cooldown(0xb3dc27c4, 75.0)),
          (702, Compact(OWNER, 687, 4194579, 0x3e00)),
          (702, Barrier(0x43c80000, 0))];
    feint_of_heart: Feint, Some((705, ForcedMoveMode::Dash, 0x41f00000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0, 0x4410cccd, 0, 0], &[7034, 7035, 7037],
        &[Effect(647, 1, [(0x4200, 765), (0x4166, 765), (0x4166, 765)]),
          Effect(641, 2, [(0x4400, 785), (0x4366, 785), (0x4366, 785)])],
        &[(702, Target(0, RISE_ENEMY)),
          (702, Secondary(0x42c80000, 1)),
          (704, Secondary(0x42c80000, 1)),
          (705, Compact(OWNER, 61, 100034, 0x4066)),
          (705, Cooldown(0xc23a943a, 8.5)),
          (705, Compact(OWNER, 647, 4194579, 0x4200)),
          (705, Secondary(0x42200000, 1)),
          (705, Impact(RISE_ENEMY, 0xc314cccd, 5, 0, 0)),
          (705, Compact(RISE_ENEMY, 641, 4195881, 0x4400)),
          (706, Secondary(0x42240000, 1)),
          (708, Secondary(0x42280000, 1)),
          (710, Secondary(0x422c0000, 1))];
    grumpy: Swipe, Some((711, ForcedMoveMode::Dash, 0x41800000, 0x40800000)), [0, 0x40800000, 0x40800000],
        [0x432e0000, 0x441bf555, 0, 0], &[7042, 7043],
        &[Effect(843, 1, [(0x3d33, 737), (0x3c33, 737), (0x3c33, 737)])],
        &[(702, Energy(0xc2700000, 0)),
          (702, Point(1, 0x40800000, 0)),
          (711, Compact(OWNER, 61, 100050, 0x4066)),
          (711, Cooldown(0xe5f6713, 11.0)),
          (711, Compact(RISE_ENEMY, 843, 4195846, 0x3d33)),
          (711, Impact(RISE_ENEMY, 0xc2d05555, 10, 1, 0))];
    grump_hangry: Hangry, Some((702, ForcedMoveMode::Dash, 0x41800000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0x43420000, 0x44360000, 0, 0], &[7034, 7035],
        &[Effect(845, 1, [(0x4500, 802), (0x448d, 803), (0x448d, 803)]),
          Effect(272, 5, [(0x4500, 802), (0x448d, 803), (0x448d, 803)])],
        &[(702, Energy(0xc2200000, 0)),
          (702, Target(2, RISE_ENEMY)),
          (702, Cooldown(0xf5f68a6, 7.0)),
          (702, Compact(OWNER, 845, 4194578, 0x4500)),
          (702, Compact(OWNER, 272, 4194583, 0x4500))];
    rocket_leap_inner: Leap, Some((702, ForcedMoveMode::Knockback, 0x41900000, 0x40000000)), [0, 0x40000000, 0x40000000],
        [0x43898000, 0x440c5555, 0, 0], &[7034, 7035, 7036],
        &[Effect(22, 1, [(0x3a66, 718), (0x3733, 718), (0x3733, 718)])],
        &[(702, Compact(OWNER, 61, 100034, 0x4066)),
          (702, Energy(0xc2e60000, 0)),
          (702, Point(0, 0x40000000, 0)),
          (702, Compact(40000, 459, 30000, 0x3a66)),
          (702, Cooldown(0xe7626a1, 14.0)),
          (702, Compact(RISE_ENEMY, 22, 4195844, 0x3a66)),
          (702, Impact(RISE_ENEMY, 0xc326aaab, 10, 1, 0))];
    rocket_leap_rim: Rim, Some((702, ForcedMoveMode::Knockback, 0x41900000, 0x40a00000)), [0, 0x40a00000, 0x40a00000],
        [0x43898000, 0x44212aab, 0, 0], &[7034, 7035, 7036],
        &[Effect(35, 1, [(0x3e00, 732), (0x3c9a, 733), (0x3c9a, 733)])],
        &[(702, Push(RISE_ENEMY, 0x41000000, [0xbf800000, RISE_FLOOR, 0])),
          (702, Compact(OWNER, 61, 100034, 0x4066)),
          (702, Energy(0xc2e60000, 0)),
          (702, Point(0, 0x40a00000, 0)),
          (702, Compact(40000, 459, 30000, 0x3a66)),
          (702, Cooldown(0xe7626a1, 14.0)),
          (702, Compact(RISE_ENEMY, 35, 4195846, 0x3e00)),
          (702, Impact(RISE_ENEMY, 0xc2a6aaab, 10, 1, 0))];
    lotus_strike: Lotus, Some((702, ForcedMoveMode::Dash, 0x41800000, 0x40466666)), [0, 0x40466666, 0x40466666],
        [0x437f0000, 0x4423dc29, 0, 0], &[7034],
        &[],
        &[(702, Compact(OWNER, 61, 100034, 0x4066)),
          (702, Energy(0xc1c80000, 0)),
          (702, Point(0, 0x40c00000, 0)),
          (702, Cooldown(0x73495d6f, 11.0)),
          (702, Impact(RISE_ENEMY, 0xc2911eb8, 5, 0, 0))];
    kensho_guard: Guard, None, [0, 0, 0],
        [0x436b0000, 0x441f6666, 0, 0x43b20000], &[7034, 7035, 7036, 7038],
        &[Effect(21, 1, [(0x4100, 752), (0x4033, 752), (0x4033, 752)]),
          Effect(1005, 1, [(0x4400, 782), (0x4333, 782), (0x4333, 782)]),
          Effect(1003, 1, [(0x4100, 752), (0x4033, 752), (0x4033, 752)])],
        &[(702, Compact(OWNER, 61, 100034, 0x4066)),
          (702, Energy(0xc2340000, 0)),
          (702, Target(1, u32::MAX)),
          (702, Cooldown(0x74495f02, 12.0)),
          (702, Compact(OWNER, 21, 4194579, 0x4100)),
          (702, Compact(OWNER, 1005, 4194581, 0x4400)),
          (702, Impact(RISE_ENEMY, 0xc2b4cccd, 5, 0, 0)),
          (702, FortifiedHealth(0x43b20000, 0)),
          (702, Compact(OWNER, 1003, 4194634, 0x4100))];
    empowered_lotus: Kensho, Some((713, ForcedMoveMode::Dash, 0x41800000, 0x40b00000)), [0, 0x40b00000, 0x40b00000],
        [0x4353deb8, 0x440e0c29, 0, 0x43b20000], &[7047, 7048],
        &[Effect(1002, 1, [(0x3ccd, 738), (0x3acd, 738), (0x3acd, 738)])],
        &[(713, Compact(OWNER, 61, 100051, 0x4066)),
          (713, Energy(0xc1c80000, 0)),
          (713, Point(0, 0x40e00000, 0)),
          (713, Cooldown(0x73495d6f, 11.0)),
          (713, Compact(RISE_ENEMY, 1002, 4195846, 0x3ccd)),
          (713, Impact(RISE_ENEMY, 0xc2911eb8, 5, 0, 0)),
          (720, Energy(0x3fef5c29, 0))];
    empowered_path: Path, Some((726, ForcedMoveMode::Dash, 0x41800000, 0x40c00000)), [0, 0, 0x40c00000],
        [0x42e9bd71, 0x43a92ccd, 0, 0x43b20000], &[7059, 7060],
        &[Effect(22, 1, [(0x3a66, 742), (0x3a66, 742), (0x3a66, 742)])],
        &[(713, Energy(0xc2f00000, 0)),
          (713, Point(2, 0x40c00000, 0)),
          (720, Energy(0x3fef5c29, 0)),
          (726, Compact(OWNER, 61, 100071, 0x4066)),
          (726, Cooldown(0x75496095, 55.0)),
          (726, Compact(RISE_ENEMY, 22, 4195844, 0x3a66)),
          (726, Impact(RISE_ENEMY, 0xc3973333, 5, 0, 0))];
    hellrazor: Hellrazor, None, [0, 0, 0],
        [0x43160000, 0x44072000, 0, 0], &[7035, 7036, 7037, 7039],
        &[Effect(22, 1, [(0x3b33, 721), (0x34cd, 722), (0x34cd, 722)]),
          Effect(472, 1, [(0x429a, 770), (0x4167, 770), (0x4166, 769)]),
          Effect(474, 3, [(0x4400, 783), (0x42cd, 784), (0x42cd, 784)])],
        &[(702, Energy(0xc28c0000, 0)),
          (702, Point(2, 0x41000000, 0)),
          (702, Cooldown(0xee35beb6, 70.0)),
          (703, Compact(OWNER, 61, 100034, 0x4066)),
          (703, Compact(RISE_ENEMY, 22, 4195844, 0x3b33)),
          (703, Compact(RISE_ENEMY, 472, 4195846, 0x429a)),
          (703, Impact(RISE_ENEMY, 0xc33b8000, 10, 1, 0)),
          (703, Compact(RISE_ENEMY, 474, 4195887, 0x4400))];
    netherform: Nether, Some((705, ForcedMoveMode::Dash, 0x41800000, 0x40800000)), [0, 0x40800000, 0x40800000],
        [0x434d0000, 0x43ef0000, 0, 0x42c80000], &[7034, 7035, 7036, 7037, 7039],
        &[Effect(21, 1, [(0x4600, 825), (0x4566, 825), (0x4566, 825)]),
          Effect(891, 1, [(0x4600, 825), (0x4566, 825), (0x4566, 825)]),
          Effect(889, 1, [(0x4500, 805), (0x4466, 805), (0x4466, 805)])],
        &[(702, Energy(0xc32f0000, 0)),
          (702, Point(2, 0x40800000, 0)),
          (705, Compact(OWNER, 61, 100034, 0x4066)),
          (705, Cooldown(0xae1bdb5a, 70.0)),
          (705, Compact(OWNER, 28, 4194573, 0x38cd)),
          (705, Compact(OWNER, 21, 4194579, 0x4600)),
          (705, Compact(OWNER, 891, 4194581, 0x4600)),
          (705, Impact(RISE_ENEMY, 0xc37a0000, 10, 1, 0)),
          (705, FortifiedHealth(0x42c80000, 0)),
          (705, Compact(RISE_ENEMY, 889, 4195880, 0x4500))];
    kaiten: Kaiten, Some((709, ForcedMoveMode::Dash, 0x41a00000, 0x40600000)), [0, 0x40600000, 0x40600000],
        [0x42fa0000, 0x441d0000, 0, 0], &[7034, 7035, 7036],
        &[Effect(28, 1, [(0x38cd, 722), (0x30ce, 722), (0x30cd, 722)]),
          Effect(502, 1, [(0x4600, 829), (0x458d, 830), (0x458d, 830)])],
        &[(702, Energy(0xc25c0000, 0)),
          (702, Target(0, RISE_ENEMY)),
          (709, Compact(OWNER, 61, 100034, 0x4066)),
          (709, Cooldown(0xf3cf80c5, 9.0)),
          (709, Compact(OWNER, 28, 4194573, 0x38cd)),
          (709, Compact(OWNER, 502, 4194588, 0x4600)),
          (709, Impact(RISE_ENEMY, 0xc2c80000, 10, 1, 0))];
    kaku: Kaku, None, [0, 0, 0],
        [0x43020000, 0x44360000, 0, 0], &[7034],
        &[Effect(507, 1, [(0x4480, 792), (0x440d, 793), (0x440d, 793)])],
        &[(702, Energy(0xc2480000, 0)),
          (702, Target(1, u32::MAX)),
          (702, Cooldown(0xf0cf7c0c, 12.0)),
          (702, Compact(OWNER, 507, 4194589, 0x4480))];
    x_retsu: Retsu, Some((711, ForcedMoveMode::Dash, 0x42a00000, 0x40000000)), [0, 0, 0x40000000],
        [0x42a00000, 0x43d1d555, 0, 0], &[7042, 7043, 7044, 7046],
        &[Effect(502, 2, [(0x4600, 831), (0x4600, 831), (0x4600, 831)]),
          Effect(29, 1, [(0x4200, 771), (0x4200, 771), (0x4200, 771)]),
          Effect(506, 1, [(0x4200, 771), (0x4200, 771), (0x4200, 771)])],
        &[(702, Energy(0xc2c80000, 0)),
          (702, Target(2, RISE_ENEMY)),
          (711, Compact(OWNER, 61, 100050, 0x4066)),
          (711, Cooldown(0xf1cf7d9f, 17.5)),
          (711, Compact(OWNER, 502, 4194588, 0x4600)),
          (711, Compact(RISE_ENEMY, 29, 4195851, 0x4200)),
          (711, Impact(RISE_ENEMY, 0xc39a2aab, 5, 1, 0)),
          (711, Compact(RISE_ENEMY, 506, 4195870, 0x4200))];
    pulse: Pulse, None, [0, 0, 0],
        [0x43020000, 0x44360000, 0, 0], &[7034, 7035],
        &[Effect(35, 1, [(0x3ccd, 727), (0x3a66, 726), (0x3a66, 726)]),
          Effect(545, 1, [(0x4600, 822), (0x459a, 823), (0x459a, 823)])],
        &[(702, Energy(0xc28c0000, 0)),
          (702, Target(1, u32::MAX)),
          (702, Cooldown(0x16616840, 8.0)),
          (702, Compact(RISE_ENEMY, 35, 4195846, 0x3ccd)),
          (702, Compact(RISE_ENEMY, 545, 4195879, 0x4600))];
    wait_for_it: Wave, None, [0, 0, 0],
        [0x42cca8f6, 0x4392d335, 0, 0], &[7034, 7036, 7057, 7058, 7060, 7061],
        &[Effect(32, 1, [(0x3a66, 741), (0x3933, 741), (0x3933, 741)])],
        &[(702, Energy(0xc2c80000, 0)),
          (702, Point(2, 0x41000000, 0)),
          (704, Cooldown(0x176169d3, 60.0)),
          (705, Compact(OWNER, 61, 100034, 0x4066)),
          (705, Impact(RISE_ENEMY, 0xc311d555, 10, 1, 0)),
          (705, Compact(RISE_ENEMY, 545, 4195879, 0x4600)),
          (720, Energy(0x40151eb8, 0)),
          (725, Compact(OWNER, 61, 100071, 0x4066)),
          (725, Compact(RISE_ENEMY, 32, 4195847, 0x3a66)),
          (725, Impact(RISE_ENEMY, 0xc391d555, 10, 1, 0)),
          (725, Compact(RISE_ENEMY, 545, 30000, 0x4600)),
          (725, Compact(RISE_ENEMY, 545, 30001, 0x4600))];
    tripwire: Stake, None, [0, 0, 0],
        [0x43075c29, 0x441d0000, 0, 0], &[7054, 7055, 7056],
        &[Effect(35, 1, [(0x3c00, 743), (0x3a66, 743), (0x3a66, 743)]),
          Effect(32, 1, [(0x3e00, 753), (0x3d33, 753), (0x3d33, 753)])],
        &[(702, Energy(0xc20c0000, 0)),
          (702, Point(2, 0x41000000, 0)),
          (702, Spawn(40000, 433, [0x41000000, RISE_FLOOR, 0])),
          (702, Cooldown(0x5f70e4bf, 0.5)),
          (715, Energy(0xc20c0000, 0)),
          (715, Point(2, 0xc1000000, 0)),
          (715, Spawn(40001, 433, [0xc1000000, RISE_FLOOR, 0])),
          (715, Cooldown(0x5f70e4bf, 0.5)),
          (720, Energy(0x40170a3d, 0)),
          (723, Compact(OWNER, 61, 100070, 0x4066)),
          (723, Compact(RISE_ENEMY, 35, 4195846, 0x3c00)),
          (723, Compact(RISE_ENEMY, 32, 4195847, 0x3e00)),
          (723, Impact(RISE_ENEMY, 0xc2c80000, 10, 1, 0))];
);
