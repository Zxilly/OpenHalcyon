//! Rise's loading snapshot includes fountain effects for every declared hero.
//! A public base respawn starts a new shop lifetime. Only visible shoppers
//! can extend it. Hidden movement must never change the icon's expiry.
use super::{ShopGrant, respawn_icon, spawn_stage::periodic_instance};
use crate::Room;
use crate::replication::{
    Batch, SeatTickFrame,
    messages::wire_id,
    slots::{actor_slots::ActorSlots, tower_aggro::View},
};
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition as Buff, BuffExtras, BuffMutation, BuffPrefix,
    Fields, Message, Opcode, SoloStructure, ce::KnownQueue,
};
use halcyon_sim::{Kind, Position, TICK_HZ, World};
use std::collections::BTreeSet;

// Remaining half-precision lifetimes at the initial c65272bb scene snapshot.
// Normal pulses resume with the full 1.5 / 5 second durations.
const OPENING_RECHARGE: u16 = 0x3c66;
const OPENING_SPEED: u16 = 0x44cc;
const STORE_LIFETIME: u64 = TICK_HZ * 3 / 2;
const KEEPER_INTERVAL: u64 = TICK_HZ / 5;
const RESPAWN_RECHARGE_TICKS: u64 = 2 * TICK_HZ;
const RESPAWN_RECHARGE_SECONDS: f32 = RESPAWN_RECHARGE_TICKS as f32 / TICK_HZ as f32;
const RECHARGE: BuffExtras = BuffExtras {
    stacks: 7,
    words: [0; 4],
};

pub(crate) struct BaseRespawn {
    icon: u32,
    until: u64,
    next_keeper: u64,
}

pub(super) fn opening(room: &Room, hero: u32, out: &mut Batch) -> ShopGrant {
    let mut grant = ShopGrant::new(room.allocate_combat_buff_instance(), room.world.tick);
    // The initial snapshot carries only the remainder of the first pulse.
    grant.expires = room.world.tick + TICK_HZ * 11 / 10;
    let actor = u32::from(wire_id(hero));
    for (definition, duration_bits, stacks, store) in [
        (
            Buff::SpawnStageRecharge,
            OPENING_RECHARGE,
            RECHARGE.stacks,
            0,
        ),
        (
            Buff::ShopAllowStorePurchase,
            OPENING_RECHARGE,
            1,
            SoloStructure::STORE_5V5_OPERAND,
        ),
        (
            Buff::ShopCanShopIcon,
            BuffApplication::INFINITE_DURATION_BITS,
            1,
            0,
        ),
        (Buff::SpawnStageMidMatchSpeedBoost, OPENING_SPEED, 1, 0),
    ] {
        out.push(
            BuffApplication {
                prefix: BuffPrefix {
                    target: actor,
                    source: actor,
                    duration_bits,
                    instance: match definition {
                        Buff::ShopCanShopIcon => periodic_instance(definition, hero),
                        Buff::ShopAllowStorePurchase => grant.instance,
                        _ => room.allocate_combat_buff_instance(),
                    },
                    definition: definition.as_raw(),
                },
                extras: Some(BuffExtras {
                    stacks,
                    words: [0, 0, store, 0],
                }),
                suffix: &[],
            }
            .to_message()
            .expect("extended Rise fountain effect"),
        );
    }
    grant
}

fn compact_icon(actor: u32, instance: u32) -> Message {
    BuffApplication {
        prefix: BuffPrefix {
            target: actor,
            source: actor,
            instance,
            definition: Buff::ShopCanShopIcon.as_raw(),
            duration_bits: BuffApplication::INFINITE_DURATION_BITS,
        },
        extras: None,
        suffix: &[],
    }
    .to_message()
    .expect("compact Rise shop icon")
}

fn cancel(actor: u32, instance: u32) -> Message {
    BuffMutation {
        target: actor,
        instance,
        change: BuffChange::Cancel,
        padding: &[],
    }
    .to_message()
    .expect("revoke known shop effect")
}

fn is_base_keeper(keeper: u32) -> bool {
    matches!(
        keeper,
        SoloStructure::BASE_SHOP_LEFT_ACTOR | SoloStructure::BASE_SHOP_RIGHT_ACTOR
    )
}

const RIVERS: [(bool, u32); 2] = [
    (false, SoloStructure::RIVER_SHOP_LEFT_ACTOR),
    (true, SoloStructure::RIVER_SHOP_RIGHT_ACTOR),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeeperPhase {
    Live,
    Snapshot,
}

fn keeper_slot(view: &View, actor: u32) -> Option<u8> {
    view.slot(actor - u32::from(wire_id(0)))
}

/// Keepers are scene actors, independent of fog and of the current shop UI.
/// Match a declaration to the view's actual registration so a delayed second
/// river slot can be retried without repeating the first keeper.
pub(crate) fn declare(
    queue: Option<KnownQueue>,
    world: &World,
    slots: &mut ActorSlots,
    view: &mut View,
    out: &mut Batch,
    phase: KeeperPhase,
) {
    if queue != Some(KnownQueue::SoloBots) || !world.is_5v5_enabled() {
        return;
    }
    let start = out.len();
    let fresh = phase == KeeperPhase::Live && world.tick <= 1;
    if !view.shop_base_declared {
        for team in [0, 1] {
            let (actor, slot, message) = if fresh {
                SoloStructure::pristine_base_shopkeeper(team)
            } else {
                SoloStructure::base_shopkeeper(team)
            }
            .expect("both Rise teams have base shops");
            if keeper_slot(view, actor) == Some(slot) {
                continue;
            }
            out.push(message);
            if !fresh {
                out.extend(SoloStructure::shopkeeper_snapshot_buffs(actor));
                continue;
            }
            // c65272bb 5.116s: 177, the five known members of this team in
            // reverse roster order, then 27. No hidden position is consulted.
            let [access, invulnerable] = SoloStructure::shopkeeper_opening_buffs(actor);
            out.push(access);
            for (order, hero) in (0..world.entities.len())
                .rev()
                .map(|index| &world.entities[index])
                .filter(|entity| entity.kind == Kind::Hero && entity.team == team)
                .enumerate()
            {
                if view.knows(hero.id) {
                    out.push(SoloStructure::base_shopkeeper_opening_grant(
                        actor,
                        u32::from(wire_id(hero.id)),
                        order as u32,
                    ));
                }
            }
            out.push(invulnerable);
        }
        view.shop_base_declared = true;
    }
    if !view.shop_river_declared && world.tick >= halcyon_sim::map_5v5::RIVER_SHOP_SPAWN_TICK {
        let mut complete = true;
        for (right, actor) in RIVERS {
            if keeper_slot(view, actor).is_some() {
                continue;
            }
            let Some(slot) = slots.river_shop_slot(right) else {
                complete = false;
                continue;
            };
            out.push(SoloStructure::river_shopkeeper(right, slot).1);
            out.extend(match phase {
                KeeperPhase::Live => SoloStructure::shopkeeper_opening_buffs(actor),
                KeeperPhase::Snapshot => SoloStructure::shopkeeper_snapshot_buffs(actor),
            });
        }
        view.shop_river_declared = complete;
    }
    view.declarations_at(&out[start..], world.tick);
}

/// Collect the keepers already registered for this viewer. The snapshot
/// orders their effects with the rest of the scene after visibility filtering.
pub(crate) fn append_checkpoint(view: &View, actors: &mut Batch, visible: &mut BTreeSet<u32>) {
    let mut append = |actor, message: Message| {
        if visible.insert(actor) {
            actors.push(message);
            actors.extend(SoloStructure::shopkeeper_snapshot_buffs(actor));
        }
    };
    for (right, actor) in RIVERS.into_iter().rev() {
        if let Some(slot) = keeper_slot(view, actor) {
            append(actor, SoloStructure::river_shopkeeper(right, slot).1);
        }
    }
    for team in [0, 1] {
        if let Some((actor, slot, message)) = SoloStructure::base_shopkeeper(team)
            && keeper_slot(view, actor) == Some(slot)
        {
            append(actor, message);
        }
    }
}

pub(crate) fn keeper_self_effect(prefix: BuffPrefix) -> bool {
    prefix.target == prefix.source
        && (is_base_keeper(prefix.target)
            || RIVERS.iter().any(|&(_, actor)| actor == prefix.target))
        && matches!(
            Buff::from_raw(prefix.definition),
            Some(Buff::ShopGrantStoreAccess5v5Base | Buff::Invulnerable)
        )
}

/// The public respawn starts with a full two-second recharge. The opening
/// fountain also advertises seven stacks, but only a partial first pulse.
pub(crate) fn respawn_recharge(prefix: BuffPrefix, extras: Option<BuffExtras>) -> bool {
    prefix.definition == Buff::SpawnStageRecharge.as_raw()
        && prefix.source == prefix.target
        && prefix.duration() == RESPAWN_RECHARGE_SECONDS
        && extras == Some(RECHARGE)
}

/// Return the self-grant payload matched by a base pulse in a checkpoint.
pub(crate) fn refreshed_base_grant(app: BuffApplication<'_>) -> Option<BuffExtras> {
    let self_sourced = app.prefix.source == app.prefix.target;
    match Buff::from_raw(app.prefix.definition) {
        Some(Buff::SpawnStageRecharge) if self_sourced && app.extras.is_none() => Some(RECHARGE),
        Some(Buff::ShopAllowStorePurchase) if self_sourced || is_base_keeper(app.prefix.source) => {
            app.extras.filter(|extra| {
                extra.stacks == 1 && extra.words == [0, 0, SoloStructure::STORE_5V5_OPERAND, 0]
            })
        }
        _ => None,
    }
}

fn public_base_respawn(
    room: &Room,
    index: usize,
    actor: u32,
    frame: &SeatTickFrame,
) -> Option<usize> {
    if !room.world.is_5v5_enabled() {
        return None;
    }
    let team = room.world.entities[index].team;
    frame.phase4_impacts_health.iter().position(|m| {
        m.is(Opcode::ActorRespawn)
            && matches!(m.fields(), Ok(Fields::Respawn { actor: id, position: [x, _, y], .. })
                if id == actor && room.world.in_spawn_stage(team, Position { x, y }))
    })
}

fn recharge_index(frame: &SeatTickFrame, actor: u32) -> Option<usize> {
    frame.phase1_declare_aoi.iter().position(|m| {
        m.is(Opcode::ApplyBuffCompact)
            && matches!(m.fields(), Ok(Fields::BuffApplication(app))
                if app.prefix.target == actor && app.prefix.source == actor
                && app.prefix.definition == Buff::SpawnStageRecharge.as_raw())
    })
}

pub(super) fn restore_respawn(room: &mut Room, seat: usize, index: usize, out: &mut Batch) {
    let world = &room.world;
    let tick = world.entities.respawn_tick(index);
    let hero = world.entities[index].id;
    let visits = &mut room.scene_views[seat].rise_shop_respawns;
    let prior = visits.remove(&hero);
    if tick == 0 || tick > world.tick {
        return;
    }
    let actor = u32::from(wire_id(hero));
    let icon = respawn_icon(actor, tick);
    let state = prior
        .filter(|visit| visit.icon == icon)
        .unwrap_or(BaseRespawn {
            icon,
            until: tick + STORE_LIFETIME,
            next_keeper: tick + KEEPER_INTERVAL,
        });
    if world.tick < state.until {
        out.push(compact_icon(actor, icon));
        visits.insert(hero, state);
    }
    // Keeper-only store grants do not extend recharge. Only a compact
    // pulse visible to this team can outlast the public respawn grant.
    let refresh = super::spawn_stage::recharge_until(room, hero, world.entities[seat].team);
    let remaining = (tick + RESPAWN_RECHARGE_TICKS)
        .max(refresh)
        .saturating_sub(world.tick);
    if remaining > 0 {
        out.push(recharge(room, actor, remaining));
    }
}

fn recharge(room: &Room, actor: u32, ticks: u64) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(
            actor,
            room.allocate_combat_buff_instance(),
            Buff::SpawnStageRecharge,
            ticks as f32 / TICK_HZ as f32,
        ),
        extras: Some(RECHARGE),
        suffix: &[],
    }
    .to_message()
    .expect("extended Rise respawn recharge")
}

// c65272bb at 49.119, 51.667 and 63.197: the public 0432 is immediately
// followed by self-sourced 043F(251), 043F(174) and compact 043E(173).
fn begin_respawn(
    room: &mut Room,
    actor: u32,
    frame: &mut SeatTickFrame,
    after: usize,
) -> BaseRespawn {
    let recharge = recharge(room, actor, RESPAWN_RECHARGE_TICKS);
    let grant = SoloStructure::shop_allow_purchase_message(
        actor,
        actor,
        room.allocate_combat_buff_instance(),
    );
    let icon = respawn_icon(actor, room.world.tick);
    // The regular stage pulse can coincide with a respawn. A phase-one
    // recharge would target the still-dead actor before its declaration.
    if let Some(index) = recharge_index(frame, actor) {
        frame.phase1_declare_aoi.remove(index);
    }
    frame
        .phase4_impacts_health
        .splice(after..after, [recharge, grant, compact_icon(actor, icon)]);
    BaseRespawn {
        icon,
        until: room.world.tick + STORE_LIFETIME,
        next_keeper: room.world.tick + KEEPER_INTERVAL,
    }
}

impl BaseRespawn {
    fn refresh(
        &mut self,
        room: &mut Room,
        seat: usize,
        frame: &mut SeatTickFrame,
        actor: u32,
        keeper: u32,
    ) {
        let tick = room.world.tick;
        // Stage recharge and the self-sourced store pulse are a pair.
        // Keeper applications have their own, faster cadence.
        if let Some(index) = recharge_index(frame, actor) {
            frame.phase1_declare_aoi.insert(
                index + 1,
                SoloStructure::shop_allow_purchase_message(
                    actor,
                    actor,
                    room.allocate_combat_buff_instance(),
                ),
            );
            self.until = tick + STORE_LIFETIME;
        }
        if tick >= self.next_keeper && room.scene_views[seat].knows(keeper - u32::from(wire_id(0)))
        {
            frame
                .phase5_cleanup_clock
                .push(SoloStructure::shop_allow_purchase_message(
                    actor,
                    keeper,
                    room.allocate_combat_buff_instance(),
                ));
            self.next_keeper = tick + KEEPER_INTERVAL;
            self.until = tick + STORE_LIFETIME;
        }
    }
}

pub(super) fn sync(room: &mut Room, seat: usize, frame: &mut SeatTickFrame) {
    let team = room.world.entities[seat].team;
    for index in 0..room.picks.len() {
        let hero = room.world.entities[index].id;
        let actor = u32::from(wire_id(hero));
        let known = room.scene_views[seat].knows(hero);
        // Derive this exception exclusively from the public position already
        // present in this seat's frame, never from a hidden actor's position.
        if known && let Some(i) = public_base_respawn(room, index, actor, frame) {
            let state = begin_respawn(room, actor, frame, i + 1);
            let view = &mut room.scene_views[seat];
            view.rise_shop_refresh.remove(&hero);
            view.rise_shop_respawns.insert(hero, state);
            continue;
        }
        let visible = index == seat || (known && room.world.visible_index(team, index));
        let keeper = visible
            .then(|| room.world.shop_5v5_keeper_for_actor(hero))
            .flatten();
        if let Some(mut state) = room.scene_views[seat].rise_shop_respawns.remove(&hero) {
            if !known {
                continue;
            }
            if let Some(base) = keeper.filter(|&id| is_base_keeper(id)) {
                state.refresh(room, seat, frame, actor, base);
            }
            if room.world.tick < state.until && keeper.is_none_or(is_base_keeper) {
                room.scene_views[seat]
                    .rise_shop_respawns
                    .insert(hero, state);
                continue;
            }
            // 174 expires naturally. Only the permanent icon has a 0445.
            frame.phase5_cleanup_clock.push(cancel(actor, state.icon));
        }
        let out = &mut frame.phase5_cleanup_clock;
        let world = &room.world;
        let view = &mut room.scene_views[seat];
        let icon = periodic_instance(Buff::ShopCanShopIcon, hero);

        if let Some(keeper) = keeper {
            let due = view.rise_shop_refresh.get(&hero).copied();
            if due.is_some_and(|grant| world.tick < grant.refresh) {
                continue;
            }
            let source = match keeper {
                SoloStructure::BASE_SHOP_LEFT_ACTOR | SoloStructure::BASE_SHOP_RIGHT_ACTOR => actor,
                _ => keeper,
            };
            let allow = room.allocate_combat_buff_instance();
            out.push(SoloStructure::shop_allow_purchase_message(
                actor, source, allow,
            ));
            if due.is_none() {
                // Re-entry uses the compact application. The initial scene
                // carries the same permanent icon with extended stack data.
                out.push(compact_icon(actor, icon));
            }
            room.scene_views[seat]
                .rise_shop_refresh
                .insert(hero, ShopGrant::new(allow, world.tick));
        } else if let Some(grant) = view.rise_shop_refresh.remove(&hero)
            && (index == seat || known)
        {
            out.push(cancel(actor, icon));
            if world.tick < grant.expires {
                out.push(cancel(actor, grant.instance));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol_invariants_tests::confirm_solo_room;
    use halcyon_protocol::ActorRespawnBody;

    fn shop_tick(room: &mut Room, tick: u64, actor: u32, respawn: Option<Position>) -> Batch {
        room.world.tick = tick;
        let mut frame = SeatTickFrame::default();
        if let Some(p) = respawn {
            frame.phase4_impacts_health.push(
                ActorRespawnBody {
                    actor,
                    position: [p.x, 0., p.y],
                }
                .encode_padded(),
            );
        }
        super::super::spawn_stage::collect_into_frames(room, std::slice::from_mut(&mut frame));
        super::super::collect_shops_into_frames(room, std::slice::from_mut(&mut frame));
        frame.into_combined().into_iter().filter(|m| {
            matches!(m.fields(), Ok(Fields::BuffApplication(app))
                if app.prefix.target == actor && matches!(app.prefix.definition, 173 | 174 | 251 | 253))
                || m.buff_mutation().is_some_and(|b| b.target == actor)
                || m.is(Opcode::ActorRespawn)
        }).collect()
    }

    fn application(message: &Message) -> BuffApplication<'_> {
        let Fields::BuffApplication(app) = message.fields().unwrap() else {
            panic!("expected buff")
        };
        app
    }

    #[test]
    fn checkpoint_refresh_never_merges_river_or_other_map_grants() {
        for (keeper, store) in [(6532, 451), (6533, 451), (1500, 452), (1500, 453)] {
            let grant = SoloStructure::shop_allow_purchase_for_store(1500, keeper, 1, store);
            assert_eq!(refreshed_base_grant(application(&grant)), None);
        }
    }

    #[tokio::test]
    async fn reconnect_extends_respawn_recharge_only_with_visible_pad_pulses() {
        let (_rooms, _, shared, _rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let enemy = (0..room.picks.len())
            .find(|&i| room.world.entities[i].team == 1)
            .unwrap();
        let respawn = 45 * TICK_HZ;
        for index in [0, enemy] {
            room.world.entities.set_respawn(index, respawn);
            let base = room.world.entities.position(index);
            let actor = u32::from(wire_id(room.world.entities[index].id));
            assert_eq!(room.world.visible_index(0, index), index == 0);
            assert!(
                room.world
                    .in_spawn_stage(room.world.entities[index].team, base)
            );
            shop_tick(&mut room, respawn, actor, Some(base));
        }
        let owner = u32::from(wire_id(room.world.entities[0].id));
        for offset in 1..=21 * TICK_HZ / 10 {
            shop_tick(&mut room, respawn + offset, owner, None);
        }
        for index in [0, enemy] {
            let mut out = Batch::new();
            restore_respawn(&mut room, 0, index, &mut out);
            let grants = out
                .iter()
                .map(application)
                .filter(|b| b.prefix.definition == Buff::SpawnStageRecharge.as_raw())
                .collect::<Vec<_>>();
            if index == 0 {
                assert_eq!(grants.len(), 1);
                assert_eq!(grants[0].extras, Some(RECHARGE));
                assert!((grants[0].prefix.duration() - 1.4).abs() < 0.001);
            } else {
                assert!(grants.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn reconnect_restores_public_recharge_even_after_the_icon_expires() {
        let (_rooms, _, shared, _rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let enemy = (0..room.picks.len())
            .find(|&i| room.world.entities[i].team == 1)
            .unwrap();
        let actor = u32::from(wire_id(room.world.entities[enemy].id));
        let respawn = 45 * TICK_HZ;
        room.world.entities.set_respawn(enemy, respawn);
        room.world.tick = respawn + STORE_LIFETIME;
        let mut out = Batch::new();
        restore_respawn(&mut room, 0, enemy, &mut out);
        assert_eq!(out.len(), 1);
        let buff = application(&out[0]);
        assert_eq!(buff.prefix.definition, Buff::SpawnStageRecharge.as_raw());
        assert_eq!((buff.prefix.source, buff.prefix.target), (actor, actor));
        assert_ne!(buff.prefix.instance, 0);
        assert_eq!(buff.prefix.duration(), 0.5);
        assert_eq!(buff.extras.unwrap().stacks, 7);
        room.world.tick = respawn + 2 * TICK_HZ;
        out.clear();
        restore_respawn(&mut room, 0, enemy, &mut out);
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn hidden_base_respawn_emits_only_public_effects_and_expires_without_tracking_the_actor()
    {
        let (_rooms, _, shared, _rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let enemy = (0..room.picks.len())
            .find(|&i| room.world.entities[i].team == 1)
            .unwrap();
        let hero = room.world.entities[enemy].id;
        let actor = u32::from(wire_id(hero));
        let base = Position { x: 101., y: 3. };
        let away = Position { x: 65., y: 0. };
        room.world.entities.set_position(enemy, base);
        assert!(room.scene_views[0].knows(hero));
        assert!(!room.world.visible_index(0, enemy));
        // Retire the opening effects. Even standing at a shop does not
        // authorize new applications without the public respawn.
        shop_tick(&mut room, 1, actor, None);
        // Public prep pulses depend on the shared countdown, not a hidden
        // position. They stop with the countdown even at the same base.
        for (tick, position) in [(10, base), (20, away)] {
            room.world.entities.set_position(enemy, position);
            let prep = shop_tick(&mut room, tick, actor, None);
            assert_eq!(prep.len(), 2);
            for (message, definition) in prep.iter().zip([251, 253]) {
                assert!(message.is(Opcode::ApplyBuffCompact));
                let app = application(message);
                assert_eq!(
                    (app.prefix.source, app.prefix.definition),
                    (actor, definition)
                );
            }
        }
        room.world.entities.set_position(enemy, base);
        let prep_end = room.world.match_prep_ticks().unwrap();
        assert!(shop_tick(&mut room, prep_end + 10, actor, None).is_empty());
        assert!(shop_tick(&mut room, 970, actor, None).is_empty());
        assert_eq!(shop_tick(&mut room, 971, actor, Some(away)).len(), 1);
        // Use different sim and public positions, as happens after a move
        // in the same frame. The shop must be driven by 0432 alone.
        room.world.entities.set_position(enemy, away);
        let first = shop_tick(&mut room, 980, actor, Some(base));
        assert_eq!(first.len(), 4);
        assert!(first[0].is(Opcode::ActorRespawn));
        let apps = first[1..].iter().map(application).collect::<Vec<_>>();
        // c65272bb 49.119, actor 1522. The local instance allocator differs.
        for app in &apps {
            assert_eq!((app.prefix.target, app.prefix.source), (actor, actor));
        }
        assert_eq!(
            apps.iter()
                .map(|app| (app.prefix.definition, app.prefix.duration_bits, app.extras))
                .collect::<Vec<_>>(),
            [
                (
                    251,
                    0x4000,
                    Some(BuffExtras {
                        stacks: 7,
                        words: [0; 4]
                    })
                ),
                (
                    174,
                    0x3e00,
                    Some(BuffExtras {
                        stacks: 1,
                        words: [0, 0, 451, 0]
                    })
                ),
                (173, 0xbc00, None),
            ]
        );
        let icon = apps[2].prefix.instance;
        assert!(!room.world.visible_index(0, enemy));
        assert!(room.world.shop_5v5_keeper_for_actor(hero).is_none());
        for offset in 1..30 {
            if offset == 9 {
                room.world.entities.set_position(enemy, base);
            }
            assert!(shop_tick(&mut room, 980 + offset, actor, None).is_empty());
        }
        let expired = shop_tick(&mut room, 1010, actor, None);
        assert_eq!(expired.len(), 1);
        let mutation = expired[0].buff_mutation().unwrap();
        assert_eq!(
            (mutation.instance, mutation.change),
            (icon, BuffChange::Cancel)
        );
        assert!(shop_tick(&mut room, 1020, actor, None).is_empty());
        let second = shop_tick(&mut room, 1021, actor, Some(base));
        assert_ne!(application(&second[3]).prefix.instance, icon);
        assert!(room.scene_views[0].release_effect(hero));
        assert_eq!(shop_tick(&mut room, 1022, actor, Some(base)).len(), 1);
        assert!(shop_tick(&mut room, 1051, actor, None).is_empty());
    }

    #[tokio::test]
    async fn visible_respawn_layers_keeper_and_recharge_pulses_then_cancels_only_the_first_icon() {
        let (_rooms, _, shared, _rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let hero = room.world.entities[0].id;
        let actor = u32::from(wire_id(hero));
        let base = Position { x: -94., y: 6. };
        room.world
            .entities
            .set_position(0, Position { x: 0., y: 0. });
        shop_tick(&mut room, 979, actor, None);
        room.world.entities.set_position(0, base);
        let burst = shop_tick(&mut room, 980, actor, Some(base));
        let start = burst
            .iter()
            .position(|m| m.is(Opcode::ActorRespawn))
            .unwrap();
        assert_eq!(
            burst
                .iter()
                .filter(|m| matches!(m.fields(),
            Ok(Fields::BuffApplication(b)) if b.prefix.definition == 251))
                .count(),
            1
        );
        let grant = application(&burst[start + 2]).prefix.instance;
        let icon = application(&burst[start + 3]).prefix.instance;
        let mut ids = std::collections::BTreeSet::from([grant, icon]);
        for offset in 1..=12 {
            let messages = shop_tick(&mut room, 980 + offset, actor, None);
            let apps = messages
                .iter()
                .map(application)
                .filter(|b| b.prefix.definition != 253)
                .collect::<Vec<_>>();
            let expected = match offset {
                4 | 8 | 12 => vec![(174, 6530)],
                10 => vec![(251, actor), (174, actor)],
                _ => vec![],
            };
            assert_eq!(
                apps.iter()
                    .map(|b| (b.prefix.definition, b.prefix.source))
                    .collect::<Vec<_>>(),
                expected,
                "tick +{offset}"
            );
            for app in apps {
                assert!(ids.insert(app.prefix.instance));
            }
        }
        room.world
            .entities
            .set_position(0, Position { x: 0., y: 0. });
        assert!(room.world.shop_5v5_keeper_for_actor(hero).is_none());
        assert!(shop_tick(&mut room, 1021, actor, None).is_empty());
        let expired = shop_tick(&mut room, 1022, actor, None);
        assert_eq!(expired.len(), 1);
        let mutation = expired[0].buff_mutation().unwrap();
        assert_eq!(
            (mutation.instance, mutation.change),
            (icon, BuffChange::Cancel)
        );
    }

    #[tokio::test]
    async fn store_exit_cancels_only_the_latest_unexpired_permission() {
        for elapsed in [1, STORE_LIFETIME] {
            let (_rooms, _, shared, _rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
            let mut room = shared.lock().unwrap();
            let actor = u32::from(wire_id(room.world.entities[0].id));
            let [first, latest] = [TICK_HZ, 2 * TICK_HZ].map(|tick| {
                shop_tick(&mut room, tick, actor, None)
                    .iter()
                    .find_map(|message| match message.fields() {
                        Ok(Fields::BuffApplication(app))
                            if app.prefix.definition == Buff::ShopAllowStorePurchase.as_raw() =>
                        {
                            Some(app.prefix.instance)
                        }
                        _ => None,
                    })
                    .expect("store permission")
            });
            assert!(first != 0 && latest != 0 && first != latest);
            room.world
                .entities
                .set_position(0, Position { x: 0., y: 0. });
            let exit = shop_tick(&mut room, 2 * TICK_HZ + elapsed, actor, None);
            let cancels: Vec<_> = exit
                .iter()
                .filter_map(Message::buff_mutation)
                .filter(|m| m.change == BuffChange::Cancel)
                .map(|m| m.instance)
                .collect();
            assert!(!cancels.contains(&first));
            assert_eq!(cancels.contains(&latest), elapsed < STORE_LIFETIME);
        }
    }

    #[tokio::test]
    async fn opening_preserves_fountain_order_and_store_operand() {
        let (_rooms, _, shared, _rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
        let room = shared.lock().unwrap();
        let mut out = Vec::new();
        opening(&room, 1, &mut out);
        let observed = out
            .iter()
            .map(|message| {
                let Fields::BuffApplication(buff) = message.fields().unwrap() else {
                    panic!()
                };
                let extras = buff.extras.unwrap();
                assert_eq!(buff.prefix.source, 1500);
                assert_eq!(buff.prefix.target, 1500);
                (
                    buff.prefix.definition,
                    buff.prefix.duration_bits,
                    extras.stacks,
                    extras.words[2],
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            observed,
            [
                (251, 0x3c66, 7, 0),
                (174, 0x3c66, 1, 451),
                (173, 0xbc00, 1, 0),
                (253, 0x44cc, 1, 0)
            ]
        );
    }
}
