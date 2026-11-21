//! Authoritative 5v5 Casual and Ranked Ban/Pick/Swap draft state machine.

use crate::replication::messages::wire_id;
use crate::{Pick, Seat};
use halcyon_data::{EntityTemplate, GameData};
use halcyon_protocol::ce::{KnownQueue, NativeMode};
use halcyon_protocol::draft::{
    DraftAction, RankedDraftSeat, RankedDraftStatePacket, RankedWirePhase,
};
use halcyon_sim::{Kind, World};
use std::time::Instant;

const PHASE_DURATION_SECS: f32 = 30.0;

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
    pub(crate) const fn to_wire(self) -> RankedWirePhase {
        match self {
            Self::Ban { .. } => RankedWirePhase::Ban,
            Self::Pick { .. } => RankedWirePhase::Pick,
            Self::Swap => RankedWirePhase::Swap,
            Self::Complete => RankedWirePhase::Complete,
        }
    }

    pub(crate) const fn active_turn_byte(self) -> u8 {
        match self {
            Self::Ban { turn } | Self::Pick { turn } => turn,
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
    SameTeamRequired,
    SeatNotLocked,
    NoPendingSwap,
    InvalidSwapTarget,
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
        })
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
                let pos_a = world.entities[seat].position;
                world.entities[seat].position = world.entities[target].position;
                world.entities[target].position = pos_a;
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
            DraftAction::SelectHero { hero_id, flags } => {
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
                apply_hero_selection(seat, &name, hero_id, flags, world, picks, data)?;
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
                if self.mode == Draft5v5Mode::RankedBp {
                    if !self.active_pick_block().contains(&seat) {
                        return Err(Draft5v5Error::WrongTurn);
                    }
                    let template_id = u32::from(world.entities[seat].type_id);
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
                    swap_seat_heroes(swap.requester, swap.target, world, picks, data);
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
            DraftAction::SelectSkin { .. } => Ok(DraftOutcome {
                state_changed: true,
                start_loading: false,
                echo: true,
            }),
        }
    }

    pub(crate) fn ranked_packet(&self, world: &World, picks: &[Pick]) -> RankedDraftStatePacket {
        let elapsed = self.step_started.elapsed().as_secs_f32();
        let remaining = (PHASE_DURATION_SECS - elapsed).max(0.0);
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
        RankedDraftStatePacket {
            phase: self.phase.to_wire(),
            active_turn: self.phase.active_turn_byte(),
            bans: self.bans,
            seats,
            timer_remaining_seconds: remaining,
            timer_total_seconds: PHASE_DURATION_SECS,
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
            || self.step_started.elapsed().as_secs_f32() < PHASE_DURATION_SECS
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
                                seat, true, &self.bans, world, seats, picks, data,
                            );
                            continue;
                        }
                        let tid = world.entities.get(seat).map_or(0, |e| u32::from(e.type_id));
                        let valid_hover = picks.get(seat).is_some_and(|p| p.selected)
                            && tid != 0
                            && !self.is_banned(tid)
                            && !is_hero_locked_elsewhere(tid, seat, world, seats, picks);
                        if valid_hover {
                            seats[seat].locked = true;
                            picks[seat].locked = true;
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
                                seat, true, &self.bans, world, seats, picks, data,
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
                        if picks.get(seat).is_some_and(|p| p.selected) {
                            seats[seat].locked = true;
                            picks[seat].locked = true;
                        } else {
                            let _ = lock_fallback_hero(
                                seat, false, &self.bans, world, seats, picks, data,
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

fn first_available_hero(
    seat: usize,
    unique_required: bool,
    bans: &[u32; 4],
    world: &World,
    seats: &[Seat],
    picks: &[Pick],
    data: Option<&GameData>,
) -> Option<(u32, String)> {
    let is_valid = |tid: u32| -> bool {
        !unique_required
            || (!bans.contains(&tid) && !is_hero_locked_elsewhere(tid, seat, world, seats, picks))
    };
    if let Some(d) = data {
        for hero in &d.hero_names {
            if let Some(tid) = d.type_id(hero).map(u32::from)
                && is_valid(tid)
            {
                return Some((tid, hero.clone()));
            }
        }
    }
    let ringo_tid = u32::from(EntityTemplate::Ringo.as_raw());
    if is_valid(ringo_tid) || data.is_none() {
        Some((ringo_tid, "Ringo".to_owned()))
    } else {
        None
    }
}

fn lock_fallback_hero(
    seat: usize,
    unique_required: bool,
    bans: &[u32; 4],
    world: &mut World,
    seats: &mut [Seat],
    picks: &mut [Pick],
    data: Option<&GameData>,
) -> Result<(), Draft5v5Error> {
    let (tid, name) = first_available_hero(seat, unique_required, bans, world, seats, picks, data)
        .ok_or(Draft5v5Error::InvalidHero)?;
    apply_hero_selection(seat, &name, tid, 0, world, picks, data)?;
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
    flags: u16,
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
    let skin = data
        .and_then(|d| d.indexed_skin(name, None))
        .unwrap_or_else(|| halcyon_data::skins::default_skin_hash(name));
    picks[seat] = Pick {
        preferences: picks[seat].preferences,
        name: name.to_owned(),
        skin: if picks[seat].name == name && flags != 0 {
            picks[seat].skin
        } else {
            skin
        },
        selected: true,
        locked: false,
    };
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
