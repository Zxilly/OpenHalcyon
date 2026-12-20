//! ARAL 08. Reissue each recorded request at its anchor. Map the victims
//! into a controlled cone or card path, retaining their type and resistance.
//! Placement between corrections is not recoverable from these packets.
use super::*;
use halcyon_protocol::{
    AttributeChange, BuffChange, BuffDefinition as Def, BuffPrefix, CancelAbilityBody, DeathBody,
    GrantAbilityBody, ImpactBody, ItemGrantBody, LevelUpBody, StopActorBody,
};
use halcyon_sim::{BasicItem, NativeItemStat};
use std::num::NonZeroU8;

type Trace = BTreeMap<usize, Message>;
const GWEN: u32 = 1503;
const SKYE: u32 = 1502;
const IDRIS: u32 = 1505;
const SPEED_LOADER: &str = halcyon_data::ModeledTalent::SpeedLoader.as_str();

fn trace() -> Trace {
    fixtures::indexed(include_str!("../../../modes/aral/fixtures/gwen.tsv"))
        .map(|(game, n, m)| {
            assert_eq!(game, 8);
            (n, m)
        })
        .collect()
}

fn speed_loader(r: &mut Room) {
    r.world
        .set_named_talent(1, Some((SPEED_LOADER, NonZeroU8::MIN)), GameData::builtin())
        .unwrap();
    r.world.entities.set_energy(0, 500.);
}

fn impact(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
}

fn marker(m: &Message, def: Def) -> Option<BuffPrefix> {
    grant(m)
        .map(|g| g.prefix)
        .filter(|p| p.definition == def.as_raw())
}

fn speed(messages: &[Message]) -> Vec<AttributeChange> {
    messages
        .iter()
        .filter_map(AttributeChange::read)
        .filter(|a| a.actor == 1500 && a.index == NativeItemStat::MoveSpeedFlat.wire_index())
        .collect()
}

fn sample_speed(f: &Trace, n: usize) -> AttributeChange {
    let mut sample = AttributeChange::read(&f[&n]).unwrap();
    assert_eq!(sample.actor, GWEN);
    sample.actor = 1500;
    sample
}

fn drain(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .collect()
}

fn reconnect(r: &mut Room, travel: BuffPrefix) {
    let scene = crate::modes::aral::opening(r, 0, Some(0));
    let controllers = scene
        .iter()
        .filter_map(grant)
        .filter(|g| {
            g.prefix.target == 1500
                && [Def::GwenBTravel, Def::GwenTravel]
                    .iter()
                    .any(|d| d.as_raw() == g.prefix.definition)
        })
        .map(|g| g.prefix)
        .collect::<Vec<_>>();
    assert_eq!(controllers, [travel]);
    let spawn = scene
        .iter()
        .filter(|m| m.is(Opcode::HeroSpawn))
        .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
        .find(|body| body.actor == 1500)
        .unwrap();
    let target = r.world.actor_move_speed_snapshot(0);
    assert!(
        (spawn.move_speed + spawn.move_speed_bonus - target.base - target.flat_bonus).abs() < 1e-5
    );
    assert!(speed(&scene).is_empty());
}

#[tokio::test]
async fn skedaddle_uses_the_persistent_travel_controller_without_repeating_flat_boosts() {
    let f = trace();
    aral(EntityTemplate::Gwen, |r, rx| {
        let mut enemy = watch_from(r, 1);
        advance(r, rx, 1);
        drain(&mut enemy);
        let mut scene = Vec::new();
        crate::modes::scene::hero_passives::aral(&r.world, r.world.entities.view(0), &mut scene);
        let mut controllers = scene
            .iter()
            .filter_map(grant)
            .filter(|b| b.prefix.definition == Def::GwenBTravel.as_raw());
        let actual = controllers.next().unwrap();
        assert!(controllers.next().is_none());
        let mut expected = grant(&f[&757]).unwrap();
        assert_eq!(
            (expected.prefix.target, expected.prefix.source),
            (GWEN, GWEN)
        );
        expected.prefix.target = 1500;
        expected.prefix.source = 1500;
        expected.prefix.instance = actual.prefix.instance;
        assert_eq!(actual.prefix, expected.prefix);
        assert_eq!(actual.extras, expected.extras);
        let reply = r.receive(0, 0, f[&4685].clone()).unwrap();
        assert_eq!(reply.len(), 5);
        assert_eq!(drain(&mut enemy), reply);
        assert_eq!(reply[0], f[&4685]);
        let verify_grant = |m: &Message, n: usize| {
            let mut sample = GrantAbilityBody::read_exact_or_padded(&f[&n].body).unwrap();
            assert_eq!(sample.actor, GWEN);
            sample.actor = 1500;
            assert_eq!(
                GrantAbilityBody::read_exact_or_padded(&m.body).unwrap(),
                sample
            );
        };
        verify_grant(&reply[1], 4686);
        let cancel = reply[2].buff_mutation().unwrap();
        let sample = f[&4687].buff_mutation().unwrap();
        assert_eq!(sample.target, GWEN);
        assert_eq!(sample.instance, grant(&f[&757]).unwrap().prefix.instance);
        assert_eq!(
            (cancel.target, cancel.instance, cancel.change),
            (1500, actual.prefix.instance, sample.change)
        );
        check_marker(&reply[3], &f[&4688], |_| 1500, 4688);
        let active = marker(&reply[3], Def::GwenTravel).unwrap();
        assert_ne!(active.instance, actual.prefix.instance);
        assert!(crate::modes::scene::hero_passives::persists_through_death(
            active
        ));
        assert_eq!(
            AttributeChange::read(&reply[4]),
            Some(sample_speed(&f, 4689))
        );
        reconnect(r, active);
        let mut sent = Vec::new();
        for n in [4773, 4850] {
            let before = advance(r, rx, TICK_HZ - 1);
            assert!(speed(&before).is_empty());
            assert!(speed(&drain(&mut enemy)).is_empty());
            let next = advance(r, rx, 1);
            assert_eq!(speed(&next), [sample_speed(&f, n)]);
            assert_eq!(speed(&drain(&mut enemy)), speed(&next));
            sent.extend(before);
            sent.extend(next);
        }
        let upgrade = r.receive(0, 0, f[&10688].clone()).unwrap();
        assert_eq!(upgrade.len(), 2);
        assert_eq!(drain(&mut enemy), upgrade);
        verify_grant(&upgrade[1], 10691);
        let later = advance(r, rx, TICK_HZ);
        assert!(speed(&later).is_empty());
        sent.extend(later);
        reconnect(r, active);
        assert!(!sent.iter().filter_map(grant).any(|b| {
            b.prefix.source == 1500
                && b.prefix.target == 1500
                && [Def::GwenBTravel, Def::GwenTravel, Def::FlatSpeedBoost]
                    .iter()
                    .any(|d| b.prefix.definition == d.as_raw())
        }));
    });
}

#[tokio::test]
async fn skedaddle_and_item_travel_lose_separate_stacks_before_the_first_hero_hit() {
    let f = trace();
    aral_with_opponent(EntityTemplate::Gwen, Some(EntityTemplate::Skye), |r, rx| {
        advance(r, rx, 1);
        let reply = r.receive(0, 0, f[&4685].clone()).unwrap();
        let travel = marker(&reply[3], Def::GwenTravel).unwrap();
        advance(r, rx, 2 * TICK_HZ);
        let (hit, at) = skye_attack(r, rx);
        let sample = impact(&f[&7444]).unwrap();
        assert_eq!((sample.target, sample.source), (GWEN, SKYE));
        assert_eq!(
            speed(&hit[..at]),
            [sample_speed(&f, 7436), sample_speed(&f, 7437)]
        );
        assert!(speed(&hit[at..]).is_empty());
        r.world.command(2, Command::Stop).unwrap();
        reconnect(r, travel);
        let after = advance(r, rx, 9 * TICK_HZ);
        let regained = speed(&after);
        let skill = regained
            .iter()
            .copied()
            .filter(|a| a.value == 0.2)
            .collect::<Vec<_>>();
        assert_eq!(skill, [9009, 9133, 9271].map(|n| sample_speed(&f, n)));
        let item = regained
            .iter()
            .copied()
            .filter(|a| a.value != 0.2)
            .collect::<Vec<_>>();
        assert_eq!(item, [9346, 9471, 9618].map(|n| sample_speed(&f, n)));
    });
}

fn skye_attack(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>) -> (Vec<Message>, usize) {
    r.world.command(2, Command::Attack(1)).unwrap();
    (0..2 * TICK_HZ)
        .find_map(|_| {
            let batch = advance(r, rx, 1);
            let at = batch.iter().position(|m| {
                impact(m).is_some_and(|i| i.source == 1501 && i.target == 1500 && i.operand < 0.)
            })?;
            Some((batch, at))
        })
        .expect("Skye attack")
}

#[tokio::test]
async fn skedaddle_and_item_travel_both_recover_on_a_fallen_hero_before_respawn() {
    let f = trace();
    aral_with_opponent(EntityTemplate::Gwen, Some(EntityTemplate::Skye), |r, rx| {
        let mut enemy = watch_from(r, 1);
        // Choose the two observed phases, three tenths of a second apart.
        r.world.tick += TICK_HZ / 2 + 5;
        advance(r, rx, 1);
        let reply = r.receive(0, 0, f[&4685].clone()).unwrap();
        let travel = marker(&reply[3], Def::GwenTravel).unwrap();
        advance(r, rx, 2 * TICK_HZ);
        r.world.entities.set_hp(0, 1.);
        let (hit, _) = skye_attack(r, rx);
        let mut original = DeathBody::read_body(&f[&29978].body).unwrap();
        assert_eq!((original.victim, original.source), (GWEN, SKYE));
        original.victim = 1500;
        original.source = 1501;
        let death = hit.iter().find(|m| m.is(Opcode::ActorDeath)).unwrap();
        assert_eq!(DeathBody::read_body(&death.body).unwrap(), original);
        assert_eq!(r.world.entities.hp(0), 0.);
        drain(&mut enemy);
        let records = advance(r, rx, 8 * TICK_HZ);
        assert_eq!(r.world.entities.hp(0), 0.);
        let expected = [30936, 30998, 31050, 31088, 31160, 31197].map(|n| sample_speed(&f, n));
        assert_eq!(speed(&records), expected);
        assert_eq!(speed(&drain(&mut enemy)), expected);
        reconnect(r, travel);
        assert!(!records.iter().any(|m| cancels(m, travel.instance)));
        let due = r.world.entities.respawn_tick(0);
        let later = advance(r, rx, due - r.world.tick + 1);
        assert!(r.world.entities.hp(0) > 0.);
        assert!(speed(&later).is_empty());
        reconnect(r, travel);
    });
}

#[tokio::test]
async fn skedaddle_and_item_travel_ignore_lane_minion_hits() {
    let f = trace();
    for (template, n) in [
        (EntityTemplate::RangedMinion, 10932),
        (EntityTemplate::LeadMinion, 10933),
    ] {
        aral(EntityTemplate::Gwen, |r, rx| {
            r.world.tick = 15 * TICK_HZ - 1;
            advance(r, rx, 1);
            r.receive(0, 0, f[&4685].clone()).unwrap();
            advance(r, rx, 3 * TICK_HZ);
            let index = r
                .world
                .entities
                .iter()
                .position(|e| e.team == 1 && e.type_id == template.as_raw())
                .unwrap();
            let minion = r.world.entities[index].id;
            let pos = Position { x: 0.5, y: 4. };
            r.world.entities.set_position(index, pos);
            r.world.entities.set_order(index, Command::Attack(1));
            declare_victim(r, index, 52);
            let before = r.world.actor_move_speed_snapshot(0).flat_bonus;
            let batch = advance(r, rx, 2 * TICK_HZ);
            let reference = impact(&f[&n]).unwrap();
            assert_eq!(reference.target, GWEN);
            assert!(batch.iter().filter_map(impact).any(|hit| hit.source
                == u32::from(wire_id(minion))
                && hit.target == 1500
                && hit.operand < 0.
                && hit.word == reference.word));
            assert!(speed(&batch).is_empty());
            assert_eq!(r.world.actor_move_speed_snapshot(0).flat_bonus, before);
        });
    }
}

fn check_marker(actual: &Message, sample: &Message, map: impl Fn(u32) -> u32, n: usize) {
    let got = grant(actual).unwrap_or_else(|| panic!("#{n}: {actual:?}"));
    let mut expected = grant(sample).unwrap();
    expected.prefix.source = map(expected.prefix.source);
    expected.prefix.target = map(expected.prefix.target);
    expected.prefix.instance = got.prefix.instance;
    assert_eq!(actual.opcode, sample.opcode, "#{n}");
    assert_eq!(got.prefix, expected.prefix, "#{n}");
    assert_eq!(got.extras, expected.extras, "#{n}");
    // The recording has the transport's 16-to-22 byte padding. Local
    // grants may still be compact until the frame is encoded.
    assert_eq!(expected.suffix, &[0; 6], "#{n}");
    assert!(
        got.suffix.is_empty() || got.suffix == expected.suffix,
        "#{n}"
    );
}

fn check_play(sent: &[Message], f: &Trace, play: usize) {
    let mut original = PlayPointAbilityBody::read_exact_or_padded(&f[&play].body).unwrap();
    original.actor = 1500;
    let at = sent
        .iter()
        .position(|m| m.is(Opcode::PlayPointAbility))
        .unwrap_or_else(|| panic!("#{play}: {sent:?}"));
    let actual = PlayPointAbilityBody::read_exact_or_padded(&sent[at].body).unwrap();
    assert_eq!(
        (actual.actor, actual.selector),
        (original.actor, original.selector),
        "#{play}"
    );
    near(actual.coordinates, original.coordinates);
    let anchor = PositionBody::read_body(&sent[at + 1].body).unwrap();
    let mut expected = PositionBody::read_body(&f[&(play + 1)].body).unwrap();
    expected.actor = 1500;
    assert_eq!(anchor, expected, "#{play}");
    check_marker(&sent[at + 2], &f[&(play + 2)], |_| 1500, play + 2);
    let stop = f[&(play - 1)].is(Opcode::StopActor);
    let offset = 1 + usize::from(stop);
    if stop {
        let mut expected = StopActorBody::read_exact_or_padded(&f[&(play - 1)].body).unwrap();
        expected.actor = 1500;
        let actual = StopActorBody::read_exact_or_padded(&sent[at - 1].body).unwrap();
        assert!(sent[at - 1].is(Opcode::StopActor));
        assert_eq!((actual.actor, actual.flag), (expected.actor, expected.flag));
        near(actual.values, expected.values);
    }
    let mut cost = ResourceChange::read(&f[&(play - offset)]).unwrap();
    cost.actor = 1500;
    assert_eq!(
        ResourceChange::read(&sent[at - offset]),
        Some(cost),
        "#{play}"
    );
    assert_eq!(
        sent.iter()
            .filter_map(ResourceChange::read)
            .filter(|c| c.actor == 1500 && c.resource() == cost.resource() && c.value < 0.)
            .count(),
        1,
        "#{play}"
    );
}

fn relevant(m: &Message) -> bool {
    if let Some(hit) = impact(m) {
        return hit.source == 1500 && hit.operand < 0.;
    }
    let Some(g) = grant(m) else { return false };
    let p = g.prefix;
    (p.target == 1500 || p.source == 1500)
        && [
            Def::RevealToBestowersTeam,
            Def::TurretAttackableTarget,
            Def::GwenSlow,
            Def::GloballyVisibleTrueSight,
            Def::ShowGloballyVisible,
            Def::Slow,
            Def::Stunned,
        ]
        .iter()
        .any(|d| d.as_raw() == p.definition)
}

fn check_hits(sent: &[Message], f: &Trace, play: usize, ids: &BTreeMap<u32, u32>) -> usize {
    let map = |id: u32| ids[&id];
    let actual = sent.iter().filter(|m| relevant(m)).collect::<Vec<_>>();
    let expected = f
        .range(play + 3..)
        .take_while(|(_, m)| !m.is(Opcode::RequestPointAbility))
        .filter(|(_, m)| {
            // #18956 and #19129 are following ordinary attacks used
            // only to reconstruct 6424's HP before the next cone.
            impact(m).is_some_and(|hit| hit.source == GWEN && matches!(hit.word, 74 | 66))
                || grant(m).is_some_and(|a| {
                    let p = a.prefix;
                    ids.contains_key(&p.source)
                        && ids.contains_key(&p.target)
                        && (p.target != p.source)
                })
        })
        .collect::<Vec<_>>();
    assert_eq!(
        actual.len(),
        expected.len(),
        "#{play}: {actual:?} vs {expected:?}"
    );
    let mut count = 0;
    for ((&n, sample), got) in expected.into_iter().zip(actual) {
        if let Some(mut expected) = impact(sample) {
            let hit = impact(got).unwrap_or_else(|| panic!("#{n}: {got:?}"));
            expected.source = map(expected.source);
            expected.target = map(expected.target);
            assert!(
                (hit.operand - expected.operand).abs() < 0.0001,
                "#{n}: {hit:?} vs {expected:?}"
            );
            expected.operand = hit.operand;
            assert_eq!(hit, expected, "#{n}");
            count += 1;
        } else {
            check_marker(got, sample, map, n);
        }
    }
    count
}

fn request(f: &Trace, play: usize) -> &Message {
    let mut requests = f
        .range(..play)
        .rev()
        .take_while(|(_, m)| !m.is(Opcode::PlayPointAbility))
        .filter(|(_, m)| m.is(Opcode::RequestPointAbility));
    let (_, latest) = requests.next().unwrap();
    let Some((_, first)) = requests.next() else {
        return latest;
    };
    // #41515 and #41516 carry the same selector and frame timestamp.
    // The first belongs to Gwen, the other to Blackfeather (#41523).
    let point = |m: &Message| RequestPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
    let aim = |n: usize| PlayPointAbilityBody::read_exact_or_padded(&f[&n].body).unwrap();
    assert_eq!(play, 41518);
    assert_eq!(point(first).coordinates, aim(play).coordinates);
    assert_eq!(point(latest).coordinates, aim(41523).coordinates);
    assert_eq!(aim(41523).actor, 1501);
    first
}

fn victims(f: &Trace, play: usize) -> Vec<u32> {
    f.range(play + 3..)
        .take_while(|(_, m)| !m.is(Opcode::RequestPointAbility))
        .filter_map(|(_, m)| impact(m))
        .filter(|p| p.source == GWEN && p.word == 74)
        .map(|p| p.target)
        .collect()
}

fn build(r: &mut Room, f: &Trace, play: usize, opponent: u32) {
    let mut ranks = [0; 3];
    let mut level = 4;
    let mut cp = 0.;
    for (_, m) in f.range(..play) {
        if m.is(Opcode::GrantAbility) {
            let g = GrantAbilityBody::read_exact_or_padded(&m.body).unwrap();
            assert_eq!(g.actor, GWEN);
            ranks[g.operand as usize - 1] += 1;
        }
        if m.is(Opcode::LevelUp) {
            let g = LevelUpBody::read_exact_or_padded(&m.body).unwrap();
            if g.actor == opponent {
                level += g.operand as u8;
            }
        }
        if let Some(a) = AttributeChange::read(m)
            && (a.actor, a.index, a.layer) == (GWEN, NativeItemStat::CrystalPower.wire_index(), 1)
        {
            cp += a.value;
        }
    }
    for (_, m) in f.range(..play).filter(|(_, m)| m.is(Opcode::ItemGrant)) {
        let item = ItemGrantBody::read_exact_or_padded(&m.body).unwrap();
        let index = match item.actor {
            GWEN => 0,
            actor if actor == opponent => 1,
            _ => continue,
        };
        let home = r.world.entities.position(index + 2);
        r.world.entities.set_position(index, home);
        r.world.entities.set_gold(index, 20_000);
        let actor = r.world.entities[index].id;
        r.world
            .purchase(actor, BasicItem::from_template(item.item).unwrap())
            .unwrap();
    }
    r.world.entities.set_level(0, 4);
    for lv in 4..level {
        let xp = r.world.native_xp_required(lv).unwrap();
        r.world.award_mode_pace(0, xp);
    }
    assert_eq!(r.world.entities.level(1), level);
    r.world.entities.set_ability_ranks(0, ranks);
    r.world.entities[0].item_stats.crystal = cp;
    speed_loader(r);
}

fn place_victims(r: &mut Room, f: &Trace, play: usize, targets: &[u32]) -> BTreeMap<u32, u32> {
    let p = PositionBody::read_body(&f[&(play + 1)].body).unwrap();
    let origin = Position { x: p.x, y: p.y };
    let aim = PlayPointAbilityBody::read_exact_or_padded(&f[&play].body).unwrap();
    let [x, _, y] = aim.coordinates;
    let (dx, dy) = (x - p.x, y - p.y);
    let length = dx.hypot(dy);
    r.world.entities.set_position(0, origin);
    let mut minions = r
        .world
        .entities
        .iter()
        .enumerate()
        .filter(|(_, e)| e.kind == Kind::Minion && e.team == 1)
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    // 6424 is the fourth unit of its wave, a ranged minion.
    if play == 19256 {
        minions.retain(|&i| r.world.entities[i].type_id == EntityTemplate::RangedMinion.as_raw());
    }
    let mut minions = minions.into_iter();
    let mut ids = BTreeMap::from([(GWEN, 1500)]);
    let home = r.world.entities.position(3);
    r.world.entities.set_position(1, home);
    for (offset, &id) in targets.iter().enumerate() {
        let index = match id {
            SKYE | IDRIS => 1,
            2001 | 2003..=2007 => {
                let local = id + 8;
                for i in 0..r.world.entities.len() {
                    let e = &r.world.entities[i];
                    if e.team == 1 && e.kind == Kind::Tower && u32::from(wire_id(e.id)) > local {
                        r.world.entities.set_hp(i, 0.);
                    }
                }
                let i = r
                    .world
                    .entities
                    .iter()
                    .position(|e| u32::from(wire_id(e.id)) == local)
                    .unwrap();
                declare_victim(
                    r,
                    i,
                    r.world.aral_structure_slot(r.world.entities[i].id).unwrap(),
                );
                i
            }
            _ => {
                let i = minions.next().unwrap();
                declare_victim(r, i, 52 + offset as u8);
                if id == 6424 && play == 19256 {
                    let remaining = [17576, 17577, 18956, 19129]
                        .iter()
                        .fold(r.world.entities.max_hp(i), |hp, n| {
                            hp + impact(&f[n]).unwrap().operand
                        });
                    assert!((remaining - 31.9).abs() < 0.001);
                    r.world.entities.set_hp(i, remaining);
                }
                i
            }
        };
        ids.insert(id, wire_id(r.world.entities[index].id).into());
        let d = (5. + offset as f32) / length;
        r.world.entities.set_position(
            index,
            Position {
                x: p.x + dx * d,
                y: p.y + dy * d,
            },
        );
        r.world.entities.set_order(index, Command::Stop);
    }
    ids
}

#[tokio::test]
async fn buckshot_replays_all_twenty_five_cones_and_forty_nine_damage_pairs() {
    let f = trace();
    let talent = grant(&f[&3711]).unwrap();
    assert_eq!((talent.prefix.target, talent.prefix.source), (GWEN, GWEN));
    assert_eq!(
        Some(talent.prefix.definition),
        halcyon_data::talent_buff_definition(SPEED_LOADER)
    );
    assert_eq!(talent.extras.unwrap().words[2], 1);
    let mut count = (0, 0);
    for (&play, m) in &f {
        if !m.is(Opcode::PlayPointAbility) {
            continue;
        }
        let aim = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
        if (aim.actor, aim.selector) != (GWEN, 1) {
            continue;
        }
        let targets = victims(&f, play);
        let (opponent, hero) = if targets.contains(&IDRIS) {
            (IDRIS, EntityTemplate::Idris)
        } else {
            (SKYE, EntityTemplate::Skye)
        };
        let mut pairs = 0;
        aral_with_opponent(EntityTemplate::Gwen, Some(hero), |r, rx| {
            build(r, &f, play, opponent);
            r.world.tick = 15 * TICK_HZ - 1;
            advance(r, rx, 3 * TICK_HZ + 1);
            if f[&(play - 1)].is(Opcode::StopActor) {
                let origin = PositionBody::read_body(&f[&(play + 1)].body).unwrap();
                let aim = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
                let [x, _, y] = aim.coordinates;
                r.world.entities.set_position(
                    0,
                    Position {
                        x: origin.x,
                        y: origin.y,
                    },
                );
                r.world
                    .command(1, Command::MoveTo(Position { x, y }))
                    .unwrap();
                advance(r, rx, 2);
                assert!(
                    r.world.entities.movement_step(0, r.world.tick).is_some(),
                    "#{play}"
                );
            }
            let ids = place_victims(r, &f, play, &targets);
            let request = request(&f, play);
            r.receive(0, 0, request.clone()).unwrap();
            let mut sent = advance(r, rx, 1);
            assert!(
                sent.iter().any(|m| m.is(Opcode::PlayPointAbility)),
                "#{play}: {sent:?}"
            );
            sent.extend(advance(r, rx, 4));
            assert!(
                !sent
                    .iter()
                    .any(|m| impact(m).is_some_and(|h| h.source == 1500)),
                "#{play}"
            );
            sent.extend(advance(r, rx, 1));
            check_play(&sent, &f, play);
            pairs = check_hits(&sent, &f, play, &ids);
            if play == 38217 {
                use halcyon_protocol::ModifyCooldownBody;
                let mut cd = ModifyCooldownBody::read_exact_or_padded(&f[&38254].body).unwrap();
                cd.owner = 1500;
                assert_eq!(
                    sent.iter()
                        .filter(|m| m.is(Opcode::ModifyCooldown)
                            && ModifyCooldownBody::read_exact_or_padded(&m.body).ok() == Some(cd))
                        .count(),
                    1
                );
                let pfx = sent
                    .iter()
                    .filter(|m| marker(m, Def::ItemClockworkShowPfx).is_some())
                    .collect::<Vec<_>>();
                assert_eq!(pfx.len(), 1);
                check_marker(pfx[0], &f[&38264], |_| 1500, 38264);
            }
            if play == 19256 {
                let mut death = DeathBody::read_body(&f[&19340].body).unwrap();
                death.source = 1500;
                death.victim = ids[&death.victim];
                let deaths: Vec<_> = sent
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.is(Opcode::ActorDeath))
                    .map(|(i, m)| (i, DeathBody::read_body(&m.body).unwrap()))
                    .collect();
                let [(at, got)] = deaths.as_slice() else {
                    panic!("{deaths:?}")
                };
                assert_eq!(*got, death);
                assert!(*at > sent.iter().rposition(relevant).unwrap());
            }
        });
        count.0 += 1;
        count.1 += pairs;
    }
    assert_eq!(count, (25, 98));
}

fn shot(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>, actor: u32) -> (BuffPrefix, Vec<Message>) {
    let i = (actor - 1) as usize;
    r.world.entities.set_ability_ranks(i, [3, 1, 1]);
    r.world.entities.set_energy(i, 500.);
    r.world.entities.set_position(i, Position { x: 0., y: 4. });
    r.world.practice_reset_cooldowns(actor).unwrap();
    r.world
        .command(
            actor,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 4., y: 4. }),
            },
        )
        .unwrap();
    let sent = advance(r, rx, 9);
    let grants = sent
        .iter()
        .filter_map(|m| marker(m, Def::GwenSlow))
        .filter(|p| p.target == 1501)
        .collect::<Vec<_>>();
    assert_eq!(grants.len(), 1, "{sent:?}");
    (grants[0], sent)
}

fn cancels(m: &Message, id: u32) -> bool {
    m.buff_mutation()
        .is_some_and(|b| b.instance == id && b.change == BuffChange::Cancel)
}

#[tokio::test]
async fn buckshot_replaces_an_active_instance_and_waterwall_removes_only_the_latest() {
    aral_with_opponent(
        EntityTemplate::Gwen,
        Some(EntityTemplate::Lorelai),
        |r, rx| {
            let (first, _) = shot(r, rx, 1);
            let (second, sent) = shot(r, rx, 1);
            assert_ne!(first.instance, second.instance);
            assert!(!sent.iter().any(|m| cancels(m, first.instance)));
            let reconnect = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            for def in [
                Def::GwenSlow,
                Def::GloballyVisibleTrueSight,
                Def::ShowGloballyVisible,
            ] {
                let live = reconnect
                    .iter()
                    .filter_map(|m| marker(m, def))
                    .collect::<Vec<_>>();
                assert_eq!(live.len(), 1, "{def:?}");
                assert_eq!((live[0].target, live[0].source), (1501, 1500));
                assert_ne!(live[0].instance, first.instance);
            }
            cleanse_with_waterwall(r, rx, second);
        },
    );
}

#[tokio::test]
async fn buckshot_replaces_another_source_and_expires_without_a_cancel() {
    aral(EntityTemplate::Gwen, |r, rx| {
        let (first, _) = shot(r, rx, 1);
        declare_victim(r, 2, 18);
        let (next, sent) = shot(r, rx, 3);
        assert_eq!(next.source, 1502);
        let cancel = sent
            .iter()
            .position(|m| cancels(m, first.instance))
            .unwrap();
        let grant = sent
            .iter()
            .position(|m| marker(m, Def::GwenSlow) == Some(next))
            .unwrap();
        assert!(cancel < grant);
        let live = |r: &Room| {
            r.ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0)
                .iter()
                .filter_map(|m| marker(m, Def::GwenSlow))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            live(r).iter().map(|b| b.instance).collect::<Vec<_>>(),
            [next.instance]
        );
        let after = advance(r, rx, 2 * TICK_HZ);
        assert!(live(r).is_empty());
        assert!(!after.iter().any(|m| cancels(m, next.instance)));
    });
}

fn card(m: &Message) -> Option<ProjectileFire<'_, 8, 2>> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FireDirected(p))
            if p.operand == halcyon_sim::ProjectileDefinition::GwenAcesHigh as u16 =>
        {
            Some(p)
        }
        _ => None,
    }
}

fn check_interrupt(sent: &[Message], f: &Trace, actor: u32, end: usize) {
    let start = sent
        .iter()
        .position(|m| marker(m, Def::Stunned).is_some_and(|b| b.target == actor))
        .expect("missing Aces High stun");
    // ARAL 08 #21338–60. Neither the correction nor the cancellations
    // may slip past the terminal 0410. Idris bought Sprint Boots at #3014.
    let mut position = PositionBody::read_body(&f[&21339].body).unwrap();
    position.actor = actor;
    assert!(sent[start + 1].is(Opcode::MoveToCorrection));
    assert_eq!(
        PositionBody::read_body(&sent[start + 1].body).unwrap(),
        position
    );
    let cancels = &sent[start + 2..end];
    assert_eq!(cancels.len(), 20, "{cancels:?}");
    for (message, (&n, sample)) in cancels.iter().zip(f.range(21340..=21359)) {
        let mut expected = CancelAbilityBody::read_exact_or_padded(&sample.body).unwrap();
        assert_eq!(expected.actor, IDRIS);
        expected.actor = actor;
        assert!(message.is(Opcode::CancelAbility), "#{n}: {message:?}");
        assert_eq!(
            CancelAbilityBody::read_exact_or_padded(&message.body).unwrap(),
            expected,
            "#{n}"
        );
    }
}

fn check_payment(sent: &[Message], f: &Trace, actor: u32, missing_hp: f32) {
    // #21284 and #21291..93 share a receive time. The same stamina
    // pulse #21313 precedes the actual hit one 100 ms step later.
    // Align the full payment batch with the hit in this room.
    let contact = sent
        .iter()
        .position(relevant)
        .expect("missing card contact");
    assert_eq!(f[&21284], f[&21313]);
    let [stamina, hp, gold, xp] = [21284, 21291, 21292, 21293].map(|i| {
        let mut change = ResourceChange::read(&f[&i]).unwrap();
        assert_eq!(change.actor, IDRIS);
        change.actor = actor;
        change
    });
    let changes = |slice: &[Message]| {
        slice
            .iter()
            .filter_map(ResourceChange::read)
            .filter(|change| change.actor == actor)
            .collect::<Vec<_>>()
    };
    if missing_hp >= hp.value {
        assert_eq!(changes(&sent[..contact]), [stamina, hp, gold, xp]);
        assert!(changes(&sent[contact..]).is_empty());
    } else {
        // In this controlled variant the hit creates the deficit.
        assert_eq!(changes(&sent[..contact]), [stamina, gold, xp]);
        let last = sent.iter().rposition(relevant).unwrap();
        assert_eq!(changes(&sent[last + 1..]), [hp]);
    }
}

#[tokio::test]
async fn aces_high_stops_on_the_first_enemy_hero() {
    for missing_hp in [50., 1., 0.] {
        replay_card(21162, 21230, Some(missing_hp));
    }
}

#[tokio::test]
async fn aces_high_does_not_stop_or_stun_on_the_crystal() {
    replay_card(42237, 42298, None);
}

fn replay_card(play: usize, fire: usize, idris_deficit: Option<f32>) {
    let target = if idris_deficit.is_some() { IDRIS } else { 2001 };
    let f = trace();
    aral_with_opponent(
        EntityTemplate::Gwen,
        Some(EntityTemplate::Idris),
        |r, rx| {
            build(r, &f, play, IDRIS);
            let ids = place_victims(r, &f, play, &[target]);
            if let Some(missing_hp) = idris_deficit {
                let at = PositionBody::read_body(&f[&21339].body).unwrap();
                r.world
                    .entities
                    .set_position(1, Position { x: at.x, y: at.y });
                r.world
                    .entities
                    .set_hp(1, r.world.entities.max_hp(1) - missing_hp);
            }
            let request = request(&f, play);
            let mut reconnecting = watch_from(r, 2);
            r.receive(0, 0, request.clone()).unwrap();
            let mut sent = advance(r, rx, 1);
            check_play(&sent, &f, play);
            sent.extend(advance(r, rx, 8));
            assert!(!sent.iter().any(|m| card(m).is_some()));
            sent.extend(advance(r, rx, 1));
            let actual = sent
                .iter()
                .find_map(card)
                .unwrap_or_else(|| panic!("#{fire}: {sent:?}"));
            let original = card(&f[&fire]).unwrap();
            assert_eq!(actual.profile_word, original.profile_word);
            assert_eq!(actual.slots, [16, 16]);
            assert_eq!(original.slots, [19, 19]);
            assert!(actual.padding.iter().all(|&byte| byte == 0));
            assert!(original.padding.iter().all(|&byte| byte == 0));
            // Ground height is interpolated on the local navigation mesh.
            // #42298 differs by 0.00016 m. Aim is independent of height.
            for (i, (value, expected)) in actual.values.into_iter().zip(original.values).enumerate()
            {
                let tolerance = if i == 1 { 0.001 } else { 0.00001 };
                assert!(
                    (value - expected).abs() < tolerance,
                    "#{fire}: {actual:?} vs {original:?}"
                );
            }
            let projectile = actual.projectile;
            let first_view: Vec<_> = std::iter::from_fn(|| reconnecting.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect();
            assert_eq!(
                first_view.iter().find_map(card).unwrap().projectile,
                projectile
            );
            // The replacement connection has the same declarations but
            // never received this shot. It must not detonate an old ID.
            r.seats[2].peers[1].as_mut().unwrap().generation += 1;
            sent.extend(advance(r, rx, TICK_HZ / 2 - 1));
            let landing = advance(r, rx, 1);
            if let Some(missing_hp) = idris_deficit {
                check_payment(&landing, &f, ids[&IDRIS], missing_hp);
            }
            sent.extend(landing);
            sent.extend(advance(r, rx, TICK_HZ / 2));
            assert!(
                !std::iter::from_fn(|| reconnecting.try_recv().ok())
                    .flat_map(Delivery::into_records)
                    .any(|m| end(&m, projectile).is_some())
            );
            check_play(&sent, &f, play);
            assert_eq!(sent.iter().filter_map(card).count(), 1);
            assert_eq!(check_hits(&sent, &f, play, &ids), 2);
            let ends = sent
                .iter()
                .enumerate()
                .filter_map(|(i, m)| end(m, projectile).map(|hit| (i, hit)))
                .collect::<Vec<_>>();
            if target == IDRIS {
                let [(at, (pos, flag))] = ends.as_slice() else {
                    panic!("{ends:?}")
                };
                let (expected, mode) = end(&f[&21360], original.projectile).unwrap();
                assert!(*at > sent.iter().rposition(relevant).unwrap());
                check_interrupt(&sent, &f, ids[&IDRIS], *at);
                assert_eq!(*flag, mode);
                assert!((pos[1] - expected[1]).abs() < 0.0001);
                // Only a single stop was observed. It lies within the card's
                // hit radius of the 18 m/s centerline after five 100 ms steps.
                assert!(
                    (pos[0] - expected[0]).hypot(pos[2] - expected[2]) < 0.9,
                    "{pos:?} {expected:?}"
                );
            } else {
                assert!(ends.is_empty());
            }
        },
    );
}

#[tokio::test]
async fn aces_high_passes_a_minion_and_stuns_the_first_hero_even_if_spawned_later() {
    aral(EntityTemplate::Gwen, |r, rx| {
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 3 * TICK_HZ + 1);
        speed_loader(r);
        r.world.entities.set_ability_ranks(0, [3, 2, 1]);
        r.world.entities[0].item_stats.crystal = 75.;
        let minion = r
            .world
            .entities
            .iter()
            .position(|e| e.team == 1 && e.kind == Kind::Minion)
            .unwrap();
        declare_victim(r, minion, 52);
        declare_victim(r, 3, 19);
        for (i, x) in [(0, 0.), (1, 8.3), (3, 7.7), (minion, 3.)] {
            r.world.entities.set_position(i, Position { x, y: 4. });
            r.world.entities.set_order(i, Command::Stop);
        }
        r.world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Point(Position { x: 12., y: 4. }),
                },
            )
            .unwrap();
        let victim = u32::from(wire_id(r.world.entities[minion].id));
        let sent = advance(r, rx, TICK_HZ * 2);
        let hits = sent
            .iter()
            .filter_map(impact)
            .filter(|h| h.source == 1500 && h.operand < 0.)
            .map(|h| h.target)
            .collect::<Vec<_>>();
        assert_eq!(hits, [victim, victim, 1503, 1503]);
        let stunned = sent
            .iter()
            .filter_map(|m| marker(m, Def::Stunned))
            .map(|p| p.target)
            .collect::<Vec<_>>();
        assert_eq!(stunned, [1503]);
    });
}
