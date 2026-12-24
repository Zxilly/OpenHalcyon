//! Independent ARAL 01, 07 and 08 records. Only remap the combatants,
//! generated child slots and effect instances in the local control room.
use super::*;
use halcyon_protocol::{
    AttributeChange, BuffDefinition, GrantAbilityBody, ImpactBody, LevelUpBody, ModifyCooldownBody,
    PlayTargetAbilityBody,
};
use halcyon_sim::{BasicItem, NativeItemStat};
use std::num::NonZeroU8;

mod attacks;
mod perk;

type Samples = BTreeMap<usize, Message>;

fn samples(game: u8) -> Samples {
    fixtures::indexed(include_str!("../../../modes/aral/fixtures/ylva_fang.tsv"))
        .filter(|(n, ..)| *n == game)
        .map(|(_, n, m)| (n, m))
        .collect()
}

fn mines(game: u8) -> Samples {
    fixtures::indexed(include_str!("../../../modes/aral/fixtures/ylva_mine.tsv"))
        .filter(|(n, ..)| *n == game)
        .map(|(_, n, m)| (n, m))
        .collect()
}

fn marker(m: &Message, def: BuffDefinition) -> Option<halcyon_protocol::BuffPrefix> {
    grant(m)
        .map(|b| b.prefix)
        .filter(|b| b.definition == def.as_raw())
}

fn check_mine_seek(r: &Room, seat: usize, actor: u32, declaration: &[Message], present: bool) {
    use crate::transport::recording::{is_recordable_message, keyframe::Snapshot};
    let relevant = |m: &Message| {
        spawn(m).is_some_and(|b| b.actor == actor)
            || grant(m).is_some_and(|b| b.prefix.target == actor)
            || AttributeChange::read(m).is_some_and(|a| a.actor == actor)
            || (m.is(Opcode::ModifyVisibility)
                && halcyon_protocol::VisibilityBody::read_body(&m.body)
                    .is_ok_and(|row| row.actor == actor))
    };
    let rows = |batch: &[Message]| {
        batch
            .iter()
            .filter(|m| relevant(m))
            .cloned()
            .collect::<Vec<_>>()
    };
    let expected = rows(declaration);
    assert_eq!(
        expected.iter().filter_map(spawn).count(),
        usize::from(present)
    );
    assert!(expected.iter().cloned().all(is_recordable_message));
    let seek = Snapshot::capture(r, seat, r.world.tick).render_observed(&expected);
    let restored = rows(&seek);
    assert_eq!(restored.len(), expected.len());
    for message in expected {
        assert!(
            restored.contains(&message),
            "missing mine record {message:?}"
        );
    }
}

#[test]
fn ylva_thirteen_recorded_triggers_keep_independent_control_and_impact_passes() {
    use BuffDefinition as B;
    let mut counts = [0; 6];
    for game in [1, 7, 8] {
        let f = mines(game);
        let mut armed = BTreeMap::new();
        let mut roots = Vec::new();
        let mut impacts = Vec::new();
        let mut fired = Vec::new();
        for (&n, m) in &f {
            if let Some(g) = marker(m, B::YlvaTrapArmed) {
                armed.insert(g.target, g.instance);
            }
            if let Some(p) = play(m) {
                assert_eq!((p.selector, p.target), (1, u32::MAX));
                for k in [n - 4, n - 3] {
                    let mutation = f[&k].buff_mutation().unwrap();
                    assert!(f[&k].is(Opcode::CancelBuff));
                    assert_eq!(
                        (mutation.target, mutation.instance),
                        (p.actor, armed[&p.actor])
                    );
                }
                let first = marker(&f[&(n - 2)], B::Untargetable).unwrap();
                let second = marker(&f[&(n - 1)], B::Untargetable).unwrap();
                assert_ne!(first.instance, second.instance);
                assert_eq!((first.target, second.target), (p.actor, p.actor));
                let reveal = marker(&f[&(n + 1)], B::Revealed).unwrap();
                assert_eq!((reveal.target, reveal.source), (p.actor, p.actor));
                fired.push(p.actor);
                counts[0] += 1;
            }
            if let Some(g) = marker(m, B::YlvaMineRoot) {
                assert!(impacts.is_empty());
                roots.push(g.target);
                counts[1] += 1;
            }
            if let Some(g) = marker(m, B::YlvaMineImpact) {
                impacts.push(g.target);
                counts[2] += 1;
            }
            if marker(m, B::YlvaMineRootFeedback).is_some() {
                assert!(f[&(n - 1)].is(Opcode::MoveToCorrection));
                counts[3] += 1;
            }
            if let Some(g) = marker(m, B::YlvaTrapAftermath).filter(|b| b.target == b.source) {
                assert_eq!(g.source, fired.remove(0));
                assert_eq!((g.target, g.duration()), (g.source, 5.));
                assert_eq!(roots, impacts);
                roots.clear();
                impacts.clear();
                counts[4] += 1;
            }
            if let Some(hit) = impact(m).filter(|h| h.operand < 0.) {
                assert_eq!((hit.word, hit.byte), (1034, 1));
                counts[5] += 1;
            }
        }
        assert!(fired.is_empty());
    }
    assert_eq!(counts, [13, 43, 43, 25, 13, 37]);
}

fn point(m: &Message) -> Position {
    assert!(m.is(Opcode::MoveToCorrection));
    let p = PositionBody::read_body(&m.body).unwrap();
    Position { x: p.x, y: p.y }
}

fn play(m: &Message) -> Option<PlayTargetAbilityBody> {
    m.is(Opcode::PlayTargetAbility)
        .then(|| PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap())
}

fn impact(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
}

fn timer(m: &Message) -> ModifyCooldownBody {
    assert!(m.is(Opcode::ModifyCooldown), "{m:?}");
    ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap()
}

fn check_grant(m: &Message, original: &Message, target: u32, source: u32) -> u32 {
    let actual = grant(m).unwrap_or_else(|| panic!("expected {original:?}, got {m:?}"));
    let mut expected = grant(original).unwrap().prefix;
    expected.target = target;
    expected.source = source;
    expected.instance = actual.prefix.instance;
    assert_eq!(actual.prefix, expected);
    assert_eq!(actual.extras, grant(original).unwrap().extras);
    expected.instance
}

fn check_attribute(m: &Message, original: &Message, actor: u32) {
    let mut expected = AttributeChange::read(original).unwrap();
    expected.actor = actor;
    let actual =
        AttributeChange::read(m).unwrap_or_else(|| panic!("missing {expected:?} in {m:?}"));
    assert_eq!(actual, expected);
}

#[test]
fn ylva_all_fangs_follow_the_recorded_rank_and_pre_adrenaline_attack_speed() {
    let mut counts = (0, 0, 0, 0);
    for game in [1, 7, 8] {
        let f = samples(game);
        let mut level = 4;
        let mut rank = 0;
        let mut bonus = 0.;
        let mut pending = 0;
        let mut expected_births = 0;
        let mut landing = [0.; 3];
        for (&n, m) in &f {
            if m.is(Opcode::LevelUp) {
                level += LevelUpBody::read_exact_or_padded(&m.body).unwrap().operand;
            } else if m.is(Opcode::GrantAbility)
                && GrantAbilityBody::read_exact_or_padded(&m.body)
                    .unwrap()
                    .operand
                    == 2
            {
                rank += 1;
            } else if let Some(change) = AttributeChange::read(m) {
                if change.index == NativeItemStat::AttackSpeed.wire_index() {
                    bonus += change.value;
                }
            } else if let Some(p) = play(m) {
                if p.selector == 2 {
                    counts.0 += 1;
                    let origin = point(&f[&(n + 1)]);
                    landing = [
                        origin.x,
                        f32::from_bits(EntitySpawnBody::ARAL_FIELD_HEIGHT_BITS),
                        origin.y,
                    ];
                    expected_births = if game == 7 { 1 } else { 2 };
                } else {
                    assert_eq!(p.selector, 4);
                    pending += 1;
                    counts.1 += 1;
                    let mine = spawn(&f[&(n + 1)]).unwrap();
                    assert_eq!(
                        mine.template,
                        u32::from(Child::YlvaShatteredFangTrap.as_raw())
                    );
                    // Child spawn uses the full walk mesh, while 0403 uses
                    // lane elevation. X and Z agree even on the ramps.
                    assert_eq!(
                        (mine.position[0], mine.position[2]),
                        (landing[0], landing[2])
                    );
                    assert_eq!(
                        grant(&f[&(n + 2)]).unwrap().prefix.definition,
                        BuffDefinition::YlvaTrap.as_raw()
                    );
                    assert_eq!(
                        grant(&f[&(n + 3)]).unwrap().prefix.definition,
                        BuffDefinition::YlvaTrapArming.as_raw()
                    );
                    assert_eq!(AttributeChange::read(&f[&(n + 4)]).unwrap().value, 60.);
                }
            } else if let Some(dash) = m.forced_move() {
                counts.2 += 1;
                let origin = point(&f[&(n + 1)]);
                let distance = (landing[0] - dash.destination[0])
                    .hypot(landing[2] - dash.destination[2])
                    .hypot(dash.destination[1]);
                assert!((distance / dash.speed - 0.3).abs() < 0.0001);
                assert_eq!((landing[0], landing[2]), (origin.x, origin.y));
                landing = dash.destination;
            } else if grant(m)
                .is_some_and(|b| b.prefix.definition == BuffDefinition::YlvaBAdrenaline.as_raw())
            {
                assert_eq!(pending, expected_births);
                pending = 0;
                let delta = AttributeChange::read(&f[&(n + 1)]).unwrap();
                assert!((delta.value - (0.35 + 0.05 * rank as f32)).abs() < 0.00001);
                let timer = timer(&f[&(n + 2)]);
                assert_eq!(timer.key, crate::abilities::cooldowns::SHARED_ATTACK_KEY);
                let speed = 1. + (level - 1) as f32 * 0.033 + bonus;
                assert!(
                    (timer.value * speed - 0.35).abs() < 0.00001,
                    "{game} #{n}: {timer:?} {speed}"
                );
                counts.3 += 1;
            }
        }
    }
    assert_eq!(counts, (35, 55, 33, 35));
}

fn equip(r: &mut Room, game: u8, level: u8) {
    let home = r.world.entities.position(2);
    r.world.entities.set_position(0, home);
    r.world.entities.set_gold(0, 20_000);
    let (items, rank, talent) = match game {
        7 => ([BasicItem::HeavyPrism, BasicItem::EclipsePrism], 1, 1),
        8 => ([BasicItem::SixSins, BasicItem::WeaponBlade], 3, 1),
        _ => ([BasicItem::HeavySteel, BasicItem::WeaponBlade], 2, 5),
    };
    for item in items {
        r.world.purchase(1, item).unwrap();
    }
    if game == 1 {
        r.world.purchase(1, BasicItem::BlazingSalvo).unwrap();
    }
    r.world.entities.set_level(0, level);
    r.world.entities.set_ability_ranks(0, [1, rank, 0]);
    r.world
        .set_named_talent(
            1,
            Some(("Talent_Ylva_TalentC", NonZeroU8::new(talent).unwrap())),
            GameData::builtin(),
        )
        .unwrap();
}

fn cast(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    target: usize,
    f: &Samples,
    at: usize,
    anchor: usize,
) -> Vec<Message> {
    let pos = point(&f[&anchor]);
    r.world.entities.set_position(0, point(&f[&(at + 1)]));
    r.world.entities.set_position(2, pos);
    r.world.entities.set_position(target, pos);
    let victim = u32::from(wire_id(r.world.entities[target].id));
    if target != 1 {
        declare_victim(r, target, 57);
    }
    let request = RequestTargetAbilityBody {
        target: victim,
        selector: play(&f[&at]).unwrap().selector,
    }
    .encode_padded();
    assert!(r.receive(0, 0, request).unwrap().is_empty());
    assert!(r.seats[0].native_abilities.catalog_cast.is_some());
    let mut sent = Vec::new();
    for _ in 0..12 {
        r.world.entities.set_order(target, Command::Stop);
        r.world.entities.set_position(target, pos);
        sent.extend(advance(r, rx, 1));
        if sent
            .iter()
            .any(|m| impact(m).is_some_and(|h| h.source == 1500 && h.target == victim))
        {
            break;
        }
    }
    let index = sent
        .iter()
        .position(|m| play(m).is_some_and(|p| p.actor == 1500 && p.selector == 2))
        .unwrap_or_else(|| panic!("#{at}: missing play in {sent:?}"));
    assert_eq!(
        sent.iter()
            .filter(|m| play(m).is_some_and(|p| p.actor == 1500 && p.selector == 2))
            .count(),
        1
    );
    assert_eq!(point(&sent[index + 1]), point(&f[&(at + 1)]));
    check_grant(&sent[index + 2], &f[&(at + 2)], 1500, 1500);
    let offset = if target == 1 {
        check_grant(&sent[index + 3], &f[&(at + 3)], 1500, 1500);
        4
    } else {
        3
    };
    let dash = sent
        .iter()
        .position(|m| m.forced_move().is_some_and(|d| d.actor == 1500));
    if let Some(expected) = f.get(&(at + offset)).and_then(Message::forced_move) {
        let at = dash.expect("missing Crimson Fang dash");
        let actual = sent[at].forced_move().unwrap();
        near(actual.destination, expected.destination);
        assert!(
            (actual.speed - expected.speed).abs() < 0.001,
            "{actual:?} vs {expected:?}"
        );
        assert_eq!(point(&sent[at + 1]), point(&sent[index + 1]));
    } else {
        assert!(dash.is_none());
    }
    sent
}

fn check_birth(sent: &[Message], f: &Samples, at: usize) -> u32 {
    let mut expected = play(&f[&at]).unwrap();
    expected.actor = 1500;
    assert_eq!(play(&sent[0]), Some(expected));
    let actual = spawn(&sent[1]).unwrap();
    let original = spawn(&f[&(at + 1)]).unwrap();
    assert_eq!(actual.template, original.template);
    near(actual.position, original.position);
    near(actual.forward, original.forward);
    check_grant(&sent[2], &f[&(at + 2)], actual.actor, 1500);
    check_grant(&sent[3], &f[&(at + 3)], actual.actor, 1500);
    check_attribute(&sent[4], &f[&(at + 4)], actual.actor);
    actual.actor
}

fn check_recovery(sent: &[Message], f: &Samples, at: usize) {
    check_grant(&sent[0], &f[&at], 1500, 1500);
    check_attribute(&sent[1], &f[&(at + 1)], 1500);
    let mut expected = timer(&f[&(at + 2)]);
    expected.owner = 1500;
    let actual = timer(&sent[2]);
    assert!(
        (actual.value - expected.value).abs() < 0.00001,
        "{actual:?} vs {expected:?}"
    );
    expected.value = actual.value;
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn ylva_minion_fangs_split_power_and_run_each_talent_at_the_landing() {
    for (game, level, anchor, release, first, end) in [
        (7, 4, 3272, 3323, 3394, 4028),
        (8, 4, 5947, 6149, 6236, 6852),
        (8, 6, 25091, 25126, 25147, 0),
    ] {
        let f = samples(game);
        aral(EntityTemplate::Ylva, |r, rx| {
            equip(r, game, level);
            r.world.tick = 15 * TICK_HZ - 1;
            advance(r, rx, 1);
            let i = r
                .world
                .entities
                .iter()
                .position(|e| e.kind == Kind::Minion && e.team == 1)
                .unwrap();
            r.world.entities.set_max_hp(i, 3000.);
            r.world.entities.set_hp(i, 3000.);
            let victim = u32::from(wire_id(r.world.entities[i].id));
            let baseline = r.world.hero_stat_layers(0).attack_speed_bonus;
            let sent = cast(r, rx, i, &f, release, anchor);
            let start = sent
                .iter()
                .position(|m| play(m).is_some_and(|p| p.selector == 4))
                .unwrap_or_else(|| panic!("missing Shattered Fang in {sent:?}"));
            let parts = if game == 7 { 1 } else { 2 };
            let mut mines = Vec::new();
            for k in 0..parts {
                let offset = k * 6;
                mines.push(check_birth(&sent[start + offset..], &f, first + offset));
                let actual = impact(&sent[start + offset + 5])
                    .unwrap_or_else(|| panic!("missing hit in {:?}", &sent[start..]));
                let mut expected = impact(&f[&(first + offset + 5)]).unwrap();
                expected.source = 1500;
                expected.target = victim;
                assert_eq!(actual, expected);
            }
            mines.dedup();
            assert_eq!(mines.len(), parts);
            check_recovery(&sent[start + 6 * parts..], &f, first + 6 * parts);
            let resumed = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            assert!(
                !resumed
                    .iter()
                    .any(|m| play(m).is_some_and(|p| p.selector == 4))
            );
            assert_eq!(
                resumed
                    .iter()
                    .filter_map(spawn)
                    .filter(|s| mines.contains(&s.actor))
                    .count(),
                parts
            );
            let mut observer = Vec::new();
            r.ability_wire
                .resume_children(&r.world, &r.scene_views[0], None, &mut observer);
            for actor in mines {
                check_mine_seek(r, 0, actor, &resumed, true);
                check_mine_seek(r, 0, actor, &observer, true);
            }
            let adrenaline =
                |m: &Message| marker(m, BuffDefinition::YlvaBAdrenaline).map(|b| b.instance);
            let live = sent.iter().find_map(adrenaline).unwrap();
            let bonus = AttributeChange::read(&f[&(first + 6 * parts + 1)]).unwrap();
            for opening in late_openings(r) {
                assert_eq!(
                    opening.iter().filter_map(adrenaline).collect::<Vec<_>>(),
                    [live]
                );
                let spawn = opening_hero(&opening, 1500);
                assert_eq!(spawn.attack_speed_bonus, baseline + bonus.value);
                assert!(
                    !opening
                        .iter()
                        .filter_map(AttributeChange::read)
                        .any(|c| c.actor == 1500 && c.index == bonus.index)
                );
            }
            if end != 0 {
                let expired = advance(r, rx, 3 * TICK_HZ + 2);
                let change = expired
                    .iter()
                    .find(|m| {
                        AttributeChange::read(m).is_some_and(|c| {
                            c.actor == 1500 && c.index == NativeItemStat::AttackSpeed.wire_index()
                        })
                    })
                    .unwrap();
                check_attribute(change, &f[&end], 1500);
            }
        });
    }
}

#[tokio::test]
async fn ylva_hero_fangs_reveal_once_before_the_first_hit() {
    let f = samples(8);
    aral_with_opponent(EntityTemplate::Ylva, Some(EntityTemplate::Skye), |r, rx| {
        equip(r, 8, 4);
        let sent = cast(r, rx, 1, &f, 8229, 8145);
        let at = sent
            .iter()
            .position(|m| play(m).is_some_and(|p| p.selector == 4))
            .unwrap();
        let first = check_birth(&sent[at..], &f, 8284);
        check_grant(&sent[at + 5], &f[&8289], 1500, 1501);
        check_grant(&sent[at + 6], &f[&8290], 1501, 1500);
        let second = check_birth(&sent[at + 8..], &f, 8292);
        assert_ne!(first, second);
        for offset in [7, 13] {
            let actual = impact(&sent[at + offset]).unwrap();
            let expected = impact(&f[&(8284 + offset)]).unwrap();
            assert_eq!(
                (
                    actual.target,
                    actual.source,
                    actual.word,
                    actual.byte,
                    actual.flag
                ),
                (1501, 1500, expected.word, expected.byte, expected.flag)
            );
        }
        check_recovery(&sent[at + 14..], &f, 8298);
    });
}

fn destroyed(m: &Message, actor: u32) -> bool {
    m.is(Opcode::DestroyEntity) && m.body.starts_with(&actor.to_be_bytes())
}

#[tokio::test]
async fn ylva_sixtieth_drain_uses_owner_aftermath_and_removes_on_the_next_update() {
    use BuffDefinition as B;
    let f = mines(8);
    let fang = samples(7);
    aral(EntityTemplate::Ylva, |r, rx| {
        equip(r, 7, 4);
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 1);
        let i = r
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Minion && e.team == 1)
            .unwrap();
        r.world.entities.set_max_hp(i, 3000.);
        r.world.entities.set_hp(i, 3000.);
        let sent = cast(r, rx, i, &fang, 3323, 3272);
        let born = r.world.tick;
        let actor = sent
            .iter()
            .filter_map(spawn)
            .find(|b| b.template == u32::from(Child::YlvaShatteredFangTrap.as_raw()))
            .unwrap()
            .actor;
        r.world.entities.set_position(1, Position { x: 20., y: 4. });
        let armed = advance(r, rx, 2 * TICK_HZ + 1)
            .iter()
            .filter_map(|m| marker(m, B::YlvaTrapArmed))
            .find(|b| b.target == actor)
            .unwrap();
        r.world.tick = born + 60 * TICK_HZ - 1;
        let end = advance(r, rx, 1);
        let at = end
            .iter()
            .position(|m| ResourceChange::read(m).is_some_and(|r| r.actor == actor))
            .unwrap();
        let mut expected = ResourceChange::read(&f[&31242]).unwrap();
        expected.actor = actor;
        assert_eq!(ResourceChange::read(&end[at]), Some(expected));
        let cancel = end[at + 1].buff_mutation().unwrap();
        assert_eq!((cancel.target, cancel.instance), (actor, armed.instance));
        check_grant(&end[at + 2], &f[&31244], actor, 1500);
        assert_eq!(end[at + 3], Message::actor_death(actor, u32::MAX));
        check_grant(&end[at + 4], &f[&31252], actor, actor);
        assert!(end[at + 5].is(Opcode::ActorDead));
        assert!(!end.iter().any(|m| destroyed(m, actor)));
        let after = advance(r, rx, TICK_HZ / 10);
        assert_eq!(after.iter().filter(|m| destroyed(m, actor)).count(), 1);
    });
}

#[tokio::test]
async fn ylva_rank_five_shattered_fang_scales_both_schools_and_keeps_item_attack_speed() {
    let gear = samples(1);
    let stationary = samples(7);
    aral(EntityTemplate::Ylva, |r, rx| {
        equip(r, 1, 5);
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 1);
        let i = r
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Minion && e.team == 1)
            .unwrap();
        r.world.entities.set_max_hp(i, 3000.);
        r.world.entities.set_hp(i, 3000.);
        // The original victim moved during travel. Use 07's stationary
        // minion geometry to test 01's damage, gear and recovery separately.
        let sent = cast(r, rx, i, &stationary, 3323, 3272);
        let hits = sent
            .iter()
            .filter_map(impact)
            .filter(|hit| hit.source == 1500 && hit.operand < 0.)
            .collect::<Vec<_>>();
        assert_eq!(hits.len(), 2);
        for (hit, n) in hits.into_iter().zip([18303, 18310]) {
            let expected = impact(&gear[&n]).unwrap();
            assert_eq!((hit.word, hit.byte), (expected.word, expected.byte));
            assert!(
                (hit.operand - expected.operand).abs() < 0.0001,
                "{hit:?} vs {expected:?}"
            );
        }
        let at = sent
            .iter()
            .position(|m| marker(m, BuffDefinition::YlvaBAdrenaline).is_some())
            .unwrap();
        check_recovery(&sent[at..], &gear, 18312);
    });
}

#[tokio::test]
async fn ylva_new_fang_retires_one_older_talent_mine_per_cast() {
    let f = samples(8);
    let child_actors = |sent: &[Message]| {
        sent.iter()
            .filter_map(spawn)
            .filter(|s| s.template == u32::from(Child::YlvaShatteredFangTrap.as_raw()))
            .map(|s| s.actor)
            .collect::<Vec<_>>()
    };
    let original = child_actors(&[f[&6237].clone(), f[&6243].clone()]);
    assert!(destroyed(&f[&8324], original[0]));
    assert!(destroyed(&f[&9842], original[1]));
    aral(EntityTemplate::Ylva, |r, rx| {
        equip(r, 8, 4);
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 1);
        let i = r
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Minion && e.team == 1)
            .unwrap();
        r.world.entities.set_max_hp(i, 30_000.);
        r.world.entities.set_hp(i, 30_000.);
        let first = child_actors(&cast(r, rx, i, &f, 6149, 5947));
        assert_eq!(first.len(), 2);
        for (k, old) in first.iter().enumerate() {
            advance(r, rx, 12 * TICK_HZ);
            let sent = cast(r, rx, i, &f, 25126, 25091);
            assert_eq!(child_actors(&sent).len(), 2);
            let removed = sent
                .iter()
                .filter(|m| m.is(Opcode::DestroyEntity))
                .collect::<Vec<_>>();
            assert_eq!(
                sent.iter().filter(|m| destroyed(m, *old)).count(),
                1,
                "round {k}, birth order {first:?}, removals {removed:?}"
            );
            assert!(
                !sent
                    .iter()
                    .any(|m| m.buff_mutation().is_some_and(|b| b.target == *old))
            );
            let snapshot = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            let live = child_actors(&snapshot);
            assert_eq!(live.len(), 3 + k);
            assert!(!live.contains(old));
            assert_eq!(live.contains(&first[1]), k == 0);
        }
    });
}

#[test]
fn ylva_observer_and_player_group_every_fang_around_only_its_own_hits() {
    use halcyon_sim::HeroAbilityEvent;
    let mut count = 0;
    for game in [1, 7, 8] {
        let f = samples(game);
        let mut last = None;
        for (&n, m) in &f {
            if play(m).is_some_and(|p| p.selector == 2) {
                last = Some(n);
            }
            let Some(g) = marker(m, BuffDefinition::YlvaBAdrenaline) else {
                continue;
            };
            let release = last.take().unwrap();
            let p = play(&f[&release]).unwrap();
            let event = HeroAbilityEvent::YlvaFangRecovery {
                source: p.actor - u32::from(wire_id(0)),
                target: p.target - u32::from(wire_id(0)),
                attack_speed: AttributeChange::read(&f[&(n + 1)]).unwrap().value,
                seconds: timer(&f[&(n + 2)]).value,
            };
            assert_eq!(p.actor, g.target);
            let events = [event.into()];
            let first = f
                .range(release..n)
                .find(|(_, m)| play(m).is_some_and(|p| p.selector == 4))
                .unwrap()
                .0;
            let original = f
                .range(*first..=n + 2)
                .map(|(_, m)| m.clone())
                .collect::<Vec<_>>();
            let mut launch = Vec::new();
            let mut impacts = Vec::new();
            let mut sight = Vec::new();
            for m in &original {
                if impact(m).is_some() {
                    impacts.push(m.clone());
                } else if marker(m, BuffDefinition::RevealToBestowersTeam).is_some() {
                    sight.push(m.clone());
                } else {
                    launch.push(m.clone());
                }
            }
            // Put #42348 and its heal in the same flushed batch as the
            // later landing. Both hits are from 1503 to 1502.
            let prior = if game == 1 && release == 42336 {
                vec![f[&42348].clone(), f[&42349].clone()]
            } else {
                Vec::new()
            };
            let expected = [prior.clone(), original].concat();
            let mut observer = [
                prior.clone(),
                launch.clone(),
                impacts.clone(),
                sight.clone(),
            ]
            .concat();
            crate::abilities::hero_wire::ylva::place_fangs(&events, None, &mut observer);
            assert_eq!(observer, expected, "observer {game} #{n}");
            let mut player = [sight, prior, impacts].concat();
            crate::abilities::hero_wire::ylva::place_fangs(&events, Some(&mut launch), &mut player);
            assert!(launch.is_empty());
            assert_eq!(player, expected, "player {game} #{n}");
            count += 1;
        }
    }
    assert_eq!(count, 35);
}

fn trigger(sent: &[Message], actor: u32, f: &Samples, at: usize) {
    use BuffDefinition as B;
    let armed = sent
        .iter()
        .find_map(|m| marker(m, B::YlvaTrapArmed).filter(|b| b.target == actor))
        .expect("missing arming transition");
    let n = sent
        .iter()
        .position(|m| play(m).is_some_and(|p| p.actor == actor))
        .unwrap_or_else(|| panic!("missing fuse for {actor}"));
    for m in &sent[n - 4..n - 2] {
        assert!(m.is(Opcode::CancelBuff));
        let c = m.buff_mutation().unwrap();
        assert_eq!((c.target, c.instance), (actor, armed.instance));
    }
    let a = check_grant(&sent[n - 2], &f[&(at - 2)], actor, 1500);
    let b = check_grant(&sent[n - 1], &f[&(at - 1)], actor, 1500);
    assert_ne!(a, b);
    let mut expected = play(&f[&at]).unwrap();
    expected.actor = actor;
    assert_eq!(play(&sent[n]), Some(expected));
    check_grant(&sent[n + 1], &f[&(at + 1)], actor, actor);
    assert!(!sent.iter().any(|m| destroyed(m, actor)));
}

#[tokio::test]
async fn ylva_overlapping_mines_keep_distinct_actors_and_only_anchor_the_first_root() {
    use BuffDefinition as B;
    let fang = samples(8);
    let f = mines(8);
    aral_with_opponent(EntityTemplate::Ylva, Some(EntityTemplate::Skye), |r, rx| {
        equip(r, 8, 4);
        r.world.entities.set_max_hp(1, 5000.);
        r.world.entities.set_hp(1, 5000.);
        let sent = cast(r, rx, 1, &fang, 8229, 8145);
        let mines: Vec<_> = sent
            .iter()
            .filter_map(spawn)
            .filter(|b| b.template == u32::from(Child::YlvaShatteredFangTrap.as_raw()))
            .map(|b| b.actor)
            .collect();
        assert_eq!(mines.len(), 2);
        let pos = point(&fang[&8145]);
        let mut fuse = Vec::new();
        for _ in 0..2 * TICK_HZ + 4 {
            r.world.entities.set_position(1, pos);
            fuse.extend(advance(r, rx, 1));
            if fuse
                .iter()
                .any(|m| play(m).is_some_and(|p| mines.contains(&p.actor)))
            {
                break;
            }
        }
        trigger(&fuse, mines[0], &f, 8670);
        trigger(&fuse, mines[1], &f, 8676);
        let resumed = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        for actor in &mines {
            assert_eq!(
                resumed
                    .iter()
                    .filter_map(|m| marker(m, B::Untargetable))
                    .filter(|b| b.target == *actor && b.duration() == -1.)
                    .count(),
                2
            );
            assert!(
                !resumed
                    .iter()
                    .any(|m| play(m).is_some_and(|p| p.actor == *actor))
            );
            assert!(
                !resumed
                    .iter()
                    .any(|m| marker(m, B::YlvaTrapArmed).is_some_and(|b| b.target == *actor))
            );
        }
        let delay = 7 * TICK_HZ / 10;
        let early = advance(r, rx, delay - 1);
        assert!(!early.iter().any(|m| marker(m, B::YlvaMineImpact).is_some()));
        let blast = advance(r, rx, 1);
        let at = blast
            .iter()
            .position(|m| marker(m, B::YlvaMineRoot).is_some_and(|b| b.target == 1501))
            .unwrap_or_else(|| panic!("missing blast: {blast:?}"));
        let first = check_grant(&blast[at], &f[&8857], 1501, 1500);
        assert!(blast[at + 1].is(Opcode::MoveToCorrection));
        check_grant(&blast[at + 2], &f[&8859], 1500, 1500);
        // The fixture also covers a camera and a turret. The control
        // room has neither in range, so project the same two hero contacts.
        let mut cursor = at;
        for (k, (hit, tail)) in [(8864, 8866), (8873, 8875)].into_iter().enumerate() {
            let n = blast[cursor..]
                .iter()
                .position(|m| marker(m, B::YlvaMineImpact).is_some_and(|b| b.target == 1501))
                .map(|i| i + cursor)
                .unwrap();
            check_grant(&blast[n], &f[&(hit - 2)], 1501, 1500);
            check_grant(&blast[n + 1], &f[&(hit - 1)], 1501, 1500);
            let actual = impact(&blast[n + 2]).unwrap();
            let expected = impact(&f[&hit]).unwrap();
            assert_eq!(
                (
                    actual.target,
                    actual.source,
                    actual.word,
                    actual.byte,
                    actual.flag
                ),
                (1501, 1500, expected.word, expected.byte, expected.flag)
            );
            let end = blast[n + 3..]
                .iter()
                .position(|m| marker(m, B::YlvaTrapAftermath).is_some())
                .map(|i| i + n + 3)
                .unwrap();
            check_grant(&blast[end], &f[&tail], mines[k], mines[k]);
            cursor = end + 1;
            if k == 0 {
                let second = check_grant(&blast[cursor], &f[&8868], 1501, 1500);
                assert_ne!(first, second);
                assert!(marker(&blast[cursor + 1], B::YlvaMineImpact).is_some());
            }
        }
        assert_eq!(
            blast
                .iter()
                .filter_map(|m| marker(m, B::YlvaMineRootFeedback))
                .count(),
            1
        );
        let live = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        assert_eq!(
            live.iter()
                .filter_map(|m| marker(m, B::YlvaTrapAftermath))
                .count(),
            2
        );
        assert_eq!(
            live.iter()
                .filter_map(|m| marker(m, B::YlvaMineRoot))
                .map(|b| b.instance)
                .collect::<Vec<_>>(),
            [first]
        );
        let tail = advance(r, rx, 5 * TICK_HZ - 1);
        assert!(
            !tail
                .iter()
                .any(|m| mines.iter().any(|actor| destroyed(m, *actor)))
        );
        let end = advance(r, rx, 1);
        for actor in mines {
            assert_eq!(end.iter().filter(|m| destroyed(m, actor)).count(), 1);
        }
    });
}

#[tokio::test]
async fn ylva_binding_mine_rechecks_victims_after_the_fuse_and_hits_three_minions() {
    use BuffDefinition as B;
    let f = mines(7);
    aral(EntityTemplate::Ylva, |r, rx| {
        equip(r, 7, 9);
        r.world.entities[0].item_stats.crystal = 170.;
        r.world.entities.set_ability_ranks(0, [3, 4, 1]);
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 3 * TICK_HZ + 1);
        let mut indices: Vec<_> = r
            .world
            .entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == Kind::Minion && e.team == 1)
            .map(|(i, _)| i)
            .take(3)
            .collect();
        assert_eq!(indices.len(), 3);
        indices.sort_by_key(|&i| std::cmp::Reverse(r.world.entities[i].id));
        let aim = PlayPointAbilityBody::read_exact_or_padded(&f[&49346].body).unwrap();
        let origin = point(&f[&49347]);
        let center = Position {
            x: aim.coordinates[0],
            y: aim.coordinates[2],
        };
        r.world.entities.set_position(0, origin);
        r.world.entities.set_position(1, center);
        r.world.entities.set_position(2, center);
        let req = RequestPointAbilityBody {
            coordinates: aim.coordinates,
            selector: aim.selector,
        }
        .encode_padded();
        assert_eq!(r.receive(0, 0, req.clone()).unwrap(), [req]);
        let mut sent = Vec::new();
        let mut mine = None;
        for _ in 0..4 * TICK_HZ {
            r.world.entities.set_position(1, center);
            let tick = advance(r, rx, 1);
            if mine.is_none() {
                mine = tick
                    .iter()
                    .filter_map(spawn)
                    .find(|s| s.template == u32::from(Child::YlvaTrap.as_raw()))
                    .map(|s| s.actor);
            }
            let triggered = tick
                .iter()
                .filter_map(play)
                .any(|p| Some(p.actor) == mine && p.selector == 1);
            sent.extend(tick);
            if triggered {
                break;
            }
        }
        assert!(
            sent.iter()
                .filter_map(play)
                .any(|p| Some(p.actor) == mine && p.selector == 1),
            "mine {mine:?}, running {:?}, markers {:?}, plays {:?}",
            r.world.active_combat_children().collect::<Vec<_>>(),
            sent.iter()
                .filter_map(grant)
                .map(|b| (b.prefix.target, b.prefix.definition))
                .collect::<Vec<_>>(),
            sent.iter().filter_map(play).collect::<Vec<_>>()
        );
        let n = sent
            .iter()
            .position(|m| {
                spawn(m).is_some_and(|s| s.template == u32::from(Child::YlvaTrap.as_raw()))
            })
            .expect("missing binding mine");
        let actor = spawn(&sent[n]).unwrap().actor;
        let play_at = sent
            .iter()
            .position(|m| m.is(Opcode::PlayPointAbility))
            .unwrap();
        assert_eq!(point(&sent[play_at + 1]), origin);
        near(
            spawn(&sent[n]).unwrap().position,
            spawn(&f[&49348]).unwrap().position,
        );
        check_grant(&sent[n + 1], &f[&49349], actor, 1500);
        check_grant(&sent[n + 2], &f[&49350], actor, 1500);
        check_attribute(&sent[n + 3], &f[&49351], actor);
        trigger(&sent, actor, &f, 49954);
        let drain = ResourceChange::read(&f[&49925]).unwrap();
        assert_eq!(
            sent.iter()
                .filter_map(ResourceChange::read)
                .filter(|c| c.actor == actor && c.value == drain.value && c.index == drain.index)
                .count(),
            2
        );
        r.world.entities.set_position(1, Position { x: 0., y: 4. });
        for (k, &i) in indices.iter().enumerate() {
            r.world.entities.set_max_hp(i, 3000.);
            r.world.entities.set_hp(i, 3000.);
            declare_victim(r, i, 57 + k as u8);
        }
        let mut blast = Vec::new();
        for _ in 0..7 * TICK_HZ / 10 {
            for (k, &i) in indices.iter().enumerate() {
                r.world
                    .entities
                    .set_position(i, point(&f[&(50143 + 3 * k)]));
                r.world.entities.set_order(i, Command::Stop);
            }
            blast = advance(r, rx, 1);
        }
        let at = blast
            .iter()
            .position(|m| marker(m, B::YlvaMineRoot).is_some())
            .unwrap_or_else(|| panic!("missing mine roots: {blast:?}"));
        for (k, &i) in indices.iter().enumerate() {
            let victim = u32::from(wire_id(r.world.entities[i].id));
            check_grant(&blast[at + 3 * k], &f[&(50142 + 3 * k)], victim, 1500);
            assert_eq!(point(&blast[at + 3 * k + 1]), point(&f[&(50143 + 3 * k)]));
            check_grant(&blast[at + 3 * k + 2], &f[&(50144 + 3 * k)], 1500, 1500);
            check_grant(&blast[at + 9 + 2 * k], &f[&(50151 + 2 * k)], victim, 1500);
            let mut expected = impact(&f[&(50152 + 2 * k)]).unwrap();
            expected.source = 1500;
            expected.target = victim;
            assert_eq!(impact(&blast[at + 10 + 2 * k]), Some(expected));
        }
        check_grant(&blast[at + 15], &f[&50157], actor, actor);
    });
}
