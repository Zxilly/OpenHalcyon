//! Authoritative mode controllers for Tutorial, Onslaught, Rumble, One For All, ARAM, and Bravery.

use crate::host::admin_views::RoomPhase;
use crate::room::Room;
use crate::room::state::Pick;
use halcyon_data::GameData;
use halcyon_protocol::RecommendedBuildPath;
use halcyon_protocol::ce::{KnownQueue, NativeMode};
use halcyon_sim::{BasicItem, Event, Kind, Position, TICK_HZ, World};
use halcyon_sim::{ItemEvent, LifecycleEvent};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Default hero roster used when full extracted `GameData` is absent (e.g. headless unit tests).
const FALLBACK_HERO_POOL: [&str; 12] = [
    "Ringo",
    "Koshka",
    "Catherine",
    "Skaarf",
    "Glaive",
    "Joule",
    "Ardan",
    "Celeste",
    "Taka",
    "Krul",
    "Vox",
    "Baron",
];

const BRAVERY_BOOTS: [BasicItem; 4] = [
    BasicItem::JourneyBoots,
    BasicItem::HalcyonChargers,
    BasicItem::WarTreads,
    BasicItem::TeleportBoots,
];

const BRAVERY_T3_POOL: [BasicItem; 20] = [
    BasicItem::Sorrowblade,
    BasicItem::BreakingPoint,
    BasicItem::TyrantsMonocle,
    BasicItem::Bonesaw,
    BasicItem::TensionBow,
    BasicItem::PoisonedShiv,
    BasicItem::Spellsword,
    BasicItem::Shatterglass,
    BasicItem::DragonsEye,
    BasicItem::Spellfire,
    BasicItem::BrokenMyth,
    BasicItem::EveOfHarvest,
    BasicItem::Clockwork,
    BasicItem::Frostburn,
    BasicItem::AlternatingCurrent,
    BasicItem::Aegis,
    BasicItem::MetalJacket,
    BasicItem::AtlasPauldron,
    BasicItem::Crucible,
    BasicItem::FountainOfRenewal,
];

pub(crate) fn splitmix64(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn distance(a: Position, b: Position) -> f32 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn available_heroes(data: Option<&GameData>) -> Vec<String> {
    if let Some(d) = data
        && !d.hero_names.is_empty()
    {
        return d.hero_names.clone();
    }
    FALLBACK_HERO_POOL
        .iter()
        .map(|name| (*name).to_owned())
        .collect()
}

fn assign_seat_hero(
    world: &mut World,
    picks: &mut [Pick],
    data: Option<&GameData>,
    seat: usize,
    hero_name: &str,
    locked: bool,
) {
    if let Some(d) = data {
        let _ = world.select_hero(seat, hero_name, d);
    }
    let skin = data
        .and_then(|d| d.indexed_skin(hero_name, None))
        .unwrap_or_else(|| halcyon_data::skins::default_skin_hash(hero_name));
    if let Some(pick) = picks.get_mut(seat) {
        pick.name = hero_name.to_owned();
        pick.skin = skin;
        pick.selected = true;
        pick.locked = locked;
    }
}

/// Guided Tutorial checkpoints progressed automatically or via `RequestLevelLogicEvent`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub(crate) enum TutorialCheckpoint {
    MoveToLane = 1,
    LearnAbility = 2,
    ClearFirstWave = 3,
    PurchaseFirstItem = 4,
    DestroyObjective = 5,
}

impl TutorialCheckpoint {
    pub(crate) const fn from_word(word: u32) -> Option<Self> {
        match word {
            1 => Some(Self::MoveToLane),
            2 => Some(Self::LearnAbility),
            3 => Some(Self::ClearFirstWave),
            4 => Some(Self::PurchaseFirstItem),
            5 => Some(Self::DestroyObjective),
            _ => None,
        }
    }

    pub(crate) const fn next(self) -> Option<Self> {
        match self {
            Self::MoveToLane => Some(Self::LearnAbility),
            Self::LearnAbility => Some(Self::ClearFirstWave),
            Self::ClearFirstWave => Some(Self::PurchaseFirstItem),
            Self::PurchaseFirstItem => Some(Self::DestroyObjective),
            Self::DestroyObjective => None,
        }
    }

    pub(crate) const fn objective(self) -> &'static str {
        match self {
            Self::MoveToLane => "Move into the lane to begin combat training",
            Self::LearnAbility => "Rank up one ability using a skill point",
            Self::ClearFirstWave => "Defeat an enemy minion or target",
            Self::PurchaseFirstItem => "Open the shop and purchase an item",
            Self::DestroyObjective => "Destroy the enemy Vain objective",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct TutorialState {
    pub current: Option<TutorialCheckpoint>,
    pub completed: Vec<TutorialCheckpoint>,
    pub paused: bool,
    pub origin: Position,
    pub origin_captured: bool,
    pub finished: bool,
}

impl Default for TutorialState {
    fn default() -> Self {
        Self {
            current: Some(TutorialCheckpoint::MoveToLane),
            completed: Vec::new(),
            paused: false,
            origin: Position::default(),
            origin_captured: false,
            finished: false,
        }
    }
}

impl TutorialState {
    pub(crate) fn current_objective(&self) -> &'static str {
        match self.current {
            Some(cp) => cp.objective(),
            None => "Tutorial complete",
        }
    }

    pub(crate) fn complete_checkpoint(&mut self, cp: TutorialCheckpoint) -> bool {
        if self.completed.contains(&cp) {
            return false;
        }
        self.completed.push(cp);
        if self.current == Some(cp) {
            self.current = cp.next();
            if self.current.is_none() {
                self.finished = true;
            }
        }
        true
    }

    pub(crate) fn advance_logic_event(&mut self, event_id: u32) -> Option<TutorialCheckpoint> {
        let target = if event_id == 0 {
            self.current?
        } else {
            TutorialCheckpoint::from_word(event_id)?
        };
        if self.complete_checkpoint(target) {
            Some(target)
        } else {
            None
        }
    }

    pub(crate) fn observe_tick(&mut self, world: &World, events: &[Event], paused: bool) {
        self.paused = paused;
        let Some(hero) = world.entities.iter_views().find(|e| e.kind == Kind::Hero) else {
            return;
        };
        if !self.origin_captured {
            self.origin = hero.position();
            self.origin_captured = true;
        }
        if distance(hero.position(), self.origin) >= 2.0 {
            self.complete_checkpoint(TutorialCheckpoint::MoveToLane);
        }
        if hero.ability_ranks().iter().any(|&r| r > 0) {
            self.complete_checkpoint(TutorialCheckpoint::LearnAbility);
        }
        if !hero.inventory.is_empty() {
            self.complete_checkpoint(TutorialCheckpoint::PurchaseFirstItem);
        }
        for ev in events {
            match ev {
                Event::Lifecycle(LifecycleEvent::Death { id, killer }) if *killer == hero.id => {
                    if let Some(victim) = world.entities.iter().find(|e| e.id == *id) {
                        if matches!(victim.kind, Kind::Tower | Kind::Crystal) {
                            self.complete_checkpoint(TutorialCheckpoint::DestroyObjective);
                        } else {
                            self.complete_checkpoint(TutorialCheckpoint::ClearFirstWave);
                        }
                    } else {
                        self.complete_checkpoint(TutorialCheckpoint::ClearFirstWave);
                    }
                }
                Event::Item(ItemEvent::Purchase(_)) => {
                    self.complete_checkpoint(TutorialCheckpoint::PurchaseFirstItem);
                }
                _ => {}
            }
        }
        if world.winner == Some(hero.team) {
            self.complete_checkpoint(TutorialCheckpoint::DestroyObjective);
        }
    }
}

/// Onslaught (Horde) best-of-5 elimination with shrinking storm safe zone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct OnslaughtState {
    pub round: u8,
    pub wins_needed: u8,
    pub round_wins: [u8; 2],
    pub round_ticks: u64,
    pub ring_center: Position,
    pub initial_radius: f32,
    pub min_radius: f32,
    pub ring_radius: f32,
    pub shrink_per_tick: f32,
    pub storm_damage_per_tick: f32,
}

impl Default for OnslaughtState {
    fn default() -> Self {
        Self {
            round: 1,
            wins_needed: 3,
            round_wins: [0, 0],
            round_ticks: 0,
            ring_center: Position { x: 0.0, y: 12.0 },
            initial_radius: 95.0,
            min_radius: 8.0,
            ring_radius: 95.0,
            shrink_per_tick: 0.15,
            storm_damage_per_tick: 40.0,
        }
    }
}

impl OnslaughtState {
    pub(crate) fn on_tick(&mut self, world: &mut World) {
        if world.winner.is_some() {
            return;
        }
        self.round_ticks = self.round_ticks.saturating_add(1);
        self.ring_radius = (self.ring_radius - self.shrink_per_tick).max(self.min_radius);

        let hero_snapshot: Vec<(u32, u8, Position, f32)> = world
            .entities
            .iter_views()
            .filter(|e| e.kind == Kind::Hero)
            .map(|e| (e.id, e.team, e.position(), e.hp()))
            .collect();

        for &(id, _, pos, hp) in &hero_snapshot {
            if hp <= 0.0 {
                world.suppress_hero_respawn(id);
            } else if distance(pos, self.ring_center) > self.ring_radius {
                let _ = world.apply_true_damage(id, self.storm_damage_per_tick);
                world.suppress_hero_respawn(id);
            }
        }

        let mut living = [0usize; 2];
        for e in world.entities.iter_views().filter(|e| e.kind == Kind::Hero) {
            if e.hp() > 0.0 && usize::from(e.team) < 2 {
                living[usize::from(e.team)] += 1;
            }
        }
        if living[0] == 0 || living[1] == 0 {
            let round_winner = if living[1] == 0 && living[0] > 0 {
                0
            } else if living[0] == 0 && living[1] > 0 {
                1
            } else {
                0
            };
            self.round_wins[usize::from(round_winner)] =
                self.round_wins[usize::from(round_winner)].saturating_add(1);
            if self.round_wins[usize::from(round_winner)] >= self.wins_needed {
                world.set_winner(round_winner);
            } else {
                self.round = self.round.saturating_add(1);
                self.round_ticks = 0;
                self.ring_radius = self.initial_radius;
                world.onslaught_reset_round(750);
            }
        }
    }
}

/// Rumble (5v5 on Halcyon Fold) accelerated gold/XP pace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RumbleState {
    pub starting_gold: u32,
    pub pace_interval_ticks: u64,
    pub bonus_gold_per_interval: u32,
    pub bonus_xp_per_interval: f32,
}

impl Default for RumbleState {
    fn default() -> Self {
        Self {
            starting_gold: 1_200,
            pace_interval_ticks: TICK_HZ,
            bonus_gold_per_interval: 8,
            bonus_xp_per_interval: 12.0,
        }
    }
}

impl RumbleState {
    pub(crate) fn on_tick(&self, world: &mut World) {
        if world.winner.is_none()
            && world.tick > 0
            && world.tick.is_multiple_of(self.pace_interval_ticks)
        {
            let _ = world.award_mode_pace(self.bonus_gold_per_interval, self.bonus_xp_per_interval);
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct TeamOneForAllLock {
    pub hero_name: String,
    pub unanimous: bool,
    pub votes: usize,
}

/// One For All: team-wide hero vote resolving unanimous/majority lock per side.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct OneForAllState {
    pub team_winners: [Option<TeamOneForAllLock>; 2],
    pub resolved: bool,
}

impl OneForAllState {
    pub(crate) fn resolve_team_locks(&mut self, room: &mut Room) {
        if self.resolved {
            return;
        }
        let seed = room.id.as_u128() as u64;
        let hero_pool = available_heroes(room.data.as_deref());
        let fallback_hero = hero_pool
            .first()
            .cloned()
            .unwrap_or_else(|| "Ringo".to_owned());

        for team in 0..2u8 {
            let mut team_seats = Vec::new();
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            for s in 0..room.picks.len() {
                if room.world.entities.get(s).is_some_and(|e| e.team == team) {
                    team_seats.push(s);
                    if room.picks[s].selected || room.seats.get(s).is_some_and(|st| st.locked) {
                        *counts.entry(room.picks[s].name.clone()).or_insert(0) += 1;
                    }
                }
            }
            let (winner, votes, unanimous) = if counts.is_empty() {
                (fallback_hero.clone(), 0, false)
            } else {
                let best_votes = counts.values().copied().max().unwrap_or(0);
                let tied: Vec<String> = counts
                    .iter()
                    .filter(|(_, count)| **count == best_votes)
                    .map(|(name, _)| name.clone())
                    .collect();
                let pick_idx = (splitmix64(seed ^ u64::from(team)) as usize) % tied.len();
                let winner = tied[pick_idx].clone();
                let unanimous = counts.len() == 1 && best_votes == team_seats.len();
                (winner, best_votes, unanimous)
            };

            for s in team_seats {
                assign_seat_hero(
                    &mut room.world,
                    &mut room.picks,
                    room.data.as_deref(),
                    s,
                    &winner,
                    true,
                );
                if let Some(seat_state) = room.seats.get_mut(s) {
                    seat_state.locked = true;
                }
            }
            self.team_winners[usize::from(team)] = Some(TeamOneForAllLock {
                hero_name: winner,
                unanimous,
                votes,
            });
        }
        self.resolved = true;
    }
}

/// ARAM: 5v5 All Random All Mid on Sovereign's Rise mid-only with team reroll pool.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct AramState {
    pub rerolls_left: [u8; 10],
    pub bench_pool: [Vec<String>; 2],
    pub configured_map: bool,
}

impl Default for AramState {
    fn default() -> Self {
        Self {
            rerolls_left: [2; 10],
            bench_pool: [Vec::new(), Vec::new()],
            configured_map: false,
        }
    }
}

impl AramState {
    pub(crate) fn assign_initial_random(&mut self, room: &mut Room) {
        let seed = room.id.as_u128() as u64;
        let heroes = available_heroes(room.data.as_deref());
        if heroes.is_empty() {
            return;
        }
        let mut used: [Vec<String>; 2] = [Vec::new(), Vec::new()];
        for seat in 0..room.picks.len() {
            let team = usize::from(room.world.entities.get(seat).map_or(0, |e| e.team)).min(1);
            let mut candidate =
                heroes[(splitmix64(seed ^ seat as u64) as usize) % heroes.len()].clone();
            if used[team].contains(&candidate)
                && let Some(unused) = heroes.iter().find(|h| !used[team].contains(h))
            {
                candidate = unused.clone();
            }
            used[team].push(candidate.clone());
            let locked = seat >= room.players.len();
            assign_seat_hero(
                &mut room.world,
                &mut room.picks,
                room.data.as_deref(),
                seat,
                &candidate,
                locked,
            );
        }
    }

    pub(crate) fn reroll(room: &mut Room, seat: usize) -> Result<String, &'static str> {
        if room.phase != RoomPhase::HeroSelect {
            return Err("rerolls are only allowed during hero select");
        }
        if room.seats.get(seat).is_some_and(|s| s.locked) {
            return Err("cannot reroll after locking hero");
        }
        let team = usize::from(room.world.entities.get(seat).map_or(0, |e| e.team)).min(1);
        let heroes = available_heroes(room.data.as_deref());
        let seed = room.id.as_u128() as u64;

        let FunModeState::Aram(ref mut aram) = room.fun_mode else {
            return Err("room is not in ARAM mode");
        };
        if aram.rerolls_left.get(seat).copied().unwrap_or(0) == 0 {
            return Err("no ARAM rerolls remaining");
        }
        let old_hero = room.picks[seat].name.clone();
        let active_team_heroes: Vec<String> = (0..room.picks.len())
            .filter(|&s| {
                room.world
                    .entities
                    .get_view(s)
                    .is_some_and(|e| usize::from(e.team) == team)
            })
            .map(|s| room.picks[s].name.clone())
            .collect();

        let mix = splitmix64(seed ^ ((seat as u64) << 16) ^ u64::from(aram.rerolls_left[seat]));
        let start = (mix as usize) % heroes.len();
        let replacement = (0..heroes.len())
            .map(|offset| &heroes[(start + offset) % heroes.len()])
            .find(|h| !active_team_heroes.contains(h) && !aram.bench_pool[team].contains(h))
            .or_else(|| heroes.iter().find(|h| **h != old_hero))
            .cloned()
            .ok_or("no alternate hero available")?;

        if !aram.bench_pool[team].contains(&old_hero) {
            aram.bench_pool[team].push(old_hero);
        }
        aram.rerolls_left[seat] -= 1;

        assign_seat_hero(
            &mut room.world,
            &mut room.picks,
            room.data.as_deref(),
            seat,
            &replacement,
            false,
        );
        Ok(replacement)
    }

    pub(crate) fn claim_from_pool(
        room: &mut Room,
        seat: usize,
        hero_name: &str,
    ) -> Result<String, &'static str> {
        if room.phase != RoomPhase::HeroSelect {
            return Err("bench swaps are only allowed during hero select");
        }
        if room.seats.get(seat).is_some_and(|s| s.locked) {
            return Err("cannot swap hero after locking");
        }
        let team = usize::from(room.world.entities.get(seat).map_or(0, |e| e.team)).min(1);
        let current = room.picks[seat].name.clone();
        let FunModeState::Aram(ref mut aram) = room.fun_mode else {
            return Err("room is not in ARAM mode");
        };
        let Some(pos) = aram.bench_pool[team].iter().position(|h| h == hero_name) else {
            return Err("requested hero is not in team reroll pool");
        };
        let claimed = aram.bench_pool[team].remove(pos);
        if !aram.bench_pool[team].contains(&current) {
            aram.bench_pool[team].push(current);
        }
        assign_seat_hero(
            &mut room.world,
            &mut room.picks,
            room.data.as_deref(),
            seat,
            &claimed,
            false,
        );
        Ok(claimed)
    }

    pub(crate) fn can_shop(room: &Room, seat: usize) -> bool {
        room.world
            .entities
            .get_view(seat)
            .filter(|e| e.kind == Kind::Hero)
            .is_some_and(|e| room.world.hero_at_fountain_or_dead(e.id))
    }
}

/// Bravery loadout locking each seat into a forced random hero + randomized build items.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct BraveryLoadout {
    pub hero_name: String,
    pub build_path: u8,
    pub target_items: Vec<BasicItem>,
}

impl BraveryLoadout {
    pub(crate) fn recommended_path(&self) -> RecommendedBuildPath {
        match self.build_path % 3 {
            0 => RecommendedBuildPath::Slot0,
            1 => RecommendedBuildPath::Slot1,
            _ => RecommendedBuildPath::Slot2,
        }
    }

    pub(crate) fn allows_item(&self, item: BasicItem) -> bool {
        self.target_items.contains(&item)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct BraveryState {
    pub loadouts: Vec<BraveryLoadout>,
}

impl BraveryState {
    pub(crate) fn assign_forced_loadouts(&mut self, room: &mut Room) {
        let seed = room.id.as_u128() as u64;
        let heroes = available_heroes(room.data.as_deref());
        self.loadouts.clear();

        for seat in 0..room.picks.len() {
            let h_mix = splitmix64(seed ^ (seat as u64 + 1));
            let hero_name = heroes[(h_mix as usize) % heroes.len()].clone();
            let build_path = (splitmix64(h_mix ^ 0x55) % 3) as u8;
            let boots = BRAVERY_BOOTS[(splitmix64(h_mix ^ 0xaa) as usize) % BRAVERY_BOOTS.len()];
            let mut items = vec![boots];
            let mut step = 1u64;
            while items.len() < 6 {
                let candidate =
                    BRAVERY_T3_POOL[(splitmix64(h_mix ^ step) as usize) % BRAVERY_T3_POOL.len()];
                if !items.contains(&candidate) {
                    items.push(candidate);
                }
                step += 1;
            }
            assign_seat_hero(
                &mut room.world,
                &mut room.picks,
                room.data.as_deref(),
                seat,
                &hero_name,
                true,
            );
            if let Some(seat_state) = room.seats.get_mut(seat) {
                seat_state.locked = true;
            }
            let loadout = BraveryLoadout {
                hero_name,
                build_path,
                target_items: items,
            };
            if let Some(seat_state) = room.seats.get_mut(seat) {
                seat_state.recommended_path = Some(loadout.recommended_path());
            }
            self.loadouts.push(loadout);
        }
    }

    pub(crate) fn allows_item(&self, seat: usize, item: BasicItem) -> bool {
        self.loadouts
            .get(seat)
            .is_some_and(|loadout| loadout.allows_item(item))
    }
}

/// Top-level per-room mode runtime state attached cleanly to `Room`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) enum FunModeState {
    #[default]
    None,
    Tutorial(TutorialState),
    Onslaught(OnslaughtState),
    Rumble(RumbleState),
    OneForAll(OneForAllState),
    Aram(AramState),
    Bravery(BraveryState),
}

impl FunModeState {
    pub(crate) fn for_queue(known_queue: Option<KnownQueue>) -> Self {
        match known_queue.map(KnownQueue::mode) {
            Some(NativeMode::Tutorial) => Self::Tutorial(TutorialState::default()),
            Some(NativeMode::Onslaught) => Self::Onslaught(OnslaughtState::default()),
            Some(NativeMode::Rumble) => Self::Rumble(RumbleState::default()),
            Some(NativeMode::OneForAll) => Self::OneForAll(OneForAllState::default()),
            Some(NativeMode::Aram) => Self::Aram(AramState::default()),
            Some(NativeMode::Bravery) => Self::Bravery(BraveryState::default()),
            _ => Self::None,
        }
    }
}

/// Initialize per-mode hero select locks / random loadouts right after room construction.
pub(crate) fn init_room_mode(room: &mut Room) {
    room.fun_mode = FunModeState::for_queue(room.known_queue);
    match &mut room.fun_mode {
        FunModeState::Aram(_) => {
            let mut aram = AramState::default();
            aram.assign_initial_random(room);
            room.fun_mode = FunModeState::Aram(aram);
        }
        FunModeState::Bravery(_) => {
            let mut bravery = BraveryState::default();
            bravery.assign_forced_loadouts(room);
            room.fun_mode = FunModeState::Bravery(bravery);
        }
        _ => {}
    }
}

/// Prepare authoritative mode world geometry before transitioning from `HeroSelect` -> `Loading`.
pub(crate) fn prepare_world(room: &mut Room) -> std::io::Result<()> {
    match room.known_queue.map(KnownQueue::mode) {
        Some(NativeMode::OneForAll) => {
            let mut state = match std::mem::take(&mut room.fun_mode) {
                FunModeState::OneForAll(s) => s,
                other => {
                    room.fun_mode = other;
                    OneForAllState::default()
                }
            };
            state.resolve_team_locks(room);
            room.fun_mode = FunModeState::OneForAll(state);
        }
        Some(NativeMode::Onslaught) if room.world.tick == 0 => {
            room.world
                .use_halcyon_fold()
                .map_err(std::io::Error::other)?;
            if let Some(data) = &room.data {
                room.world
                    .install_map_data(data)
                    .map_err(std::io::Error::other)?;
            }
        }
        Some(NativeMode::Rumble) if room.world.tick == 0 => {
            let starting_gold = match &room.fun_mode {
                FunModeState::Rumble(r) => r.starting_gold,
                _ => RumbleState::default().starting_gold,
            };
            room.world
                .use_rumble_fold_5v5(starting_gold)
                .map_err(std::io::Error::other)?;
            if let Some(data) = &room.data {
                room.world
                    .install_map_data(data)
                    .map_err(std::io::Error::other)?;
            }
        }
        Some(NativeMode::Aram) if room.world.tick == 0 => {
            if !room.world.is_5v5_enabled() {
                room.world
                    .use_sovereigns_rise_5v5(room.data.as_deref())
                    .map_err(std::io::Error::other)?;
            }
            room.world
                .configure_aram_mid_only(2_000, 3)
                .map_err(std::io::Error::other)?;
            if let FunModeState::Aram(ref mut aram) = room.fun_mode {
                aram.configured_map = true;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Check whether `HeroSelection` or `DraftRerollHero` or `DraftSwap*` is permitted in this mode.
pub(crate) fn locks_manual_hero_selection(room: &Room) -> bool {
    matches!(
        room.known_queue.map(KnownQueue::mode),
        Some(NativeMode::Aram | NativeMode::Bravery)
    )
}

pub(crate) fn allows_reroll_or_swap(room: &Room) -> bool {
    !matches!(
        room.known_queue.map(KnownQueue::mode),
        Some(NativeMode::Bravery)
    )
}

/// Authoritative shop validation for ARAM (fountain/death) and Bravery (randomized build).
pub(crate) fn allows_shop_purchase(room: &Room, seat: usize, template: u32) -> bool {
    let Some(item) = BasicItem::from_template(template) else {
        return false;
    };
    match &room.fun_mode {
        FunModeState::Aram(_) => AramState::can_shop(room, seat),
        FunModeState::Bravery(bravery) => bravery.allows_item(seat, item),
        _ => true,
    }
}

/// Authoritative `QuickBuy` target validation/selection respecting Bravery build locks & ARAM shop rules.
pub(crate) fn allows_quick_buy(room: &Room, seat: usize, target_or_slot: u32) -> bool {
    match &room.fun_mode {
        FunModeState::Aram(_) => AramState::can_shop(room, seat),
        FunModeState::Bravery(bravery) => match BasicItem::from_template(target_or_slot) {
            Some(item) => bravery.allows_item(seat, item),
            None => matches!(target_or_slot, 0..=2 | u32::MAX),
        },
        _ => true,
    }
}

pub(crate) fn on_tick(room: &mut Room, events: &[Event]) {
    let paused = room.tutorial_paused;
    match &mut room.fun_mode {
        FunModeState::Tutorial(t) => {
            let before = t.current;
            t.observe_tick(&room.world, events, paused);
            if t.current != before {
                tracing::debug!(
                    objective = t.current_objective(),
                    "tutorial objective updated"
                );
            }
        }
        FunModeState::Onslaught(o) => o.on_tick(&mut room.world),
        FunModeState::Rumble(r) => r.on_tick(&mut room.world),
        _ => {}
    }
}

pub(crate) fn on_tutorial_pause_changed(room: &mut Room) {
    if let FunModeState::Tutorial(ref mut t) = room.fun_mode {
        t.paused = room.tutorial_paused;
    }
}

pub(crate) fn on_tutorial_logic_event(room: &mut Room, event_id: u32) -> bool {
    if let FunModeState::Tutorial(ref mut t) = room.fun_mode {
        let advanced = t.advance_logic_event(event_id).is_some();
        if advanced {
            tracing::debug!(
                objective = t.current_objective(),
                "tutorial checkpoint completed"
            );
        }
        return advanced;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::manager::Rooms;
    use halcyon_protocol::Opcode;
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    fn test_rooms() -> Rooms {
        Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 8, None)
    }

    fn alloc_mode_room(rooms: &Rooms, mode: &str, player_count: usize) -> Uuid {
        let id = Uuid::new_v4();
        let players: Vec<Uuid> = (0..player_count).map(|_| Uuid::new_v4()).collect();
        let half = player_count / 2;
        let teams = if player_count == 1 {
            Vec::new()
        } else {
            (0..player_count).map(|i| u8::from(i >= half)).collect()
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
        id
    }

    #[tokio::test]
    async fn tutorial_progresses_checkpoints_and_honors_pause_resume() {
        let rooms = test_rooms();
        let id = alloc_mode_room(&rooms, "tutorial", 1);
        let shared = rooms.room(id).unwrap();
        let mut r = shared.lock().unwrap();
        r.phase = RoomPhase::Running;

        assert_eq!(
            match &r.fun_mode {
                FunModeState::Tutorial(t) => (t.current, t.paused),
                _ => panic!("expected Tutorial mode"),
            },
            (Some(TutorialCheckpoint::MoveToLane), false)
        );

        // PauseTutorial (0x0475) freezes world progression and updates tutorial state.
        let pause =
            halcyon_protocol::Message::known(Opcode::PauseTutorial, 1u32.to_be_bytes().to_vec());
        let ack = r.receive(0, 1, pause).unwrap();
        assert_eq!(ack.len(), 1);
        assert!(r.tutorial_paused);
        let paused_tick = r.world.tick;
        r.tick();
        assert_eq!(r.world.tick, paused_tick);

        // Resume via flag=0.
        let resume =
            halcyon_protocol::Message::known(Opcode::PauseTutorial, 0u32.to_be_bytes().to_vec());
        r.receive(0, 1, resume).unwrap();
        assert!(!r.tutorial_paused);

        // Progress checkpoints deterministically.
        for expected in [1u32, 2, 3, 4, 5] {
            let msg = halcyon_protocol::Message::known(
                Opcode::RequestLevelLogicEvent,
                expected.to_be_bytes().to_vec(),
            );
            let _ = r.receive(0, 1, msg).unwrap();
        }
        match &r.fun_mode {
            FunModeState::Tutorial(t) => {
                assert!(t.finished);
                assert_eq!(t.completed.len(), 5);
                assert_eq!(t.current_objective(), "Tutorial complete");
            }
            _ => panic!("expected Tutorial mode"),
        }
    }

    #[tokio::test]
    async fn onslaught_shrinks_storm_ring_applies_true_damage_and_runs_best_of_five() {
        let rooms = test_rooms();
        let id = alloc_mode_room(&rooms, "onslaught", 6);
        let shared = rooms.room(id).unwrap();
        let mut r = shared.lock().unwrap();
        prepare_world(&mut r).unwrap();
        r.phase = RoomPhase::Running;

        let initial_radius = match &r.fun_mode {
            FunModeState::Onslaught(o) => o.ring_radius,
            _ => panic!("expected Onslaught"),
        };

        // Tick once -> ring radius strictly shrinks.
        r.tick();
        let after_radius = match &r.fun_mode {
            FunModeState::Onslaught(o) => o.ring_radius,
            _ => panic!("expected Onslaught"),
        };
        assert!(after_radius < initial_radius);

        // Place team 1 outside the storm ring and verify they take true damage & wipe for round win 1.
        for round in 1..=3u8 {
            for idx in 0..r.world.entities.len() {
                if r.world.entities[idx].kind == Kind::Hero && r.world.entities[idx].team == 1 {
                    r.world
                        .entities
                        .set_position(idx, Position { x: 200.0, y: 200.0 });
                    r.world.entities.set_hp(idx, 35.0);
                }
            }
            r.tick();
            let (curr_round, wins) = match &r.fun_mode {
                FunModeState::Onslaught(o) => (o.round, o.round_wins),
                _ => panic!("expected Onslaught"),
            };
            assert_eq!(wins, [round, 0]);
            if round < 3 {
                assert_eq!(curr_round, round + 1);
                // After round reset, all heroes are revived at home.
                assert!(
                    r.world
                        .entities
                        .iter_views()
                        .filter(|e| e.kind == Kind::Hero)
                        .all(|e| e.hp() > 0.0)
                );
                assert!(r.world.winner.is_none());
            } else {
                assert_eq!(r.world.winner, Some(0));
            }
        }
    }

    #[tokio::test]
    async fn rumble_deploys_10_heroes_on_halcyon_fold_with_accelerated_pace() {
        let rooms = test_rooms();
        let id = alloc_mode_room(&rooms, "rumble", 10);
        let shared = rooms.room(id).unwrap();
        let mut r = shared.lock().unwrap();
        prepare_world(&mut r).unwrap();
        r.phase = RoomPhase::Running;

        assert_eq!(
            r.world
                .entities
                .iter_views()
                .filter(|e| e.kind == Kind::Hero)
                .count(),
            10
        );
        let g0 = r.world.entities.gold(0);
        let xp0 = r.world.entities.xp(0);
        for _ in 0..TICK_HZ {
            r.tick();
        }
        assert!(r.world.entities.gold(0) > g0);
        assert!(r.world.entities.xp(0) > xp0 || r.world.entities.level(0) > 1);
    }

    #[tokio::test]
    async fn one_for_all_resolves_majority_and_unanimous_votes_per_team() {
        let rooms = test_rooms();
        let id = alloc_mode_room(&rooms, "one_for_all", 10);
        let shared = rooms.room(id).unwrap();
        let mut r = shared.lock().unwrap();

        // Team 0 (seats 0..5) majority votes Skaarf (4) over Koshka (1); Team 1 (seats 5..10) unanimous Glaive (5).
        for s in 0..4 {
            r.picks[s].name = "Skaarf".into();
            r.picks[s].selected = true;
            r.seats[s].locked = true;
        }
        r.picks[4].name = "Koshka".into();
        r.picks[4].selected = true;
        r.seats[4].locked = true;
        for s in 5..10 {
            r.picks[s].name = "Glaive".into();
            r.picks[s].selected = true;
            r.seats[s].locked = true;
        }

        prepare_world(&mut r).unwrap();
        for pick in r.picks.iter().take(5) {
            assert_eq!(pick.name, "Skaarf");
        }
        for pick in r.picks.iter().skip(5).take(5) {
            assert_eq!(pick.name, "Glaive");
        }
        match &r.fun_mode {
            FunModeState::OneForAll(ofa) => {
                let t0 = ofa.team_winners[0].as_ref().unwrap();
                let t1 = ofa.team_winners[1].as_ref().unwrap();
                assert_eq!(t0.hero_name, "Skaarf");
                assert!(!t0.unanimous);
                assert_eq!(t1.hero_name, "Glaive");
                assert!(t1.unanimous);
            }
            _ => panic!("expected OneForAll"),
        }
    }

    #[tokio::test]
    async fn aram_supports_reroll_pool_mid_only_and_fountain_or_death_shop_restriction() {
        let rooms = test_rooms();
        let id = alloc_mode_room(&rooms, "aram", 10);
        let shared = rooms.room(id).unwrap();
        let mut r = shared.lock().unwrap();

        let original = r.picks[0].name.clone();
        // Reroll via AramState adds original hero to team bench pool and picks new hero.
        let rerolled = AramState::reroll(&mut r, 0).unwrap();
        assert_ne!(rerolled, original);
        assert_eq!(r.picks[0].name, rerolled);

        // Teammate on seat 1 can claim `original` directly from bench pool.
        let claimed = AramState::claim_from_pool(&mut r, 1, &original).unwrap();
        assert_eq!(claimed, original);
        assert_eq!(r.picks[1].name, original);

        prepare_world(&mut r).unwrap();
        r.phase = RoomPhase::Running;

        // Seat 0 at fountain can shop; moving to mid lane forbids shopping until death or return.
        assert!(allows_shop_purchase(
            &r,
            0,
            BasicItem::WeaponBlade.template()
        ));
        r.world
            .entities
            .set_position(0, Position { x: 0.0, y: 0.0 });
        assert!(!allows_shop_purchase(
            &r,
            0,
            BasicItem::WeaponBlade.template()
        ));
        r.world.entities.set_hp(0, 0.0);
        assert!(allows_shop_purchase(
            &r,
            0,
            BasicItem::WeaponBlade.template()
        ));
    }

    #[tokio::test]
    async fn bravery_enforces_random_hero_lockout_and_randomized_build_constraint() {
        let rooms = test_rooms();
        let id = alloc_mode_room(&rooms, "bravery", 10);
        let shared = rooms.room(id).unwrap();
        let mut r = shared.lock().unwrap();

        assert!(r.seats.iter().all(|s| s.locked));
        assert!(!allows_reroll_or_swap(&r));
        assert!(locks_manual_hero_selection(&r));

        let (allowed_item, forbidden_item) = match &r.fun_mode {
            FunModeState::Bravery(b) => {
                let loadout = &b.loadouts[0];
                let allowed = loadout.target_items[1];
                let forbidden = BRAVERY_T3_POOL
                    .iter()
                    .copied()
                    .find(|item| !loadout.allows_item(*item))
                    .unwrap();
                (allowed, forbidden)
            }
            _ => panic!("expected Bravery"),
        };

        r.phase = RoomPhase::Running;
        r.world.entities.set_gold(0, 10_000);
        assert!(allows_shop_purchase(&r, 0, allowed_item.template()));
        assert!(!allows_shop_purchase(&r, 0, forbidden_item.template()));

        let wire_actor = u32::from(crate::replication::messages::wire_id(
            r.world.entities[0].id,
        ));
        // Forbidden item must be rejected on wire ShopRequest path.
        assert!(
            r.receive(
                0,
                1,
                halcyon_protocol::BuyItemBody {
                    actor: wire_actor,
                    item: forbidden_item.template()
                }
                .encode()
            )
            .is_ok()
        );
        assert!(r.world.entities[0].inventory.is_empty());

        // Allowed randomized item must succeed.
        assert!(allows_shop_purchase(&r, 0, allowed_item.template()));
        let buy_ack = r
            .receive(
                0,
                1,
                halcyon_protocol::BuyItemBody {
                    actor: wire_actor,
                    item: allowed_item.template(),
                }
                .encode(),
            )
            .unwrap();
        assert!(!buy_ack.is_empty() || !r.world.entities[0].inventory.is_empty());
        assert!(
            r.world.entities[0]
                .inventory
                .iter()
                .any(|h| h.kind == allowed_item)
        );
    }
}
