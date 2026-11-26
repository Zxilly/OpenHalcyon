#![allow(
    unexpected_cfgs,
    reason = "the offline diagnostic optionally links an instrumented simulator"
)]

mod alpha_skill_dispatch;
mod match_trace;

use halcyon_data::items::StoreSettings;
use halcyon_data::{EntityTemplate, GameData};
use halcyon_sim::{
    AbilitySlot, BasicItem, BlitzTalentSlot, CastTarget, CombatEvent, Command, Event, ItemEvent,
    Kind, LifecycleEvent, Position, TICK_HZ, World,
};
use std::collections::BTreeSet;
use std::env;
use std::fs;

#[derive(Clone, Copy, Debug, PartialEq)]
struct CampMember {
    template: u16,
    anchor: Position,
    ordinal: usize,
    spawn: Position,
}

#[derive(Clone, Copy)]
enum Target {
    Enemy(u16),
    Neutral(CampMember),
}

enum Input<'a> {
    Move(Position),
    MoveAlly(Position, usize),
    AttackActor(Target, usize),
    CastActorA(Target, usize),
    ReleaseAlly(usize, Option<LaneMember>),
    MoveAssist(Position, u32),
    Attack(Target, Option<u32>),
    Skill {
        slot: &'a str,
        point: Option<Position>,
        target: Option<Target>,
    },
    BlockedSkill(&'a str),
    Learn(AbilitySlot),
    EquipTalent {
        seat: usize,
        slot: BlitzTalentSlot,
        level: u8,
        buff: u16,
    },
    Buy {
        template: u32,
        seat: usize,
    },
}

#[derive(Clone, Copy)]
struct LaneMember {
    team: u8,
    template: u16,
    ordinal: usize,
}

fn lane_member(value: &str) -> Option<LaneMember> {
    if value.is_empty() {
        return None;
    }
    let fields: Vec<_> = value.split(':').collect();
    let [team, template, ordinal] = fields[..] else {
        panic!("invalid witnessed lane member")
    };
    Some(LaneMember {
        team: team.parse().expect("lane team"),
        template: template.parse().expect("lane template"),
        ordinal: ordinal.parse().expect("lane member ordinal"),
    })
}

fn point(x: &str, z: &str) -> Position {
    let x: f32 = x.parse().expect("finite x");
    let y: f32 = z.parse().expect("finite z");
    assert!(x.is_finite() && y.is_finite());
    Position { x, y }
}

fn target(value: &str) -> Target {
    let fields: Vec<_> = value.split(':').collect();
    match fields[..] {
        ["enemy", template] => Target::Enemy(template.parse().expect("enemy template")),
        ["neutral", template, ax, az, ordinal, "1", sx, sz] => Target::Neutral(CampMember {
            template: template.parse().expect("neutral template"),
            anchor: point(ax, az),
            ordinal: ordinal.parse().expect("camp member ordinal"),
            spawn: point(sx, sz),
        }),
        _ => panic!("invalid fixture target"),
    }
}

fn camp_actor(world: &World, key: CampMember) -> Result<Option<u32>, &'static str> {
    let blitz = world.blitz_state().ok_or("local Blitz map unavailable")?;
    let matches: Vec<_> = blitz
        .objectives
        .iter()
        .filter(|camp| camp.team == 2 && camp.anchor == key.anchor)
        .collect();
    let [camp] = matches[..] else {
        return Err("ambiguous or missing local neutral camp anchor");
    };
    camp.members
        .get(key.ordinal)
        .copied()
        .ok_or("invalid camp member ordinal")
}

fn witness_spawn(world: &World, key: CampMember) -> Result<Option<u32>, &'static str> {
    let Some(id) = camp_actor(world, key)? else {
        return Ok(None);
    };
    let index = (0..world.entities.len())
        .find(|&index| world.entities[index].id == id)
        .ok_or("local spawn registration missing")?;
    let actor = &world.entities[index];
    let position = world.entities.position(index);
    if actor.type_id != key.template || actor.kind != Kind::Neutral || actor.team != 2 {
        return Err("local camp member template or team differs");
    }
    if (position.x - key.spawn.x).hypot(position.y - key.spawn.y) > 0.02 {
        return Err("local first-wave camp birth position differs");
    }
    Ok(Some(id))
}

type BirthMatches = Vec<(CampMember, Result<Option<u32>, &'static str>)>;

fn bind(
    world: &World,
    target: Target,
    births: &BirthMatches,
    team: u8,
) -> Result<u32, &'static str> {
    let idx = match target {
        Target::Enemy(template) => {
            let matches: Vec<_> = (0..world.entities.len())
                .filter(|&i| {
                    let actor = &world.entities[i];
                    actor.kind == Kind::Hero && actor.team != team && actor.type_id == template
                })
                .collect();
            let [idx] = matches[..] else {
                return Err("no unique local enemy hero template");
            };
            idx
        }
        Target::Neutral(key) => {
            let id = births
                .iter()
                .find(|(member, _)| member == &key)
                .ok_or("camp member missing from local plan")?
                .1?
                .ok_or("local first-wave camp member not spawned yet")?;
            if camp_actor(world, key)? != Some(id) {
                return Err("local first-wave camp member absent or replaced");
            }
            (0..world.entities.len())
                .find(|&i| world.entities[i].id == id)
                .ok_or("local first-wave camp member no longer exists")?
        }
    };
    if world.entities.hp(idx) <= 0.0 {
        return Err("bound local target dead");
    }
    if !world.visible_index(team, idx) {
        return Err("bound local target outside commanding team vision");
    }
    Ok(world.entities[idx].id)
}

fn first_western_camp(key: CampMember) -> bool {
    key.template == EntityTemplate::NeutralJungleMinionDefaultBig.as_raw()
        && key.anchor
            == (Position {
                x: -44.42,
                y: 31.91,
            })
}

fn record_motion_trace(world: &World, tick: u64, epoch: u32) {
    let origin = world.entities.position(0);
    let order = world.entities.order(0);
    let active_target = world.entities.attack_target(0);
    let range = world.entity_attack_range(0);
    println!(
        "motion_tick\t{tick}\t{}\t{}\t{order:?}\t{active_target:?}\t{range}\t{epoch}\t{}",
        origin.x,
        origin.y,
        world.entities.hp(0) > 0.
    );
}

fn record_camp_trace(world: &World, tick: u64, births: &BirthMatches) {
    let origin = world.entities.position(0);
    for &(key, born) in births {
        if !first_western_camp(key) {
            continue;
        }
        if let Ok(Some(id)) = born
            && let Some(index) =
                (0..world.entities.len()).find(|&index| world.entities[index].id == id)
        {
            let position = world.entities.position(index);
            let distance = (position.x - origin.x).hypot(position.y - origin.y);
            let hp = world.entities.hp(index);
            let visible = world.visible_index(world.entities[0].team, index);
            println!(
                "camp_tick\t{tick}\t{}\t{id}\t{hp}\t{visible}\t{}\t{}\t{distance}",
                key.ordinal, position.x, position.y
            );
            #[cfg(replay_clock_probe)]
            {
                let (next, windup, effective_range, clear) =
                    world.replay_basic_clock_probe(0, index);
                println!(
                    "clock_tick\t{tick}\t{id}\t{next}\t{windup:?}\t{effective_range}\t{clear}"
                );
            }
        }
    }
}

#[cfg(replay_clock_probe)]
fn record_attack_trace(world: &World, tick: u64) {
    let Command::Attack(id) = world.entities.order(0) else {
        return;
    };
    let Some(index) = (0..world.entities.len()).find(|&i| world.entities[i].id == id) else {
        return;
    };
    let origin = world.entities.position(0);
    let position = world.entities.position(index);
    let distance = (position.x - origin.x).hypot(position.y - origin.y);
    let visible = world.visible_index(world.entities[0].team, index);
    let hp = world.entities.hp(index);
    let (next, windup, effective_range, clear) = world.replay_basic_clock_probe(0, index);
    let phase = if hp <= 0. || !visible {
        "target_unavailable"
    } else if distance > effective_range || !clear {
        "chasing_range_or_line"
    } else if tick < next {
        "cooldown"
    } else if windup.is_some() {
        "windup"
    } else {
        "ready_to_windup"
    };
    println!(
        "attack_tick\t{tick}\t{id}\t{phase}\t{distance}\t{effective_range}\t{clear}\t{visible}\t{next}\t{windup:?}\t{hp}"
    );
}

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let [plan, start_seconds, terminal_seconds, roster, options @ ..] = args.as_slice() else {
        panic!("expected plan TSV, StartMatch seconds, terminal seconds and roster TSV");
    };
    let mut options = options;
    let mut defer_shop_until = None;
    if let [deadline, rest @ ..] = options
        && !deadline.starts_with("--")
    {
        defer_shop_until = Some(deadline.parse().expect("deferred shop world tick"));
        options = rest;
    }
    let (mut until_end, mut damage_until_tick) = (None, None);
    while let [flag, rest @ ..] = options {
        let setting = match flag.as_str() {
            "--until-end" => &mut until_end,
            "--trace-damage-until-tick" => &mut damage_until_tick,
            _ => panic!("unknown replay option: {flag}"),
        };
        assert!(setting.is_none(), "duplicate replay option: {flag}");
        let [bound, remaining @ ..] = rest else {
            panic!("missing value for replay option: {flag}");
        };
        *setting = Some(
            bound
                .parse::<u64>()
                .unwrap_or_else(|_| panic!("invalid value for replay option: {flag}")),
        );
        options = remaining;
    }
    let seconds: f64 = terminal_seconds.parse().expect("terminal time");
    let start: f64 = start_seconds.parse().expect("StartMatch time");
    let source_ticks = ((seconds - start) * TICK_HZ as f64).ceil() as u64;
    let ticks = match until_end {
        Some(limit) => {
            assert!(
                limit <= 900 && limit * TICK_HZ >= source_ticks,
                "invalid continuation limit"
            );
            limit * TICK_HZ
        }
        None => source_ticks,
    };
    let plan = fs::read_to_string(plan).expect("read local candidate plan");
    let mut births = BirthMatches::new();
    let candidates: Vec<_> = plan
        .lines()
        .map(|line| {
            let fields: Vec<_> = line.split('\t').collect();
            let [time, sequence, kind, first, second] = fields[..] else {
                panic!("invalid fixture plan row");
            };
            let time: f64 = time.parse().expect("recording time");
            assert!(time >= start);
            let tick = ((time - start) * TICK_HZ as f64).ceil() as u64;
            assert!(
                tick <= source_ticks,
                "observed action falls outside source window"
            );
            let input = match (kind, first) {
                ("move_to", x) => Input::Move(point(x, second)),
                ("move_ally", coordinates) => {
                    let (x, z) = coordinates.split_once(':').expect("ally path XZ");
                    let seat = second.parse().expect("ally seat");
                    assert!((1..=5).contains(&seat));
                    Input::MoveAlly(point(x, z), seat)
                }
                ("attack_actor" | "cast_actor_a", encoded) => {
                    let seat = second.parse().expect("controlled seat");
                    assert!((1..=5).contains(&seat));
                    if kind == "attack_actor" {
                        Input::AttackActor(target(encoded), seat)
                    } else {
                        Input::CastActorA(target(encoded), seat)
                    }
                }
                ("release_ally", seat) => {
                    let seat = seat.parse().expect("ally seat");
                    assert!((1..=5).contains(&seat));
                    Input::ReleaseAlly(seat, lane_member(second))
                }
                ("preserved_path_ablation", coordinates) => {
                    let (x, z) = coordinates
                        .split_once(':')
                        .expect("known own path destination");
                    Input::MoveAssist(
                        point(x, z),
                        second.parse().expect("corroborated selection sequence"),
                    )
                }
                ("attempt_basic_attack" | "corroborated_attack_selection", encoded) => {
                    let earlier = if second.is_empty() {
                        None
                    } else {
                        Some(second.parse().expect("earlier selection sequence"))
                    };
                    Input::Attack(target(encoded), earlier)
                }
                ("active_skill_candidate", "A") => {
                    let (x, z) = second.split_once(':').expect("Alpha A planar point");
                    Input::Skill {
                        slot: first,
                        point: Some(point(x, z)),
                        target: None,
                    }
                }
                ("active_skill_candidate", "B") => Input::Skill {
                    slot: first,
                    point: None,
                    target: Some(target(second)),
                },
                ("active_skill_candidate", "C") => Input::Skill {
                    slot: first,
                    point: None,
                    target: None,
                },
                ("active_skill_candidate", "blocked") => Input::BlockedSkill(second),
                ("learn", "A") => Input::Learn(AbilitySlot::A),
                ("learn", "B") => Input::Learn(AbilitySlot::B),
                ("learn", "C") => Input::Learn(AbilitySlot::C),
                ("equip_observed_talent", proof) => {
                    let mut fields = proof.split(':');
                    let seat = fields.next().unwrap().parse().expect("talent seat");
                    let slot = match fields.next() {
                        Some("0") => BlitzTalentSlot::Slot0,
                        Some("1") => BlitzTalentSlot::Slot1,
                        Some("2") => BlitzTalentSlot::Slot2,
                        _ => panic!("invalid observed talent slot"),
                    };
                    let buff = fields.next().unwrap().parse().expect("talent buff");
                    let level = second.parse().expect("talent level");
                    assert!(seat < 6 && level > 0 && fields.next().is_none());
                    Input::EquipTalent {
                        seat,
                        slot,
                        level,
                        buff,
                    }
                }
                ("buy" | "buy_ally", template) => Input::Buy {
                    template: template.parse().expect("item template"),
                    seat: if kind == "buy_ally" {
                        let seat = second.parse().expect("ally seat");
                        assert!(
                            (1..=5).contains(&seat)
                                && defer_shop_until.is_some_and(|until| tick < until)
                        );
                        seat
                    } else {
                        0
                    },
                },
                _ => panic!("unknown action"),
            };
            let target = match &input {
                Input::Attack(target, _)
                | Input::AttackActor(target, _)
                | Input::CastActorA(target, _) => Some(*target),
                Input::Skill { target, .. } => *target,
                _ => None,
            };
            if let Some(Target::Neutral(member)) = target
                && !births.iter().any(|(key, _)| key == &member)
            {
                births.push((member, Ok(None)));
            }
            (tick, sequence, kind, input)
        })
        .collect();
    let witnessed_seats: BTreeSet<_> = candidates
        .iter()
        .filter_map(|(_, _, _, input)| match input {
            Input::Buy { seat, .. } if *seat != 0 => Some(*seat),
            _ => None,
        })
        .collect();
    let controlled_seats: BTreeSet<_> = candidates
        .iter()
        .filter_map(|(_, _, _, input)| match input {
            Input::MoveAlly(_, seat) => Some(*seat),
            _ => None,
        })
        .collect();
    let handoff_seats: BTreeSet<_> = candidates
        .iter()
        .filter_map(|(_, _, _, input)| match input {
            Input::ReleaseAlly(seat, _) => Some(*seat),
            _ => None,
        })
        .collect();
    assert_eq!(
        controlled_seats, handoff_seats,
        "ally routes require a bounded handoff"
    );
    let mut candidates = candidates.into_iter().peekable();

    let roster_text = fs::read_to_string(roster).expect("read checked roster");
    let roster: Vec<_> = roster_text
        .lines()
        .map(|line| {
            let (template, team) = line.split_once('\t').expect("template and team");
            let template = EntityTemplate::from_raw(template.parse().expect("hero template"))
                .filter(|template| template.is_hero())
                .expect("known hero template");
            (template, team.parse::<u8>().expect("local team"))
        })
        .collect();
    assert_eq!(roster.len(), 6);
    assert_eq!(roster[0], (EntityTemplate::Alpha, 0));
    assert_eq!(
        roster.iter().map(|(_, team)| *team).collect::<Vec<_>>(),
        [0, 0, 0, 1, 1, 1]
    );
    let data = GameData::builtin();
    let mut world = World::from_data(21, 6, data).expect("local simulation");
    world.use_six_human_roster().expect("six seats");
    world
        .assign_teams(&roster.iter().map(|(_, team)| *team).collect::<Vec<_>>())
        .expect("Blitz teams");
    for (index, (template, team)) in roster.iter().copied().enumerate() {
        let name = template.hero_id().expect("hero roster id");
        println!("roster\t{index}\t{}\t{name}\t{team}", template.as_raw());
        world
            .select_hero(index, name, data)
            .expect("known local hero");
        assert_eq!(world.entities[index].type_id, template.as_raw());
        assert_eq!(world.entities[index].team, team);
    }
    world.use_blitz().expect("ordinary Blitz map");
    let store = StoreSettings::BlitzStandard;
    world.use_catalog_store(store);
    if let Some(entries) = data.store_for_settings(store.key()) {
        world.use_item_store(entries);
    }
    world.install_map_data(data).expect("native Blitz map data");
    let [a, b, c] = world.entities.ability_ranks(0);
    println!("initial_ranks\t{a}\t{b}\t{c}");
    for index in 1..roster.len() {
        world.entities[index].bot = true;
    }
    if let Some(until) = defer_shop_until {
        for index in witnessed_seats {
            world
                .defer_bot_auto_shop(world.entities[index].id, until)
                .unwrap();
        }
    }
    for seat in controlled_seats {
        world.entities[seat].bot = false;
    }
    let self_id = world.entities[0].id;
    let mut accepted_selections = BTreeSet::new();
    let mut selections_outside_vision = BTreeSet::new();
    let mut motion_epoch = 0;
    let mut match_trace = match_trace::MatchTrace::new(damage_until_tick);
    let mut pending_handoffs = BTreeSet::new();
    for tick in 0..=ticks {
        if tick == source_ticks {
            match_trace.source_window(&world, source_ticks);
        }
        if tick > world.tick {
            if tick > source_ticks {
                break;
            }
            while candidates.peek().is_some_and(|row| row.0 == tick) {
                let (_, sequence, kind, _) = candidates.next().unwrap();
                let position = world.entities.position(0);
                println!(
                    "candidate\t{tick}\t{sequence}\t{kind}\tskipped\tlocal match already ended\t{}\t{}\t{}",
                    position.x,
                    position.y,
                    world.entities.hp(0)
                );
            }
            continue;
        }
        #[cfg(replay_clock_probe)]
        record_attack_trace(&world, tick);
        let recording_now = start + tick as f64 / TICK_HZ as f64;
        record_motion_trace(&world, tick, motion_epoch);
        if recording_now <= 35.5 {
            record_camp_trace(&world, tick, &births);
            #[cfg(replay_clock_probe)]
            if (15.0..=29.25).contains(&recording_now) {
                let (base, boot, passive, amp, kit_flat, kit_pct, mode, sprint, haste) =
                    world.replay_opening_speed_probe(0);
                println!(
                    "opening_speed\t{tick}\t{base}\t{boot}\t{passive}\t{amp}\t{kit_flat}\t{kit_pct}\t{mode}\t{sprint}\t{haste}"
                );
            }
        }
        while candidates.peek().is_some_and(|row| row.0 == tick) {
            let (_, sequence, kind, input) = candidates.next().expect("ready candidate");
            if let Input::Attack(Target::Enemy(template), _) = input {
                let mut matching = (0..world.entities.len()).filter(|&index| {
                    let entity = &world.entities[index];
                    entity.kind == Kind::Hero && entity.team == 1 && entity.type_id == template
                });
                if let (Some(index), None) = (matching.next(), matching.next()) {
                    println!(
                        "target_state\t{sequence}\t{}\t{}",
                        world.entities.hp(index),
                        world.visible_index(world.entities[0].team, index)
                    );
                }
            }
            if let Input::Learn(_) = input {
                let [a, b, c] = world.entities.ability_ranks(0);
                println!(
                    "learn_state\t{sequence}\t{}\t{}\t{a}\t{b}\t{c}",
                    world.entities.level(0),
                    world.entities.skill_points(0)
                );
            }
            let order_before = world.entities.order(0);
            let commanding_actor = match input {
                Input::Buy { seat, .. }
                | Input::MoveAlly(_, seat)
                | Input::AttackActor(_, seat)
                | Input::CastActorA(_, seat) => world.entities[seat].id,
                _ => self_id,
            };
            if let Input::EquipTalent {
                seat,
                slot,
                level,
                buff,
            } = input
            {
                let hero = &world.entities[seat];
                let expected = World::hero_talent_id(hero.type_id, slot as u8, Some(data))
                    .and_then(halcyon_data::talent_buff_definition);
                assert_eq!(
                    expected,
                    Some(buff),
                    "source talent buff does not match roster seat {seat}"
                );
                world
                    .equip_blitz_talent(hero.id, slot, level, Some(data))
                    .expect("apply validated native talent evidence");
                let position = world.entities.position(0);
                println!(
                    "candidate\t{tick}\t{sequence}\t{kind}\taccepted\t\t{}\t{}\t{}",
                    position.x,
                    position.y,
                    world.entities.hp(0),
                );
                continue;
            }
            if let Input::ReleaseAlly(seat, first_attack) = input {
                if let Some(key) = first_attack {
                    let id = world.entities[seat].id;
                    let result = match_trace
                        .lane_actor(key.team, key.template, key.ordinal)
                        .ok_or("witnessed lane member not yet spawned")
                        .and_then(|target| world.command(id, Command::Attack(target)));
                    let outcome = match result {
                        Ok(()) => "accepted",
                        Err(_) => "rejected",
                    };
                    println!(
                        "handoff_attack\t{sequence}\t{id}\t{outcome}\t{}",
                        result.err().unwrap_or("")
                    );
                    pending_handoffs.insert(seat);
                } else {
                    world.entities[seat].bot = true;
                }
                let position = world.entities.position(0);
                println!(
                    "candidate\t{tick}\t{sequence}\t{kind}\taccepted\tally AI handoff\t{}\t{}\t{}",
                    position.x,
                    position.y,
                    world.entities.hp(0)
                );
                continue;
            }
            let command = match input {
                Input::Move(destination) | Input::MoveAlly(destination, _) => {
                    Ok(Command::MoveTo(destination))
                }
                Input::ReleaseAlly(_, _) => unreachable!(),
                Input::MoveAssist(destination, earlier) => {
                    if !selections_outside_vision.contains(&earlier) {
                        Err("selection was not blocked by visibility")
                    } else if world.entities.attack_target(0).is_some() {
                        Err("existing attack order retained")
                    } else {
                        Ok(Command::MoveTo(destination))
                    }
                }
                Input::Attack(_, Some(earlier)) if accepted_selections.contains(&earlier) => {
                    Err("already submitted through corroborated selection")
                }
                Input::Attack(target, _) => bind(&world, target, &births, world.entities[0].team)
                    .map(Command::Attack)
                    .map_err(|error| {
                        if error == "bound local target outside commanding team vision" {
                            "bound local target outside Alpha team vision"
                        } else {
                            error
                        }
                    }),
                Input::AttackActor(target, seat) => {
                    bind(&world, target, &births, world.entities[seat].team).map(Command::Attack)
                }
                Input::CastActorA(target, seat) => {
                    bind(&world, target, &births, world.entities[seat].team).map(|target| {
                        Command::Cast {
                            slot: AbilitySlot::A,
                            target: CastTarget::Entity(target),
                        }
                    })
                }
                Input::Skill {
                    slot,
                    point,
                    target,
                } => {
                    let entity = target
                        .map(|target| bind(&world, target, &births, world.entities[0].team))
                        .transpose();
                    entity.and_then(|entity| alpha_skill_dispatch::command(slot, point, entity))
                }
                Input::BlockedSkill(reason) => Err(reason),
                Input::Learn(slot) => Ok(Command::Learn(slot)),
                Input::EquipTalent { .. } => unreachable!("talent evidence already handled"),
                Input::Buy { template, .. } => BasicItem::from_template(template)
                    .map(Command::Buy)
                    .ok_or("item template unsupported"),
            };
            let position = world.entities.position(0);
            let (status, reason) = match command {
                Ok(Command::Buy(item)) if kind == "buy_ally" => {
                    match world.purchase(commanding_actor, item) {
                        Ok(receipt) => {
                            println!(
                                "buy_receipt\t{sequence}\t{}\t{}",
                                receipt.actor, receipt.paid
                            );
                            ("accepted", "observed ally purchase submitted")
                        }
                        Err(reason) => ("rejected", reason),
                    }
                }
                Ok(command) => match world.command(commanding_actor, command) {
                    Ok(()) => (
                        "accepted",
                        match command {
                            Command::MoveTo(_) => "movement submitted",
                            Command::Attack(_) => "visible target bound and attack submitted",
                            Command::Cast { .. } => "mapped Alpha cast submitted",
                            Command::Learn(_) => "observed skill grant submitted",
                            Command::Buy(_) => "opening item purchase submitted",
                            _ => unreachable!(),
                        },
                    ),
                    Err(reason) => ("rejected", reason),
                },
                Err(reason) => ("skipped", reason),
            };
            let order_after = world.entities.order(0);
            if order_before != order_after {
                println!("order_transition\t{sequence}\t{order_before:?}\t{order_after:?}");
            }
            if kind == "corroborated_attack_selection" {
                let sequence = sequence.parse::<u32>().expect("candidate sequence");
                if status == "accepted" {
                    accepted_selections.insert(sequence);
                } else if reason == "bound local target outside Alpha team vision" {
                    selections_outside_vision.insert(sequence);
                }
            }
            println!(
                "candidate\t{tick}\t{sequence}\t{kind}\t{status}\t{reason}\t{}\t{}\t{}",
                position.x,
                position.y,
                world.entities.hp(0)
            );
        }
        if tick == ticks || tick >= source_ticks && world.winner.is_some() {
            break;
        }
        let events = world.step();
        for seat in std::mem::take(&mut pending_handoffs) {
            world.entities[seat].bot = true;
        }
        match_trace.tick(&world, &events);
        if events.iter().any(|event| {
            matches!(event, Event::Lifecycle(LifecycleEvent::Death { id, .. }
                | LifecycleEvent::Respawn { id, .. }
                | LifecycleEvent::RecallComplete { id, .. }) if *id == self_id)
                || matches!(event, Event::Combat(CombatEvent::Cast { source, .. }) if *source == self_id)
        }) {
            motion_epoch += 1;
        }
        for (key, first) in &mut births {
            if matches!(first, Ok(None)) {
                *first = witness_spawn(&world, *key);
                if let Ok(Some(id)) = first {
                    println!(
                        "neutral_binding\t{}\t{id}\t{}\t{}\t{}\t{}\t{}\t{}",
                        world.tick,
                        key.template,
                        key.anchor.x,
                        key.anchor.y,
                        key.ordinal,
                        key.spawn.x,
                        key.spawn.y
                    );
                }
            }
        }
        for event in events {
            match event {
                Event::Lifecycle(LifecycleEvent::Death { id, killer })
                    if births
                        .iter()
                        .any(|(key, born)| first_western_camp(*key) && *born == Ok(Some(id))) =>
                {
                    println!("camp_death\t{}\t{id}\t{killer}\t{self_id}", world.tick);
                }
                Event::Item(ItemEvent::ItemActivated { actor, kind, .. })
                    if kind == BasicItem::WarTreads =>
                {
                    println!(
                        "item_activation\t{}\t{actor}\t{}",
                        world.tick,
                        kind.template()
                    );
                }
                Event::Combat(CombatEvent::Attack { source, target, .. }) if source == self_id => {
                    println!(
                        "combat\t{}\tattack\t{target}\t\t{source}\t{target}",
                        world.tick
                    );
                }
                Event::Combat(CombatEvent::Cast {
                    source,
                    slot,
                    target,
                    ..
                }) if source == self_id => {
                    let target = match target {
                        CastTarget::Entity(actor) => actor.to_string(),
                        CastTarget::SelfCast | CastTarget::Point(_) => String::new(),
                    };
                    println!(
                        "combat\t{}\tcast_{slot:?}\t{self_id}\t\t{source}\t{target}",
                        world.tick
                    );
                }
                Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    amount,
                    ..
                }) if source == self_id || target == self_id => {
                    let direction = if source == self_id {
                        "damage_out"
                    } else {
                        "damage_in"
                    };
                    let other = if source == self_id { target } else { source };
                    println!(
                        "combat\t{}\t{direction}\t{other}\t{amount}\t{source}\t{target}",
                        world.tick
                    );
                }
                _ => {}
            }
        }
    }
    assert!(
        candidates.next().is_none(),
        "candidate exceeds replay duration"
    );
    println!(
        "finish\t{ticks}\t{}\t{:?}\t{}",
        world.tick,
        world.winner,
        world.state_digest()
    );
}
