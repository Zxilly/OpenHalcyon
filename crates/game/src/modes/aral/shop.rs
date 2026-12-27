//! Casual ARAL uses the Fold store (452). The HUD icon outlives individual
//! purchase grants. The separate respawn speed effect can end on contact.
use crate::replication::{Batch, SeatTickFrame, messages::wire_id, slots::tower_aggro::View};
use crate::{Message, Opcode, Room};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition as Buff, BuffExtras, BuffMutation, BuffPrefix,
    EntitySpawnBody, Fields, HeroSpawnBody, SoloStructure,
};
use halcyon_sim::{
    ARAL_RECHARGE_TICKS, ARAL_RESPAWN_PULSES, ARAL_RESPAWN_SPEED_TICKS, CombatEvent, Event,
    Position, ProgressionEvent, TICK_HZ,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitKind {
    Ordinary,
    Respawn,
    DepartedRespawn,
}

#[derive(Clone, Copy)]
struct Visit {
    icon: u32,
    source: u32,
    expires: u64,
    stage_due: u64,
    keeper_due: u64,
    opening_pad: Option<Position>,
    kind: VisitKind,
}

impl Visit {
    fn is_opening(self, actor: u32) -> bool {
        self.opening_pad.is_some() && self.icon == opening_icon(actor)
    }

    fn notification(self, actor: u32) -> Message {
        shop_icon(actor, self.source, self.icon, self.is_opening(actor))
    }

    fn cancel(self, actor: u32) -> Message {
        BuffMutation {
            target: actor,
            instance: self.icon,
            change: BuffChange::Cancel,
            padding: &[],
        }
        .to_message()
        .expect("cancel the declared ARAL shop icon")
    }
}

#[derive(Default)]
pub(crate) struct State {
    keepers: [Option<Keeper>; 2],
    visits: [Option<Visit>; super::SEATS],
    first_speed: [Option<u32>; super::SEATS],
    // Do not expose pad visits through fog. Restore only the remaining
    // local boost when this seat next sees the hero away from the pad.
    hidden_stage: [bool; super::SEATS],
    loading_tick: u64,
}

/// A projected hit can insert a sight pair immediately before damage.
/// Keep its cancellation on that boundary. Blocked contacts have no
/// later damage event and already supplied their own sight.
pub(crate) fn interruption(events: &[Event], index: usize) -> Option<u32> {
    use ProgressionEvent::AralRespawnSpeedInterrupted as Interrupted;
    match events[index] {
        Event::Progression(Interrupted {
            id,
            before_impact: false,
        }) => Some(id),
        Event::Combat(CombatEvent::Damage { target, .. })
            if matches!(events[..index].last(),
                Some(Event::Progression(Interrupted { id, before_impact:true })) if *id==target
            ) =>
        {
            Some(target)
        }
        _ => None,
    }
}

impl State {
    fn witnessed(&self, index: usize, tick: u64) -> Option<Visit> {
        self.visits[index].filter(|visit| tick < visit.expires)
    }

    // Opening grants and respawn visits are public. Later walk-ins
    // are private under fog, even if they use the same pad.
    fn public_visit(&self, index: usize, actor: u32, tick: u64) -> Option<Visit> {
        self.witnessed(index, tick)
            .filter(|visit| visit.kind != VisitKind::Ordinary || visit.is_opening(actor))
    }

    /// Use the seat's last public grant, never the masked roster position.
    /// The icon outlasts departure until the final permission lapses.
    pub(crate) fn checkpoint_icon(&self, index: usize, actor: u32, tick: u64) -> Option<Message> {
        self.public_visit(index, actor, tick)
            .map(|visit| visit.notification(actor))
    }

    /// All fifteen 0445s name the first observed 253, including two
    /// cancellations of the same instance in 07 #32201 and #32218.
    pub(crate) fn cancel_speed(&self, id: u32) -> Option<Message> {
        let instance = (*self.first_speed.get(id.checked_sub(1)? as usize)?)?;
        Some(
            BuffMutation {
                target: u32::from(wire_id(id)),
                instance,
                change: BuffChange::Cancel,
                padding: &[],
            }
            .to_message()
            .expect("ARAL respawn speed cancellation"),
        )
    }

    fn keeper(&self, team: u8, at: Position) -> Option<u32> {
        self.keepers[usize::from(team)]
            .filter(|k| (k.position.x - at.x).hypot(k.position.y - at.y) <= KEEPER_RANGE)
            .map(|k| k.actor)
    }
}

// The scene runs on a loading clock before 03EF. It must never
// consume preparation time or advance any cooldown/respawn timer.
pub(crate) fn loading_ticks(room: &Room) -> u64 {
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
    let icon = if opening_pad.is_some() && room.world.tick < OPENING_EXPIRY {
        opening_icon(actor)
    } else {
        room.allocate_combat_buff_instance()
    };
    let notification = shop_icon(actor, source, icon, opening_pad.is_some());
    let tick = room.world.tick;
    let visit = Visit {
        icon,
        source,
        expires: tick + GRANT_TICKS,
        stage_due: tick + STAGE_INTERVAL - tick % STAGE_INTERVAL,
        keeper_due: tick + KEEPER_INTERVAL,
        opening_pad,
        kind: VisitKind::Ordinary,
    };
    (visit, [permission, notification])
}

const OPENING_EXPIRY: u64 = halcyon_sim::ARAL_PREP_TICKS + GRANT_TICKS;

fn opening_icon(actor: u32) -> u32 {
    super::scene::spawn_stage::periodic_instance(
        Buff::ShopCanShopIcon,
        actor - u32::from(wire_id(0)),
    )
}

fn shop_icon(actor: u32, source: u32, icon: u32, extended: bool) -> Message {
    BuffApplication {
        prefix: BuffPrefix {
            target: actor,
            source,
            instance: icon,
            duration_bits: BuffApplication::INFINITE_DURATION_BITS,
            definition: Buff::ShopCanShopIcon.as_raw(),
        },
        extras: extended.then_some(BuffExtras {
            stacks: 1,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("ARAL shop notification")
}

/// Seed only the heroes and shops actually sent in this seat's snapshot.
/// In particular, a reconnect does not declare enemy heroes outside sight.
pub(crate) fn opening(room: &mut Room, seat: usize, initial: bool, out: &mut Batch) {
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
        super::scene::hero_passives::aral_opening(
            &room.world,
            room.world.entities.view(index),
            initial,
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
            let instance = super::scene::spawn_stage::periodic_instance(
                Buff::SpawnStageMidMatchSpeedBoost,
                id,
            );
            state.first_speed[index] = Some(instance);
            effects.push(extended(
                actor,
                instance,
                Buff::SpawnStageMidMatchSpeedBoost,
                mid,
            ));
        }
        let countdown = room.world.tick <= halcyon_sim::ARAL_PREP_TICKS;
        // A masked roster row uses the opening pad as a placeholder.
        let on_pad = countdown
            || (room
                .world
                .visible_index(room.world.entities[seat].team, index)
                && room.world.in_spawn_stage(team, at));
        let at = if countdown {
            room.world.aral_hero_pad(id).unwrap_or(at)
        } else {
            at
        };
        let keeper = state.keeper(team, at);
        let grants = on_pad.then(|| {
            let (visit, grants) = begin(room, actor, keeper.unwrap_or(actor), Some(at));
            state.visits[index] = Some(visit);
            grants
        });
        // Only this seat's last witnessed pulse extends an off-pad icon.
        // Rejoining neither renews the permission nor restarts its timer.
        if !on_pad
            && let Some(visit) = room.scene_views[seat]
                .aral_shop
                .witnessed(index, room.world.tick)
        {
            effects.push(shop_icon(actor, visit.source, visit.icon, false));
            state.visits[index] = Some(visit);
        }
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

/// War Treads can be activated while a teammate is in fog. A sight fix
/// restores the walk origin, but the client also needs the remaining
/// speed grant, which is outside the ordinary movement attribute.
fn resume_sprint(room: &Room, seat: usize, id: u32, frame: &mut SeatTickFrame) {
    use halcyon_protocol::PositionBody;
    let view = &room.scene_views[seat];
    let actor = u32::from(wire_id(id));
    if !frame.phase1_declare_aoi.iter().any(|m| {
        m.is(Opcode::MoveToCorrection)
            && PositionBody::read_body(&m.body).is_ok_and(|p| p.actor == actor)
    }) {
        return;
    }
    let Some(sent) = view.mirror.get(id).filter(|a| a.visible && !a.dead) else {
        return;
    };
    let tick = room.world.tick;
    for mut buff in room.world.active_actor_buffs(id) {
        if buff.kind != halcyon_sim::SimBuffKind::WarTreadsSpeed
            || buff.remaining_seconds <= 0.
            || !view
                .mirror
                .get(buff.source)
                .is_some_and(|source| source.visible)
        {
            continue;
        }
        room.ability_wire
            .resume_instance(tick, &mut buff, Buff::ItemWarTreadsSpeed);
        if sent
            .active_buffs
            .get(&buff.instance)
            .is_some_and(|&end| end > tick)
            || frame
                .phase1_declare_aoi
                .iter()
                .chain(&frame.phase3_cast_launch)
                .chain(&frame.phase4_impacts_health)
                .chain(&frame.phase5_cleanup_clock)
                .any(|m| {
                    matches!(m.fields(), Ok(Fields::BuffApplication(b))
                    if b.prefix.target == actor && b.prefix.instance == buff.instance)
                })
        {
            continue;
        }
        crate::replication::mirror::encode_active_sim_buff(&buff, &mut frame.phase1_declare_aoi);
    }
}

pub(crate) fn collect(room: &mut Room, frames: &mut [SeatTickFrame]) {
    let tick = room.world.tick;
    let countdown = room.world.match_prep_ticks().is_some_and(|end| tick <= end);
    for (seat, frame) in frames.iter_mut().enumerate().take(room.seats.len()) {
        if super::super::scene::shop_peer_channel(&room.seats[seat]).is_none() {
            continue;
        }
        room.scene_views[seat]
            .mirror
            .anchor_aral_pursuits(&room.world, &mut frame.phase2_movement);
        let side = room.world.entities[seat].team;
        for index in 0..super::SEATS {
            let hero = &room.world.entities[index];
            let (id, team) = (hero.id, hero.team);
            let known = room.scene_views[seat].knows(id);
            let remaining = room.world.aral_respawn_speed_remaining_ticks(id);
            if !known || remaining == 0 {
                room.scene_views[seat].aral_shop.first_speed[index] = None;
            }
            if !known {
                room.scene_views[seat].aral_shop.visits[index] = None;
                continue;
            }
            let actor = u32::from(wire_id(id));
            resume_sprint(room, seat, id, frame);
            room.scene_views[seat]
                .mirror
                .order_aral_travel(id, tick, frame);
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
            // The public respawn itself proves the visit, even without sight.
            // All 63 respawns have this sequence (e.g. #12282).
            if let Some(i) = impacts.iter().position(|m| m.is(Opcode::ActorRespawn)
                && matches!(m.fields(), Ok(Fields::Respawn { actor: a, position: [x, _, y], .. })
                    if a == actor && room.world.in_spawn_stage(team, Position { x, y })))
            {
                // A public pad respawn does not grant sight of the walk out
                // of fog. Clear any sight left over from the death first.
                if team != side && !room.world.visible_index(side, index)
                    && room.scene_views[seat].mirror.has_hero_sight(id, side)
                {
                    let (row, _) = crate::replication::actor_visibility_rows(
                        &room.world, index, room.world.entities.view(index), side, false,
                    );
                    let hide = row.message(id, side);
                    if !frame.phase1_declare_aoi.contains(&hide) {
                        frame.phase1_declare_aoi.push(hide);
                    }
                }
                let first = recharge(room, actor, ARAL_RECHARGE_TICKS);
                let (mut visit, [access, icon]) = begin(room, actor, actor, None);
                visit.kind = VisitKind::Respawn;
                // 8033dd36 #39767..69 resets the persistent Amael
                // meter between the respawn and the recharge grant.
                let after = i + 1;
                let reset = room.world.entities[index].type_id == EntityTemplate::Amael.as_raw()
                    && impacts.get(after).is_some_and(|m| *m == crate::modes::scene::hero_passives::meter_update(id,0));
                let at = after + usize::from(reset);
                impacts.splice(at..at, [first, access, icon]);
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
            if remaining == ARAL_RESPAWN_SPEED_TICKS {
                let instance = room.allocate_combat_buff_instance();
                room.scene_views[seat].aral_shop.first_speed[index].get_or_insert(instance);
                frame.phase5_cleanup_clock.push(
                    BuffApplication {
                        prefix: BuffPrefix::timed_self(
                            actor,
                            instance,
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
            // ff8a37e1 #19063..19411 and 2becf48d #30857..31428:
            // the enemy receives 121/254/174 and keeper grants throughout
            // the respawn visit. Leaving ends this exception to fog, even
            // if the hero walks back before the last permission expires.
            let respawn_pad = active
                .filter(|v| v.kind == VisitKind::Respawn && room.world.entities.hp(index) > 0.)
                .map(|_| room.world.entities.position(index))
                .filter(|&p| room.world.in_spawn_stage(team, p));
            let at = pad.or(respawn_pad).or_else(|| {
                (room.visible[usize::from(side)].contains(&id)
                    && room.world.visible_index(side, index)
                    && room.world.entities.hp(index) > 0.)
                    .then(|| room.world.entities.position(index))
            });
            let boost = room.world.aral_spawn_speed_remaining_ticks(id);
            let hidden = &mut room.scene_views[seat].aral_shop.hidden_stage[index];
            if boost == 0 {
                *hidden = false;
            } else if let Some(position) = at {
                // A brief sighting on the ramp can start a shop visit
                // without delivering another full platform pulse. Keep
                // the unseen deadline until the hero actually departs.
                if !room.world.in_spawn_stage(team, position) && std::mem::take(hidden) {
                    let instance = room.allocate_combat_buff_instance();
                    frame.phase1_declare_aoi.push(extended(
                        actor,
                        instance,
                        Buff::SpawnStageMatchStartSpeedBoost,
                        boost,
                    ));
                }
            } else if !countdown && boost == halcyon_sim::ARAL_STAGE_SPEED_TICKS {
                *hidden = true;
            }
            let state = &room.scene_views[seat].aral_shop;
            let out = &mut frame.phase5_cleanup_clock;
            if let Some(at) = at.filter(|&p| room.world.in_spawn_stage(team, p)) {
                let keeper = state.keeper(team, at);
                let visit = if let Some(mut visit) = active {
                    if tick >= visit.stage_due {
                        platform_pulse(room, actor, out);
                        room.scene_views[seat].aral_shop.hidden_stage[index] = false;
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
                out.push(visit.cancel(actor));
                room.scene_views[seat].aral_shop.visits[index] = None;
            } else if let Some(visit) = &mut room.scene_views[seat].aral_shop.visits[index]
                && visit.kind == VisitKind::Respawn
            {
                visit.kind = VisitKind::DepartedRespawn;
            }
        }
    }
    if !room.observers.is_empty() {
        let icons = PublicIcons::capture(room);
        room.project_observer_scenes(|view| {
            let mut batch = Batch::new();
            icons.sync(view, &mut batch);
            (!batch.is_empty()).then_some(batch)
        });
    }
}

/// Keepers are fixed scenery, outside the world entity iteration. Both
/// snapshot paths must declare them before replaying their opening icons.
pub(crate) fn keepers() -> impl Iterator<Item = (u32, Message)> {
    super::spawn::scenery().filter_map(|message| {
        let body = EntitySpawnBody::read_body(&message.body).ok()?;
        (body.template == u32::from(EntityTemplate::NeutralJungleMinionStore.as_raw()))
            .then_some((body.actor, message))
    })
}

/// A public respawn has one internal grant per receiving seat. Use one
/// witnessed handle for spectators, both at attachment and on later ticks.
pub(crate) struct PublicIcons([Recipient; super::SEATS]);

#[derive(Clone, Copy)]
enum Recipient {
    Dead,
    Living(Option<Visit>),
}

impl PublicIcons {
    pub(crate) fn capture(room: &Room) -> Self {
        Self(std::array::from_fn(|index| {
            if room.world.entities.hp(index) <= 0. {
                return Recipient::Dead;
            }
            let actor = u32::from(wire_id(room.world.entities[index].id));
            let visit = room
                .scene_views
                .iter()
                .find_map(|view| view.aral_shop.public_visit(index, actor, room.world.tick));
            Recipient::Living(visit)
        }))
    }

    pub(crate) fn attach(&self, view: &mut View, out: &mut Batch) {
        // Opening 043F rows follow the descending hero declaration order.
        for (index, &recipient) in self.0.iter().enumerate().rev() {
            let id = index as u32 + 1;
            if let Recipient::Living(Some(visit)) = recipient
                && view.knows(id)
            {
                view.aral_shop.visits[index] = Some(visit);
                out.push(visit.notification(u32::from(wire_id(id))));
            }
        }
    }

    fn sync(&self, view: &mut View, out: &mut Batch) {
        for (index, &recipient) in self.0.iter().enumerate() {
            let id = index as u32 + 1;
            let prior = view.aral_shop.visits[index].take();
            // ActorDeath clears 173 on its own, as it does for the seat.
            let Recipient::Living(next) = recipient else {
                continue;
            };
            if !view.knows(id) {
                continue;
            }
            // Only a scene opening declares the keepers. A permission
            // pulse cannot introduce an opening icon to a partial view.
            let next = next.filter(|v| v.kind != VisitKind::Ordinary || prior.is_some());
            view.aral_shop.visits[index] = next;
            if prior.map(|v| v.icon) == next.map(|v| v.icon) {
                continue;
            }
            let actor = u32::from(wire_id(id));
            if let Some(visit) = prior {
                out.push(visit.cancel(actor));
            }
            if let Some(visit) = next {
                out.push(visit.notification(actor));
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
            wire_buffs: room.wire_buff_instances.clone(),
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
    async fn aral_movement_starts_on_the_shopping_delay_cancel_tick() {
        use halcyon_protocol::{MovePointRequestBody, MoveToBody};
        use halcyon_sim::ARAL_PREP_TICKS;

        // Game 00 #4513. Reuse the first observed route for hero 1500
        // to synthesize identical requests on either side of the boundary.
        let route = Message::known(
            Opcode::MoveTo,
            [0x10, 0xc2, 0x84, 0xd9, 0x37, 0xc0, 0x03, 0x70, 0xc9],
        );
        let MoveToBody { x, y, .. } = MoveToBody::read_exact(&route.body).unwrap();
        for opcode in [
            Opcode::RequestMoveJoystick,
            Opcode::RequestMovePoint,
            Opcode::Unseen03F6,
        ] {
            fixture(|room, _| {
                room.phase = crate::RoomPhase::Running;
                let start = room.world.entities.position(0);
                let mut request = MovePointRequestBody { x, y }.encode_padded();
                request.opcode = opcode.raw();
                room.world.tick = ARAL_PREP_TICKS - 1;
                let before = room.world.state_digest();
                assert!(room.receive(0, 1, request.clone()).unwrap().is_empty());
                assert_eq!(room.world.state_digest(), before);
                let release = tick(room, ARAL_PREP_TICKS, 1500, None);
                assert!(
                    release
                        .iter()
                        .any(|m| m
                            .buff_mutation()
                            .is_some_and(|b| b.instance == initial_delay(1)
                                && b.change == BuffChange::Cancel))
                );
                assert_eq!(room.world.entities.position(0), start);
                let accepted = room.receive(0, 1, request).unwrap();
                assert_eq!(accepted, std::slice::from_ref(&route));
                room.tick();
                assert!(room.world.entities.position(0).x > start.x);
            });
        }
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
    async fn hidden_pad_respawn_retires_corpse_sight_once_before_the_public_respawn() {
        fixture(|room, _| {
            let index = 2;
            let id = room.world.entities[index].id;
            let actor = u32::from(wire_id(id));
            let pad = room.world.entities.position(index);
            let now = halcyon_sim::ARAL_PREP_TICKS + TICK_HZ;
            assert!(!room.world.visible_index(0, index));
            let seen = Message::actor_visibility(actor, 1, 1, [1, 0]);
            let hidden = Message::actor_visibility(actor, 1, 1, [0, 0]);
            room.scene_views[0].mirror.observe_sent(&seen, now - 1);
            let batch = tick(room, now, actor, Some(pad));
            assert_eq!(batch[0], hidden);
            assert!(batch[1].is(Opcode::ActorRespawn));
            room.scene_views[0].mirror.observe_sent(&hidden, now);
            assert!(!tick(room, now + 1, actor, Some(pad)).contains(&hidden));
        });
    }

    #[tokio::test]
    async fn sight_resumes_the_unfinished_dash_only_at_its_public_anchor() {
        use halcyon_protocol::{ForcedMove, ForcedMoveMode};
        fixture(|room, _| {
            let dash = ForcedMove {
                actor: 1500,
                speed: 18.,
                destination: [5., 0., 0.],
                mode: ForcedMoveMode::Dash,
            };
            let sent = &mut room.scene_views[0].mirror;
            sent.mark_forced_move(
                1,
                halcyon_sim::ForcedMoveKind::Dash,
                Position::default(),
                Position { x: 5., y: 0. },
                18.,
                5. / 18.,
                10,
            );
            sent.observe_flush(&[dash.encode_padded()], 10);
            room.world.tick = 11;
            let reveal = &mut room.scene_views[1].mirror;
            let spawn = HeroSpawnBody::new(257, 0, 1500, 1, 16);
            reveal.observe_declaration(&spawn.encode(), 10, false);
            let mut frames = [SeatTickFrame::default(), SeatTickFrame::default()];
            frames[1]
                .phase1_declare_aoi
                .push(Message::position(1500, 0.9, 0.));
            aral::resume_visible_dashes(room, &mut frames);
            assert!(frames[1].phase2_movement.is_empty());
            room.scene_views[1].mirror.set_visible(1, true, 11);
            aral::resume_visible_dashes(room, &mut frames);
            aral::resume_visible_dashes(room, &mut frames);
            assert_eq!(frames[1].phase2_movement, [dash.encode_padded()]);
            assert!(frames[0].phase2_movement.is_empty());
        });
    }

    #[tokio::test]
    async fn aral_sight_resumes_war_treads_once_with_the_remaining_duration() {
        use halcyon_sim::{BasicItem, Command, ItemTarget};
        fixture(|room, _| {
            room.phase = crate::RoomPhase::Running;
            let world = &mut room.world;
            world.entities.set_gold(0, 5000);
            let instance = world
                .purchase(1, BasicItem::WarTreads)
                .unwrap()
                .granted
                .instance;
            world.tick = halcyon_sim::ARAL_PREP_TICKS + 1;
            for i in 0..2 {
                world.entities.set_position(i, Position::default());
            }
            world
                .command(
                    1,
                    Command::ActivateItem {
                        instance,
                        target: ItemTarget::SelfCast,
                    },
                )
                .unwrap();
            world.step();
            world.step();
            let tick = world.tick;
            let mut frame = SeatTickFrame::default();
            room.scene_views[0].mirror.set_visible(2, true, tick);
            resume_sprint(room, 0, 2, &mut frame);
            assert!(frame.phase1_declare_aoi.is_empty());
            frame
                .phase1_declare_aoi
                .push(Message::position(1501, 0., 0.));
            room.scene_views[0].mirror.set_visible(1, false, tick);
            resume_sprint(room, 0, 2, &mut frame);
            assert_eq!(frame.phase1_declare_aoi.len(), 1);
            room.scene_views[0].mirror.set_visible(1, true, tick);
            resume_sprint(room, 0, 2, &mut frame);
            resume_sprint(room, 0, 2, &mut frame);
            assert_eq!(frame.phase1_declare_aoi.len(), 2);
            let grant = frame.phase1_declare_aoi.pop().unwrap();
            let buff = application(&grant).prefix;
            assert_eq!((buff.target, buff.source), (1501, 1500));
            assert_eq!(buff.definition, Buff::ItemWarTreadsSpeed.as_raw());
            assert!(buff.duration() > 0. && buff.duration() < 3.);
            room.scene_views[0].mirror.observe_sent(&grant, tick);
            resume_sprint(room, 0, 2, &mut frame);
            assert_eq!(frame.phase1_declare_aoi.len(), 1);
        });
    }

    #[tokio::test]
    async fn aral_hidden_departure_restores_only_the_remaining_speed_once() {
        fixture(|room, _| {
            room.phase = crate::RoomPhase::Running;
            let actor = u32::from(wire_id(1));
            let end = halcyon_sim::ARAL_PREP_TICKS;
            room.world.tick = end + STAGE_INTERVAL - end % STAGE_INTERVAL - 1;
            room.world.step();
            room.visible[0].remove(&1);
            let now = room.world.tick;
            tick(room, now, actor, None);
            assert!(room.scene_views[0].aral_shop.hidden_stage[0]);
            room.visible[0].insert(1);
            tick(room, now + 1, actor, None);
            assert!(room.scene_views[0].aral_shop.hidden_stage[0]);
            room.world.entities.set_position(0, Position::default());
            let grants = tick(room, now + TICK_HZ, actor, None);
            let restored: Vec<_> = grants
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(app)) => Some(app.prefix),
                    _ => None,
                })
                .collect();
            assert_eq!(restored.len(), 1);
            assert_eq!(
                restored[0].definition,
                Buff::SpawnStageMatchStartSpeedBoost.as_raw()
            );
            assert_eq!(restored[0].duration(), 19.);
            assert!(tick(room, now + TICK_HZ + 1, actor, None).is_empty());
        });
    }

    #[tokio::test]
    async fn reconnect_preserves_the_last_observed_stage_pulse_until_seventeen_seconds() {
        for rejoin in [16 * TICK_HZ, 16 * TICK_HZ + 3 * TICK_HZ / 5] {
            fixture(|room, _| {
                room.phase = crate::RoomPhase::Running;
                room.visible[0].insert(1);
                let actor = u32::from(wire_id(1));
                let pulse = halcyon_sim::ARAL_PREP_TICKS + STAGE_INTERVAL;
                let grants = tick(room, pulse, actor, None);
                assert!(grants.iter().any(|m| matches!(m.fields(),
                    Ok(Fields::BuffApplication(app)) if app.prefix.source == actor
                        && app.prefix.definition == Buff::ShopAllowStorePurchase.as_raw())));
                room.world.entities.set_position(0, Position::default());
                room.detach(0, 1, 1);
                room.world.tick = rejoin;
                let (tx, _rx) = mpsc::channel(8);
                let player = room.players[0];
                room.attach(player, tx, watch::channel(false).0).unwrap();
                room.receive(0, 0, Message::known(Opcode::RequestSceneSnapshot, [0; 6]))
                    .unwrap();
                let snapshot = room
                    .receive(
                        0,
                        0,
                        halcyon_protocol::ConfirmSceneOwnerBody { actor, flag: 1 }.encode_padded(),
                    )
                    .unwrap();
                room.receive(0, 0, Message::known(Opcode::SceneReadyConfirm, [0; 6]))
                    .unwrap();
                let shop: Vec<_> = snapshot
                    .iter()
                    .filter_map(|m| match m.fields() {
                        Ok(Fields::BuffApplication(app))
                            if app.prefix.target == actor
                                && matches!(
                                    Buff::from_raw(app.prefix.definition),
                                    Some(Buff::ShopCanShopIcon | Buff::ShopAllowStorePurchase)
                                ) =>
                        {
                            Some((app.prefix.definition, app.prefix.instance))
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    shop,
                    [(Buff::ShopCanShopIcon.as_raw(), opening_icon(actor))]
                );
                let expiry = 17 * TICK_HZ;
                assert!(tick(room, expiry - 1, actor, None).is_empty());
                let gone = tick(room, expiry, actor, None);
                assert_eq!(gone.len(), 1);
                let cancel = gone[0].buff_mutation().unwrap();
                assert_eq!(
                    (cancel.change, cancel.instance),
                    (BuffChange::Cancel, opening_icon(actor))
                );
                assert!(tick(room, expiry + 1, actor, None).is_empty());
            });
        }
    }

    #[tokio::test]
    async fn enemy_respawn_refreshes_one_icon_through_all_seven_speed_pulses() {
        fixture(|room, _| {
            let index = 2;
            let actor = u32::from(wire_id(room.world.entities[index].id));
            let pad = room.world.entities.position(index);
            let start = 45 * TICK_HZ;
            room.world.entities.set_respawn(index, start);
            assert!(!room.world.visible_index(0, index));
            let birth = tick(room, start, actor, Some(pad));
            let icon = application(birth.last().unwrap()).prefix;
            assert_eq!((icon.definition, icon.duration_bits), (173, 0xbc00));
            let mut pulses = Vec::new();
            let mut grants = Vec::new();
            for age in 1..=ARAL_RECHARGE_TICKS {
                for message in tick(room, start + age, actor, None) {
                    let prefix = application(&message).prefix;
                    match Buff::from_raw(prefix.definition) {
                        Some(Buff::SpawnStageMidMatchSpeedBoost) => pulses.push(age),
                        Some(Buff::ShopAllowStorePurchase) if prefix.source == actor => {
                            assert_eq!(prefix.duration_bits, 0x3e00);
                            grants.push(age);
                        }
                        Some(Buff::ShopCanShopIcon) => panic!("duplicate shop icon"),
                        _ => {}
                    }
                }
            }
            assert_eq!(pulses, ARAL_RESPAWN_PULSES);
            assert_eq!(grants, [10, 20, 30, 40]);
            // Leaving ends the public visit. A hidden return during the
            // 1.5 s grace period must not renew it or start another visit.
            let last = start + ARAL_RECHARGE_TICKS;
            room.world.entities.set_position(index, Position::default());
            assert!(tick(room, last + 1, actor, None).is_empty());
            room.world.entities.set_position(index, pad);
            for age in 2..GRANT_TICKS {
                assert!(tick(room, last + age, actor, None).is_empty());
            }
            let cancel = tick(room, last + GRANT_TICKS, actor, None);
            assert_eq!(cancel.len(), 1);
            assert_eq!(cancel[0].buff_mutation().unwrap().instance, icon.instance);
            assert!(tick(room, last + GRANT_TICKS + 1, actor, None).is_empty());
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

    #[test]
    fn aral_respawn_speed_contacts_cancel_the_first_grant_in_all_fifteen_records() {
        use super::super::fixtures;
        use halcyon_protocol::ImpactBody;
        let pulses = include_str!("fixtures/respawn_pulses.tsv")
            .lines()
            .skip(1)
            .map(|line| {
                let fields = line.split_whitespace().collect::<Vec<_>>();
                let msg = Message::new(
                    u16::from_str_radix(fields[4], 16).unwrap(),
                    fixtures::bytes(fields[5]),
                );
                (
                    fields[0].parse::<u8>().unwrap(),
                    fields[2].parse::<usize>().unwrap(),
                    application(&msg).prefix,
                )
            })
            .collect::<Vec<_>>();
        let (lives, tail) = pulses.as_chunks::<8>();
        assert!(tail.is_empty());
        let contacts = fixtures::indexed(include_str!("fixtures/respawn_speed_contacts.tsv"))
            .collect::<Vec<_>>();
        let mut counts = [0, 0];
        let mut instances = std::collections::BTreeSet::new();
        for (i, (game, row, msg)) in contacts.iter().enumerate() {
            if !msg.is(Opcode::CancelBuff) {
                continue;
            }
            let cancel = msg.buff_mutation().unwrap();
            let life = lives
                .iter()
                .rev()
                .find(|life| {
                    life[0].0 == *game && life[0].1 < *row && life[0].2.target == cancel.target
                })
                .unwrap();
            assert!(life[7].1 < *row);
            assert_eq!(
                life[1].2.definition,
                Buff::SpawnStageMidMatchSpeedBoost.as_raw()
            );
            let id = cancel.target - u32::from(wire_id(0));
            let mut state = State::default();
            assert!(state.cancel_speed(id).is_none());
            state.first_speed[(id - 1) as usize] = Some(life[1].2.instance);
            let mut expected = state.cancel_speed(id).unwrap();
            expected.pad_transport_body();
            assert_eq!(expected, *msg, "{game} #{row}");
            instances.insert((*game, cancel.instance));
            let (g, n, next) = &contacts[i + 1];
            assert_eq!((*g, *n), (*game, row + 1));
            let damage = next.is(Opcode::HealthImpact);
            if damage {
                let hit = ImpactBody::read_body(&next.body).unwrap();
                assert_eq!(hit.target, cancel.target);
                assert!(hit.operand < 0.);
            } else {
                let before = application(&contacts[i - 1].2).prefix;
                assert_eq!(before.target, cancel.target);
                assert_eq!(before.definition, Buff::RevealToBestowersTeam.as_raw());
            }
            counts[usize::from(damage)] += 1;
        }
        assert_eq!(counts, [3, 12]);
        // 07 #32201 and #32218 cancel the same instance.
        assert_eq!(instances.len(), 14);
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
