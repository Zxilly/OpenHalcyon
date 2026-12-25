//! Authoritative 5v5 Casual and Ranked Ban/Pick/Swap draft state machine.

use crate::replication::messages::wire_id;
use crate::{Pick, Seat};
use halcyon_data::{EntityTemplate, GameData};
use halcyon_protocol::DraftHeroChoice;
use halcyon_protocol::ce::{KnownQueue, NativeMode};
use halcyon_protocol::draft::{
    DraftAction, RankedDraftPhase, RankedDraftSeat, RankedDraftStatePacket,
};
use halcyon_sim::{Kind, World};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

const RANKED_TURN_SECONDS: f32 = 30.0;
// 102405 and 147219 both show 53 seconds with ~7s elapsed in the
// simultaneous 5v5 pick. The 0459 clock must agree with auto-lock.
const CASUAL_PICK_SECONDS: f32 = 60.0;

/// Closed distinction between simultaneous 5v5 Casual pick/lock and turn-based Ranked BP/Swap.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Draft5v5Mode {
    Casual,
    RankedBp,
}

/// Closed phase state of a 5v5 Ban/Pick/Swap draft.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Draft5v5Phase {
    Ban { turn: u8 },
    Pick { turn: u8 },
    Swap,
    Complete,
}

impl Draft5v5Phase {
    pub(crate) const fn to_wire(self) -> RankedDraftPhase {
        match self {
            Self::Ban { .. } => RankedDraftPhase::Ban,
            Self::Pick { .. } => RankedDraftPhase::Pick,
            Self::Swap => RankedDraftPhase::Swap,
            Self::Complete => RankedDraftPhase::Complete,
        }
    }

    /// `0x045B` byte `+2133`: the client indexes `ban_teams[active_turn - 1]` during
    /// bans (`0xacc96c`) and compares seat row `+162` minus one with it during picks
    /// (`0xacbaa8`), so ban turns are 1-based and pick turns stay 0-based.
    pub(crate) const fn active_turn_byte(self) -> u8 {
        match self {
            Self::Ban { turn } => turn.saturating_add(1),
            Self::Pick { turn } => turn,
            Self::Swap | Self::Complete => 0,
        }
    }
}

/// Closed rejection reasons for invalid 5v5 draft actions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Draft5v5Error {
    WrongPhase,
    WrongTurn,
    AlreadyLocked,
    HeroBanned,
    HeroAlreadyTaken,
    InvalidHero,
    HeroNotOwned,
    SkinNotOwned,
    SameTeamRequired,
    SeatNotLocked,
    NoPendingSwap,
    InvalidSwapTarget,
}

/// Per-seat hero and skin entitlements enforced when `enforce_ownership` is enabled.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct SeatEntitlements {
    pub(crate) owned_heroes: BTreeSet<String>,
    pub(crate) owned_skins: BTreeSet<u32>,
}

/// Authoritative draft hero and skin ownership configuration (`false` by default).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct OwnershipPolicy {
    pub(crate) enforce_ownership: bool,
    pub(crate) free_hero_rotation: BTreeSet<String>,
    pub(crate) seat_entitlements: BTreeMap<usize, SeatEntitlements>,
}

pub(crate) fn canonical_hero_id(raw: &str) -> String {
    let trimmed = raw.trim();
    let trimmed = trimmed
        .strip_prefix("hero:")
        .unwrap_or(trimmed)
        .strip_prefix('*')
        .and_then(|s| s.strip_suffix('*'))
        .unwrap_or(trimmed);
    match trimmed {
        "Krul" => "Hero009".to_owned(),
        "Skaarf" => "Hero010".to_owned(),
        "Rona" => "Hero016".to_owned(),
        "Taka" => "Sayoc".to_owned(),
        other => other.to_owned(),
    }
}

pub(crate) fn default_skin_for(data: Option<&GameData>, hero_name: &str) -> u32 {
    data.and_then(|d| d.indexed_skin(hero_name, None))
        .unwrap_or_else(|| halcyon_data::skins::default_skin_hash(hero_name))
}

fn is_catalog_skin_for_hero(data: Option<&GameData>, hero_name: &str, skin_id: u32) -> bool {
    if skin_id == 0 || skin_id == default_skin_for(data, hero_name) {
        return true;
    }
    match data {
        Some(d) => {
            d.indexed_skin(hero_name, Some(skin_id)) == Some(skin_id)
                || d.skin_names.iter().any(|name| {
                    name.starts_with(&format!("{hero_name}_"))
                        && halcyon_protocol::skin_hash(name) == skin_id
                })
        }
        None => true,
    }
}

impl OwnershipPolicy {
    pub(crate) fn is_hero_usable(&self, seat: usize, hero_name: &str, is_bot: bool) -> bool {
        if !self.enforce_ownership || is_bot {
            return true;
        }
        let canon = canonical_hero_id(hero_name);
        self.free_hero_rotation.contains(&canon)
            || self
                .free_hero_rotation
                .iter()
                .any(|h| canonical_hero_id(h) == canon)
            || self.seat_entitlements.get(&seat).is_some_and(|ent| {
                ent.owned_heroes.contains(&canon)
                    || ent
                        .owned_heroes
                        .iter()
                        .any(|h| canonical_hero_id(h) == canon)
            })
    }

    pub(crate) fn is_skin_usable(
        &self,
        seat: usize,
        hero_name: &str,
        skin_id: u32,
        is_bot: bool,
        data: Option<&GameData>,
    ) -> bool {
        let default_skin = default_skin_for(data, hero_name);
        if skin_id == 0
            || skin_id == default_skin
            || skin_id == halcyon_data::skins::default_skin_hash(hero_name)
        {
            return true;
        }
        if !self.enforce_ownership || is_bot {
            return true;
        }
        self.seat_entitlements
            .get(&seat)
            .is_some_and(|ent| ent.owned_skins.contains(&skin_id))
    }

    pub(crate) fn sanitize_pick_skin(
        &self,
        seat: usize,
        is_bot: bool,
        pick: &mut Pick,
        data: Option<&GameData>,
    ) {
        if self.enforce_ownership
            && !is_bot
            && !pick.name.is_empty()
            && !self.is_skin_usable(seat, &pick.name, pick.skin, false, data)
        {
            pick.skin = default_skin_for(data, &pick.name);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PendingSwap {
    pub(crate) requester: usize,
    pub(crate) target: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DraftOutcome {
    pub(crate) state_changed: bool,
    pub(crate) start_loading: bool,
    pub(crate) echo: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum DraftTimeoutOutcome {
    None,
    Updated,
    StartLoading,
    Dodged { dodger_seats: Vec<usize> },
}

#[derive(Clone, Debug)]
pub(crate) struct Draft5v5 {
    pub(crate) mode: Draft5v5Mode,
    pub(crate) is_private: bool,
    pub(crate) dodges_on_timeout: bool,
    pub(crate) phase: Draft5v5Phase,
    pub(crate) bans: [u32; 4],
    pub(crate) hovered_ban: Option<u32>,
    pub(crate) ban_order: Vec<usize>,
    pub(crate) pick_blocks: Vec<Vec<usize>>,
    pub(crate) pick_order: Vec<usize>,
    pub(crate) pending_swap: Option<PendingSwap>,
    pub(crate) swap_ready: [bool; 10],
    pub(crate) role_selectors: [Option<u8>; 10],
    pub(crate) step_started: Instant,
    pub(crate) ownership: OwnershipPolicy,
}

impl Draft5v5 {
    pub(crate) fn for_room(known_queue: Option<KnownQueue>, world: &World) -> Option<Self> {
        let native = known_queue.map(KnownQueue::mode);
        let mode = match native {
            Some(NativeMode::RankedFive | NativeMode::RankedFold | NativeMode::PrivateDraft) => {
                Draft5v5Mode::RankedBp
            }
            Some(
                NativeMode::CasualFive
                | NativeMode::Private
                | NativeMode::PrivateBots
                | NativeMode::CoopBots
                | NativeMode::Practice
                | NativeMode::Rumble
                | NativeMode::OneForAll
                | NativeMode::Aram
                | NativeMode::Bravery,
            ) => Draft5v5Mode::Casual,
            Some(
                NativeMode::Aral
                | NativeMode::CasualFold
                | NativeMode::Blitz
                | NativeMode::SoloBots
                | NativeMode::Tutorial
                | NativeMode::Onslaught,
            ) => {
                return None;
            }
            None => Draft5v5Mode::Casual,
        };
        let is_private = matches!(
            native,
            Some(NativeMode::Private | NativeMode::PrivateDraft | NativeMode::PrivateBots)
        );
        let dodges_on_timeout = matches!(
            native,
            Some(NativeMode::RankedFive | NativeMode::RankedFold)
        );

        let schedule = build_schedule(world)?;

        let phase = match mode {
            Draft5v5Mode::RankedBp => {
                if !schedule.ban_order.is_empty() {
                    Draft5v5Phase::Ban { turn: 0 }
                } else {
                    Draft5v5Phase::Pick { turn: 0 }
                }
            }
            Draft5v5Mode::Casual => Draft5v5Phase::Pick { turn: 0 },
        };

        Some(Self {
            mode,
            is_private,
            dodges_on_timeout,
            phase,
            bans: [0; 4],
            hovered_ban: None,
            ban_order: schedule.ban_order,
            pick_blocks: schedule.pick_blocks,
            pick_order: schedule.pick_order,
            pending_swap: None,
            swap_ready: [false; 10],
            role_selectors: [None; 10],
            step_started: Instant::now(),
            ownership: OwnershipPolicy::default(),
        })
    }

    pub(crate) fn configure_ownership(&mut self, ownership: OwnershipPolicy) {
        self.ownership = ownership;
    }

    fn rebuild_schedule(&mut self, world: &World) {
        if let Some(schedule) = build_schedule(world) {
            self.ban_order = schedule.ban_order;
            self.pick_blocks = schedule.pick_blocks;
            self.pick_order = schedule.pick_order;
            self.hovered_ban = None;
        }
    }

    pub(crate) fn is_ranked(&self) -> bool {
        self.mode == Draft5v5Mode::RankedBp
    }

    pub(crate) fn active_ban_seat(&self) -> Option<usize> {
        match self.phase {
            Draft5v5Phase::Ban { turn } => self.ban_order.get(usize::from(turn)).copied(),
            _ => None,
        }
    }

    pub(crate) fn active_pick_block(&self) -> &[usize] {
        let Draft5v5Phase::Pick { turn } = self.phase else {
            return &[];
        };
        let mut offset = 0usize;
        for block in &self.pick_blocks {
            let end = offset + block.len();
            if usize::from(turn) < end {
                return block;
            }
            offset = end;
        }
        &[]
    }

    pub(crate) fn is_banned(&self, hero_id: u32) -> bool {
        hero_id != 0 && self.bans.contains(&hero_id)
    }

    pub(crate) fn handle_action(
        &mut self,
        seat: usize,
        action: DraftAction,
        world: &mut World,
        seats: &mut [Seat],
        picks: &mut [Pick],
        data: Option<&GameData>,
    ) -> Result<DraftOutcome, Draft5v5Error> {
        match action {
            DraftAction::SelectSlotOrTeam { slot } => {
                if !self.is_private {
                    return Err(Draft5v5Error::WrongPhase);
                }
                if is_seat_locked(seat, seats, picks) {
                    return Err(Draft5v5Error::AlreadyLocked);
                }
                if matches!(self.phase, Draft5v5Phase::Swap | Draft5v5Phase::Complete) {
                    return Err(Draft5v5Error::WrongPhase);
                }
                if self.mode == Draft5v5Mode::RankedBp
                    && (!matches!(self.phase, Draft5v5Phase::Ban { turn: 0 })
                        || self.bans != [0; 4]
                        || (0..seats.len()).any(|s| seats[s].locked))
                {
                    return Err(Draft5v5Error::WrongPhase);
                }
                let Some(target) = resolve_private_swap_target(seat, slot, world, seats, picks)?
                else {
                    return Ok(DraftOutcome {
                        state_changed: false,
                        start_loading: false,
                        echo: true,
                    });
                };
                let team_a = world.entities[seat].team;
                let team_b = world.entities[target].team;
                world.entities[seat].team = team_b;
                world.entities[target].team = team_a;
                let pos_a = world.entities.position(seat);
                world
                    .entities
                    .set_position(seat, world.entities.position(target));
                world.entities.set_position(target, pos_a);
                self.rebuild_schedule(world);
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading: false,
                    echo: true,
                })
            }
            DraftAction::SelectRole { selector } => {
                if matches!(self.phase, Draft5v5Phase::Complete) {
                    return Err(Draft5v5Error::WrongPhase);
                }
                if !self.is_private {
                    return Err(Draft5v5Error::WrongPhase);
                }
                if seat < self.role_selectors.len() {
                    self.role_selectors[seat] = (selector != u8::MAX).then_some(selector);
                }
                if let Some(pick) = picks.get_mut(seat) {
                    if selector == u8::MAX {
                        pick.preferences.set_position(None);
                    } else if let Some(pos) =
                        halcyon_protocol::draft::DraftPosition::from_wire(selector)
                    {
                        pick.preferences.set_position(Some(pos));
                    }
                }
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading: false,
                    echo: true,
                })
            }
            DraftAction::SelectPosition { position } => {
                if let Some(pick) = picks.get_mut(seat) {
                    pick.preferences.set_position(position);
                }
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading: false,
                    echo: true,
                })
            }
            DraftAction::SelectBuildPath { build_path } => {
                if let Some(pick) = picks.get_mut(seat) {
                    pick.preferences.set_build(build_path);
                }
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading: false,
                    echo: true,
                })
            }
            DraftAction::SelectBan { hero_id } => {
                if self.mode != Draft5v5Mode::RankedBp {
                    return Err(Draft5v5Error::WrongPhase);
                }
                if self.active_ban_seat() != Some(seat) {
                    return Err(Draft5v5Error::WrongTurn);
                }
                if hero_id == 0 {
                    self.hovered_ban = None;
                } else {
                    if self.is_banned(hero_id) {
                        return Err(Draft5v5Error::HeroBanned);
                    }
                    if hero_name_for_template(data, hero_id).is_none() {
                        return Err(Draft5v5Error::InvalidHero);
                    }
                    self.hovered_ban = Some(hero_id);
                }
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading: false,
                    echo: true,
                })
            }
            DraftAction::ConfirmBan { .. } => {
                let Draft5v5Phase::Ban { turn } = self.phase else {
                    return Err(Draft5v5Error::WrongPhase);
                };
                if self.mode != Draft5v5Mode::RankedBp || self.active_ban_seat() != Some(seat) {
                    return Err(Draft5v5Error::WrongTurn);
                }
                let hero_id = self.hovered_ban.ok_or(Draft5v5Error::InvalidHero)?;
                if self.is_banned(hero_id) {
                    return Err(Draft5v5Error::HeroBanned);
                }
                self.bans[usize::from(turn)] = hero_id;
                self.hovered_ban = None;
                self.advance_ban(turn);
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading: false,
                    echo: true,
                })
            }
            DraftAction::SkipBan { .. } => {
                let Draft5v5Phase::Ban { turn } = self.phase else {
                    return Err(Draft5v5Error::WrongPhase);
                };
                if self.mode != Draft5v5Mode::RankedBp || self.active_ban_seat() != Some(seat) {
                    return Err(Draft5v5Error::WrongTurn);
                }
                self.bans[usize::from(turn)] = 0;
                self.hovered_ban = None;
                self.advance_ban(turn);
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading: false,
                    echo: true,
                })
            }
            DraftAction::SelectHero { .. } | DraftAction::SelectHeroWithSkin { .. } => {
                let (hero_id, choice) =
                    action.hero_selection().ok_or(Draft5v5Error::InvalidHero)?;
                if !matches!(self.phase, Draft5v5Phase::Pick { .. }) {
                    return Err(Draft5v5Error::WrongPhase);
                }
                if seats[seat].locked {
                    return Err(Draft5v5Error::AlreadyLocked);
                }
                if self.mode == Draft5v5Mode::RankedBp {
                    if !self.active_pick_block().contains(&seat) {
                        return Err(Draft5v5Error::WrongTurn);
                    }
                    if self.is_banned(hero_id) {
                        return Err(Draft5v5Error::HeroBanned);
                    }
                    if is_hero_locked_elsewhere(hero_id, seat, world, seats, picks) {
                        return Err(Draft5v5Error::HeroAlreadyTaken);
                    }
                }
                let name =
                    hero_name_for_template(data, hero_id).ok_or(Draft5v5Error::InvalidHero)?;
                let is_bot = world.entities.get(seat).is_some_and(|e| e.bot);
                if !self.ownership.is_hero_usable(seat, &name, is_bot) {
                    return Err(Draft5v5Error::HeroNotOwned);
                }
                apply_hero_selection(seat, &name, hero_id, choice, world, picks, data)?;
                if let Some(pick) = picks.get_mut(seat) {
                    self.ownership.sanitize_pick_skin(seat, is_bot, pick, data);
                }
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading: false,
                    echo: true,
                })
            }
            DraftAction::LockHero { .. } => {
                let Draft5v5Phase::Pick { turn } = self.phase else {
                    return Err(Draft5v5Error::WrongPhase);
                };
                if seats[seat].locked {
                    return Ok(DraftOutcome {
                        state_changed: false,
                        start_loading: false,
                        echo: true,
                    });
                }
                let is_bot = world.entities.get(seat).is_some_and(|e| e.bot);
                let current_template = world.entities.get(seat).map_or(0, |e| u32::from(e.type_id));
                let current_hero = picks
                    .get(seat)
                    .filter(|p| !p.name.is_empty())
                    .map(|p| p.name.clone())
                    .or_else(|| hero_name_for_template(data, current_template))
                    .unwrap_or_default();
                if self.ownership.enforce_ownership && !is_bot {
                    if current_hero.is_empty()
                        || !self.ownership.is_hero_usable(seat, &current_hero, false)
                    {
                        return Err(Draft5v5Error::HeroNotOwned);
                    }
                    if let Some(pick) = picks.get_mut(seat) {
                        self.ownership.sanitize_pick_skin(seat, false, pick, data);
                    }
                }
                if self.mode == Draft5v5Mode::RankedBp {
                    if !self.active_pick_block().contains(&seat) {
                        return Err(Draft5v5Error::WrongTurn);
                    }
                    let template_id = current_template;
                    if self.is_banned(template_id) {
                        return Err(Draft5v5Error::HeroBanned);
                    }
                    if is_hero_locked_elsewhere(template_id, seat, world, seats, picks) {
                        return Err(Draft5v5Error::HeroAlreadyTaken);
                    }
                }
                seats[seat].locked = true;
                picks[seat].selected = true;
                picks[seat].locked = true;
                let mut start_loading = false;
                if self.mode == Draft5v5Mode::RankedBp {
                    if self
                        .pick_order
                        .iter()
                        .all(|&s| is_seat_locked(s, seats, picks))
                    {
                        self.phase = Draft5v5Phase::Swap;
                        self.step_started = Instant::now();
                    } else {
                        let next_turn = self.next_unlocked_pick_turn(turn, seats, picks);
                        self.phase = Draft5v5Phase::Pick { turn: next_turn };
                        self.step_started = Instant::now();
                    }
                } else if seats.iter().all(|s| s.locked) {
                    self.phase = Draft5v5Phase::Complete;
                    start_loading = true;
                }
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading,
                    echo: true,
                })
            }
            DraftAction::SwapRequest { first, second } => {
                if self.mode != Draft5v5Mode::RankedBp || self.phase != Draft5v5Phase::Swap {
                    return Err(Draft5v5Error::WrongPhase);
                }
                let target = resolve_swap_partner(seat, first, second, picks.len())
                    .ok_or(Draft5v5Error::InvalidSwapTarget)?;
                if !is_seat_locked(seat, seats, picks) || !is_seat_locked(target, seats, picks) {
                    return Err(Draft5v5Error::SeatNotLocked);
                }
                if world.entities[seat].team != world.entities[target].team {
                    return Err(Draft5v5Error::SameTeamRequired);
                }
                self.pending_swap = Some(PendingSwap {
                    requester: seat,
                    target,
                });
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading: false,
                    echo: true,
                })
            }
            DraftAction::SwapResponse { first, second } => {
                if self.mode != Draft5v5Mode::RankedBp || self.phase != Draft5v5Phase::Swap {
                    return Err(Draft5v5Error::WrongPhase);
                }
                let swap = self.pending_swap.ok_or(Draft5v5Error::NoPendingSwap)?;
                if seat != swap.target {
                    return Err(Draft5v5Error::WrongTurn);
                }
                let a = resolve_seat(first, seats.len());
                let b = resolve_seat(second, seats.len());
                // Match Android `sub_8e0880`: `[requester, responder]` indicates rejection.
                let rejected = a == Some(swap.requester) && b == Some(swap.target);
                self.pending_swap = None;
                if !rejected {
                    if self.ownership.enforce_ownership {
                        let req_bot = world.entities.get(swap.requester).is_some_and(|e| e.bot);
                        let tgt_bot = world.entities.get(swap.target).is_some_and(|e| e.bot);
                        let req_new_hero = picks[swap.target].name.clone();
                        let tgt_new_hero = picks[swap.requester].name.clone();
                        if !self
                            .ownership
                            .is_hero_usable(swap.requester, &req_new_hero, req_bot)
                            || !self
                                .ownership
                                .is_hero_usable(swap.target, &tgt_new_hero, tgt_bot)
                        {
                            return Err(Draft5v5Error::HeroNotOwned);
                        }
                    }
                    swap_seat_heroes(swap.requester, swap.target, world, picks, data);
                    for seat_idx in [swap.requester, swap.target] {
                        let is_bot = world.entities.get(seat_idx).is_some_and(|e| e.bot);
                        if let Some(pick) = picks.get_mut(seat_idx) {
                            self.ownership
                                .sanitize_pick_skin(seat_idx, is_bot, pick, data);
                        }
                    }
                }
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading: false,
                    echo: true,
                })
            }
            DraftAction::SwapCancel { .. } | DraftAction::SwapDecline { .. } => {
                if self.mode != Draft5v5Mode::RankedBp || self.phase != Draft5v5Phase::Swap {
                    return Err(Draft5v5Error::WrongPhase);
                }
                let swap = self.pending_swap.ok_or(Draft5v5Error::NoPendingSwap)?;
                if seat != swap.requester && seat != swap.target {
                    return Err(Draft5v5Error::WrongTurn);
                }
                self.pending_swap = None;
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading: false,
                    echo: true,
                })
            }
            DraftAction::ReadyControl { control } => {
                if self.mode != Draft5v5Mode::RankedBp || self.phase != Draft5v5Phase::Swap {
                    return Ok(DraftOutcome {
                        state_changed: false,
                        start_loading: false,
                        echo: true,
                    });
                }
                if seat < self.swap_ready.len() {
                    self.swap_ready[seat] = control != 0;
                }
                let all_humans_ready = (0..seats.len())
                    .filter(|&i| !world.entities[i].bot)
                    .all(|i| self.swap_ready[i]);
                let start_loading = all_humans_ready;
                if start_loading {
                    self.pending_swap = None;
                    self.phase = Draft5v5Phase::Complete;
                }
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading,
                    echo: true,
                })
            }
            DraftAction::SelectSkin { skin_id, .. } => {
                let is_bot = world.entities.get(seat).is_some_and(|e| e.bot);
                if self.ownership.enforce_ownership && !is_bot {
                    let hero_name = picks.get(seat).map(|p| p.name.clone()).unwrap_or_default();
                    if hero_name.is_empty()
                        || !is_catalog_skin_for_hero(data, &hero_name, skin_id)
                        || !self
                            .ownership
                            .is_skin_usable(seat, &hero_name, skin_id, false, data)
                    {
                        if let Some(pick) = picks.get_mut(seat) {
                            pick.skin = default_skin_for(data, &hero_name);
                        }
                        return Err(Draft5v5Error::SkinNotOwned);
                    }
                    if let Some(pick) = picks.get_mut(seat) {
                        pick.skin = if skin_id == 0 {
                            default_skin_for(data, &hero_name)
                        } else {
                            skin_id
                        };
                    }
                }
                Ok(DraftOutcome {
                    state_changed: true,
                    start_loading: false,
                    echo: true,
                })
            }
        }
    }

    pub(crate) fn phase_seconds(&self) -> f32 {
        match self.mode {
            Draft5v5Mode::RankedBp => RANKED_TURN_SECONDS,
            Draft5v5Mode::Casual => CASUAL_PICK_SECONDS,
        }
    }

    pub(crate) fn ranked_packet(&self, world: &World, picks: &[Pick]) -> RankedDraftStatePacket {
        let elapsed = self.step_started.elapsed().as_secs_f32();
        let remaining = (self.phase_seconds() - elapsed).max(0.0);
        let seats = std::array::from_fn(|idx| {
            let Some(actor) = world.entities.get(idx).filter(|e| e.kind == Kind::Hero) else {
                return RankedDraftSeat::default();
            };
            let Some(pick) = picks.get(idx) else {
                return RankedDraftSeat::default();
            };
            RankedDraftSeat {
                present: true,
                seat_index: idx as u8,
                selected: pick.selected,
                locked: pick.locked,
                position: pick.preferences.position_raw(),
                build_path: pick.preferences.build_raw(),
                team: actor.team + 1,
                actor_wire_id: wire_id(actor.id),
                hero_template: if pick.selected {
                    actor.type_id
                } else {
                    u16::MAX
                },
            }
        });
        let ban_teams = std::array::from_fn(|slot| {
            self.ban_order
                .get(slot)
                .and_then(|&seat| world.entities.get(seat))
                .map_or(0, |actor| actor.team + 1)
        });
        let ban_locked = self.bans.map(|hero| hero != 0);
        let mut bans = self.bans;
        if let (Draft5v5Phase::Ban { turn }, Some(hovered)) = (self.phase, self.hovered_ban)
            && let Some(slot) = bans.get_mut(usize::from(turn))
        {
            *slot = hovered;
        }
        RankedDraftStatePacket {
            phase: self.phase.to_wire(),
            active_turn: self.phase.active_turn_byte(),
            ban_teams,
            bans,
            ban_locked,
            seats,
            timer_remaining_seconds: remaining,
            timer_total_seconds: self.phase_seconds(),
        }
    }

    fn advance_ban(&mut self, current_turn: u8) {
        let next = usize::from(current_turn) + 1;
        if next < self.ban_order.len() {
            self.phase = Draft5v5Phase::Ban { turn: next as u8 };
        } else {
            self.phase = Draft5v5Phase::Pick { turn: 0 };
        }
        self.step_started = Instant::now();
    }

    fn next_unlocked_pick_turn(&self, current_turn: u8, seats: &[Seat], picks: &[Pick]) -> u8 {
        let mut offset = 0usize;
        for block in &self.pick_blocks {
            let end = offset + block.len();
            if usize::from(current_turn) < end {
                // Keep advancing inside the active snake block as long as any seat is unlocked.
                let any_unlocked = block.iter().any(|&s| !is_seat_locked(s, seats, picks));
                if any_unlocked {
                    return current_turn;
                }
                return end.min(self.pick_order.len().saturating_sub(1)) as u8;
            }
            offset = end;
        }
        current_turn
    }

    pub(crate) fn advance_timeout(
        &mut self,
        world: &mut World,
        seats: &mut [Seat],
        picks: &mut [Pick],
        data: Option<&GameData>,
    ) -> DraftTimeoutOutcome {
        if matches!(self.phase, Draft5v5Phase::Complete)
            || self.step_started.elapsed().as_secs_f32() < self.phase_seconds()
        {
            return DraftTimeoutOutcome::None;
        }
        match self.phase {
            Draft5v5Phase::Ban { turn } => {
                if let Some(slot) = self.bans.get_mut(usize::from(turn)) {
                    *slot = 0;
                }
                self.hovered_ban = None;
                self.advance_ban(turn);
                DraftTimeoutOutcome::Updated
            }
            Draft5v5Phase::Pick { turn } => {
                if self.mode == Draft5v5Mode::RankedBp {
                    let block = self.active_pick_block().to_vec();
                    let mut missing = Vec::new();
                    for seat in block {
                        if is_seat_locked(seat, seats, picks) {
                            continue;
                        }
                        let is_human =
                            seat < seats.len() && world.entities.get(seat).is_some_and(|e| !e.bot);
                        if !is_human {
                            let _ = lock_fallback_hero(
                                seat,
                                FallbackPolicy {
                                    bans: &self.bans,
                                    ownership: &self.ownership,
                                    unique_required: true,
                                },
                                world,
                                seats,
                                picks,
                                data,
                            );
                            continue;
                        }
                        let tid = world.entities.get(seat).map_or(0, |e| u32::from(e.type_id));
                        let hovered_name = picks
                            .get(seat)
                            .filter(|p| !p.name.is_empty())
                            .map(|p| p.name.clone())
                            .or_else(|| hero_name_for_template(data, tid));
                        let valid_hover = picks.get(seat).is_some_and(|p| p.selected)
                            && tid != 0
                            && !self.is_banned(tid)
                            && !is_hero_locked_elsewhere(tid, seat, world, seats, picks)
                            && (!self.ownership.enforce_ownership
                                || hovered_name.as_deref().is_some_and(|n| {
                                    self.ownership.is_hero_usable(seat, n, false)
                                }));
                        if valid_hover {
                            seats[seat].locked = true;
                            picks[seat].locked = true;
                            if let Some(pick) = picks.get_mut(seat) {
                                self.ownership.sanitize_pick_skin(seat, false, pick, data);
                            }
                        } else {
                            missing.push(seat);
                        }
                    }
                    if !missing.is_empty() {
                        if self.dodges_on_timeout {
                            return DraftTimeoutOutcome::Dodged {
                                dodger_seats: missing,
                            };
                        }
                        for seat in missing {
                            let _ = lock_fallback_hero(
                                seat,
                                FallbackPolicy {
                                    bans: &self.bans,
                                    ownership: &self.ownership,
                                    unique_required: true,
                                },
                                world,
                                seats,
                                picks,
                                data,
                            );
                        }
                    }
                    if self
                        .pick_order
                        .iter()
                        .all(|&s| is_seat_locked(s, seats, picks))
                    {
                        self.phase = Draft5v5Phase::Swap;
                        self.step_started = Instant::now();
                    } else {
                        let next_turn = self.next_unlocked_pick_turn(turn, seats, picks);
                        self.phase = Draft5v5Phase::Pick { turn: next_turn };
                        self.step_started = Instant::now();
                    }
                    DraftTimeoutOutcome::Updated
                } else {
                    for seat in 0..seats.len() {
                        if seats[seat].locked {
                            continue;
                        }
                        let is_bot = world.entities.get(seat).is_some_and(|e| e.bot);
                        let tid = world.entities.get(seat).map_or(0, |e| u32::from(e.type_id));
                        let hovered_name = picks
                            .get(seat)
                            .filter(|p| !p.name.is_empty())
                            .map(|p| p.name.clone())
                            .or_else(|| hero_name_for_template(data, tid));
                        let usable_hover = picks.get(seat).is_some_and(|p| p.selected)
                            && (!self.ownership.enforce_ownership
                                || is_bot
                                || hovered_name.as_deref().is_some_and(|n| {
                                    self.ownership.is_hero_usable(seat, n, is_bot)
                                }));
                        if usable_hover {
                            seats[seat].locked = true;
                            picks[seat].locked = true;
                            if let Some(pick) = picks.get_mut(seat) {
                                self.ownership.sanitize_pick_skin(seat, is_bot, pick, data);
                            }
                        } else {
                            let _ = lock_fallback_hero(
                                seat,
                                FallbackPolicy {
                                    bans: &self.bans,
                                    ownership: &self.ownership,
                                    unique_required: false,
                                },
                                world,
                                seats,
                                picks,
                                data,
                            );
                        }
                    }
                    self.phase = Draft5v5Phase::Complete;
                    self.step_started = Instant::now();
                    DraftTimeoutOutcome::StartLoading
                }
            }
            Draft5v5Phase::Swap => {
                self.pending_swap = None;
                self.phase = Draft5v5Phase::Complete;
                self.step_started = Instant::now();
                DraftTimeoutOutcome::StartLoading
            }
            Draft5v5Phase::Complete => DraftTimeoutOutcome::None,
        }
    }
}

fn hero_count(world: &World) -> usize {
    world
        .entities
        .iter()
        .take(10)
        .filter(|e| e.kind == Kind::Hero)
        .count()
}

struct DraftSchedule {
    ban_order: Vec<usize>,
    pick_blocks: Vec<Vec<usize>>,
    pick_order: Vec<usize>,
}

fn build_schedule(world: &World) -> Option<DraftSchedule> {
    let mut teams: [Vec<usize>; 2] = [Vec::new(), Vec::new()];
    for (idx, e) in world
        .entities
        .iter()
        .take(10)
        .enumerate()
        .filter(|(_, e)| e.kind == Kind::Hero)
    {
        if let Some(bucket) = teams.get_mut(usize::from(e.team)) {
            bucket.push(idx);
        }
    }
    if teams[0].is_empty() && teams[1].is_empty() {
        return None;
    }

    // 3v3 Ranked uses 2 alternating captain bans + 1-2-2-1 snake picks;
    // 5v5 Ranked uses 4 alternating captain bans + 1-2-2-2-2-1 snake picks.
    let ban_count = if teams[0].len() <= 3 && teams[1].len() <= 3 {
        2
    } else {
        4
    };
    let mut ban_order = Vec::with_capacity(ban_count);
    if !teams[0].is_empty() && !teams[1].is_empty() {
        for turn in 0..ban_count {
            let team = turn % 2;
            ban_order.push(teams[team][0]);
        }
    }

    let pick_blocks = build_snake_blocks(&teams[0], &teams[1]);
    let pick_order: Vec<usize> = pick_blocks.iter().flatten().copied().collect();
    Some(DraftSchedule {
        ban_order,
        pick_blocks,
        pick_order,
    })
}

fn is_swappable(
    idx: usize,
    seat: usize,
    count: usize,
    world: &World,
    seats: &[Seat],
    picks: &[Pick],
) -> bool {
    idx != seat && idx < count && (world.entities[idx].bot || !is_seat_locked(idx, seats, picks))
}

fn first_swappable_on_team(
    team: u8,
    seat: usize,
    count: usize,
    world: &World,
    seats: &[Seat],
    picks: &[Pick],
) -> Option<usize> {
    (0..count)
        .find(|&idx| {
            world.entities[idx].team == team
                && world.entities[idx].bot
                && is_swappable(idx, seat, count, world, seats, picks)
        })
        .or_else(|| {
            (0..count).find(|&idx| {
                world.entities[idx].team == team
                    && is_swappable(idx, seat, count, world, seats, picks)
            })
        })
}

fn resolve_private_swap_target(
    seat: usize,
    slot: u8,
    world: &World,
    seats: &[Seat],
    picks: &[Pick],
) -> Result<Option<usize>, Draft5v5Error> {
    let count = hero_count(world);
    let current_team = world.entities[seat].team;
    if slot == 0 {
        let target_team = 1 - current_team;
        return first_swappable_on_team(target_team, seat, count, world, seats, picks)
            .map(Some)
            .ok_or(Draft5v5Error::InvalidSwapTarget);
    }
    let idx = usize::from(slot - 1);
    if idx >= count {
        return Err(Draft5v5Error::InvalidSwapTarget);
    }
    if slot <= 2 {
        let target_team = slot - 1;
        if current_team == target_team {
            return Ok(None);
        }
        if world.entities[idx].team == target_team
            && is_swappable(idx, seat, count, world, seats, picks)
        {
            return Ok(Some(idx));
        }
        return first_swappable_on_team(target_team, seat, count, world, seats, picks)
            .map(Some)
            .ok_or(Draft5v5Error::InvalidSwapTarget);
    }
    if world.entities[idx].team == current_team {
        return Ok(None);
    }
    if !is_swappable(idx, seat, count, world, seats, picks) {
        return Err(Draft5v5Error::InvalidSwapTarget);
    }
    Ok(Some(idx))
}

struct FallbackPolicy<'a> {
    bans: &'a [u32; 4],
    ownership: &'a OwnershipPolicy,
    unique_required: bool,
}

fn first_available_hero(
    seat: usize,
    policy: &FallbackPolicy<'_>,
    world: &World,
    seats: &[Seat],
    picks: &[Pick],
    data: Option<&GameData>,
) -> Option<(u32, String)> {
    let is_bot = world.entities.get(seat).is_none_or(|e| e.bot);
    let is_valid = |tid: u32, hero: &str| -> bool {
        (!policy.unique_required
            || (!policy.bans.contains(&tid)
                && !is_hero_locked_elsewhere(tid, seat, world, seats, picks)))
            && policy.ownership.is_hero_usable(seat, hero, is_bot)
    };
    if let Some(d) = data {
        for hero in &d.hero_names {
            if let Some(tid) = d.type_id(hero).map(u32::from)
                && is_valid(tid, hero)
            {
                return Some((tid, hero.clone()));
            }
        }
    }
    let ringo_tid = u32::from(EntityTemplate::Ringo.as_raw());
    if is_valid(ringo_tid, "Ringo")
        || (data.is_none() && (!policy.ownership.enforce_ownership || is_bot))
    {
        Some((ringo_tid, "Ringo".to_owned()))
    } else {
        None
    }
}

fn lock_fallback_hero(
    seat: usize,
    policy: FallbackPolicy<'_>,
    world: &mut World,
    seats: &mut [Seat],
    picks: &mut [Pick],
    data: Option<&GameData>,
) -> Result<(), Draft5v5Error> {
    let (tid, name) = first_available_hero(seat, &policy, world, seats, picks, data)
        .ok_or(Draft5v5Error::InvalidHero)?;
    apply_hero_selection(
        seat,
        &name,
        tid,
        DraftHeroChoice::Flags(0),
        world,
        picks,
        data,
    )?;
    if let Some(s) = seats.get_mut(seat) {
        s.locked = true;
    }
    if let Some(p) = picks.get_mut(seat) {
        p.selected = true;
        p.locked = true;
    }
    Ok(())
}

fn is_seat_locked(seat: usize, seats: &[Seat], picks: &[Pick]) -> bool {
    seats
        .get(seat)
        .map_or_else(|| picks.get(seat).is_some_and(|p| p.locked), |s| s.locked)
}

fn build_snake_blocks(t0: &[usize], t1: &[usize]) -> Vec<Vec<usize>> {
    let mut blocks = Vec::new();
    let specs: [(u8, usize, usize); 6] = [
        (0, 0, 1),
        (1, 0, 2),
        (0, 1, 3),
        (1, 2, 4),
        (0, 3, 5),
        (1, 4, 5),
    ];
    for (team, start, end) in specs {
        let src = if team == 0 { t0 } else { t1 };
        if start < src.len() {
            blocks.push(src[start..end.min(src.len())].to_vec());
        }
    }
    blocks
}

fn resolve_seat(raw: u8, seat_count: usize) -> Option<usize> {
    let idx = usize::from(raw);
    (idx < seat_count).then_some(idx)
}

fn resolve_swap_partner(actor: usize, first: u8, second: u8, seat_count: usize) -> Option<usize> {
    let a = resolve_seat(first, seat_count);
    let b = resolve_seat(second, seat_count);
    match (a, b) {
        (Some(x), Some(y)) if x == actor && y != actor => Some(y),
        (Some(x), Some(y)) if y == actor && x != actor => Some(x),
        (_, Some(y)) if y != actor => Some(y),
        (Some(x), _) if x != actor => Some(x),
        _ => None,
    }
}

pub(crate) fn hero_name_for_template(data: Option<&GameData>, template: u32) -> Option<String> {
    if template == u32::from(EntityTemplate::Ringo.as_raw()) {
        return Some("Ringo".to_owned());
    }
    data.and_then(|d| {
        d.manifest
            .iter()
            .find(|e| {
                u32::from(e.entity_type_id) == template && e.path.starts_with("build://Characters/")
            })
            .map(|e| e.name.trim_matches('*').to_owned())
    })
}

fn is_hero_locked_elsewhere(
    hero_id: u32,
    self_seat: usize,
    world: &World,
    seats: &[Seat],
    picks: &[Pick],
) -> bool {
    picks.iter().enumerate().any(|(i, p)| {
        i != self_seat
            && p.selected
            && is_seat_locked(i, seats, picks)
            && world
                .entities
                .get(i)
                .is_some_and(|e| u32::from(e.type_id) == hero_id)
    })
}

fn apply_hero_selection(
    seat: usize,
    name: &str,
    hero_id: u32,
    choice: DraftHeroChoice,
    world: &mut World,
    picks: &mut [Pick],
    data: Option<&GameData>,
) -> Result<(), Draft5v5Error> {
    if let Some(d) = data {
        world
            .select_hero(seat, name, d)
            .map_err(|_| Draft5v5Error::InvalidHero)?;
    } else if name != "Ringo" {
        return Err(Draft5v5Error::InvalidHero);
    } else {
        world.entities[seat].type_id = hero_id as u16;
    }
    let skin = match choice {
        DraftHeroChoice::Flags(flags) if flags != 0 && picks[seat].name == name => picks[seat].skin,
        DraftHeroChoice::Skin(requested) if requested != 0 && data.is_some() => data
            .and_then(|d| d.indexed_skin(name, Some(requested)))
            .unwrap_or_else(|| {
                if is_catalog_skin_for_hero(data, name, requested) {
                    requested
                } else {
                    default_skin_for(data, name)
                }
            }),
        _ => default_skin_for(data, name),
    };
    picks[seat].select(name.to_owned(), skin);
    Ok(())
}

fn swap_seat_heroes(
    a: usize,
    b: usize,
    world: &mut World,
    picks: &mut [Pick],
    data: Option<&GameData>,
) {
    let name_a = picks[a].name.clone();
    let name_b = picks[b].name.clone();
    let skin_a = picks[a].skin;
    let skin_b = picks[b].skin;
    let type_a = world.entities[a].type_id;
    let type_b = world.entities[b].type_id;
    if let Some(d) = data {
        let _ = world.select_hero(a, &name_b, d);
        let _ = world.select_hero(b, &name_a, d);
    } else {
        world.entities[a].type_id = type_b;
        world.entities[b].type_id = type_a;
    }
    picks[a].name = name_b;
    picks[a].skin = skin_b;
    picks[b].name = name_a;
    picks[b].skin = skin_a;
}

#[cfg(test)]
#[path = "draft_5v5_tests.rs"]
mod tests;

#[cfg(test)]
mod ownership_tests {
    use super::*;
    use crate::modes::draft_preferences::Preferences;
    use halcyon_data::EntityTemplate;
    use halcyon_protocol::skin_hash;
    use halcyon_sim::World;
    use std::sync::Arc;

    fn test_data() -> Option<Arc<GameData>> {
        Some(Arc::clone(GameData::builtin()))
    }

    fn setup_draft(
        queue: KnownQueue,
        humans: u8,
        data: Option<&GameData>,
    ) -> (Draft5v5, World, Vec<Seat>, Vec<Pick>) {
        let mut world = World::new(7, humans);
        let _ = world.assign_teams(&vec![0; usize::from(humans.min(5))]);
        let _ = world.use_sovereigns_rise_5v5(data);
        let hero_seats = world
            .entities
            .iter()
            .take(10)
            .filter(|e| e.kind == Kind::Hero)
            .count();
        let seats: Vec<Seat> = (0..hero_seats).map(|_| Seat::default()).collect();
        let picks: Vec<Pick> = (0..hero_seats)
            .map(|i| Pick {
                handle: "Guest".into(),
                preferences: Preferences::default(),
                name: "Ringo".to_owned(),
                skin: default_skin_for(data, "Ringo"),
                selected: i >= usize::from(humans),
                locked: i >= usize::from(humans),
            })
            .collect();
        let draft = Draft5v5::for_room(Some(queue), &world).expect("5v5 draft state");
        (draft, world, seats, picks)
    }

    #[test]
    fn ownership_disabled_allows_open_heroes_and_skins() {
        let data = test_data();
        let (mut draft, mut world, mut seats, mut picks) =
            setup_draft(KnownQueue::CasualFive, 10, data.as_deref());
        assert!(!draft.ownership.enforce_ownership);

        let ringo_tpl = u32::from(EntityTemplate::Ringo.as_raw());
        draft
            .handle_action(
                0,
                DraftAction::SelectHero {
                    hero_id: ringo_tpl,
                    flags: 0,
                },
                &mut world,
                &mut seats,
                &mut picks,
                data.as_deref(),
            )
            .unwrap();
        let custom_skin = skin_hash("Ringo_Skin_Shogun_T1");
        draft
            .handle_action(
                0,
                DraftAction::SelectSkin {
                    skin_id: custom_skin,
                    flags: 0,
                },
                &mut world,
                &mut seats,
                &mut picks,
                data.as_deref(),
            )
            .unwrap();
        draft
            .handle_action(
                0,
                DraftAction::LockHero { confirm: 1 },
                &mut world,
                &mut seats,
                &mut picks,
                data.as_deref(),
            )
            .unwrap();
        assert!(seats[0].locked);
    }

    #[test]
    fn ownership_enabled_enforces_owned_rotation_and_skins() {
        let data = test_data();
        let (mut draft, mut world, mut seats, mut picks) =
            setup_draft(KnownQueue::CasualFive, 2, data.as_deref());

        let ringo_tpl = u32::from(EntityTemplate::Ringo.as_raw());
        let owned_skin = skin_hash("Ringo_Skin_Shogun_T1");
        let unowned_skin = skin_hash("Ringo_Skin_Bakuto_T1");
        let mut seat_entitlements = BTreeMap::new();
        seat_entitlements.insert(
            0,
            SeatEntitlements {
                owned_heroes: BTreeSet::from(["Ringo".to_owned(), "Skaarf".to_owned()]),
                owned_skins: BTreeSet::from([owned_skin]),
            },
        );
        draft.configure_ownership(OwnershipPolicy {
            enforce_ownership: true,
            free_hero_rotation: BTreeSet::from(["Catherine".to_owned()]),
            seat_entitlements,
        });

        // Seat 0 owns Ringo + Shogun skin, but not Bakuto skin.
        draft
            .handle_action(
                0,
                DraftAction::SelectHero {
                    hero_id: ringo_tpl,
                    flags: 0,
                },
                &mut world,
                &mut seats,
                &mut picks,
                data.as_deref(),
            )
            .unwrap();
        let err = draft
            .handle_action(
                0,
                DraftAction::SelectSkin {
                    skin_id: unowned_skin,
                    flags: 0,
                },
                &mut world,
                &mut seats,
                &mut picks,
                data.as_deref(),
            )
            .unwrap_err();
        assert_eq!(err, Draft5v5Error::SkinNotOwned);
        assert_eq!(picks[0].skin, default_skin_for(data.as_deref(), "Ringo"));

        draft
            .handle_action(
                0,
                DraftAction::SelectSkin {
                    skin_id: owned_skin,
                    flags: 0,
                },
                &mut world,
                &mut seats,
                &mut picks,
                data.as_deref(),
            )
            .unwrap();
        assert_eq!(picks[0].skin, owned_skin);

        // Seat 1 owns nothing and Ringo is NOT in rotation -> SelectHero & direct LockHero reject.
        let err = draft
            .handle_action(
                1,
                DraftAction::SelectHero {
                    hero_id: ringo_tpl,
                    flags: 0,
                },
                &mut world,
                &mut seats,
                &mut picks,
                data.as_deref(),
            )
            .unwrap_err();
        assert_eq!(err, Draft5v5Error::HeroNotOwned);
        let err = draft
            .handle_action(
                1,
                DraftAction::LockHero { confirm: 1 },
                &mut world,
                &mut seats,
                &mut picks,
                data.as_deref(),
            )
            .unwrap_err();
        assert_eq!(err, Draft5v5Error::HeroNotOwned);

        // Bot seat (seat 2) bypasses ownership enforcement.
        seats[2].locked = false;
        draft
            .handle_action(
                2,
                DraftAction::SelectHero {
                    hero_id: ringo_tpl,
                    flags: 0,
                },
                &mut world,
                &mut seats,
                &mut picks,
                data.as_deref(),
            )
            .unwrap();

        if let Some(d) = data.as_deref() {
            // Seat 1 CAN pick weekly rotation hero Catherine, cannot pick unowned Koshka.
            let catherine_tpl = u32::from(d.type_id("Catherine").unwrap());
            let koshka_tpl = u32::from(d.type_id("Koshka").unwrap());
            let skaarf_tpl = u32::from(d.type_id("Hero010").unwrap());

            let err = draft
                .handle_action(
                    1,
                    DraftAction::SelectHero {
                        hero_id: koshka_tpl,
                        flags: 0,
                    },
                    &mut world,
                    &mut seats,
                    &mut picks,
                    Some(d),
                )
                .unwrap_err();
            assert_eq!(err, Draft5v5Error::HeroNotOwned);

            draft
                .handle_action(
                    1,
                    DraftAction::SelectHero {
                        hero_id: catherine_tpl,
                        flags: 0,
                    },
                    &mut world,
                    &mut seats,
                    &mut picks,
                    Some(d),
                )
                .unwrap();
            assert_eq!(picks[1].name, "Catherine");

            // Seat 0 owns Skaarf alias -> canonicalizes to Hero010 and permits picking Hero010.
            draft
                .handle_action(
                    0,
                    DraftAction::SelectHero {
                        hero_id: skaarf_tpl,
                        flags: 0,
                    },
                    &mut world,
                    &mut seats,
                    &mut picks,
                    Some(d),
                )
                .unwrap();
            assert_eq!(picks[0].name, "Hero010");
        }
    }

    #[test]
    fn ownership_enabled_ranked_swap_and_timeout_enforce_entitlements() {
        let Some(data) = test_data() else {
            return;
        };
        let (mut draft, mut world, mut seats, mut picks) =
            setup_draft(KnownQueue::RankedFive, 10, Some(&data));
        // Move past the 4 ban turns into Pick phase.
        draft.phase = Draft5v5Phase::Pick { turn: 0 };

        let ringo_tpl = u32::from(EntityTemplate::Ringo.as_raw());
        let catherine_tpl = u32::from(data.type_id("Catherine").unwrap());
        let koshka_tpl = u32::from(data.type_id("Koshka").unwrap());
        let shogun = skin_hash("Ringo_Skin_Shogun_T1");

        let mut seat_entitlements = BTreeMap::new();
        for seat in 0..10 {
            seat_entitlements.insert(
                seat,
                SeatEntitlements {
                    owned_heroes: BTreeSet::from(["Catherine".to_owned(), "Koshka".to_owned()]),
                    owned_skins: BTreeSet::new(),
                },
            );
        }
        // Seat 0 owns Ringo + Catherine + Shogun skin; seat 1 owns Ringo? Wait seat 1 is team 1; seat 2 is team 0!
        // Put Ringo only on seat 0 initially, NOT on seat 2.
        seat_entitlements
            .get_mut(&0)
            .unwrap()
            .owned_heroes
            .insert("Ringo".to_owned());
        seat_entitlements
            .get_mut(&0)
            .unwrap()
            .owned_skins
            .insert(shogun);
        draft.configure_ownership(OwnershipPolicy {
            enforce_ownership: true,
            free_hero_rotation: BTreeSet::new(),
            seat_entitlements,
        });

        // Pre-populate Swap phase where seat 0 locked Ringo (Shogun skin) and seat 2 locked Catherine.
        apply_hero_selection(
            0,
            "Ringo",
            ringo_tpl,
            DraftHeroChoice::Flags(0),
            &mut world,
            &mut picks,
            Some(&data),
        )
        .unwrap();
        picks[0].skin = shogun;
        picks[0].locked = true;
        seats[0].locked = true;
        apply_hero_selection(
            2,
            "Catherine",
            catherine_tpl,
            DraftHeroChoice::Flags(0),
            &mut world,
            &mut picks,
            Some(&data),
        )
        .unwrap();
        picks[2].locked = true;
        seats[2].locked = true;
        for s in [1, 3, 4, 5, 6, 7, 8, 9] {
            seats[s].locked = true;
            picks[s].locked = true;
        }
        draft.phase = Draft5v5Phase::Swap;

        draft
            .handle_action(
                0,
                DraftAction::SwapRequest {
                    first: 0,
                    second: 2,
                },
                &mut world,
                &mut seats,
                &mut picks,
                Some(&data),
            )
            .unwrap();
        // Seat 2 does not own Ringo -> swap acceptance rejects cleanly.
        let err = draft
            .handle_action(
                2,
                DraftAction::SwapResponse {
                    first: 2,
                    second: 0,
                },
                &mut world,
                &mut seats,
                &mut picks,
                Some(&data),
            )
            .unwrap_err();
        assert_eq!(err, Draft5v5Error::HeroNotOwned);

        // Grant Ringo (without Shogun skin) to seat 2 -> swap succeeds and seat 2 skin reverts to default!
        draft
            .ownership
            .seat_entitlements
            .get_mut(&2)
            .unwrap()
            .owned_heroes
            .insert("Ringo".to_owned());
        draft
            .handle_action(
                0,
                DraftAction::SwapRequest {
                    first: 0,
                    second: 2,
                },
                &mut world,
                &mut seats,
                &mut picks,
                Some(&data),
            )
            .unwrap();
        draft
            .handle_action(
                2,
                DraftAction::SwapResponse {
                    first: 2,
                    second: 0,
                },
                &mut world,
                &mut seats,
                &mut picks,
                Some(&data),
            )
            .unwrap();
        assert_eq!(picks[2].name, "Ringo");
        assert_eq!(picks[2].skin, default_skin_for(Some(&data), "Ringo"));
        assert_eq!(picks[0].name, "Catherine");

        // Seat 3 owns Catherine, Koshka, and Adagio; even with Koshka banned and Catherine taken by
        // seat 2, fallback picks Adagio and never falls back to unowned Ringo.
        draft
            .ownership
            .seat_entitlements
            .get_mut(&3)
            .unwrap()
            .owned_heroes
            .insert("Adagio".to_owned());
        seats[3].locked = false;
        picks[3].locked = false;
        picks[3].selected = false;
        draft.bans[0] = koshka_tpl;
        draft.dodges_on_timeout = false;
        draft.phase = Draft5v5Phase::Pick { turn: 0 };
        draft.pick_blocks = vec![vec![3]];
        draft.step_started = Instant::now() - std::time::Duration::from_secs(40);
        let outcome = draft.advance_timeout(&mut world, &mut seats, &mut picks, Some(&data));
        assert_eq!(outcome, DraftTimeoutOutcome::Updated);
        assert!(seats[3].locked);
        assert_ne!(u32::from(world.entities[3].type_id), koshka_tpl);
        assert!(draft.ownership.is_hero_usable(3, &picks[3].name, false));
    }
}
