//! Authoritative Practice (`5v5_practice`) sandbox commands and dummy DPS telemetry.

use crate::room::Room;
use halcyon_data::EntityTemplate;
use halcyon_protocol::ce::KnownQueue;
use halcyon_sim::CombatEvent;
use halcyon_sim::{Event, Kind, Position, TICK_HZ, World};
use serde::{Deserialize, Serialize};

const DPS_WINDOW_TICKS: u64 = 5 * TICK_HZ;
const DEFAULT_OPENING_GOLD: u32 = 600;

/// Bosses that Practice mode can spawn on demand.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum PracticeBoss {
    Ghostwing = 1,
    Blackclaw = 2,
    Kraken = 3,
}

impl PracticeBoss {
    pub(crate) const fn template(self) -> EntityTemplate {
        match self {
            Self::Ghostwing => EntityTemplate::Ghostwing,
            Self::Blackclaw => EntityTemplate::BlackclawUncaptured,
            Self::Kraken => EntityTemplate::HfKrakenJungle,
        }
    }
}

/// Structured sandbox commands strictly gated to `KnownQueue::is_practice()`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum PracticeCommand {
    AddGold { amount: u32 },
    AddLevel { levels: u8 },
    MaxLevel,
    ResetCooldowns,
    SetZeroCooldowns { enabled: bool },
    ToggleZeroCooldowns,
    SpawnDummy { x: f32, y: f32 },
    ClearDummies,
    ToggleMinions,
    SpawnWave,
    SpawnBoss { boss: PracticeBoss },
    ResetMatch,
}

/// Wire discriminant codes carried inside `Opcode::RequestLevelLogicEvent` (`0x0486`).
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PracticeLogicEvent {
    AddGold = 1,
    AddLevel = 2,
    MaxLevel = 3,
    ResetCooldowns = 4,
    ToggleZeroCooldowns = 5,
    SpawnDummy = 6,
    ClearDummies = 7,
    ToggleMinions = 8,
    SpawnWave = 9,
    SpawnGhostwing = 10,
    SpawnBlackclaw = 11,
    SpawnKraken = 12,
    ResetMatch = 13,
}

impl PracticeLogicEvent {
    pub(crate) const fn from_word(word: u32) -> Option<Self> {
        match word {
            1 => Some(Self::AddGold),
            2 => Some(Self::AddLevel),
            3 => Some(Self::MaxLevel),
            4 => Some(Self::ResetCooldowns),
            5 => Some(Self::ToggleZeroCooldowns),
            6 => Some(Self::SpawnDummy),
            7 => Some(Self::ClearDummies),
            8 => Some(Self::ToggleMinions),
            9 => Some(Self::SpawnWave),
            10 => Some(Self::SpawnGhostwing),
            11 => Some(Self::SpawnBlackclaw),
            12 => Some(Self::SpawnKraken),
            13 => Some(Self::ResetMatch),
            _ => None,
        }
    }

    pub(crate) const fn into_command(self, hero_pos: Position) -> PracticeCommand {
        match self {
            Self::AddGold => PracticeCommand::AddGold { amount: 1_000 },
            Self::AddLevel => PracticeCommand::AddLevel { levels: 1 },
            Self::MaxLevel => PracticeCommand::MaxLevel,
            Self::ResetCooldowns => PracticeCommand::ResetCooldowns,
            Self::ToggleZeroCooldowns => PracticeCommand::ToggleZeroCooldowns,
            Self::SpawnDummy => PracticeCommand::SpawnDummy {
                x: hero_pos.x + 3.0,
                y: hero_pos.y,
            },
            Self::ClearDummies => PracticeCommand::ClearDummies,
            Self::ToggleMinions => PracticeCommand::ToggleMinions,
            Self::SpawnWave => PracticeCommand::SpawnWave,
            Self::SpawnGhostwing => PracticeCommand::SpawnBoss {
                boss: PracticeBoss::Ghostwing,
            },
            Self::SpawnBlackclaw => PracticeCommand::SpawnBoss {
                boss: PracticeBoss::Blackclaw,
            },
            Self::SpawnKraken => PracticeCommand::SpawnBoss {
                boss: PracticeBoss::Kraken,
            },
            Self::ResetMatch => PracticeCommand::ResetMatch,
        }
    }
}

/// Rolling damage & DPS tracker for a spawned Practice training dummy.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct DummyTracker {
    pub entity_id: u32,
    pub position: Position,
    pub spawn_tick: u64,
    pub total_damage: f64,
    pub last_damage_tick: Option<u64>,
    pub recent_hits: Vec<(u64, f64)>,
}

impl DummyTracker {
    fn prune(&mut self, current_tick: u64) {
        let cutoff = current_tick.saturating_sub(DPS_WINDOW_TICKS);
        self.recent_hits.retain(|(t, _)| *t >= cutoff);
    }

    pub(crate) fn record_damage(&mut self, tick: u64, amount: f64) {
        if amount <= 0.0 || !amount.is_finite() {
            return;
        }
        self.total_damage += amount;
        self.last_damage_tick = Some(tick);
        self.recent_hits.push((tick, amount));
        self.prune(tick);
    }

    pub(crate) fn recent_damage(&mut self, current_tick: u64) -> f64 {
        self.prune(current_tick);
        self.recent_hits.iter().map(|(_, amt)| *amt).sum()
    }

    pub(crate) fn dps(&mut self, current_tick: u64) -> f64 {
        let dmg = self.recent_damage(current_tick);
        let Some(&(first_tick, _)) = self.recent_hits.first() else {
            return 0.0;
        };
        let span_ticks = current_tick.saturating_sub(first_tick).saturating_add(1);
        let elapsed_secs = (span_ticks as f64 / TICK_HZ as f64).clamp(1.0, 5.0);
        dmg / elapsed_secs
    }

    pub(crate) fn snapshot(&mut self, current_tick: u64) -> DummyDpsSnapshot {
        let recent_damage = self.recent_damage(current_tick);
        let dps = self.dps(current_tick);
        DummyDpsSnapshot {
            entity_id: self.entity_id,
            total_damage: self.total_damage,
            recent_damage,
            dps,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct DummyDpsSnapshot {
    pub entity_id: u32,
    pub total_damage: f64,
    pub recent_damage: f64,
    pub dps: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PracticeOutcome {
    pub gold: u32,
    pub level: u8,
    pub skill_points: u8,
    pub zero_cooldowns: bool,
    pub minions_paused: bool,
    pub spawned_ids: Vec<u32>,
    pub dummies: Vec<DummyDpsSnapshot>,
}

/// Authoritative per-room Practice sandbox runtime state.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct PracticeState {
    pub initialized: bool,
    pub opening_gold: u32,
    pub zero_cooldowns: bool,
    pub minions_paused: bool,
    pub dummies: Vec<DummyTracker>,
}

impl PracticeState {
    pub(crate) fn ensure_opening_gold(&mut self, world: &World) {
        if !self.initialized {
            self.opening_gold = world
                .entities
                .iter_views()
                .find(|e| e.kind == Kind::Hero)
                .map_or(DEFAULT_OPENING_GOLD, |e| e.gold());
            self.initialized = true;
        }
    }

    pub(crate) fn observe_tick(&mut self, world: &mut World, events: &[Event]) {
        self.ensure_opening_gold(world);
        let tick = world.tick;

        if !self.dummies.is_empty() {
            for ev in events {
                if let Event::Combat(CombatEvent::Damage { target, amount, .. }) = ev
                    && let Some(dummy) = self.dummies.iter_mut().find(|d| d.entity_id == *target)
                {
                    dummy.record_damage(tick, f64::from(*amount));
                }
            }
            for dummy in &mut self.dummies {
                dummy.prune(tick);
                world.practice_top_up_dummy(dummy.entity_id);
            }
        }

        if self.zero_cooldowns {
            clear_all_hero_cooldowns(world);
        }
    }

    pub(crate) fn clear_cooldowns_on_cast(&self, world: &mut World, actor_id: u32) {
        if self.zero_cooldowns {
            let _ = world.practice_reset_cooldowns(actor_id);
        }
    }
}

fn clear_all_hero_cooldowns(world: &mut World) {
    let hero_ids: Vec<u32> = world
        .entities
        .iter_views()
        .filter(|e| e.kind == Kind::Hero)
        .map(|e| e.id)
        .collect();
    for id in hero_ids {
        let _ = world.practice_reset_cooldowns(id);
    }
}

pub(crate) fn execute(
    room: &mut Room,
    seat: usize,
    command: PracticeCommand,
) -> Result<PracticeOutcome, &'static str> {
    if !room.known_queue.is_some_and(KnownQueue::is_practice) {
        return Err("practice sandbox commands require a practice queue");
    }
    if room.world.winner.is_some() {
        return Err("match has already ended");
    }
    let actor_id = room
        .world
        .entities
        .get_view(seat)
        .filter(|e| e.kind == Kind::Hero)
        .map(|e| e.id)
        .ok_or("missing hero entity for seat")?;

    room.practice.ensure_opening_gold(&room.world);
    let mut spawned_ids = Vec::new();

    match command {
        PracticeCommand::AddGold { amount } => {
            room.world
                .practice_add_gold(actor_id, amount)
                .map_err(|_| "failed to grant gold")?;
        }
        PracticeCommand::AddLevel { levels } => {
            room.world
                .practice_add_levels(actor_id, levels)
                .map_err(|_| "failed to level hero")?;
        }
        PracticeCommand::MaxLevel => {
            room.world
                .practice_set_max_level(actor_id)
                .map_err(|_| "failed to set max level")?;
        }
        PracticeCommand::ResetCooldowns => {
            room.world
                .practice_reset_cooldowns(actor_id)
                .map_err(|_| "failed to reset cooldowns")?;
        }
        PracticeCommand::SetZeroCooldowns { enabled } => {
            room.practice.zero_cooldowns = enabled;
            if enabled {
                clear_all_hero_cooldowns(&mut room.world);
            }
        }
        PracticeCommand::ToggleZeroCooldowns => {
            room.practice.zero_cooldowns = !room.practice.zero_cooldowns;
            if room.practice.zero_cooldowns {
                clear_all_hero_cooldowns(&mut room.world);
            }
        }
        PracticeCommand::SpawnDummy { x, y } => {
            if !x.is_finite() || !y.is_finite() {
                return Err("dummy coordinates must be finite");
            }
            let pos = Position { x, y };
            let id = room.world.practice_spawn_dummy(pos);
            let tick = room.world.tick;
            room.practice.dummies.push(DummyTracker {
                entity_id: id,
                position: pos,
                spawn_tick: tick,
                total_damage: 0.0,
                last_damage_tick: None,
                recent_hits: Vec::new(),
            });
            spawned_ids.push(id);
        }
        PracticeCommand::ClearDummies => {
            let ids: Vec<u32> = room.practice.dummies.iter().map(|d| d.entity_id).collect();
            room.world.practice_clear_dummies(&ids);
            room.practice.dummies.clear();
        }
        PracticeCommand::ToggleMinions => {
            room.practice.minions_paused = !room.practice.minions_paused;
            room.world
                .practice_set_minions_paused(room.practice.minions_paused);
        }
        PracticeCommand::SpawnWave => {
            spawned_ids = room.world.practice_spawn_wave();
        }
        PracticeCommand::SpawnBoss { boss } => {
            let id = room
                .world
                .practice_spawn_boss(boss.template())
                .map_err(|_| "failed to spawn practice boss")?;
            spawned_ids.push(id);
        }
        PracticeCommand::ResetMatch => {
            let opening_gold = room.practice.opening_gold;
            room.world.practice_reset_match(opening_gold);
            room.practice.dummies.clear();
            room.practice.zero_cooldowns = false;
            room.practice.minions_paused = false;
            room.tutorial_paused = false;
            room.combat = Default::default();
            room.surrender = Default::default();
        }
    }

    let hero = room.world.entities.view(seat);
    let tick = room.world.tick;
    let dummies = room
        .practice
        .dummies
        .iter_mut()
        .map(|d| d.snapshot(tick))
        .collect();

    Ok(PracticeOutcome {
        gold: hero.gold(),
        level: hero.level(),
        skill_points: hero.skill_points(),
        zero_cooldowns: room.practice.zero_cooldowns,
        minions_paused: room.practice.minions_paused,
        spawned_ids,
        dummies,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::admin_views::RoomPhase;
    use crate::host::manager::Rooms;
    use halcyon_protocol::Opcode;
    use halcyon_sim::{AbilitySlot, CastTarget, Command};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    fn practice_rooms() -> Rooms {
        Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 8, None)
    }

    fn reserve_running_room(rooms: &Rooms, mode: &str, player_count: usize) -> Uuid {
        let id = Uuid::new_v4();
        let players: Vec<Uuid> = (0..player_count).map(|_| Uuid::new_v4()).collect();
        let teams = if player_count == 1 {
            Vec::new()
        } else {
            (0..player_count).map(|i| u8::from(i >= 5)).collect()
        };
        rooms
            .reserve(Reservation {
                match_id: id,
                players: players.clone(),
                teams,
                mode: mode.into(),
                difficulty: None,
                talent_levels: Vec::new(),
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut r = shared.lock().unwrap();
        for &p in &players {
            let (tx, _) = mpsc::channel(32);
            r.attach(p, tx, watch::channel(false).0).unwrap();
        }
        r.phase = RoomPhase::Running;
        id
    }

    #[tokio::test]
    async fn practice_commands_execute_all_sandbox_controls_and_track_dummy_dps() {
        let rooms = practice_rooms();
        let id = reserve_running_room(&rooms, "5v5_practice", 1);
        let shared = rooms.room(id).unwrap();
        let mut r = shared.lock().unwrap();

        let opening_gold = r.world.entities.gold(0);
        assert_eq!(opening_gold, 600);
        let gold_out = execute(&mut r, 0, PracticeCommand::AddGold { amount: 2500 }).unwrap();
        assert_eq!(gold_out.gold, opening_gold + 2500);

        let lvl_out = execute(&mut r, 0, PracticeCommand::AddLevel { levels: 2 }).unwrap();
        assert_eq!((lvl_out.level, lvl_out.skill_points), (3, 3));

        let max_out = execute(&mut r, 0, PracticeCommand::MaxLevel).unwrap();
        assert_eq!((max_out.level, max_out.skill_points), (12, 12));

        let actor_id = r.world.entities[0].id;
        r.world
            .command(actor_id, Command::Learn(AbilitySlot::B))
            .unwrap();
        r.world
            .command(
                actor_id,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        for _ in 0..4 {
            r.tick();
        }
        assert!(r.world.actor_cooldowns(actor_id).unwrap()[1] > 0);
        execute(&mut r, 0, PracticeCommand::ResetCooldowns).unwrap();
        assert_eq!(r.world.actor_cooldowns(actor_id).unwrap(), [0, 0, 0]);

        let zcd = execute(&mut r, 0, PracticeCommand::ToggleZeroCooldowns).unwrap();
        assert!(zcd.zero_cooldowns);
        r.world
            .command(
                actor_id,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        for _ in 0..4 {
            r.tick();
        }
        assert_eq!(r.world.actor_cooldowns(actor_id).unwrap(), [0, 0, 0]);
        let room = &mut *r;
        room.practice
            .clear_cooldowns_on_cast(&mut room.world, actor_id);
        assert_eq!(room.world.actor_cooldowns(actor_id).unwrap(), [0, 0, 0]);

        // Spawn targetable dummy in attack range, attack it, verify live DPS snapshot & cleanup.
        let hero_pos = room.world.entities.position(0);
        let dummy_res = execute(
            room,
            0,
            PracticeCommand::SpawnDummy {
                x: hero_pos.x + 2.0,
                y: hero_pos.y,
            },
        )
        .unwrap();
        let dummy_id = dummy_res.spawned_ids[0];
        room.world
            .command(actor_id, Command::Attack(dummy_id))
            .unwrap();
        for _ in 0..25 {
            room.tick();
        }
        let tick_now = room.world.tick;
        let snap = room.practice.dummies[0].snapshot(tick_now);
        assert!(snap.total_damage > 0.0);
        assert!(snap.recent_damage > 0.0);
        assert!(snap.dps > 0.0);

        execute(&mut r, 0, PracticeCommand::ClearDummies).unwrap();
        assert!(r.practice.dummies.is_empty());
        assert!(!r.world.entities.iter_views().any(|e| e.id == dummy_id));

        // Minion wave toggle & immediate wave spawn.
        let min_out = execute(&mut r, 0, PracticeCommand::ToggleMinions).unwrap();
        assert!(min_out.minions_paused);
        let wave_out = execute(&mut r, 0, PracticeCommand::SpawnWave).unwrap();
        // Both teams get five mid and four on each side lane on Rise.
        assert_eq!(wave_out.spawned_ids.len(), 2 * (5 + 4 + 4));

        // Spawn bosses (Ghostwing, Blackclaw, Kraken).
        for boss in [
            PracticeBoss::Ghostwing,
            PracticeBoss::Blackclaw,
            PracticeBoss::Kraken,
        ] {
            let boss_out = execute(&mut r, 0, PracticeCommand::SpawnBoss { boss }).unwrap();
            assert_eq!(boss_out.spawned_ids.len(), 1);
            assert!(
                r.world
                    .entities
                    .iter_views()
                    .any(|e| e.id == boss_out.spawned_ids[0])
            );
        }

        // Reset match returns hero gold, level, cooldowns, minions, dummies cleanly.
        let reset = execute(&mut r, 0, PracticeCommand::ResetMatch).unwrap();
        assert_eq!(reset.gold, opening_gold);
        assert_eq!(reset.level, 1);
        assert_eq!(reset.skill_points, 1);
        assert!(!reset.zero_cooldowns);
        assert!(!reset.minions_paused);
        assert!(reset.dummies.is_empty());
    }

    #[tokio::test]
    async fn practice_commands_are_strictly_rejected_outside_practice_queue() {
        let rooms = practice_rooms();
        for (queue, players) in [
            ("5v5_pvp_casual", 10),
            ("tutorial", 1),
            ("5v5_bots_solo", 1),
        ] {
            let id = reserve_running_room(&rooms, queue, players);
            let shared = rooms.room(id).unwrap();
            let mut r = shared.lock().unwrap();
            let err = execute(&mut r, 0, PracticeCommand::AddGold { amount: 500 }).unwrap_err();
            assert_eq!(err, "practice sandbox commands require a practice queue");

            // Wire RequestLevelLogicEvent(1) must NOT grant practice gold in non-practice rooms.
            let before_gold = r.world.entities.gold(0);
            let body = 1u32.to_be_bytes().to_vec();
            let msg = halcyon_protocol::Message::known(Opcode::RequestLevelLogicEvent, body);
            let _ = r.receive(0, 1, msg);
            assert_eq!(r.world.entities.gold(0), before_gold);
        }
    }

    #[tokio::test]
    async fn practice_commands_work_over_request_level_logic_event_wire_opcode() {
        let rooms = practice_rooms();
        let id = reserve_running_room(&rooms, "5v5_practice", 1);
        let shared = rooms.room(id).unwrap();
        let mut r = shared.lock().unwrap();

        let send_logic = |room: &mut Room, code: PracticeLogicEvent| {
            let body = (code as u32).to_be_bytes().to_vec();
            let msg = halcyon_protocol::Message::known(Opcode::RequestLevelLogicEvent, body);
            room.receive(0, 1, msg).unwrap();
        };

        let opening_gold = r.world.entities.gold(0);
        send_logic(&mut r, PracticeLogicEvent::AddGold);
        assert_eq!(r.world.entities.gold(0), opening_gold + 1000);
        send_logic(&mut r, PracticeLogicEvent::MaxLevel);
        assert_eq!(r.world.entities.level(0), 12);
        send_logic(&mut r, PracticeLogicEvent::ToggleZeroCooldowns);
        assert!(r.practice.zero_cooldowns);
        send_logic(&mut r, PracticeLogicEvent::SpawnDummy);
        assert_eq!(r.practice.dummies.len(), 1);
        send_logic(&mut r, PracticeLogicEvent::ClearDummies);
        assert!(r.practice.dummies.is_empty());
        send_logic(&mut r, PracticeLogicEvent::SpawnGhostwing);
        send_logic(&mut r, PracticeLogicEvent::SpawnBlackclaw);
        send_logic(&mut r, PracticeLogicEvent::SpawnKraken);
        send_logic(&mut r, PracticeLogicEvent::ResetMatch);
        assert_eq!(r.world.entities.level(0), 1);
    }

    #[tokio::test]
    async fn rooms_practice_command_host_api_gates_strictly_to_practice_rooms() {
        let rooms = practice_rooms();
        let prac_id = reserve_running_room(&rooms, "5v5_practice", 1);
        let (prac_player, opening_gold) = {
            let shared = rooms.room(prac_id).unwrap();
            let room = shared.lock().unwrap();
            (room.players[0], room.world.entities.gold(0))
        };
        let out = rooms
            .practice_command(
                prac_id,
                prac_player,
                PracticeCommand::AddGold { amount: 777 },
            )
            .unwrap();
        assert_eq!(out.gold, opening_gold + 777);

        let casual_id = reserve_running_room(&rooms, "5v5_pvp_casual", 10);
        let casual_player = rooms.room(casual_id).unwrap().lock().unwrap().players[0];
        let err = rooms
            .practice_command(
                casual_id,
                casual_player,
                PracticeCommand::AddGold { amount: 777 },
            )
            .unwrap_err();
        assert_eq!(err, "practice sandbox commands require a practice queue");
    }
}
