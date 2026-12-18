//! Casual ARAL uses the Fold store (452). The HUD icon outlives individual
//! purchase grants. Only the icon receives an explicit cancellation.
use crate::replication::{Batch, SeatTickFrame, messages::wire_id};
use crate::{Message, Opcode, Room};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition as Buff, BuffExtras, BuffMutation, BuffPrefix,
    EntitySpawnBody, Fields, HeroSpawnBody, SoloStructure,
};
use halcyon_sim::{
    ARAL_RECHARGE_TICKS, ARAL_RESPAWN_PULSES, ARAL_RESPAWN_SPEED_TICKS, Position, TICK_HZ,
};

const GRANT_TICKS: u64 = halcyon_sim::ARAL_PLATFORM_TICKS;

fn extended(actor: u32, instance: u32, definition: Buff, ticks: u64) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(actor, instance, definition, ticks as f32 / TICK_HZ as f32),
        extras: Some(BuffExtras {
            stacks: 1,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("ARAL platform effect")
}

fn initial_delay(id: u32) -> u32 {
    super::scene::spawn_stage::periodic_instance(Buff::SpawnStageMatchStartShoppingDelay, id)
}

fn delay(actor: u32, instance: u32, ticks: u64) -> Message {
    BuffApplication::shopping_delay(actor, instance, ticks as f32 / TICK_HZ as f32)
        .to_message()
        .expect("ARAL shopping delay")
}

// Over ten seconds of stationary shopping the two keepers each issue 50
// grants, alongside 18-20 self grants per hero (ff8a37e1, b98d3255).
const KEEPER_INTERVAL: u64 = TICK_HZ / 5;
const STAGE_INTERVAL: u64 = halcyon_sim::ARAL_STAGE_PULSE_TICKS;
// The last observed moving keeper grant is at 6.98u. Only the two
// closest opening pads receive a keeper-sourced icon in all three games.
const KEEPER_RANGE: f32 = 7.;

#[derive(Clone, Copy)]
struct Keeper {
    actor: u32,
    position: Position,
}

#[derive(Clone, Copy)]
struct Visit {
    icon: u32,
    expires: u64,
    stage_due: u64,
    keeper_due: u64,
    opening_pad: Option<Position>,
}

#[derive(Default)]
pub(crate) struct State {
    keepers: [Option<Keeper>; 2],
    visits: [Option<Visit>; super::SEATS],
    loading_tick: u64,
}

impl State {
    fn keeper(&self, team: u8, at: Position) -> Option<u32> {
        self.keepers[usize::from(team)]
            .filter(|k| (k.position.x - at.x).hypot(k.position.y - at.y) <= KEEPER_RANGE)
            .map(|k| k.actor)
    }
}

// The scene runs on a loading clock before 03EF. It must never
// consume preparation time or advance any cooldown/respawn timer.
fn loading_ticks(room: &Room) -> u64 {
    if room.phase == crate::RoomPhase::Loading {
        (room.phase_start.elapsed().as_millis() * u128::from(TICK_HZ) / 1000) as u64
    } else {
        0
    }
}

pub(crate) fn refresh_loading(room: &mut Room) {
    let now = loading_ticks(room);
    for seat in 0..room.seats.len() {
        if !room.seats[seat].preamble.scene_requested() || room.seats[seat].peers[0].is_none() {
            continue;
        }
        let batch = loading_frame(room, seat, now);
        if !batch.is_empty()
            && let Some(peer) = &room.seats[seat].peers[0]
        {
            peer.send(crate::transport::Delivery::Private(batch));
        }
    }
}

fn loading_frame(room: &mut Room, seat: usize, now: u64) -> Batch {
    let state = &mut room.scene_views[seat].aral_shop;
    let previous = std::mem::replace(&mut state.loading_tick, now);
    let stage_due = now / STAGE_INTERVAL > previous / STAGE_INTERVAL;
    let keeper_due = now / KEEPER_INTERVAL > previous / KEEPER_INTERVAL;
    let mut out = Vec::new();
    if !stage_due && !keeper_due {
        return out;
    }
    for index in (0..super::SEATS).rev() {
        let state = &room.scene_views[seat].aral_shop;
        let Some(at) = state.visits[index].and_then(|visit| visit.opening_pad) else {
            continue;
        };
        let hero = &room.world.entities[index];
        let actor = u32::from(wire_id(hero.id));
        let keeper = state.keeper(hero.team, at);
        if stage_due {
            out.push(delay(
                actor,
                room.allocate_combat_buff_instance(),
                halcyon_sim::ARAL_PREP_TICKS,
            ));
            platform_pulse(room, actor, &mut out);
            out.push(grant(room, actor, actor));
        }
        if keeper_due && let Some(source) = keeper {
            out.push(grant(room, actor, source));
        }
    }
    out
}

fn grant(room: &mut Room, actor: u32, source: u32) -> Message {
    SoloStructure::shop_allow_purchase_for_store(
        actor,
        source,
        room.allocate_combat_buff_instance(),
        SoloStructure::STORE_3V3_OPERAND,
    )
}

fn begin(
    room: &mut Room,
    actor: u32,
    source: u32,
    opening_pad: Option<Position>,
) -> (Visit, [Message; 2]) {
    let mut permission = grant(room, actor, source);
    if opening_pad.is_some() {
        let period = if source == actor {
            STAGE_INTERVAL
        } else {
            KEEPER_INTERVAL
        };
        let elapsed = loading_ticks(room) % period;
        if elapsed > 0
            && let Ok(Fields::BuffApplication(mut app)) = permission.fields()
        {
            app.prefix
                .set_duration((GRANT_TICKS - elapsed) as f32 / TICK_HZ as f32);
            permission = app.to_message().expect("remaining shop permission");
        }
    }
    let icon = room.allocate_combat_buff_instance();
    let notification = BuffApplication {
        prefix: BuffPrefix {
            target: actor,
            source,
            instance: icon,
            duration_bits: BuffApplication::INFINITE_DURATION_BITS,
            definition: Buff::ShopCanShopIcon.as_raw(),
        },
        extras: opening_pad.map(|_| BuffExtras {
            stacks: 1,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("ARAL shop notification");
    let tick = room.world.tick;
    let visit = Visit {
        icon,
        expires: tick + GRANT_TICKS,
        stage_due: tick + STAGE_INTERVAL - tick % STAGE_INTERVAL,
        keeper_due: tick + KEEPER_INTERVAL,
        opening_pad,
    };
    (visit, [permission, notification])
}

/// Seed only the heroes and shops actually sent in this seat's snapshot.
/// In particular, a reconnect does not declare enemy heroes outside sight.
pub(crate) fn opening(room: &mut Room, seat: usize, out: &mut Batch) {
    let mut state = State {
        loading_tick: loading_ticks(room),
        ..State::default()
    };
    let stage_age = state.loading_tick % STAGE_INTERVAL;
    for m in out.iter().filter(|m| m.is(Opcode::EntitySpawn)) {
        if let Ok(store) = EntitySpawnBody::read_body(&m.body)
            && store.template == u32::from(EntityTemplate::NeutralJungleMinionStore.as_raw())
            && let Some(team) = store.team_index.checked_sub(1)
            && let Some(keeper) = state.keepers.get_mut(usize::from(team))
        {
            *keeper = Some(Keeper {
                actor: store.actor,
                position: Position {
                    x: store.position[0],
                    y: store.position[2],
                },
            });
        }
    }
    let mut effects = Vec::new();
    for m in out.iter().filter(|m| m.is(Opcode::HeroSpawn)) {
        let Ok(hero) = HeroSpawnBody::read_unpadded_or_padded(&m.body) else {
            continue;
        };
        let Some(index) = hero
            .actor
            .checked_sub(u32::from(wire_id(1)))
            .map(|v| v as usize)
            .filter(|&index| index < super::SEATS)
        else {
            continue;
        };
        super::scene::hero_passives::aral(
            &room.world,
            room.world.entities.view(index),
            &mut effects,
        );
        let team = room.world.entities[index].team;
        let at = Position {
            x: hero.position[0],
            y: hero.position[2],
        };
        let actor = hero.actor;
        let id = room.world.entities[index].id;
        if room.world.entities.hp(index) <= 0. {
            continue;
        }
        let recharge_ticks = room.world.aral_recharge_remaining_ticks(id);
        if recharge_ticks > 0 {
            effects.push(recharge(room, actor, recharge_ticks));
        }
        let mid = room.world.aral_respawn_speed_remaining_ticks(id);
        if mid > 0 {
            effects.push(extended(
                actor,
                super::scene::spawn_stage::periodic_instance(
                    Buff::SpawnStageMidMatchSpeedBoost,
                    id,
                ),
                Buff::SpawnStageMidMatchSpeedBoost,
                mid,
            ));
        }
        let on_pad = room.world.in_spawn_stage(team, at);
        let keeper = state.keeper(team, at);
        let grants = on_pad.then(|| {
            let (visit, grants) = begin(room, actor, keeper.unwrap_or(actor), Some(at));
            state.visits[index] = Some(visit);
            grants
        });
        // The two pads within a keeper's radius get their permission
        // before the hero's own stage sequence. See ff8a37e1 #629..685.
        if keeper.is_some()
            && let Some(pair) = &grants
        {
            effects.extend(pair.iter().cloned());
        }
        let remaining = halcyon_sim::ARAL_PREP_TICKS.saturating_sub(room.world.tick);
        if remaining > 0 {
            effects.push(delay(actor, initial_delay(id), remaining));
        }
        for (definition, ticks) in [
            (
                Buff::AralOnSpawnPlatform,
                room.world.aral_platform_remaining_ticks(id),
            ),
            (
                Buff::SpawnStageMatchStartSpeedBoost,
                room.world.aral_spawn_speed_remaining_ticks(id),
            ),
        ] {
            let ticks = ticks.saturating_sub(stage_age);
            if ticks > 0 {
                effects.push(extended(
                    actor,
                    super::scene::spawn_stage::periodic_instance(definition, id),
                    definition,
                    ticks,
                ));
            }
        }
        if keeper.is_none()
            && let Some(pair) = grants
        {
            effects.extend(pair);
        }
    }
    room.scene_views[seat].aral_shop = state;
    out.extend(effects);
}

fn platform_pulse(room: &mut Room, actor: u32, out: &mut Batch) {
    for (definition, ticks) in [
        (Buff::AralOnSpawnPlatform, GRANT_TICKS),
        (
            Buff::SpawnStageMatchStartSpeedBoost,
            halcyon_sim::ARAL_STAGE_SPEED_TICKS,
        ),
    ] {
        out.push(
            BuffApplication {
                prefix: BuffPrefix::timed_self(
                    actor,
                    room.allocate_combat_buff_instance(),
                    definition,
                    ticks as f32 / TICK_HZ as f32,
                ),
                extras: None,
                suffix: &[],
            }
            .to_message()
            .expect("ARAL platform refresh"),
        );
    }
}

fn recharge(room: &mut Room, actor: u32, ticks: u64) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(
            actor,
            room.allocate_combat_buff_instance(),
            Buff::SpawnStageRecharge,
            ticks as f32 / TICK_HZ as f32,
        ),
        extras: Some(BuffExtras {
            stacks: ARAL_RESPAWN_PULSES.len() as u16,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("ARAL respawn recharge")
}

pub(crate) fn collect(room: &mut Room, frames: &mut [SeatTickFrame]) {
    let tick = room.world.tick;
    let countdown = room.world.match_prep_ticks().is_some_and(|end| tick <= end);
    for (seat, frame) in frames.iter_mut().enumerate().take(room.seats.len()) {
        if super::super::scene::shop_peer_channel(&room.seats[seat]).is_none() {
            continue;
        }
        let side = room.world.entities[seat].team;
        for index in 0..super::SEATS {
            let hero = &room.world.entities[index];
            let (id, team) = (hero.id, hero.team);
            if !room.scene_views[seat].knows(id) {
                room.scene_views[seat].aral_shop.visits[index] = None;
                continue;
            }
            let actor = u32::from(wire_id(id));
            if tick == halcyon_sim::ARAL_PREP_TICKS {
                frame.phase1_declare_aoi.push(
                    BuffMutation {
                        target: actor,
                        instance: initial_delay(id),
                        change: BuffChange::Cancel,
                        padding: &[],
                    }
                    .to_message()
                    .expect("end ARAL shopping delay"),
                );
            }
            let impacts = &mut frame.phase4_impacts_health;
            // The public respawn itself proves the visit. Its grants may be
            // sent even without sight, but subsequent hidden movement cannot
            // refresh them. All 63 respawns have this sequence (e.g. #12282).
            if let Some(i) = impacts.iter().position(|m| m.is(Opcode::ActorRespawn)
                && matches!(m.fields(), Ok(Fields::Respawn { actor: a, position: [x, _, y], .. })
                    if a == actor && room.world.in_spawn_stage(team, Position { x, y })))
            {
                let first = recharge(room, actor, ARAL_RECHARGE_TICKS);
                let (visit, [access, icon]) = begin(room, actor, actor, None);
                impacts.splice(i + 1..i + 1, [first, access, icon]);
                room.scene_views[seat].aral_shop.visits[index] = Some(visit);
                continue;
            }
            if impacts.iter().any(|m| m.is(Opcode::ActorDeath)
                && matches!(m.fields(), Ok(Fields::ActorDeath { victim, .. }) if victim == actor))
            {
                room.scene_views[seat].aral_shop.visits[index] = None;
                continue;
            }
            // 37 allied and 26 opposing respawns all advertise seven
            // self pulses. These follow the public respawn clock, even
            // if the hero has already left the platform or entered fog.
            if room.world.aral_respawn_speed_remaining_ticks(id) == ARAL_RESPAWN_SPEED_TICKS {
                frame.phase5_cleanup_clock.push(
                    BuffApplication {
                        prefix: BuffPrefix::timed_self(
                            actor,
                            room.allocate_combat_buff_instance(),
                            Buff::SpawnStageMidMatchSpeedBoost,
                            ARAL_RESPAWN_SPEED_TICKS as f32 / TICK_HZ as f32,
                        ),
                        extras: None,
                        suffix: &[],
                    }
                    .to_message()
                    .expect("ARAL respawn speed refresh"),
                );
            }
            let state = &room.scene_views[seat].aral_shop;
            let active = state.visits[index];
            let pad = active.and_then(|v| v.opening_pad).filter(|_| countdown);
            let at = pad.or_else(|| {
                (room.visible[usize::from(side)].contains(&id)
                    && room.world.visible_index(side, index)
                    && room.world.entities.hp(index) > 0.)
                    .then(|| room.world.entities.position(index))
            });
            let out = &mut frame.phase5_cleanup_clock;
            if let Some(at) = at.filter(|&p| room.world.in_spawn_stage(team, p)) {
                let keeper = state.keeper(team, at);
                let visit = if let Some(mut visit) = active {
                    if tick >= visit.stage_due {
                        platform_pulse(room, actor, out);
                        out.push(grant(room, actor, actor));
                        visit.stage_due = tick + STAGE_INTERVAL - tick % STAGE_INTERVAL;
                        visit.expires = tick + GRANT_TICKS;
                    }
                    if tick >= visit.keeper_due
                        && let Some(keeper) = keeper
                    {
                        out.push(grant(room, actor, keeper));
                        visit.keeper_due = tick + KEEPER_INTERVAL;
                        visit.expires = tick + GRANT_TICKS;
                    }
                    visit
                } else {
                    // 8033dd36 #29630..29635: leaving then walking back in
                    // starts a new self-sourced icon without a respawn.
                    let (visit, grants) = begin(room, actor, actor, None);
                    out.extend(grants);
                    visit
                };
                room.scene_views[seat].aral_shop.visits[index] = Some(visit);
            } else if let Some(visit) = active
                && tick >= visit.expires
            {
                out.push(
                    BuffMutation {
                        target: actor,
                        instance: visit.icon,
                        change: BuffChange::Cancel,
                        padding: &[],
                    }
                    .to_message()
                    .expect("cancel the declared ARAL shop icon"),
                );
                room.scene_views[seat].aral_shop.visits[index] = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Peer, Rooms, modes::aral, transport::recording::is_recordable_message};
    use halcyon_protocol::ActorRespawnBody;
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    fn fixture(check: impl FnOnce(&mut Room, Batch)) {
        let data = halcyon_data::GameData::builtin();
        let rooms = Rooms::new(
            "127.0.0.1".parse().unwrap(),
            "127.0.0.1".into(),
            1,
            Some(std::sync::Arc::clone(data)),
        );
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id: id,
                players: (0..super::super::SEATS).map(|_| Uuid::new_v4()).collect(),
                teams: vec![0, 0, 1, 0, 1, 1],
                mode: "casual_aral".into(),
                difficulty: None,
                talent_levels: Vec::new(),
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let (tx, _rx) = mpsc::channel(2);
        room.seats[0].peers[1] = Some(Peer {
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
        let snapshot = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&snapshot);
        let grants = snapshot
            .into_iter()
            .filter(|m| {
                matches!(m.fields(),
            Ok(Fields::BuffApplication(b)) if matches!(Buff::from_raw(b.prefix.definition),
                Some(Buff::ShopAllowStorePurchase | Buff::ShopCanShopIcon)))
            })
            .collect();
        check(&mut room, grants);
    }

    fn tick(room: &mut Room, now: u64, actor: u32, respawn: Option<Position>) -> Batch {
        room.world.tick = now;
        let mut frame = SeatTickFrame::default();
        if let Some(p) = respawn {
            frame.phase4_impacts_health.push(
                ActorRespawnBody {
                    actor,
                    position: [p.x, 1.3, p.y],
                }
                .encode_padded(),
            );
        }
        crate::modes::scene::collect_shops_into_frames(room, std::slice::from_mut(&mut frame));
        frame
            .into_combined()
            .into_iter()
            .filter(|m| m.body.starts_with(&actor.to_be_bytes()))
            .collect()
    }

    fn application(message: &Message) -> BuffApplication<'_> {
        assert!(is_recordable_message(message.clone()));
        let Fields::BuffApplication(app) = message.fields().unwrap() else {
            panic!("expected an ARAL buff");
        };
        app
    }

    #[tokio::test]
    async fn loading_pulses_keep_public_stage_and_shop_live_without_starting_the_world() {
        fixture(|room, _| {
            let before = room.world.state_digest();
            let mut handles = std::collections::BTreeSet::new();
            let mut counts = std::collections::BTreeMap::new();
            for tick in 1..=TICK_HZ {
                let messages = loading_frame(room, 0, tick);
                assert!(loading_frame(room, 0, tick).is_empty());
                for msg in messages {
                    let app = application(&msg);
                    assert!(handles.insert(app.prefix.instance));
                    assert!(is_recordable_message(msg.clone()));
                    *counts.entry(app.prefix.definition).or_insert(0) += 1;
                    if app.prefix.definition == 255 {
                        assert_eq!(app.extras.unwrap().words, [15f32.to_bits(), 0, 0, 0]);
                    }
                }
            }
            assert_eq!(
                counts.into_iter().collect::<Vec<_>>(),
                [(121, 12), (174, 22), (254, 12), (255, 12)]
            );
            assert_eq!(room.world.tick, 0);
            assert_eq!(room.world.state_digest(), before);
        });
    }

    #[tokio::test]
    async fn aral_shop_public_pads_refresh_once_per_source_and_expire_the_original_icon() {
        fixture(|room, opening| {
            // ff8a37e1 #633..685. The shopkeeper is the source for two
            // public pads. The other four heroes declare their own icon.
            assert_eq!(opening.len(), 12);
            let mut keepers = Vec::new();
            for pair in opening.as_chunks::<2>().0 {
                let grant = application(&pair[0]);
                let icon = application(&pair[1]);
                assert_eq!(
                    (grant.prefix.definition, icon.prefix.definition),
                    (174, 173)
                );
                assert_eq!(grant.extras.unwrap().words, [0, 0, 452, 0]);
                assert_eq!(grant.prefix.target, icon.prefix.target);
                assert_eq!(grant.prefix.source, icon.prefix.source);
                assert_eq!(icon.prefix.duration_bits, 0xbc00);
                assert_eq!(icon.extras.unwrap().stacks, 1);
                if icon.prefix.source != icon.prefix.target {
                    keepers.push((icon.prefix.source, icon.prefix.target, icon.prefix.instance));
                }
            }
            keepers.sort_unstable();
            assert_eq!(keepers.len(), 2);
            assert_eq!((keepers[0].0, keepers[1].0), (2000, 2008));
            let (source, actor, icon) = keepers[1];
            let id = actor - u32::from(wire_id(0));
            room.visible[0].remove(&id);
            let mut grants = Vec::new();
            for now in 1..=TICK_HZ {
                grants.extend(tick(room, now, actor, None));
            }
            let all = grants.iter().map(application).collect::<Vec<_>>();
            for (def, duration) in [(121, 1.5), (254, 20.0)] {
                let stage = all
                    .iter()
                    .filter(|a| a.prefix.definition == def)
                    .collect::<Vec<_>>();
                assert_eq!(stage.len(), 2);
                assert!(stage.iter().all(|a| a.prefix.source == actor
                    && a.extras.is_none()
                    && a.prefix.duration() == duration));
            }
            let pulses: Vec<_> = all
                .iter()
                .map(|b| b.prefix)
                .filter(|b| b.definition == 174)
                .collect();
            assert!(
                pulses
                    .iter()
                    .all(|p| p.definition == 174 && p.duration_bits == 0x3e00)
            );
            assert_eq!(pulses.iter().filter(|p| p.source == source).count(), 5);
            assert_eq!(pulses.iter().filter(|p| p.source == actor).count(), 2);
            let mut instances = pulses.iter().map(|p| p.instance).collect::<Vec<_>>();
            instances.sort_unstable();
            instances.dedup();
            assert_eq!(instances.len(), pulses.len());
            let end = room.world.match_prep_ticks().unwrap();
            tick(room, end, actor, None);
            // The unseen hero remains at the pad. No hidden refresh is allowed.
            assert!(tick(room, end + GRANT_TICKS - 1, actor, None).is_empty());
            let gone = tick(room, end + GRANT_TICKS, actor, None);
            assert_eq!(gone.len(), 1);
            assert!(gone[0].is(Opcode::CancelBuff));
            assert_eq!(gone[0].buff_mutation().unwrap().instance, icon);
            assert!(is_recordable_message(gone[0].clone()));
            assert!(tick(room, end + GRANT_TICKS + 1, actor, None).is_empty());
        });
    }

    #[tokio::test]
    async fn public_respawn_pulses_match_all_seven_games_and_restore_only_the_live_tail() {
        fixture(|room, _| {
            let schedule = [0, 4, 11, 17, 23, 29, 35, 40];
            let actor = 1500;
            let at = TICK_HZ * 45 + 3;
            let home = room.world.entities.position(0);
            room.world.entities.set_respawn(0, at);
            let mut pulses = Vec::new();
            for age in 0..=ARAL_RECHARGE_TICKS + 1 {
                if age == 1 {
                    room.world.entities.set_position(0, Position::default());
                    room.visible[0].clear();
                }
                for m in tick(room, at + age, actor, (age == 0).then_some(home)) {
                    if let Ok(Fields::BuffApplication(app)) = m.fields()
                        && matches!(app.prefix.definition, 251 | 253)
                    {
                        assert_eq!(age, schedule[pulses.len()]);
                        pulses.push(m);
                    }
                }
            }
            assert_eq!(pulses.len(), 8);
            let fresh: std::collections::BTreeSet<_> = pulses
                .iter()
                .map(|m| application(m).prefix.instance)
                .collect();
            assert_eq!(fresh.len(), 8);
            let mut seen = 0;
            for (n, row) in include_str!("fixtures/respawn_pulses.tsv")
                .lines()
                .skip(1)
                .enumerate()
            {
                let fields: Vec<_> = row.split_whitespace().collect();
                let ordinal = n % 8;
                let captured = Message::new(
                    u16::from_str_radix(fields[4], 16).unwrap(),
                    super::super::fixtures::bytes(fields[5]),
                );
                let recorded = application(&captured);
                assert_eq!(recorded.prefix.target, recorded.prefix.source);
                let mut actual = application(&pulses[ordinal]);
                actual.prefix.target = recorded.prefix.target;
                actual.prefix.source = recorded.prefix.target;
                actual.prefix.instance = recorded.prefix.instance;
                let mut wire = actual.to_message().unwrap();
                wire.pad_transport_body();
                assert_eq!(wire, captured, "{row}");
                let stamp = fields[3].parse::<u64>().unwrap();
                assert!(
                    stamp.abs_diff(schedule[ordinal] * 1000 / TICK_HZ) <= 200,
                    "{row}"
                );
                seen += 1;
            }
            assert_eq!(seen, 504);
            for (age, expected) in [
                (20, vec![(251, 1.), (253, 4.85)]),
                (60, vec![(253, 4.)]),
                (140, vec![]),
            ] {
                room.world.tick = at + age;
                let snapshot = aral::opening(room, 0, None);
                let mut found = Vec::new();
                for m in snapshot {
                    if let Ok(Fields::BuffApplication(app)) = m.fields()
                        && app.prefix.target == actor
                        && matches!(app.prefix.definition, 251 | 253)
                    {
                        found.push((app.prefix.definition, app.prefix.duration()));
                    }
                }
                assert_eq!(found.len(), expected.len());
                for ((def, seconds), (k, d)) in found.into_iter().zip(expected) {
                    assert_eq!(def, k);
                    assert!((seconds - d).abs() < 0.005, "{seconds} vs {d}");
                }
            }
        });
    }

    #[tokio::test]
    async fn aral_shop_respawn_and_walking_back_in_start_distinct_compact_icons() {
        fixture(|room, _| {
            let actor = 1500;
            let pad = room.world.entities.position(0);
            let away = Position::default();
            room.visible[0].insert(1);
            room.world.entities.set_position(0, away);
            let now = 40 * TICK_HZ;
            tick(room, now, actor, None);
            let return_frames = tick(room, now + 1, actor, Some(pad));
            assert_eq!(return_frames.len(), 4);
            assert!(return_frames[0].is(Opcode::ActorRespawn));
            let recharge = application(&return_frames[1]);
            assert_eq!(
                (recharge.prefix.definition, recharge.prefix.duration_bits),
                (251, 0x4000)
            );
            assert_eq!(recharge.extras.unwrap().stacks, 7);
            assert_eq!(application(&return_frames[2]).prefix.definition, 174);
            let first = application(&return_frames[3]);
            assert_eq!((first.prefix.definition, first.prefix.source), (173, actor));
            assert!(first.extras.is_none());
            let expired = now + 1 + GRANT_TICKS;
            let cancel = tick(room, expired, actor, None);
            assert_eq!(cancel.len(), 1);
            assert_eq!(
                cancel[0].buff_mutation().unwrap().instance,
                first.prefix.instance
            );
            // 8033dd36 #29630..29635 has only 174 then 173 on a walk-in.
            room.world.entities.set_position(0, pad);
            let reentry = tick(room, expired + 1, actor, None);
            assert_eq!(reentry.len(), 2);
            assert_eq!(application(&reentry[0]).prefix.definition, 174);
            let second = application(&reentry[1]);
            assert_eq!(second.prefix.definition, 173);
            assert!(second.extras.is_none());
            assert_ne!(second.prefix.instance, first.prefix.instance);
        });
    }
}
