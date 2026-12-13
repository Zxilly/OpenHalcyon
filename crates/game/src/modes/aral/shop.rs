//! Casual ARAL uses the Fold store (452). The HUD icon outlives individual
//! purchase grants. Only the icon receives an explicit cancellation.
use crate::replication::{Batch, SeatTickFrame, messages::wire_id};
use crate::{Message, Opcode, Room};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition as Buff, BuffExtras, BuffMutation, BuffPrefix,
    EntitySpawnBody, Fields, HeroSpawnBody, SoloStructure,
};
use halcyon_sim::{Position, TICK_HZ};

const GRANT_TICKS: u64 = TICK_HZ * 3 / 2;
// Over ten seconds of stationary shopping the two keepers each issue 50
// grants, alongside 18-20 self grants per hero (ff8a37e1, b98d3255).
const KEEPER_INTERVAL: u64 = TICK_HZ / 5;
const STAGE_INTERVAL: u64 = TICK_HZ / 2;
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
}

impl State {
    fn keeper(&self, team: u8, at: Position) -> Option<u32> {
        self.keepers[usize::from(team)]
            .filter(|k| (k.position.x - at.x).hypot(k.position.y - at.y) <= KEEPER_RANGE)
            .map(|k| k.actor)
    }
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
    let permission = grant(room, actor, source);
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
        stage_due: tick + STAGE_INTERVAL,
        keeper_due: tick + KEEPER_INTERVAL,
        opening_pad,
    };
    (visit, [permission, notification])
}

/// Seed only the heroes and shops actually sent in this seat's snapshot.
/// In particular, a reconnect does not declare enemy heroes outside sight.
pub(crate) fn opening(room: &mut Room, seat: usize, out: &mut Batch) {
    let mut state = State::default();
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
    for m in out.iter().rev().filter(|m| m.is(Opcode::HeroSpawn)) {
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
        let team = room.world.entities[index].team;
        let at = Position {
            x: hero.position[0],
            y: hero.position[2],
        };
        if !room.world.in_spawn_stage(team, at) {
            continue;
        }
        let source = state.keeper(team, at).unwrap_or(hero.actor);
        let (visit, grants) = begin(room, hero.actor, source, Some(at));
        state.visits[index] = Some(visit);
        effects.extend(grants);
    }
    room.scene_views[seat].aral_shop = state;
    out.extend(effects);
}

fn recharge(room: &mut Room, actor: u32) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(
            actor,
            room.allocate_combat_buff_instance(),
            Buff::SpawnStageRecharge,
            2.,
        ),
        extras: Some(BuffExtras {
            stacks: 7,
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
            let impacts = &mut frame.phase4_impacts_health;
            // The public respawn itself proves the visit. Its grants may be
            // sent even without sight, but subsequent hidden movement cannot
            // refresh them. All 28 respawns have this sequence (e.g. #12282).
            if let Some(i) = impacts.iter().position(|m| m.is(Opcode::ActorRespawn)
                && matches!(m.fields(), Ok(Fields::Respawn { actor: a, position: [x, _, y], .. })
                    if a == actor && room.world.in_spawn_stage(team, Position { x, y })))
            {
                let first = recharge(room, actor);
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
                        out.push(grant(room, actor, actor));
                        visit.stage_due = tick + STAGE_INTERVAL;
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
        let mut snapshot = aral::opening(&mut room, None);
        let start = snapshot.len();
        opening(&mut room, 0, &mut snapshot);
        room.scene_views[0].declarations(&snapshot);
        check(&mut room, snapshot.split_off(start));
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
            let pulses: Vec<_> = grants.iter().map(application).map(|b| b.prefix).collect();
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
