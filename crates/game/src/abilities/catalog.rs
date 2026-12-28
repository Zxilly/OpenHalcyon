use halcyon_protocol::{Fields, LiveFields, Message, Opcode, ZoneAction};
use halcyon_sim::{AbilitySlot, CastTarget, Command, Event, Position, TICK_HZ};
use halcyon_sim::{CombatEvent, ProgressionEvent};

use crate::Room;
use crate::abilities as native_abilities;
use crate::replication::messages::{surface_point, wire_id};

mod cancel;
mod recasts;
mod targets;
pub(super) use recasts::RecastButtons;
use targets::CastTargets;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CatalogInputKind {
    Point,
    TargetActor,
    AllyOrSelf,
    SelfOnly,
    PointOrSelf,
    PointOrTarget,
}

impl CatalogInputKind {
    const fn accepts_point(self) -> bool {
        matches!(self, Self::Point | Self::PointOrSelf | Self::PointOrTarget)
    }

    const fn accepts_target(self) -> bool {
        !matches!(self, Self::Point)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CatalogSlotRole {
    Primary(AbilitySlot),
    Variant(AbilitySlot),
    Recast(AbilitySlot),
    Cancel(AbilitySlot),
}

impl CatalogSlotRole {
    pub(super) const fn slot(self) -> AbilitySlot {
        match self {
            Self::Primary(slot) | Self::Variant(slot) | Self::Recast(slot) | Self::Cancel(slot) => {
                slot
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SelectorSpec {
    pub selector: u8,
    pub role: CatalogSlotRole,
    pub input: CatalogInputKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HeroCatalogSpec {
    pub type_id: u16,
    pub hero_id: &'static str,
    pub learn_slots: [u8; 3],
    pub selectors: &'static [SelectorSpec],
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PendingCatalogCast {
    pub source: u32,
    pub target: CastTarget,
    pub slot: AbilitySlot,
    pub reply: Message,
}

impl PendingCatalogCast {
    pub(super) fn matches(&self, source: u32, slot: AbilitySlot, target: CastTarget) -> bool {
        (self.source, self.slot, self.target) == (source, slot, target)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum CatalogCastIntent {
    Cast {
        spec: &'static SelectorSpec,
        target: CastTarget,
        reply: Message,
    },
    Cancel {
        slot: AbilitySlot,
        reply: Message,
    },
}

/// Oriented 2D line-segment barrier emitted over `0x0422` (`CreateRectZoneOfControl`)
/// and torn down via `0x0423` (`DestroyZoneOfControl`), matching Silvernail A tripwires.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SegmentBarrier {
    pub zone_id: u32,
    pub owner_wire: u32,
    pub p0: Position,
    pub p1: Position,
}

impl SegmentBarrier {
    pub(super) fn to_create_message(self) -> Option<Message> {
        ZoneAction::Rectangle {
            id: self.zone_id,
            owner: self.owner_wire,
            p0_xz_bits: [self.p0.x.to_bits(), self.p0.y.to_bits()],
            p1_xz_bits: [self.p1.x.to_bits(), self.p1.y.to_bits()],
            suffix: &[],
        }
        .to_message()
        .ok()
    }

    pub(super) fn to_destroy_message(zone_id: u32) -> Option<Message> {
        ZoneAction::Destroy {
            id: zone_id,
            suffix: &[],
        }
        .to_message()
        .ok()
    }
}

#[derive(Default)]
pub(crate) struct TripwireWireTracker {
    next_seq: u32,
    stakes: Vec<(Position, u64)>,
    wires: Vec<(u32, u64)>,
}

const MAX_TRIPWIRE_STAKES: usize = 3;
const MAX_TRIPWIRE_ACTIVE_SPAN: f32 = 16.0;
const SILVERNAIL_TYPE_ID: u16 = 432;
const SILVERNAIL_TRIPWIRE_DURATIONS: [f32; 5] = [4.0, 4.5, 5.0, 5.5, 7.0];

fn emit_zone_message(room: &mut Room, source: u32, seat_idx: usize, msg: &Message) {
    if let Some(peer) = room
        .seats
        .get(seat_idx)
        .and_then(crate::Seat::gameplay_peer)
    {
        peer.send(crate::transport::Delivery::Private(vec![msg.clone()]));
    }
    native_abilities::witness(room, source, None, msg, None);
}

pub(crate) fn tick_tripwires(room: &mut Room) {
    let tick = room.world.tick;
    let mut expired = Vec::new();
    for (seat_idx, seat) in room.seats.iter_mut().enumerate() {
        let tracker = &mut seat.native_abilities.tripwires;
        if tracker.stakes.is_empty() && tracker.wires.is_empty() {
            continue;
        }
        tracker.stakes.retain(|(_, expires)| *expires > tick);
        let mut keep_wires = Vec::with_capacity(tracker.wires.len());
        for (zone_id, expires) in tracker.wires.drain(..) {
            if expires <= tick {
                if let Some(source) = room.world.entities.get(seat_idx).map(|e| e.id) {
                    expired.push((source, seat_idx, zone_id));
                }
            } else {
                keep_wires.push((zone_id, expires));
            }
        }
        tracker.wires = keep_wires;
    }
    for (source, seat_idx, zone_id) in expired {
        if let Some(msg) = SegmentBarrier::to_destroy_message(zone_id) {
            emit_zone_message(room, source, seat_idx, &msg);
        }
    }
}

fn handle_silvernail_stake_event(
    room: &mut Room,
    idx: usize,
    source: u32,
    actor_wire: u32,
    target: CastTarget,
) {
    let caster_pos = room.world.entities.position(idx);
    let stake_pos = match target {
        CastTarget::Point(p) => p,
        CastTarget::Entity(id) => room
            .world
            .entities
            .iter_views()
            .find(|e| e.id == id)
            .map(|e| e.position())
            .unwrap_or(caster_pos),
        CastTarget::SelfCast => caster_pos,
    };
    let rank_idx = usize::from(room.world.entities.ability_ranks(idx)[0].saturating_sub(1)).min(4);
    let dur_ticks = (SILVERNAIL_TRIPWIRE_DURATIONS[rank_idx] * TICK_HZ as f32).round() as u64;
    let tick = room.world.tick;
    let expires_at = tick + dur_ticks.max(1);
    let mut destroyed = Vec::new();
    let created = {
        let Some(seat) = room.seats.get_mut(idx) else {
            return;
        };
        let tracker = &mut seat.native_abilities.tripwires;
        tracker.stakes.retain(|(_, exp)| *exp > tick);
        tracker.wires.retain(|(id, exp)| {
            if *exp <= tick {
                destroyed.push(*id);
                false
            } else {
                true
            }
        });
        while tracker.stakes.len() >= MAX_TRIPWIRE_STAKES {
            tracker.stakes.remove(0);
            if tracker.wires.len() >= MAX_TRIPWIRE_STAKES - 1 {
                destroyed.push(tracker.wires.remove(0).0);
            }
        }
        let prev = tracker
            .stakes
            .iter()
            .rev()
            .find(|(p, _)| (p.x - stake_pos.x).hypot(p.y - stake_pos.y) <= MAX_TRIPWIRE_ACTIVE_SPAN)
            .map(|(p, _)| *p);
        tracker.stakes.push((stake_pos, expires_at));
        if let Some(p0) = prev {
            while tracker.wires.len() >= MAX_TRIPWIRE_STAKES {
                destroyed.push(tracker.wires.remove(0).0);
            }
            tracker.next_seq = tracker.next_seq.wrapping_add(1).max(1);
            let zone_id = actor_wire.saturating_mul(1000) + 200 + (tracker.next_seq % 800);
            tracker.wires.push((zone_id, expires_at));
            Some(SegmentBarrier {
                zone_id,
                owner_wire: actor_wire,
                p0,
                p1: stake_pos,
            })
        } else {
            None
        }
    };
    for zone_id in destroyed {
        if let Some(msg) = SegmentBarrier::to_destroy_message(zone_id) {
            emit_zone_message(room, source, idx, &msg);
        }
    }
    if let Some(barrier) = created
        && let Some(msg) = barrier.to_create_message()
    {
        emit_zone_message(room, source, idx, &msg);
    }
}

/// Closed 2D segment-vs-segment intersection (`t, u in [0, 1]`), matching client `0x18bb8ec`.
#[allow(dead_code)]
pub(super) fn segments_intersect(a0: Position, a1: Position, b0: Position, b1: Position) -> bool {
    let rx = a1.x - a0.x;
    let ry = a1.y - a0.y;
    let sx = b1.x - b0.x;
    let sy = b1.y - b0.y;
    let qpx = b0.x - a0.x;
    let qpy = b0.y - a0.y;
    let denom = rx * sy - ry * sx;
    const EPS: f32 = 1e-6;
    if denom.abs() <= EPS {
        if (qpx * ry - qpy * rx).abs() > EPS {
            return false;
        }
        let r_len_sq = rx * rx + ry * ry;
        if r_len_sq <= EPS {
            return (a0.x - b0.x).hypot(a0.y - b0.y) <= EPS
                || (a0.x - b1.x).hypot(a0.y - b1.y) <= EPS;
        }
        let t0 = (qpx * rx + qpy * ry) / r_len_sq;
        let t1 = ((b1.x - a0.x) * rx + (b1.y - a0.y) * ry) / r_len_sq;
        let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
        return hi >= -EPS && lo <= 1.0 + EPS;
    }
    let t = (qpx * sy - qpy * sx) / denom;
    let u = (qpx * ry - qpy * rx) / denom;
    (-EPS..=1.0 + EPS).contains(&t) && (-EPS..=1.0 + EPS).contains(&u)
}

const fn p(selector: u8, slot: AbilitySlot, input: CatalogInputKind) -> SelectorSpec {
    SelectorSpec {
        selector,
        role: CatalogSlotRole::Primary(slot),
        input,
    }
}

const fn r(selector: u8, slot: AbilitySlot, input: CatalogInputKind) -> SelectorSpec {
    SelectorSpec {
        selector,
        role: CatalogSlotRole::Recast(slot),
        input,
    }
}

const fn viola_song(selector: u8) -> SelectorSpec {
    SelectorSpec {
        selector,
        role: CatalogSlotRole::Variant(AbilitySlot::C),
        input: CatalogInputKind::SelfOnly,
    }
}

const fn c(selector: u8, slot: AbilitySlot) -> SelectorSpec {
    SelectorSpec {
        selector,
        role: CatalogSlotRole::Cancel(slot),
        input: CatalogInputKind::SelfOnly,
    }
}

const SEL_PPP_012: &[SelectorSpec] = &[
    p(0, AbilitySlot::A, CatalogInputKind::Point),
    p(1, AbilitySlot::B, CatalogInputKind::Point),
    p(2, AbilitySlot::C, CatalogInputKind::Point),
];

const SEL_PPP_123: &[SelectorSpec] = &[
    p(1, AbilitySlot::A, CatalogInputKind::Point),
    p(2, AbilitySlot::B, CatalogInputKind::Point),
    p(3, AbilitySlot::C, CatalogInputKind::Point),
];

const SEL_PPP_234: &[SelectorSpec] = &[
    p(2, AbilitySlot::A, CatalogInputKind::Point),
    p(3, AbilitySlot::B, CatalogInputKind::Point),
    p(4, AbilitySlot::C, CatalogInputKind::Point),
];

const SEL_PSP_012: &[SelectorSpec] = &[
    p(0, AbilitySlot::A, CatalogInputKind::Point),
    p(1, AbilitySlot::B, CatalogInputKind::SelfOnly),
    p(2, AbilitySlot::C, CatalogInputKind::Point),
];

const SEL_PSS_012: &[SelectorSpec] = &[
    p(0, AbilitySlot::A, CatalogInputKind::Point),
    p(1, AbilitySlot::B, CatalogInputKind::SelfOnly),
    p(2, AbilitySlot::C, CatalogInputKind::SelfOnly),
];

const SEL_PTP_012: &[SelectorSpec] = &[
    p(0, AbilitySlot::A, CatalogInputKind::Point),
    p(1, AbilitySlot::B, CatalogInputKind::TargetActor),
    p(2, AbilitySlot::C, CatalogInputKind::Point),
];

const SEL_TPP_012: &[SelectorSpec] = &[
    p(0, AbilitySlot::A, CatalogInputKind::TargetActor),
    p(1, AbilitySlot::B, CatalogInputKind::Point),
    p(2, AbilitySlot::C, CatalogInputKind::Point),
];

const SEL_TST_012: &[SelectorSpec] = &[
    p(0, AbilitySlot::A, CatalogInputKind::TargetActor),
    p(1, AbilitySlot::B, CatalogInputKind::SelfOnly),
    p(2, AbilitySlot::C, CatalogInputKind::TargetActor),
];

/// Verified 61-hero CFF0 `AbilitySet` slot catalog matching `server_data_extra/abilities.json`.
static HERO_SLOT_PROFILES: [HeroCatalogSpec; 61] = [
    HeroCatalogSpec {
        type_id: 925,
        hero_id: "Amael",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::SelfOnly),
            p(1, AbilitySlot::B, CatalogInputKind::Point),
            p(2, AbilitySlot::C, CatalogInputKind::TargetActor),
            // Despite the A_Cancel definition name, ARAL-02/03 play a dash here.
            r(3, AbilitySlot::A, CatalogInputKind::Point),
        ],
    },
    HeroCatalogSpec {
        type_id: 244,
        hero_id: "Adagio",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::AllyOrSelf),
            p(1, AbilitySlot::B, CatalogInputKind::AllyOrSelf),
            p(2, AbilitySlot::C, CatalogInputKind::SelfOnly),
        ],
    },
    HeroCatalogSpec {
        type_id: 268,
        hero_id: "Alpha",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::TargetActor),
            p(2, AbilitySlot::C, CatalogInputKind::PointOrSelf),
            r(3, AbilitySlot::A, CatalogInputKind::Point),
            r(4, AbilitySlot::C, CatalogInputKind::SelfOnly),
        ],
    },
    HeroCatalogSpec {
        type_id: 429,
        hero_id: "Anka",
        learn_slots: [0, 2, 3],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            r(1, AbilitySlot::A, CatalogInputKind::PointOrSelf),
            p(2, AbilitySlot::B, CatalogInputKind::Point),
            p(3, AbilitySlot::C, CatalogInputKind::Point),
        ],
    },
    HeroCatalogSpec {
        type_id: 257,
        hero_id: "Ardan",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::AllyOrSelf),
            p(1, AbilitySlot::B, CatalogInputKind::PointOrTarget),
            p(2, AbilitySlot::C, CatalogInputKind::Point),
        ],
    },
    HeroCatalogSpec {
        type_id: 399,
        hero_id: "Baptiste",
        learn_slots: [0, 1, 2],
        selectors: SEL_PTP_012,
    },
    HeroCatalogSpec {
        type_id: 261,
        hero_id: "Baron",
        learn_slots: [1, 2, 3],
        selectors: SEL_PPP_123,
    },
    HeroCatalogSpec {
        type_id: 280,
        hero_id: "Blackfeather",
        learn_slots: [0, 1, 2],
        selectors: SEL_TPP_012,
    },
    HeroCatalogSpec {
        type_id: 915,
        hero_id: "Caine",
        learn_slots: [0, 1, 2],
        selectors: SEL_PPP_012,
    },
    HeroCatalogSpec {
        type_id: 242,
        hero_id: "Catherine",
        learn_slots: [1, 2, 3],
        selectors: &[
            p(1, AbilitySlot::A, CatalogInputKind::SelfOnly),
            p(2, AbilitySlot::B, CatalogInputKind::SelfOnly),
            p(3, AbilitySlot::C, CatalogInputKind::Point),
        ],
    },
    HeroCatalogSpec {
        type_id: 285,
        hero_id: "Celeste",
        learn_slots: [0, 1, 2],
        selectors: SEL_PPP_012,
    },
    HeroCatalogSpec {
        type_id: 408,
        hero_id: "Churnwalker",
        learn_slots: [0, 1, 2],
        selectors: SEL_PSP_012,
    },
    HeroCatalogSpec {
        type_id: 393,
        hero_id: "Flicker",
        learn_slots: [0, 1, 2],
        selectors: SEL_PSS_012,
    },
    HeroCatalogSpec {
        type_id: 259,
        hero_id: "Fortress",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::PointOrTarget),
            p(1, AbilitySlot::B, CatalogInputKind::PointOrTarget),
            p(2, AbilitySlot::C, CatalogInputKind::SelfOnly),
        ],
    },
    HeroCatalogSpec {
        type_id: 249,
        hero_id: "Glaive",
        learn_slots: [0, 2, 3],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            r(1, AbilitySlot::A, CatalogInputKind::TargetActor),
            p(2, AbilitySlot::B, CatalogInputKind::TargetActor),
            p(3, AbilitySlot::C, CatalogInputKind::SelfOnly),
        ],
    },
    HeroCatalogSpec {
        type_id: 406,
        hero_id: "Grace",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::TargetActor),
            p(1, AbilitySlot::B, CatalogInputKind::SelfOnly),
            p(2, AbilitySlot::C, CatalogInputKind::AllyOrSelf),
        ],
    },
    HeroCatalogSpec {
        type_id: 396,
        hero_id: "Grumpjaw",
        learn_slots: [1, 2, 3],
        selectors: &[
            p(1, AbilitySlot::A, CatalogInputKind::Point),
            p(2, AbilitySlot::B, CatalogInputKind::TargetActor),
            p(3, AbilitySlot::C, CatalogInputKind::TargetActor),
            r(4, AbilitySlot::C, CatalogInputKind::TargetActor),
            r(5, AbilitySlot::C, CatalogInputKind::PointOrSelf),
        ],
    },
    HeroCatalogSpec {
        type_id: 395,
        hero_id: "Gwen",
        learn_slots: [1, 2, 3],
        selectors: &[
            p(1, AbilitySlot::A, CatalogInputKind::Point),
            p(2, AbilitySlot::B, CatalogInputKind::SelfOnly),
            p(3, AbilitySlot::C, CatalogInputKind::Point),
        ],
    },
    HeroCatalogSpec {
        type_id: 273,
        hero_id: "Idris",
        learn_slots: [0, 3, 4],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            r(1, AbilitySlot::A, CatalogInputKind::Point),
            r(2, AbilitySlot::A, CatalogInputKind::Point),
            p(3, AbilitySlot::B, CatalogInputKind::Point),
            p(4, AbilitySlot::C, CatalogInputKind::PointOrTarget),
            r(5, AbilitySlot::C, CatalogInputKind::PointOrSelf),
        ],
    },
    HeroCatalogSpec {
        type_id: 440,
        hero_id: "Inara",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::SelfOnly),
            p(1, AbilitySlot::B, CatalogInputKind::PointOrTarget),
            p(2, AbilitySlot::C, CatalogInputKind::SelfOnly),
            r(3, AbilitySlot::C, CatalogInputKind::Point),
        ],
    },
    HeroCatalogSpec {
        type_id: 922,
        hero_id: "Ishtar",
        learn_slots: [0, 1, 2],
        selectors: SEL_PSS_012,
    },
    HeroCatalogSpec {
        type_id: 253,
        hero_id: "Joule",
        learn_slots: [0, 1, 2],
        selectors: SEL_PPP_012,
    },
    HeroCatalogSpec {
        type_id: 926,
        hero_id: "Karas",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::Point),
            p(2, AbilitySlot::C, CatalogInputKind::Point),
            c(3, AbilitySlot::A),
        ],
    },
    HeroCatalogSpec {
        type_id: 412,
        hero_id: "Kensei",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::SelfOnly),
            p(2, AbilitySlot::C, CatalogInputKind::PointOrTarget),
        ],
    },
    HeroCatalogSpec {
        type_id: 267,
        hero_id: "Kestrel",
        learn_slots: [0, 1, 2],
        selectors: SEL_PSP_012,
    },
    HeroCatalogSpec {
        type_id: 420,
        hero_id: "Kinetic",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::Point),
            p(2, AbilitySlot::C, CatalogInputKind::PointOrTarget),
        ],
    },
    HeroCatalogSpec {
        type_id: 245,
        hero_id: "Koshka",
        learn_slots: [0, 1, 2],
        selectors: SEL_TST_012,
    },
    HeroCatalogSpec {
        type_id: 254,
        hero_id: "Hero009",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::TargetActor),
            p(1, AbilitySlot::B, CatalogInputKind::TargetActor),
            p(2, AbilitySlot::C, CatalogInputKind::PointOrSelf),
        ],
    },
    HeroCatalogSpec {
        type_id: 275,
        hero_id: "Lance",
        learn_slots: [0, 1, 2],
        selectors: SEL_PPP_012,
    },
    HeroCatalogSpec {
        type_id: 913,
        hero_id: "Leo",
        learn_slots: [0, 1, 2],
        selectors: SEL_PPP_012,
    },
    HeroCatalogSpec {
        type_id: 409,
        hero_id: "Lorelai",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::Point),
            p(2, AbilitySlot::C, CatalogInputKind::AllyOrSelf),
        ],
    },
    HeroCatalogSpec {
        type_id: 269,
        hero_id: "Lyra",
        learn_slots: [0, 2, 3],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            r(1, AbilitySlot::A, CatalogInputKind::PointOrSelf),
            p(2, AbilitySlot::B, CatalogInputKind::SelfOnly),
            p(3, AbilitySlot::C, CatalogInputKind::Point),
        ],
    },
    HeroCatalogSpec {
        type_id: 418,
        hero_id: "Magnus",
        learn_slots: [0, 1, 2],
        selectors: SEL_PPP_012,
    },
    HeroCatalogSpec {
        type_id: 281,
        hero_id: "Malene",
        learn_slots: [0, 2, 4],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            r(1, AbilitySlot::A, CatalogInputKind::Point),
            p(2, AbilitySlot::B, CatalogInputKind::SelfOnly),
            r(3, AbilitySlot::B, CatalogInputKind::PointOrSelf),
            p(4, AbilitySlot::C, CatalogInputKind::SelfOnly),
            r(5, AbilitySlot::C, CatalogInputKind::SelfOnly),
        ],
    },
    HeroCatalogSpec {
        type_id: 919,
        hero_id: "Miho",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::Point),
            p(2, AbilitySlot::C, CatalogInputKind::Point),
            r(3, AbilitySlot::B, CatalogInputKind::Point),
            c(4, AbilitySlot::B),
        ],
    },
    HeroCatalogSpec {
        type_id: 274,
        hero_id: "Ozo",
        learn_slots: [0, 3, 8],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::PointOrTarget),
            r(1, AbilitySlot::A, CatalogInputKind::PointOrTarget),
            r(2, AbilitySlot::A, CatalogInputKind::PointOrTarget),
            p(3, AbilitySlot::B, CatalogInputKind::TargetActor),
            r(4, AbilitySlot::B, CatalogInputKind::PointOrTarget),
            r(5, AbilitySlot::B, CatalogInputKind::PointOrTarget),
            r(6, AbilitySlot::B, CatalogInputKind::PointOrTarget),
            r(7, AbilitySlot::B, CatalogInputKind::SelfOnly),
            p(8, AbilitySlot::C, CatalogInputKind::TargetActor),
        ],
    },
    HeroCatalogSpec {
        type_id: 246,
        hero_id: "Petal",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::PointOrSelf),
            p(1, AbilitySlot::B, CatalogInputKind::PointOrSelf),
            p(2, AbilitySlot::C, CatalogInputKind::PointOrSelf),
        ],
    },
    HeroCatalogSpec {
        type_id: 279,
        hero_id: "Phinn",
        learn_slots: [0, 1, 2],
        selectors: SEL_PSP_012,
    },
    HeroCatalogSpec {
        type_id: 266,
        hero_id: "Reim",
        learn_slots: [0, 1, 2],
        selectors: SEL_PSP_012,
    },
    HeroCatalogSpec {
        type_id: 403,
        hero_id: "Reza",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::Point),
            p(2, AbilitySlot::C, CatalogInputKind::PointOrSelf),
        ],
    },
    HeroCatalogSpec {
        type_id: 243,
        hero_id: "Ringo",
        learn_slots: [0, 1, 2],
        selectors: SEL_TST_012,
    },
    HeroCatalogSpec {
        type_id: 260,
        hero_id: "Hero016",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::TargetActor),
            p(2, AbilitySlot::C, CatalogInputKind::SelfOnly),
            r(4, AbilitySlot::B, CatalogInputKind::TargetActor),
            c(5, AbilitySlot::C),
        ],
    },
    HeroCatalogSpec {
        type_id: 276,
        hero_id: "Samuel",
        learn_slots: [1, 3, 4],
        selectors: &[
            p(1, AbilitySlot::A, CatalogInputKind::Point),
            r(2, AbilitySlot::A, CatalogInputKind::Point),
            p(3, AbilitySlot::B, CatalogInputKind::Point),
            p(4, AbilitySlot::C, CatalogInputKind::Point),
        ],
    },
    HeroCatalogSpec {
        type_id: 446,
        hero_id: "Sanfeng",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::PointOrSelf),
            p(1, AbilitySlot::B, CatalogInputKind::PointOrSelf),
            p(2, AbilitySlot::C, CatalogInputKind::PointOrSelf),
            r(3, AbilitySlot::A, CatalogInputKind::PointOrTarget),
        ],
    },
    HeroCatalogSpec {
        type_id: 250,
        hero_id: "SAW",
        learn_slots: [1, 2, 3],
        selectors: &[
            p(1, AbilitySlot::A, CatalogInputKind::SelfOnly),
            p(2, AbilitySlot::B, CatalogInputKind::Point),
            p(3, AbilitySlot::C, CatalogInputKind::SelfOnly),
            c(4, AbilitySlot::B),
        ],
    },
    HeroCatalogSpec {
        type_id: 927,
        hero_id: "Shin",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::Point),
            p(2, AbilitySlot::C, CatalogInputKind::Point),
            r(3, AbilitySlot::A, CatalogInputKind::Point),
            r(4, AbilitySlot::B, CatalogInputKind::Point),
            c(5, AbilitySlot::C),
            r(6, AbilitySlot::C, CatalogInputKind::SelfOnly),
        ],
    },
    HeroCatalogSpec {
        type_id: 432,
        hero_id: "Silvernail",
        learn_slots: [2, 3, 4],
        selectors: SEL_PPP_234,
    },
    HeroCatalogSpec {
        type_id: 255,
        hero_id: "Hero010",
        learn_slots: [0, 1, 2],
        selectors: SEL_PPP_012,
    },
    HeroCatalogSpec {
        type_id: 265,
        hero_id: "Skye",
        learn_slots: [0, 2, 4],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            c(1, AbilitySlot::A),
            p(2, AbilitySlot::B, CatalogInputKind::PointOrTarget),
            p(4, AbilitySlot::C, CatalogInputKind::PointOrTarget),
        ],
    },
    HeroCatalogSpec {
        type_id: 256,
        hero_id: "Sayoc",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::PointOrTarget),
            p(1, AbilitySlot::B, CatalogInputKind::SelfOnly),
            p(2, AbilitySlot::C, CatalogInputKind::TargetActor),
        ],
    },
    HeroCatalogSpec {
        type_id: 397,
        hero_id: "Tony",
        learn_slots: [0, 4, 5],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::PointOrSelf),
            // A1/A2/A3 are server-selected basic attacks, not cast requests.
            p(4, AbilitySlot::B, CatalogInputKind::SelfOnly),
            p(5, AbilitySlot::C, CatalogInputKind::PointOrSelf),
        ],
    },
    HeroCatalogSpec {
        type_id: 413,
        hero_id: "Varya",
        learn_slots: [0, 4, 8],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            r(1, AbilitySlot::A, CatalogInputKind::Point),
            r(2, AbilitySlot::A, CatalogInputKind::Point),
            r(3, AbilitySlot::A, CatalogInputKind::Point),
            p(4, AbilitySlot::B, CatalogInputKind::SelfOnly),
            r(5, AbilitySlot::B, CatalogInputKind::Point),
            r(6, AbilitySlot::B, CatalogInputKind::Point),
            r(7, AbilitySlot::B, CatalogInputKind::Point),
            p(8, AbilitySlot::C, CatalogInputKind::SelfOnly),
        ],
    },
    HeroCatalogSpec {
        type_id: 924,
        hero_id: "Viola",
        learn_slots: [0, 1, 3],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::Point),
            p(3, AbilitySlot::C, CatalogInputKind::SelfOnly),
            viola_song(4),
            viola_song(5),
            viola_song(6),
        ],
    },
    HeroCatalogSpec {
        type_id: 258,
        hero_id: "Vox",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::PointOrSelf),
            p(2, AbilitySlot::C, CatalogInputKind::Point),
        ],
    },
    HeroCatalogSpec {
        type_id: 916,
        hero_id: "Warhawk",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::Point),
            p(2, AbilitySlot::C, CatalogInputKind::Point),
            r(3, AbilitySlot::B, CatalogInputKind::SelfOnly),
            r(5, AbilitySlot::C, CatalogInputKind::Point),
            r(6, AbilitySlot::C, CatalogInputKind::PointOrSelf),
        ],
    },
    HeroCatalogSpec {
        type_id: 439,
        hero_id: "Yates",
        learn_slots: [0, 2, 3],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            r(1, AbilitySlot::A, CatalogInputKind::PointOrSelf),
            p(2, AbilitySlot::B, CatalogInputKind::SelfOnly),
            p(3, AbilitySlot::C, CatalogInputKind::Point),
        ],
    },
    HeroCatalogSpec {
        type_id: 436,
        hero_id: "Ylva",
        learn_slots: [0, 2, 3],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::PointOrSelf),
            c(1, AbilitySlot::A),
            p(2, AbilitySlot::B, CatalogInputKind::TargetActor),
            p(3, AbilitySlot::C, CatalogInputKind::Point),
        ],
    },
    HeroCatalogSpec {
        type_id: 435,
        hero_id: "Hero057",
        learn_slots: [0, 1, 3],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::AllyOrSelf),
            r(2, AbilitySlot::B, CatalogInputKind::PointOrSelf),
            p(3, AbilitySlot::C, CatalogInputKind::SelfOnly),
        ],
    },
    HeroCatalogSpec {
        type_id: 912,
        hero_id: "Hero062",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::PointOrSelf),
            p(2, AbilitySlot::C, CatalogInputKind::PointOrSelf),
        ],
    },
    HeroCatalogSpec {
        type_id: 914,
        hero_id: "Hero999",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::PointOrSelf),
            p(2, AbilitySlot::C, CatalogInputKind::PointOrSelf),
        ],
    },
    HeroCatalogSpec {
        type_id: 443,
        hero_id: "LanceBall_Lance",
        learn_slots: [0, 1, 2],
        selectors: &[
            p(0, AbilitySlot::A, CatalogInputKind::Point),
            p(1, AbilitySlot::B, CatalogInputKind::Point),
            p(2, AbilitySlot::C, CatalogInputKind::Point),
            r(3, AbilitySlot::A, CatalogInputKind::Point),
        ],
    },
];

pub(super) fn hero_profile(type_id: u16) -> Option<&'static HeroCatalogSpec> {
    HERO_SLOT_PROFILES.iter().find(|h| h.type_id == type_id)
}

#[allow(dead_code)]
pub(super) const fn all_heroes() -> &'static [HeroCatalogSpec; 61] {
    &HERO_SLOT_PROFILES
}

pub(super) const fn slot_index(slot: AbilitySlot) -> usize {
    match slot {
        AbilitySlot::A => 0,
        AbilitySlot::B => 1,
        AbilitySlot::C => 2,
    }
}

pub(super) fn learn_request(type_id: u16, index: u8) -> Option<(AbilitySlot, u8)> {
    let slot = match index {
        0 => AbilitySlot::A,
        1 => AbilitySlot::B,
        2 => AbilitySlot::C,
        _ => return None,
    };
    learn_operand(type_id, slot).map(|operand| (slot, operand))
}

pub(crate) fn learn_operand(type_id: u16, slot: AbilitySlot) -> Option<u8> {
    hero_profile(type_id).map(|profile| profile.learn_slots[slot_index(slot)])
}

/// Secondary form grant operands (`[Light, Dark]`) for Malene's 6-slot kit (`281`).
#[allow(dead_code)]
pub(super) const fn malene_form_operands(slot: AbilitySlot) -> [u8; 2] {
    match slot {
        AbilitySlot::A => [0, 1],
        AbilitySlot::B => [2, 3],
        AbilitySlot::C => [4, 5],
    }
}

pub(super) fn selector_spec(type_id: u16, selector: u8) -> Option<&'static SelectorSpec> {
    hero_profile(type_id)?
        .selectors
        .iter()
        .find(|entry| entry.selector == selector)
}

/// Returns the exact per-hero `Ability__Withdraw` (Recall) selector index.
pub(crate) fn withdraw_selector(type_id: u16) -> Option<u8> {
    halcyon_data::lookup_hero_ability_slots_by_raw(type_id)?
        .system_selector(halcyon_data::HeroSystemAbility::Withdraw)
}

/// Returns `true` if `m` is a client `0x0411 RequestTargetAbility` requesting Recall / Withdraw
/// for `hero` (`target == u32::MAX || target == actor_wire` and `selector == withdraw_selector(hero)`).
pub(crate) fn is_withdraw_request(hero: u16, actor_wire: u32, m: &Message) -> bool {
    requests_untargeted_selector(withdraw_selector(hero), actor_wire, m)
}

/// Lance's taunt in b98d3255 uses selector 7, after his four hero entries.
pub(crate) fn emote_taunt_selector(type_id: u16) -> Option<u8> {
    halcyon_data::lookup_hero_ability_slots_by_raw(type_id)?
        .system_selector(halcyon_data::HeroSystemAbility::EmoteTaunt)
}

/// Whether `m` is a client `0x0411` asking `hero` to play its taunt.
pub(crate) fn is_emote_taunt_request(hero: u16, actor_wire: u32, m: &Message) -> bool {
    requests_untargeted_selector(emote_taunt_selector(hero), actor_wire, m)
}

/// Whether `m` is a `0x0411` for `expected` with no target or the actor itself.
fn requests_untargeted_selector(expected: Option<u8>, actor_wire: u32, m: &Message) -> bool {
    if !m.is(Opcode::RequestTargetAbility) {
        return false;
    }
    let Ok(Fields::Live(LiveFields::AbilityTarget { target, selector })) = m.fields() else {
        return false;
    };
    expected == Some(selector) && (target == u32::MAX || target == actor_wire)
}

/// Replays can begin between a hero declaration and an ability release.
pub(crate) fn known_release_selector(opcode: Opcode, selector: u8) -> bool {
    if opcode == Opcode::PlayTargetAbility
        && native_abilities::hero_wire::is_any_empowered_aa_override_selector(selector)
    {
        return true;
    }
    HERO_SLOT_PROFILES.iter().any(|hero| {
        (opcode == Opcode::PlayTargetAbility
            && [
                withdraw_selector(hero.type_id),
                emote_taunt_selector(hero.type_id),
            ]
            .contains(&Some(selector)))
            || hero.selectors.iter().any(|entry| {
                entry.selector == selector
                    && match opcode {
                        Opcode::PlayPointAbility => entry.input.accepts_point(),
                        Opcode::PlayTargetAbility => entry.input.accepts_target(),
                        _ => false,
                    }
            })
    })
}

#[cfg(test)]
pub(crate) fn is_valid_catalog_selector(type_id: u16, selector: u8) -> bool {
    selector_spec(type_id, selector).is_some()
        || native_abilities::hero_wire::is_empowered_aa_override_selector(type_id, selector)
}

pub(super) fn primary_selector(type_id: u16, slot: AbilitySlot) -> Option<u8> {
    hero_profile(type_id)?
        .selectors
        .iter()
        .find(|entry| entry.role == CatalogSlotRole::Primary(slot))
        .map(|entry| entry.selector)
}

/// A slot with more than one follow-up needs a hero-specific stage decision.
pub(crate) fn unique_recast_selector(type_id: u16, slot: AbilitySlot) -> Option<u8> {
    let mut choices = hero_profile(type_id)?
        .selectors
        .iter()
        .filter(|entry| entry.role == CatalogSlotRole::Recast(slot));
    let selector = choices.next()?.selector;
    choices.next().is_none().then_some(selector)
}

pub(super) fn reply_selector(reply: &Message) -> Option<u8> {
    if reply.is(Opcode::PlayPointAbility) {
        halcyon_protocol::PlayPointAbilityBody::read_body(&reply.body)
            .ok()
            .map(|b| b.selector)
    } else if reply.is(Opcode::PlayTargetAbility) {
        halcyon_protocol::PlayTargetAbilityBody::read_body(&reply.body)
            .ok()
            .map(|b| b.selector)
    } else {
        None
    }
}

pub(super) fn cancel_message(actor_wire: u32, selector: u8, cancel_shared: bool) -> Message {
    halcyon_protocol::CancelAbilityBody {
        actor: actor_wire,
        reference: u32::from(selector),
        cancel_shared: u8::from(cancel_shared),
        is_item: 0,
    }
    .encode_padded()
}

pub(super) fn cast_message_with_selector(
    world: &halcyon_sim::World,
    source: u32,
    type_id: u16,
    slot: AbilitySlot,
    selector_override: Option<u8>,
    target: CastTarget,
) -> Option<Message> {
    resolved_cast_message(
        world,
        source,
        type_id,
        slot,
        selector_override,
        target,
        None,
    )
}

/// Official ARAL captures (`ff8a37e1`, `8033dd36`) emit `y = 0.0` (flat ground plane) on
/// `0x0416 PlayPointAbility` for these directional/ground-projected casts (Varya A `0..=2`:
/// 90/98 exact `0.0`, Caine A `0`: 39/40 exact `0.0`, Celeste A/B/C `0..=2`: 28/56 exact `0.0`)
/// when no explicit client `0x0412` height overrides it.
const fn aral_flat_point_aim(type_id: u16, selector: u8) -> bool {
    use halcyon_data::EntityTemplate;
    match EntityTemplate::from_raw(type_id) {
        Some(EntityTemplate::Varya | EntityTemplate::Celeste) => matches!(selector, 0..=2),
        Some(EntityTemplate::Caine) => selector == 0,
        _ => false,
    }
}

pub(super) fn resolved_cast_message(
    world: &halcyon_sim::World,
    source: u32,
    type_id: u16,
    slot: AbilitySlot,
    selector_override: Option<u8>,
    target: CastTarget,
    aim_height: Option<f32>,
) -> Option<Message> {
    let profile = hero_profile(type_id)?;
    let selector = selector_override.unwrap_or_else(|| {
        if type_id == halcyon_data::EntityTemplate::Idris.as_raw()
            && slot == AbilitySlot::A
            && world.idris_unlocked_paths(source).0
        {
            2
        } else {
            profile.learn_slots[slot_index(slot)]
        }
    });
    let coordinates = |point: Position| {
        aim_height.map_or_else(
            || {
                if world.is_aral_lane() && aral_flat_point_aim(type_id, selector) {
                    [point.x, 0.0, point.y]
                } else {
                    surface_point(world, point)
                }
            },
            |height| [point.x, height, point.y],
        )
    };
    let actor_wire = u32::from(wire_id(source));
    let caster = world.entities.iter_views().find(|e| e.id == source);
    let caster_pos = caster.map_or(Position::default(), |e| e.position());
    let caster_team = caster.map_or(0, |e| e.team);
    let resolve_point = |t: CastTarget| -> Position {
        match t {
            CastTarget::Point(p) => p,
            CastTarget::Entity(tid) => world
                .entities
                .iter_views()
                .find(|e| e.id == tid)
                .map_or(caster_pos, |e| e.position()),
            CastTarget::SelfCast => {
                let dx = if caster_team == 0 { 2.0 } else { -2.0 };
                Position {
                    x: caster_pos.x + dx,
                    y: caster_pos.y,
                }
            }
        }
    };
    let nearest_wire_target = |anchor: Position, want_team: u8| -> u32 {
        caster
            .and_then(|actor| {
                CastTargets::new(world, actor).nearest(anchor, 10., want_team, Some(slot))
            })
            .map_or(u32::MAX, |actor| u32::from(wire_id(actor.id)))
    };

    let input = selector_spec(type_id, selector).map(|s| s.input);
    match input {
        Some(CatalogInputKind::Point) => {
            let mut point = resolve_point(target);
            // A virtual ARAL player's point is already the accepted command
            // aim. Reconstructing it from a later pose can turn the dash.
            let bot_point = world.is_aral_lane()
                && matches!(target, CastTarget::Point(_))
                && caster.is_some_and(|e| e.bot);
            if !bot_point
                && type_id == halcyon_data::EntityTemplate::Lance.as_raw()
                && slot == AbilitySlot::A
            {
                point = super::hero_wire::lance::impale_aim(caster_pos, point);
            }
            Some(Message::ability_point_used(
                actor_wire,
                coordinates(point),
                selector,
            ))
        }
        Some(CatalogInputKind::SelfOnly) => {
            Some(Message::ability_target_used(actor_wire, u32::MAX, selector))
        }
        Some(CatalogInputKind::TargetActor) => {
            let wire_target = match target {
                CastTarget::Entity(target_id) if target_id != source => {
                    u32::from(wire_id(target_id))
                }
                CastTarget::Point(p) => nearest_wire_target(p, 1 - caster_team),
                CastTarget::Entity(_) | CastTarget::SelfCast => {
                    nearest_wire_target(caster_pos, 1 - caster_team)
                }
            };
            Some(Message::ability_target_used(
                actor_wire,
                wire_target,
                selector,
            ))
        }
        Some(CatalogInputKind::AllyOrSelf) => {
            let wire_target = match target {
                CastTarget::Entity(target_id) if target_id != source => {
                    u32::from(wire_id(target_id))
                }
                CastTarget::Point(p) => nearest_wire_target(p, caster_team),
                CastTarget::Entity(_) | CastTarget::SelfCast => u32::MAX,
            };
            Some(target_reply(type_id, actor_wire, wire_target, selector))
        }
        Some(CatalogInputKind::PointOrSelf) => match target {
            CastTarget::Point(point) => Some(Message::ability_point_used(
                actor_wire,
                coordinates(point),
                selector,
            )),
            CastTarget::SelfCast => {
                Some(Message::ability_target_used(actor_wire, u32::MAX, selector))
            }
            CastTarget::Entity(target_id) if target_id == source => {
                Some(Message::ability_target_used(actor_wire, u32::MAX, selector))
            }
            CastTarget::Entity(_) => {
                let point = resolve_point(target);
                Some(Message::ability_point_used(
                    actor_wire,
                    coordinates(point),
                    selector,
                ))
            }
        },
        Some(CatalogInputKind::PointOrTarget) | None => match target {
            CastTarget::Point(point) => Some(Message::ability_point_used(
                actor_wire,
                coordinates(point),
                selector,
            )),
            CastTarget::SelfCast => {
                Some(Message::ability_target_used(actor_wire, u32::MAX, selector))
            }
            CastTarget::Entity(target_id) => Some(Message::ability_target_used(
                actor_wire,
                if target_id == source {
                    u32::MAX
                } else {
                    u32::from(wire_id(target_id))
                },
                selector,
            )),
        },
    }
}

pub(super) fn default_cast_message(
    world: &halcyon_sim::World,
    source: u32,
    type_id: u16,
    slot: AbilitySlot,
    target: CastTarget,
) -> Option<Message> {
    cast_message_with_selector(world, source, type_id, slot, None, target)
}

fn target_reply(hero: u16, actor: u32, target: u32, selector: u8) -> Message {
    // ARAL-06 Vanguard names the caster explicitly when self-shielding.
    let target = if target == u32::MAX
        && hero == halcyon_data::EntityTemplate::Ardan.as_raw()
        && primary_selector(hero, AbilitySlot::A) == Some(selector)
    {
        actor
    } else {
        target
    };
    Message::ability_target_used(actor, target, selector)
}

// Explicit cancel buttons in ARAL-06 and ARAL-09 play a self action.
// An interrupted cast or a RequestCancelAbility still uses 043C.
fn cancel_button_reply(hero: u16, wire: u32, selector: u8) -> Message {
    use halcyon_data::EntityTemplate;
    match EntityTemplate::from_raw(hero) {
        Some(EntityTemplate::Ylva | EntityTemplate::Rona) => {
            Message::ability_target_used(wire, u32::MAX, selector)
        }
        _ => cancel_message(wire, selector, true),
    }
}

fn decode_cast_intent(
    hero: u16,
    targets: &CastTargets<'_>,
    m: &Message,
) -> Option<CatalogCastIntent> {
    let wire = u32::from(wire_id(targets.caster.id));
    let team = targets.caster.team;
    match m.known_opcode() {
        Some(Opcode::RequestPointAbility) => {
            let Ok(Fields::Live(LiveFields::AbilityPoint { vector, selector })) = m.fields() else {
                return None;
            };
            if !halcyon_sim::is_valid_client_vector(vector) {
                return None;
            }
            let spec = selector_spec(hero, selector)?;
            if matches!(spec.role, CatalogSlotRole::Cancel(_)) {
                return None;
            }
            let tapped = Position {
                x: vector[0],
                y: vector[2],
            };
            if spec.input.accepts_point() {
                return Some(CatalogCastIntent::Cast {
                    spec,
                    target: CastTarget::Point(tapped),
                    reply: Message::ability_point_used(wire, vector, selector),
                });
            }
            let (cast_target, reply_target) = match spec.input {
                CatalogInputKind::SelfOnly => (CastTarget::SelfCast, u32::MAX),
                CatalogInputKind::AllyOrSelf => {
                    if let Some(ally) = targets.nearest(tapped, 4.5, team, Some(spec.role.slot())) {
                        (CastTarget::Entity(ally.id), u32::from(wire_id(ally.id)))
                    } else {
                        (CastTarget::SelfCast, u32::MAX)
                    }
                }
                CatalogInputKind::TargetActor => {
                    let enemy = targets.nearest(tapped, 4.5, 1 - team, Some(spec.role.slot()))?;
                    (CastTarget::Entity(enemy.id), u32::from(wire_id(enemy.id)))
                }
                CatalogInputKind::Point
                | CatalogInputKind::PointOrSelf
                | CatalogInputKind::PointOrTarget => unreachable!(),
            };
            Some(CatalogCastIntent::Cast {
                spec,
                target: cast_target,
                reply: target_reply(hero, wire, reply_target, selector),
            })
        }
        Some(Opcode::RequestTargetAbility) => {
            let Ok(Fields::Live(LiveFields::AbilityTarget { target, selector })) = m.fields()
            else {
                return None;
            };
            let spec = selector_spec(hero, selector)?;
            if matches!(spec.role, CatalogSlotRole::Cancel(_)) {
                return Some(CatalogCastIntent::Cancel {
                    slot: spec.role.slot(),
                    reply: cancel_button_reply(hero, wire, selector),
                });
            }
            if !spec.input.accepts_target() {
                let pt = targets.quick_point(target)?;
                return Some(CatalogCastIntent::Cast {
                    spec,
                    target: CastTarget::Point(pt),
                    reply: Message::ability_point_used(
                        wire,
                        surface_point(targets.world, pt),
                        selector,
                    ),
                });
            }
            let (cast_target, reply_target) = targets.entity(spec.input, target)?;
            Some(CatalogCastIntent::Cast {
                spec,
                target: cast_target,
                reply: target_reply(hero, wire, reply_target, selector),
            })
        }
        Some(Opcode::RequestActivateAbilityUnseen) => {
            let Ok(Fields::Outbound(halcyon_protocol::OutboundAction {
                operands:
                    halcyon_protocol::OutboundOperands::AbilityAlternate {
                        words: [target, x_bits, y_bits, z_bits],
                        byte: selector,
                    },
                ..
            })) = m.fields()
            else {
                return None;
            };
            let spec = selector_spec(hero, selector)?;
            if matches!(spec.role, CatalogSlotRole::Cancel(_)) {
                return Some(CatalogCastIntent::Cancel {
                    slot: spec.role.slot(),
                    reply: cancel_button_reply(hero, wire, selector),
                });
            }
            let vector = [
                f32::from_bits(x_bits),
                f32::from_bits(y_bits),
                f32::from_bits(z_bits),
            ];
            let has_finite_point =
                vector.iter().all(|v| v.is_finite()) && (vector[0] != 0.0 || vector[2] != 0.0);
            if spec.input.accepts_target()
                && target != 0
                && target != u32::MAX
                && let Some((cast_target, reply_target)) = targets.entity(spec.input, target)
            {
                return Some(CatalogCastIntent::Cast {
                    spec,
                    target: cast_target,
                    reply: target_reply(hero, wire, reply_target, selector),
                });
            }
            if spec.input.accepts_point() && has_finite_point {
                return Some(CatalogCastIntent::Cast {
                    spec,
                    target: CastTarget::Point(Position {
                        x: vector[0],
                        y: vector[2],
                    }),
                    reply: Message::ability_point_used(wire, vector, selector),
                });
            }
            if spec.input.accepts_target()
                && let Some((cast_target, reply_target)) = targets.entity(spec.input, target)
            {
                return Some(CatalogCastIntent::Cast {
                    spec,
                    target: cast_target,
                    reply: target_reply(hero, wire, reply_target, selector),
                });
            }
            if spec.input == CatalogInputKind::Point {
                let pt = targets.quick_point(target)?;
                return Some(CatalogCastIntent::Cast {
                    spec,
                    target: CastTarget::Point(pt),
                    reply: Message::ability_point_used(
                        wire,
                        surface_point(targets.world, pt),
                        selector,
                    ),
                });
            }
            None
        }
        _ => None,
    }
}

fn finish_slot_cancel(room: &mut Room, seat: usize, slot: AbilitySlot) {
    room.seats[seat]
        .native_abilities
        .catalog_cast
        .take_if(|pending| pending.slot == slot);
    native_abilities::hero_wire::on_cancel(room, room.world.entities[seat].id, slot);
}

pub(crate) fn receive(room: &mut Room, seat: usize, m: Message) -> Vec<Message> {
    let id = room.world.entities[seat].id;
    let hero = room.world.entities[seat].type_id;
    let wire = u32::from(wire_id(id));

    match m.known_opcode() {
        Some(Opcode::RequestCancelAbility) => cancel::single(room, seat, m).unwrap_or_default(),
        Some(Opcode::RequestUpgradeAbility) => {
            let Ok((req, tail)) =
                halcyon_protocol::RequestUpgradeAbilityBody::read_with_padding(&m.body)
            else {
                return Vec::new();
            };
            if !tail.iter().all(|&b| b == 0) {
                return Vec::new();
            }
            let Some((slot, operand)) = learn_request(hero, req.ability_slot) else {
                return Vec::new();
            };
            if room.seats[seat].native_abilities.learned_at == Some(room.world.tick)
                || room.world.command(id, Command::Learn(slot)).is_err()
            {
                return Vec::new();
            }
            room.seats[seat].native_abilities.learned_at = Some(room.world.tick);
            let grant = Message::ability_learned(wire, u32::from(operand));
            let mut reply = vec![m, grant];
            reply.extend(native_abilities::passive_delta(&room.world, id, slot));
            reply.extend(native_abilities::recharge_sync(&room.world, id, slot));
            native_abilities::witness_batch(room, id, None, &reply[1..], None);
            reply.truncate(
                native_abilities::legacy::learned::witnessed_rank(
                    &room.scene_views[seat],
                    Some(&room.seats[seat]),
                    room.world.tick,
                    id,
                    &reply,
                )
                .len(),
            );
            reply
        }
        Some(
            Opcode::RequestPointAbility
            | Opcode::RequestTargetAbility
            | Opcode::RequestActivateAbilityUnseen,
        ) => {
            if is_withdraw_request(hero, wire, &m) {
                let _ = room.world.command(id, Command::Recall);
                return Vec::new();
            }
            if is_emote_taunt_request(hero, wire, &m) {
                let _ = room.world.command(id, Command::EmoteTaunt);
                return Vec::new();
            }
            let Some(intent) = decode_cast_intent(hero, &CastTargets::for_seat(room, seat), &m)
            else {
                return Vec::new();
            };
            match intent {
                CatalogCastIntent::Cancel { slot, reply } => {
                    let mut out = Vec::with_capacity(2);
                    if let Some(cancelled) = room.world.cancel_native_ability(id, slot) {
                        cancel::settle(room, id, cancelled, &mut out);
                    } else if hero != halcyon_data::EntityTemplate::Skye.as_raw() {
                        return Vec::new();
                    }
                    native_abilities::witness(room, id, None, &reply, None);
                    // ARAL 04 #51087 precedes the owner's immediate 61/579
                    // close. The transport enqueues returned replies only
                    // after receive has sent those effects.
                    out.extend([m, reply]);
                    if room.legacy_aral()
                        && hero == halcyon_data::EntityTemplate::Rona.as_raw()
                        && slot == AbilitySlot::C
                        && let Some(peer) = room.seats[seat].peers[0].as_ref()
                    {
                        peer.send(crate::transport::Delivery::Private(std::mem::take(
                            &mut out,
                        )));
                    }
                    finish_slot_cancel(room, seat, slot);
                    out
                }
                CatalogCastIntent::Cast {
                    spec,
                    mut target,
                    mut reply,
                } => {
                    if !spec.matches_action(&room.world, id, hero, target) {
                        return Vec::new();
                    }
                    let slot = spec.role.slot();
                    let mut resolved_point = None;
                    if let CastTarget::Point(p) = target {
                        let point = reply
                            .is(Opcode::PlayPointAbility)
                            .then(|| {
                                halcyon_protocol::PlayPointAbilityBody::read_body(&reply.body).ok()
                            })
                            .flatten();
                        let requested = point
                            .as_ref()
                            .map_or([p.x, 0., p.y], |body| body.coordinates);
                        let elevation = point.as_ref().map(|_| {
                            let origin = room.world.entities.position(seat);
                            crate::replication::messages::movement_point(&room.world, origin)[1]
                        });
                        let Some(aim) = room
                            .world
                            .project_cast_point(id, slot, elevation, requested)
                        else {
                            return Vec::new();
                        };
                        // Heliogenesis checks ground reach before projecting an
                        // out-of-range request onto the 3D cast sphere. In
                        // 8033dd36 #23737..43 XZ is inside seven units even
                        // though the height difference puts XYZ outside.
                        let aim = if room.legacy_aral()
                            && hero == halcyon_data::EntityTemplate::Celeste.as_raw()
                            && slot == AbilitySlot::A
                            && aim != requested
                            && elevation.is_some_and(|h| (0.0..=h).contains(&requested[1]))
                            && let Some(range) = room.world.effective_cast_range(id, slot)
                            && {
                                let origin = room.world.entities.position(seat);
                                (p.x - origin.x).hypot(p.y - origin.y) <= range
                            } {
                            requested
                        } else {
                            aim
                        };
                        target = CastTarget::Point(Position {
                            x: aim[0],
                            y: aim[2],
                        });
                        if let Some(body) = point {
                            resolved_point = Some(aim);
                            // The spear travels along the projected ray, but both
                            // 0416s and the 040E repeat the 0412 aim verbatim, even
                            // beyond reach (2becf48d #15279, ff8a37e1 #81233).
                            let play = if room.legacy_aral()
                                && hero == halcyon_data::EntityTemplate::Varya.as_raw()
                                && slot == AbilitySlot::A
                                && m.is(Opcode::RequestPointAbility)
                            {
                                requested
                            } else {
                                aim
                            };
                            reply = Message::ability_point_used(wire, play, body.selector);
                        }
                    }
                    if hero == halcyon_data::EntityTemplate::Idris.as_raw()
                        && slot == AbilitySlot::A
                        && room.world.idris_unlocked_paths(id).0
                        && reply.is(Opcode::PlayPointAbility)
                        && let Ok(point_body) =
                            halcyon_protocol::PlayPointAbilityBody::read_body(&reply.body)
                        && point_body.selector == 0
                    {
                        reply = Message::ability_point_used(wire, point_body.coordinates, 2);
                    }
                    // Some self selectors encode the caster as an explicit
                    // recipient. Resolve that ambiguity before issuing one command.
                    let effective_target = if target == CastTarget::SelfCast
                        && room.world.preview_cast(id, slot, target).is_err()
                    {
                        if m.known_opcode() == Some(Opcode::RequestTargetAbility)
                            && let Ok(req) =
                                halcyon_protocol::RequestTargetAbilityBody::read_body(&m.body)
                        {
                            reply = Message::ability_target_used(wire, u32::MAX, req.selector);
                        }
                        CastTarget::Entity(id)
                    } else {
                        target
                    };
                    let result = if let Some(aim) = resolved_point {
                        room.world.command_cast_point(id, slot, aim)
                    } else {
                        room.world.command(
                            id,
                            Command::Cast {
                                slot,
                                target: effective_target,
                            },
                        )
                    };
                    if result.is_err() {
                        return Vec::new();
                    }
                    if !room.legacy_aral()
                        && hero == halcyon_data::EntityTemplate::Lance.as_raw()
                        && slot == AbilitySlot::A
                        && let Ok(play) =
                            halcyon_protocol::PlayPointAbilityBody::read_body(&reply.body)
                    {
                        let [x, height, y] = play.coordinates;
                        let origin = room.world.entities.position(seat);
                        let aim = super::hero_wire::lance::impale_aim(origin, Position { x, y });
                        reply = Message::ability_point_used(
                            wire,
                            [aim.x, height, aim.y],
                            play.selector,
                        );
                    }
                    room.seats[seat].native_abilities.catalog_cast = Some(PendingCatalogCast {
                        source: id,
                        target: effective_target,
                        slot,
                        reply,
                    });
                    if room.legacy_aral() && m.is(Opcode::RequestPointAbility) {
                        native_abilities::accept_aral_point(room, id, m)
                    } else {
                        Vec::new()
                    }
                }
            }
        }
        _ => Vec::new(),
    }
}

pub(crate) fn publish_event(room: &mut Room, event: &Event) {
    match *event {
        Event::Progression(ProgressionEvent::Learned { source, slot }) => {
            let Some(hero) = room
                .world
                .entities
                .iter_views()
                .find(|e| e.id == source)
                .map(|e| e.type_id)
            else {
                return;
            };
            let Some(operand) = learn_operand(hero, slot) else {
                return;
            };
            let actor_wire = u32::from(wire_id(source));
            let grant = Message::ability_learned(actor_wire, u32::from(operand));
            native_abilities::witness(room, source, None, &grant, None);
        }
        Event::Combat(CombatEvent::Cast {
            source,
            slot,
            target,
            ref projectiles,
        }) => {
            let Some(idx) = room.world.entities.iter().position(|e| e.id == source) else {
                return;
            };
            let hero = room.world.entities[idx].type_id;
            let pending_reply = room.seats.get_mut(idx).and_then(|seat| {
                seat.native_abilities
                    .catalog_cast
                    .take_if(|p| p.matches(source, slot, target))
                    .map(|p| p.reply)
            });
            let actor_wire = u32::from(wire_id(source));
            let is_pending = pending_reply.is_some();
            let Some(reply) = pending_reply.or_else(|| {
                room.ability_wire
                    .automated_cast_message(&room.world, source, hero, slot, target)
            }) else {
                return;
            };
            let role = reply_selector(&reply)
                .and_then(|sel| selector_spec(hero, sel))
                .map(|s| s.role);
            let target_id = match target {
                CastTarget::Entity(id) => Some(id),
                CastTarget::SelfCast | CastTarget::Point(_) => None,
            };
            let already_started =
                native_abilities::hero_wire::take_cast_started(room, source, slot);
            if !already_started {
                let mut play = Vec::from_iter(room.ability_wire.take_payment(source, slot));
                play.push(reply);
                if is_pending
                    && let Some(peer) = room.seats.get(idx).and_then(crate::Seat::gameplay_peer)
                {
                    peer.send(crate::transport::Delivery::Private(play.clone()));
                }
                native_abilities::witness_batch(room, source, target_id, &play, None);
            }
            if hero == SILVERNAIL_TYPE_ID && slot == AbilitySlot::A {
                handle_silvernail_stake_event(room, idx, source, actor_wire, target);
            }
            native_abilities::hero_wire::on_cast(
                room,
                idx,
                source,
                slot,
                target,
                role,
                projectiles,
            );
        }
        _ => {}
    }
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;

/// Primary request selector and its accepted input, for automated operators.
pub(crate) fn primary_request(
    type_id: u16,
    slot: AbilitySlot,
) -> Option<(u8, crate::operator::AbilityRequestInput)> {
    use crate::operator::AbilityRequestInput as Input;
    let entry = hero_profile(type_id)?
        .selectors
        .iter()
        .find(|entry| entry.role == CatalogSlotRole::Primary(slot))?;
    let input = match entry.input {
        CatalogInputKind::Point => Input::Point,
        CatalogInputKind::TargetActor => Input::TargetActor,
        CatalogInputKind::AllyOrSelf => Input::AllyOrSelf,
        CatalogInputKind::SelfOnly => Input::SelfOnly,
        CatalogInputKind::PointOrSelf => Input::PointOrSelf,
        CatalogInputKind::PointOrTarget => Input::PointOrTarget,
    };
    Some((entry.selector, input))
}

/// `0x0436` upgrade request byte for a hero slot when a learn path accepts it.
pub(crate) fn operator_learn_request(type_id: u16, slot: AbilitySlot) -> Option<u8> {
    let index = u8::try_from(slot_index(slot)).ok()?;
    (learn_request(type_id, index).is_some()
        || halcyon_sim::native_learn_request(type_id, index).is_some())
    .then_some(index)
}
