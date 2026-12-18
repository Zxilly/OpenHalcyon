mod ability_timers;
mod children;

use self::ability_timers::RiseAbilityTimers;
use crate::Room;
use crate::abilities::hero_wire::{alpha, idris};
use crate::modes::{
    aral, fold_blitz,
    scene::{self, spawn_common},
};
use crate::replication::{self, Batch, compact, messages, slots::actor_slots::ActorSlots};
use halcyon_protocol::{
    AttributeChange, BuffApplication, BuffChange, BuffDefinition, BuffExtras, BuffPrefix,
    ConsumeItemBody, CooldownMode, DestroyEntityBody, Fields, HeroDeathState, HeroSpawnBody,
    InitCooldownBody, ItemGrantBody, MatchSettingsBody, Message, ModifyCooldownBody, Opcode,
    PlayerInfoBody, ce::KnownQueue,
};
use halcyon_sim::{Kind, TICK_HZ};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard},
};

/// Closed, seat-scoped scene state captured before the boundary tick advances.
pub(crate) struct Snapshot {
    pub(crate) tick: u64,
    solo_rise: bool,
    ability_timers: RiseAbilityTimers,
    settings: Message,
    roster: Batch,
    actors: Batch,
    visible: BTreeSet<u32>,
    scene: Message,
}

impl Snapshot {
    pub(crate) fn capture(room: &Room, seat: usize, tick: u64) -> Self {
        let viewer = &room.world.entities[seat];
        let view = &room.scene_views[seat];
        let profile = replication::ReplicationModeProfile::for_room(room);
        let native_dynamic = room.world.is_5v5_enabled()
            || (profile.mode == replication::ReplicationMode::FiveVFive && profile.control_stream);
        let solo_rise = room.known_queue == Some(KnownQueue::SoloBots);
        let settings = if solo_rise {
            // All 14 c65272bb checkpoints leave the two local pick words
            // empty. Live loading and reconnect still need the selected pick.
            let actor = u32::from(messages::wire_id(viewer.id));
            let mut body = MatchSettingsBody::world(actor, KnownQueue::SoloBots.asset());
            body.team = viewer.team + 1;
            body.encode()
        } else {
            let mut message = messages::world_settings(seat, &room.queue);
            super::super::reconnect::populate_world_settings(
                &mut message,
                viewer,
                &room.picks[seat],
            );
            message
        };
        let roster = (0..room.picks.len())
            .map(|seat| messages::info(&room.world, &room.players, &room.picks, seat, !solo_rise))
            .filter_map(|message| {
                let mut info = PlayerInfoBody::read_body(&message.body).ok()?;
                info.redact();
                let mut redacted = message;
                info.write_body(&mut redacted.body).ok()?;
                Some(redacted)
            })
            .collect();
        let mut actors = Vec::new();
        let mut ability_timers = RiseAbilityTimers::default();
        room.camp_markers
            .append_keyframe(&mut actors, &room.world, viewer.team + 1);
        let mut visible = BTreeSet::new();
        for (index, actor) in room.world.entities.iter_views().enumerate() {
            let in_sight = actor.hp() > 0. && room.world.visible_index(viewer.team, index);
            // c65272bb includes all ten registered heroes at every checkpoint.
            // The full broadcast retains their slots through fog and death.
            let full_roster = solo_rise && profile.control_stream && actor.kind == Kind::Hero;
            if !in_sight && !full_roster {
                continue;
            }
            let slot = view.slot(actor.id).or_else(|| {
                (actor.id == viewer.id)
                    .then(|| room.hero_slot(&actor))
                    .flatten()
            });
            let Some(slot) = slot else { continue };
            let wire = messages::wire_id(actor.id);
            if wire == u16::MAX {
                continue;
            }
            let mut published_waypoint = None;
            let mut slide = None;
            let declaration = if actor.kind == Kind::Hero {
                let mut body = messages::hero_spawn_body(
                    Some(&room.world),
                    actor,
                    &room.picks,
                    room.data.as_deref(),
                );
                if room.solo_scene() && room.seats[seat].control_world {
                    body.apply_solo_profile(actor.bot, actor.team, room.world.tick);
                }
                crate::room::populate_hero_spawn_body(room, actor, &mut body);
                body.slot = slot;
                if solo_rise {
                    let sent = view.mirror.get(actor.id);
                    if full_roster {
                        let Some(sent) = sent.filter(|s| {
                            s.slot == slot
                                && view.registered(actor.id, slot)
                                && room.hero_slot(&actor) == Some(slot)
                        }) else {
                            continue;
                        };
                        let Some(hero) = sent.hero.as_ref().filter(|h| {
                            h.template == body.template
                                && h.team == body.team
                                && (actor.hp() <= 0.) == (h.death != HeroDeathState::Alive)
                        }) else {
                            continue;
                        };
                        // All 130 original hero snapshots contain the exact
                        // three rows from the last 03F3 plus subsequent 042B.
                        body.visibility_required = hero.required;
                        body.visibility_mask = hero.mask;
                        body.visibility_aux = hero.aux;
                        body.death_state = hero.death;
                        if !in_sight {
                            // Retain progress on a public route, without adding
                            // a pursuit target or an unannounced navigation goal.
                            body.position = hero.position;
                            if actor.hp() > 0. {
                                published_waypoint = hero.waypoint.filter(|point| {
                                    [point.x, point.y] != [hero.position[0], hero.position[2]]
                                        && room
                                            .world
                                            .entities
                                            .movement_step(index, room.world.tick)
                                            .is_some()
                                });
                                if sent.last_known_hp <= 0. {
                                    continue;
                                }
                                body.hp = sent.last_known_hp;
                            }
                        }
                    }
                    // Live 041C updates below the threshold may be deferred.
                    // The next delta is relative to this viewer's last sent
                    // layers, even if the simulated value changed meanwhile.
                    if let Some(sent) = sent
                        && sent.move_speed_base > 0.
                    {
                        body.move_speed = sent.move_speed_base;
                        body.move_speed_bonus = sent.move_speed_flat;
                        body.move_speed_pct = sent.move_speed_pct;
                    }
                    ability_timers.capture(&room.world, index, &body);
                }
                // Keyframes precede the next tick's deltas. A new 03F3 resets
                // the client's path, including any 0403 crossing this boundary.
                if actor.hp() > 0.
                    && let Some((point, motion)) = view
                        .mirror
                        .get(actor.id)
                        .filter(|sent| sent.slot == slot)
                        .and_then(|sent| sent.slide_snapshot(tick))
                {
                    body.position[0] = point.x;
                    body.position[2] = point.y;
                    slide = Some(motion);
                }
                let mut message = body.encode();
                if solo_rise {
                    message.body.truncate(HeroSpawnBody::UNPADDED_LEN);
                }
                Some(message)
            } else if let Some(message) = native_dynamic
                .then(|| ActorSlots::compact_dynamic_declaration(actor, slot, false))
                .flatten()
            {
                Some(message)
            } else {
                let skin = spawn_common::extra_non_hero_skin(actor.type_id)
                    .or_else(|| {
                        halcyon_data::EntityTemplate::from_raw(actor.type_id)
                            .and_then(fold_blitz::non_hero_skin)
                    })
                    .unwrap_or(match actor.kind {
                        Kind::Tower | Kind::Crystal | Kind::Armory => {
                            halcyon_protocol::EntitySpawnBody::STRUCTURE_SKIN
                        }
                        Kind::Minion => halcyon_protocol::EntitySpawnBody::MINION_SKIN,
                        _ => halcyon_protocol::EntitySpawnBody::EMPTY_SKIN,
                    });
                (room
                    .legacy_aral()
                    .then(|| aral::spawn::structure(&room.world, actor))
                    .flatten())
                .or_else(|| compact::structure(room.world.tick, actor))
                .filter(|message| {
                    halcyon_protocol::EntitySpawnBody::read_body(&message.body)
                        .is_ok_and(|body| body.slot == slot)
                })
                .or_else(|| {
                    spawn_common::dynamic_entity_spawn(
                        slot,
                        actor,
                        skin,
                        0,
                        200,
                        room.world.blitz_spawn_rotation(actor.id),
                        fold_blitz::standard_blitz_lane_index(&room.world, actor),
                    )
                })
            };
            if let Some(declaration) = declaration {
                visible.insert(u32::from(wire));
                actors.push(declaration);
                if actor.kind == Kind::Hero {
                    messages::append_hero_snapshot_for(
                        &mut actors,
                        &room.world,
                        actor,
                        messages::HeroSnapshot::Recording,
                    );
                    fold_blitz::append_blitz_score_snapshot(&mut actors, actor);
                } else if actor.kind == Kind::Minion {
                    replication::ace::append_snapshot(&mut actors, &room.world, actor.id);
                }
                if let Some(motion) = slide {
                    actors.push(motion.encode_padded());
                } else if let Some(point) = published_waypoint {
                    actors.push(replication::slots::point_move::destination(slot, point));
                } else if solo_rise
                    && in_sight
                    && let Some((waypoint, pursuit)) =
                        room.world.entities.movement_step(index, room.world.tick)
                    && pursuit.is_none_or(|target| {
                        room.world
                            .entities
                            .gameplay_index(target)
                            .is_some_and(|i| room.world.visible_index(viewer.team, i))
                    })
                {
                    actors.push(replication::slots::point_move::destination(slot, waypoint));
                }
                if full_roster {
                    // Hero visibility is inline. A new 042B would overwrite
                    // the masks observed by this receiver.
                    continue;
                }
                let special_visibility = replication::append_special_hero_visibility(
                    &mut actors,
                    &room.world,
                    index,
                    actor,
                    viewer.team,
                );
                if !special_visibility && actor.team != viewer.team {
                    let (row, _) = replication::actor_visibility_rows(
                        &room.world,
                        index,
                        actor,
                        viewer.team,
                        true,
                    );
                    actors.push(row.message(actor.id, viewer.team));
                }
            }
        }
        if native_dynamic {
            replication::captain::snapshot(
                &mut actors,
                &room.world,
                |id| visible.contains(&u32::from(messages::wire_id(id))),
                true,
            );
        }
        if solo_rise {
            room.ability_wire.append_inara_keyframe(
                &room.world,
                viewer.team,
                &mut actors,
                &mut visible,
            );
            if room.world.is_5v5_enabled() {
                scene::rise_shop::append_checkpoint(view, &mut actors, &mut visible);
            }
        }
        room.ability_wire.append_scout_device_keyframe(
            &room.world,
            viewer.team,
            &mut actors,
            &mut visible,
        );
        // Orient any visible living turret toward its current visible target so seeking to a
        // keyframe immediately rotates the barrel instead of leaving it frozen at rest pose.
        for actor in room.world.entities.iter_views() {
            if actor.kind != Kind::Tower || actor.hp() <= 0.0 {
                continue;
            }
            let tower_wire = messages::wire_id(actor.id);
            if tower_wire == u16::MAX || !visible.contains(&u32::from(tower_wire)) {
                continue;
            }
            if let Some(target_id) = actor.attack_target()
                && let Some(target_idx) = room.world.entities.gameplay_index(target_id)
                && room.world.entities.hp(target_idx) > 0.0
                && room.world.visible_index(viewer.team, target_idx)
                && room.world.entities[target_idx].team != actor.team
                && visible.contains(&u32::from(messages::wire_id(target_id)))
                && let Some(rot) = replication::slots::tower_aggro::rotate_towards_target_message(
                    actor.id, target_id,
                )
            {
                actors.push(rot);
            }
        }
        room.ability_wire.append_shimmer_orbits(
            &room.world,
            |id| visible.contains(&u32::from(messages::wire_id(id))),
            &mut actors,
        );
        Self {
            tick,
            solo_rise,
            ability_timers,
            settings,
            roster,
            actors,
            visible,
            scene: messages::scene_mode_at(&room.queue, 1, tick),
        }
    }

    pub(super) fn settings(&self) -> Message {
        self.settings.clone()
    }

    /// The first checkpoint precedes the live roster. Consume only the
    /// matching scene header, leaving subsequent readiness echoes intact.
    pub(super) fn opening(&self, batch: &mut Batch) -> Batch {
        let mut out = self.roster.clone();
        out.push(self.settings());
        out.push(self.scene.clone());
        out.push(Message::known(Opcode::SceneLoadedDismiss, [0]));
        if let Some(index) = batch.iter().position(|m| m.is(Opcode::SceneSettings)) {
            batch.remove(index);
            if batch
                .get(index)
                .is_some_and(|m| m.is(Opcode::SceneLoadedDismiss))
            {
                batch.remove(index);
            }
        }
        batch.retain(|m| !m.is(Opcode::MatchSettings));
        out
    }

    pub(super) fn covers_opening_record(&self, message: &Message) -> bool {
        match message.known_opcode() {
            Some(
                Opcode::PlayerInfo
                | Opcode::MatchSettings
                | Opcode::SceneSettings
                | Opcode::SceneLoadedDismiss,
            ) => true,
            Some(Opcode::HeroSpawn) => halcyon_protocol::HeroSpawnBody::read_body(&message.body)
                .is_ok_and(|body| self.visible.contains(&body.actor)),
            Some(Opcode::EntitySpawn) => {
                halcyon_protocol::EntitySpawnBody::read_body(&message.body)
                    .is_ok_and(|body| self.visible.contains(&body.actor))
                    || self.actors.contains(message)
            }
            Some(
                Opcode::BuyItem
                | Opcode::ItemGrant
                | Opcode::ModifyVisibility
                | Opcode::CampVisibility
                | Opcode::SetMinimapSpawnPhase,
            ) => self.actors.contains(message),
            _ => false,
        }
    }

    #[cfg(test)]
    pub(crate) fn render_observed(&self, records: &[Message]) -> Batch {
        let mut effects = Effects::default();
        effects.observe(self.tick, records);
        self.render(&effects)
    }

    #[cfg(test)]
    pub(super) fn render(&self, effects: &Effects) -> Batch {
        self.render_before(effects, &[])
    }

    pub(super) fn render_before(&self, effects: &Effects, deltas: &[Message]) -> Batch {
        let mut out = self.roster.clone();
        out.push(self.settings());
        out.push(self.scene.clone());
        if !self.solo_rise {
            out.push(messages::world_clock(self.tick));
        }
        let mut actors = self.actors.iter().peekable();
        while let Some(message) = actors.next() {
            out.push(message.clone());
            if message.is(Opcode::HeroSpawn)
                && let Ok(hero) = HeroSpawnBody::read_summary_prefix(&message.body)
                && self.visible.contains(&hero.actor)
            {
                // Dynamic inventory timers precede the hero's built-in presets.
                while let Some(timer) =
                    actors.next_if(|row| self.solo_rise && row.is(Opcode::InitCooldown))
                {
                    out.push(timer.clone());
                }
                effects.append_initializers(
                    self.tick,
                    hero.actor,
                    &mut out,
                    self.solo_rise.then_some(&self.ability_timers),
                );
            }
        }
        let mut visible = self.visible.clone();
        effects
            .children
            .append(self.tick, &mut visible, &mut out, deltas);
        effects.append_snapshot(self.tick, &visible, &mut out, self.solo_rise);
        if self.solo_rise {
            scene::rise_snapshot::order(&mut out);
        }
        out.push(Message::known(Opcode::SceneLoadedDismiss, [0]));
        out
    }
}

/// Public inventory and roster for a completed Blitz replay.
pub(crate) struct BlitzSettlement {
    heroes: Vec<(u32, Message, halcyon_protocol::ItemStacks)>,
}

impl BlitzSettlement {
    pub(crate) fn capture(room: &Room, seat: usize) -> Option<Self> {
        room.world.blitz_state()?;
        room.world.winner?;
        let heroes = room
            .world
            .entities
            .iter_views()
            .filter(|actor| actor.kind == Kind::Hero)
            .filter_map(|actor| {
                let mut body = messages::hero_spawn_body(
                    Some(&room.world),
                    actor,
                    &room.picks,
                    room.data.as_deref(),
                );
                body.slot = room.hero_slot(&actor)?;
                if room.solo_scene() && room.seats[seat].control_world {
                    body.apply_solo_profile(actor.bot, actor.team, room.world.tick);
                }
                crate::room::populate_hero_spawn_body(room, actor, &mut body);
                let wire = body.actor;
                // The client owns every slot from HeroSpawn. The purchase log
                // excludes free starters and would consume both at settlement.
                let items = body.inventory_stacks().expect("valid settlement inventory");
                Some((wire, body.encode(), items))
            })
            .collect();
        Some(Self { heroes })
    }
}

/// Tracks actors and item instances delivered to one Blitz scene or replay chunk.
#[derive(Default)]
pub(crate) struct BlitzInventory(BTreeMap<u32, halcyon_protocol::ItemStacks>);

impl BlitzInventory {
    pub(crate) fn observe(&mut self, records: &[Message]) {
        for frame in records {
            match frame.known_opcode() {
                Some(Opcode::HeroSpawn) => {
                    if let Ok(spawn) = HeroSpawnBody::read_unpadded_or_padded(&frame.body)
                        && let Ok(items) = spawn.inventory_stacks()
                    {
                        self.0.entry(spawn.actor).or_default().extend(items);
                    }
                }
                Some(Opcode::DestroyEntity) => {
                    if let Ok((body, _)) = DestroyEntityBody::read_with_padding(&frame.body) {
                        self.0.remove(&body.actor);
                    }
                }
                Some(Opcode::ItemGrant) => {
                    if let Ok((item, _)) = ItemGrantBody::read_with_padding(&frame.body)
                        && let Some(items) = self.0.get_mut(&item.actor)
                    {
                        item.apply_to(items);
                    }
                }
                Some(Opcode::ItemActivated) => {
                    if let Some((actor, handle)) = frame.self_targeted_item()
                        && let Some(items) = self.0.get_mut(&actor)
                    {
                        halcyon_protocol::ItemStack::consume_self_targeted(items, handle);
                    }
                }
                Some(Opcode::ConsumeItem) => {
                    if let Ok((item, _)) = ConsumeItemBody::read_with_padding(&frame.body)
                        && let Some(items) = self.0.get_mut(&item.actor)
                    {
                        item.apply_to(items);
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn reconcile_terminal(&mut self, batch: &mut Batch, settlement: &BlitzSettlement) {
        let Some(statistics) = batch
            .iter()
            .rposition(|frame| frame.is(Opcode::PostMatchStats))
        else {
            self.observe(batch);
            return;
        };
        let score_count = batch[..statistics]
            .iter()
            .rev()
            .take_while(|frame| {
                AttributeChange::read(frame).is_some_and(|change| {
                    change.index == AttributeChange::BLITZ_POINTS_INDEX && change.set_mode != 0
                })
            })
            .count();
        let start = statistics - score_count;
        self.observe(&batch[..start]);
        let mut missing = Vec::new();
        for (actor, spawn, held) in &settlement.heroes {
            if let Some(items) = self.0.get(actor) {
                missing.extend(halcyon_protocol::reconcile_inventory(*actor, items, held));
            } else {
                missing.push(spawn.clone());
            }
        }
        self.observe(&missing);
        self.observe(&batch[start..]);
        batch.splice(start..start, missing);
    }
}

/// Seat-zero effect state survives a recorder reconnect, including a partial first chunk.
#[derive(Default, Clone)]
pub(crate) struct SharedEffects(Arc<Mutex<Effects>>);

impl SharedEffects {
    pub(super) fn lock(&self) -> MutexGuard<'_, Effects> {
        self.0.lock().unwrap()
    }
}

/// Maintains the remaining effects observed on the already sanitized player stream.
#[derive(Default)]
pub(super) struct Effects {
    children: children::CombatChildren,
    buffs: BTreeMap<(u32, u32), ActiveBuff>,
    // The 5v5 recording keeps each hero's 048A presets in declaration order
    // after its 03F3, even when the remaining time has reached zero.
    initializers: BTreeMap<u32, Vec<ActiveCooldown>>,
    standalone_timers: BTreeMap<(u32, u32), f64>,
}

struct ActiveBuff {
    prefix: BuffPrefix,
    extras: Option<BuffExtras>,
    end: Option<f64>,
    stacks: Option<u32>,
}

struct ActiveCooldown {
    until: f64,
    init: InitCooldownBody,
}

fn seconds(tick: u64) -> f64 {
    tick as f64 / TICK_HZ as f64
}

impl Effects {
    pub(super) fn observe(&mut self, tick: u64, batch: &[Message]) {
        let now = seconds(tick);
        self.buffs.retain(|_, b| b.end.is_none_or(|end| end > now));
        self.standalone_timers.retain(|_, until| *until > now);

        // Core Charge refreshes the original instance and applies a second
        // compact ID in one live batch. A seek restores only the first ID.
        let mut overload_refreshes = Vec::new();
        for message in batch {
            if matches!(
                message.known_opcode(),
                Some(
                    Opcode::EntitySpawn
                        | Opcode::TeleportTo
                        | Opcode::AutoMoveTo
                        | Opcode::ModifyVisibility
                )
            ) {
                self.children.observe(tick, message);
                continue;
            }
            if !matches!(
                message.known_opcode(),
                Some(
                    Opcode::ApplyBuffCompact
                        | Opcode::ApplyBuffExtended
                        | Opcode::ModifyBuffDuration
                        | Opcode::CancelBuff
                        | Opcode::TimeoutBuff
                        | Opcode::ModifyBuffStack
                        | Opcode::DecrementBuffStack
                        | Opcode::InitCooldown
                        | Opcode::ModifyCooldown
                        | Opcode::ActorDeath
                        | Opcode::DestroyEntity
                )
            ) {
                continue;
            }
            if let Ok(Fields::BuffApplication(app)) = message.fields() {
                // Actor snapshots restore the current ambient payouts and ace
                // buffs directly from the simulation, including missed awards.
                if matches!(
                    BuffDefinition::from_raw(app.prefix.definition),
                    Some(
                        // ARAL 00 #25331 accompanies a one-shot heal. The
                        // checkpoint already contains its resulting health.
                        BuffDefinition::HealPercentUsingBuffVar
                            | BuffDefinition::AmbientGoldPayout
                            | BuffDefinition::AmbientGoldStacks
                            | BuffDefinition::Ace
                            | BuffDefinition::MinionAce
                            | BuffDefinition::MinionCaptain
                            | BuffDefinition::MinionCaptainBuff
                            | BuffDefinition::BaptistePerkEmpowered
                            | BuffDefinition::CaineCKillMarkerController
                            | BuffDefinition::CaineAmmoPerk
                            | BuffDefinition::CaineAmmoPerkTalent
                            | BuffDefinition::CaineAmmoControl
                            | BuffDefinition::CaineOutOfAmmo
                            | BuffDefinition::CaineSpeedBoost
                            | BuffDefinition::CaineBFastCast
                    )
                ) {
                    continue;
                }
                if replication::baptiste::fragment(&app) {
                    // Compact increments have their own untimed handles. Merge
                    // them into the original counter instead of replaying heals.
                    if let Some(counter) = self.buffs.values_mut().find(|b| {
                        b.prefix.target == app.prefix.target
                            && b.prefix.definition == app.prefix.definition
                    }) {
                        let n = counter
                            .stacks
                            .unwrap_or_else(|| counter.extras.map_or(0, |e| u32::from(e.stacks)));
                        counter.stacks =
                            Some(n.saturating_add(1).min(halcyon_sim::REAP_CAPACITY.into()));
                    }
                    continue;
                }
                if scene::hero_passives::transient_launcher(app.prefix) {
                    continue;
                }
                let duration = app.prefix.duration();
                let is_shopping_delay = app.prefix.definition
                    == halcyon_protocol::BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw();
                let end = if is_shopping_delay
                    && let Some(extras) = app.extras
                    && f32::from_bits(extras.words[0]).is_finite()
                    && f32::from_bits(extras.words[0]) > 0.
                {
                    Some(now + f64::from(f32::from_bits(extras.words[0])))
                } else if app.prefix.duration_bits == BuffApplication::INFINITE_DURATION_BITS {
                    app.extras
                        .is_none()
                        .then(|| self.children.warning_ticks(app.prefix))
                        .flatten()
                        .map(|lifetime| seconds(tick.saturating_add(lifetime)))
                } else if duration.is_finite() && duration > 0. {
                    Some(now + f64::from(duration))
                } else {
                    continue;
                };
                if app.extras.is_none()
                    && app.prefix.target == app.prefix.source
                    && BuffDefinition::from_raw(app.prefix.definition)
                        .is_some_and(alpha::is_overload)
                    && let Some(key) = overload_refreshes.iter().find(|&&key| {
                        self.buffs.get(&key).is_some_and(|b| {
                            b.prefix.target == app.prefix.target
                                && b.prefix.source == app.prefix.source
                                && b.prefix.definition == app.prefix.definition
                                && b.prefix.instance != app.prefix.instance
                        })
                    })
                    && let Some(active) = self.buffs.get_mut(key)
                {
                    let initial = active.extras.map_or(1, |e| u32::from(e.stacks));
                    active.stacks = Some(active.stacks.unwrap_or(initial).saturating_add(1));
                    continue;
                }
                // Solo c65272bb publishes fresh IDs for the live refresh,
                // then references the first active instance in the next
                // checkpoint and in the eventual cancellation.
                // At 50.042 both self and keeper applications extend the
                // original self grant. A compact pulse preserves 251's seven
                // stacks and cannot shorten the two-second respawn recharge.
                if let Some(original) = scene::rise_shop::refreshed_base_grant(app)
                    && let Some(active) = self.buffs.values_mut().find(|b| {
                        b.prefix.target == app.prefix.target
                            && b.prefix.source == app.prefix.target
                            && b.prefix.definition == app.prefix.definition
                            && b.extras == Some(original)
                    })
                {
                    active.end = active
                        .end
                        .zip(end)
                        .map(|(previous, next)| previous.max(next));
                    continue;
                }
                // c65272bb: compact 61/66 attack pulses allocate fresh IDs,
                // but each overlapping series has one checkpoint instance.
                // Other reveal durations and permanent vision stay independent.
                let attack_reveal = app.extras.is_none()
                    && app.prefix.source == app.prefix.target
                    && app.prefix.duration_bits == halcyon_sim::ATTACK_REVEAL_DURATION_BITS
                    && matches!(
                        BuffDefinition::from_raw(app.prefix.definition),
                        Some(BuffDefinition::Revealed | BuffDefinition::GloballyVisible)
                    );
                let refresh = attack_reveal
                    || matches!(
                        BuffDefinition::from_raw(app.prefix.definition),
                        Some(
                            BuffDefinition::SpeedDecayingUsingBuffVar
                                | BuffDefinition::AralOnSpawnPlatform
                                | BuffDefinition::SpawnStageMidMatchSpeedBoost
                                | BuffDefinition::SpawnStageMatchStartShoppingDelay
                                | BuffDefinition::SpawnStageMatchStartSpeedBoost
                                | BuffDefinition::RevealToBestowersTeam
                                | BuffDefinition::IdrisABarrierLockout
                                | BuffDefinition::SkyeLockedOnSkye
                                | BuffDefinition::SkyeLockedOnTarget
                                | BuffDefinition::SkyeCircleStrafing
                                | BuffDefinition::SkyeJumpJetsPending
                        )
                    );
                if refresh
                    && let Some((_, active)) = self
                        .buffs
                        .range_mut((app.prefix.target, 0)..=(app.prefix.target, u32::MAX))
                        .find(|(_, b)| {
                            b.prefix.source == app.prefix.source
                                && b.prefix.definition == app.prefix.definition
                                && (!attack_reveal
                                    || (b.extras.is_none()
                                        && b.prefix.duration_bits == app.prefix.duration_bits))
                        })
                {
                    active.end = end;
                    active.extras = app.extras;
                    continue;
                }
                self.buffs.insert(
                    (app.prefix.target, app.prefix.instance),
                    ActiveBuff {
                        prefix: app.prefix,
                        extras: app.extras,
                        end,
                        stacks: None,
                    },
                );
                continue;
            }
            if let Some(mutation) = message.buff_mutation() {
                let key = (mutation.target, mutation.instance);
                match mutation.change {
                    BuffChange::Duration(duration) if duration.is_finite() && duration > 0. => {
                        if let Some(buff) = self.buffs.get_mut(&key) {
                            buff.end = Some(now + f64::from(duration));
                            if BuffDefinition::from_raw(buff.prefix.definition)
                                .is_some_and(alpha::is_overload)
                            {
                                overload_refreshes.push(key);
                            }
                        }
                    }
                    _ => {
                        self.buffs.remove(&key);
                    }
                }
                continue;
            }
            if let Some(stack) = message.buff_stack() {
                if let Some(buff) = self.buffs.get_mut(&(stack.target, stack.instance)) {
                    buff.stacks = Some(stack.count);
                }
                continue;
            }
            if message.is(Opcode::DecrementBuffStack)
                && let Ok(delta) =
                    halcyon_protocol::DecrementBuffStackBody::read_exact_or_padded(&message.body)
                && let Some(buff) = self.buffs.get_mut(&(delta.target, delta.instance))
            {
                let initial = buff.extras.map_or(1, |extras| u32::from(extras.stacks));
                buff.stacks = Some(buff.stacks.unwrap_or(initial).saturating_sub(delta.count));
            }
            if message.is(Opcode::InitCooldown)
                && let Ok(body) = InitCooldownBody::read_exact_or_padded(&message.body)
                && body.value.is_finite()
                && body.value >= 0.
            {
                self.standalone_timers.remove(&(body.owner, body.key));
                let rows = self.initializers.entry(body.owner).or_default();
                let cd = ActiveCooldown {
                    until: now + f64::from(body.value),
                    init: body,
                };
                if let Some(row) = rows.iter_mut().find(|row| row.init.key == body.key) {
                    *row = cd;
                } else {
                    rows.push(cd);
                }
            }
            if message.is(Opcode::ModifyCooldown)
                && let Ok(body) = ModifyCooldownBody::read_exact_or_padded(&message.body)
                && let Some(mode) = body.cooldown_mode()
                && body.value.is_finite()
            {
                let until = if let Some(row) = self
                    .initializers
                    .get_mut(&body.owner)
                    .and_then(|rows| rows.iter_mut().find(|row| row.init.key == body.key))
                {
                    &mut row.until
                } else {
                    self.standalone_timers
                        .entry((body.owner, body.key))
                        .or_insert(now)
                };
                *until = match mode {
                    CooldownMode::Set => now + f64::from(body.value.max(0.)),
                    CooldownMode::Adjust => until.max(now) + f64::from(body.value),
                };
            }
            if let Ok(Fields::ActorDeath { victim, .. }) = message.fields() {
                self.children.remove(victim);
                let rise = self
                    .buffs
                    .range((victim, 0)..=(victim, u32::MAX))
                    .any(|(_, b)| {
                        b.prefix.definition == BuffDefinition::Standard5v5HeroTuning.as_raw()
                    });
                self.buffs.retain(|(target, _), buff| {
                    *target != victim || scene::hero_passives::persists_through_death(buff.prefix)
                        || idris::permanent_paths(buff.prefix).is_some()
                        // c65272bb Alpha keeps instance 10202 through the
                        // next death, with the same deadline as Reboot 048A.
                        || (rise && buff.prefix.definition == BuffDefinition::RebootCooldown.as_raw()
                            && buff.prefix.source == victim && buff.end.is_some())
                });
            }
            if message.is(Opcode::DestroyEntity)
                && let Ok(body) =
                    halcyon_protocol::DestroyEntityBody::read_exact_or_padded(&message.body)
            {
                self.children.remove(body.actor);
                self.buffs.retain(|(target, _), _| *target != body.actor);
                self.initializers.remove(&body.actor);
                self.standalone_timers
                    .retain(|(target, _), _| *target != body.actor);
            }
        }
    }

    fn append_initializers(
        &self,
        tick: u64,
        owner: u32,
        out: &mut Batch,
        rise: Option<&RiseAbilityTimers>,
    ) {
        if let Some(rows) = self.initializers.get(&owner) {
            let now = seconds(tick);
            out.extend(
                rows.iter()
                    .filter(|row| {
                        rise.is_none()
                            || !crate::abilities::cooldowns::rise_inventory_key(row.init.key)
                    })
                    .map(|row| {
                        let mut init = row.init;
                        init.value = (row.until - now).max(0.) as f32;
                        if let Some(timers) = rise {
                            timers.apply(&mut init);
                        }
                        init.encode()
                    }),
            );
        }
    }

    #[cfg(test)]
    fn append(&self, tick: u64, visible: &BTreeSet<u32>, out: &mut Batch) {
        self.append_snapshot(tick, visible, out, false);
    }

    fn append_snapshot(
        &self,
        tick: u64,
        visible: &BTreeSet<u32>,
        out: &mut Batch,
        solo_rise: bool,
    ) {
        let now = seconds(tick);
        for buff in self.buffs.values() {
            let meter = matches!(
                BuffDefinition::from_raw(buff.prefix.definition),
                Some(BuffDefinition::AmaelEmpowerMeter | BuffDefinition::BaptistePerkSoulStacks)
            );
            if !visible.contains(&buff.prefix.target)
                || (solo_rise && scene::rise_shop::keeper_self_effect(buff.prefix))
                || (buff.prefix.source != u32::MAX && !visible.contains(&buff.prefix.source))
                || (!meter && buff.stacks == Some(0))
            {
                continue;
            }
            let mut prefix = buff.prefix;
            let mut extras = buff.extras;
            let mut stacks = buff.stacks;
            // All 3,111 checkpoint effects are 34-byte extended declarations,
            // even when the live application was compact.
            let extended = solo_rise || self.children.contains(prefix.target);
            if extended {
                extras.get_or_insert(BuffExtras {
                    stacks: 1,
                    words: [0; 4],
                });
            }
            // A zero level still declares the meter. All thirteen subsequent
            // Solo checkpoints carry its count inside 043F instead of a new 0443.
            if (meter || extended)
                && let Some(extra) = extras.as_mut()
                && let Some(count) = stacks.and_then(|n| u16::try_from(n).ok())
            {
                extra.stacks = count;
                stacks = None;
            }
            if let Some(end) = buff.end {
                let remaining = (end - now) as f32;
                if remaining <= 0. {
                    continue;
                }
                if prefix.definition
                    == halcyon_protocol::BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw()
                {
                    if let Some(extra) = extras.as_mut() {
                        extra.words[0] = remaining.to_bits();
                    }
                } else {
                    prefix.set_duration(remaining);
                }
            }
            if let Ok(application) = (BuffApplication {
                prefix,
                extras,
                suffix: &[],
            })
            .to_message()
            {
                out.push(application);
                if let Some((weapon, crystal)) = idris::permanent_paths(prefix) {
                    idris::restore_path(out, prefix.target, weapon, crystal);
                }
                if let Some(count) = stacks
                    && let Ok(stack) = (halcyon_protocol::BuffStack {
                        target: prefix.target,
                        instance: prefix.instance,
                        count,
                        suffix: &[],
                    })
                    .to_message()
                {
                    out.push(stack);
                }
            }
        }
        for (&(owner, key), &until) in &self.standalone_timers {
            if solo_rise && crate::abilities::cooldowns::rise_inventory_key(key) {
                continue;
            }
            if visible.contains(&owner) && until > now {
                let value = (until - now) as f32;
                out.push(
                    ModifyCooldownBody::from_mode(owner, key, value, CooldownMode::Set).encode(),
                );
            }
        }
    }
}

/// A keyframe starts with its redacted roster and ends at SceneLoadedDismiss.
pub(crate) fn prefix_len(batch: &[Message]) -> Option<usize> {
    let roster = batch
        .iter()
        .take_while(|m| m.is(Opcode::PlayerInfo))
        .count();
    if roster == 0
        || !batch
            .get(roster)
            .is_some_and(|m| m.is(Opcode::MatchSettings))
        || !batch
            .get(roster + 1)
            .is_some_and(|m| m.is(Opcode::SceneSettings))
    {
        return None;
    }
    batch
        .iter()
        .position(|m| m.is(Opcode::SceneLoadedDismiss))
        .map(|n| n + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::manager::Rooms;
    use halcyon_protocol::{
        EntitySpawnBody, MASK_FULL, MASK_HIDDEN, ModifyVisibilityBody, VISIBILITY_BIT_NORMAL,
        VISIBILITY_BIT_STEALTH,
    };
    use halcyon_types::{MatchHost, Reservation};
    use uuid::Uuid;

    fn checkpoint_heroes(batch: &[Message]) -> Vec<HeroSpawnBody> {
        batch
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| {
                assert_eq!(m.body.len(), 746);
                HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap()
            })
            .collect()
    }

    #[tokio::test]
    async fn rise_seek_resumes_only_the_unfinished_part_of_a_witnessed_slide() {
        use halcyon_protocol::{ForcedMove, ForcedMoveMode};
        use halcyon_sim::{ForcedMoveKind, Position};
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.tick();
        let checkpoint = 10 * TICK_HZ;
        room.world.tick = checkpoint - 1;
        let id = room.world.entities[0].id;
        let wire = messages::wire_id(id);
        let origin = room.world.entities.view(0).position();
        let end = Position {
            x: origin.x - 6.,
            y: origin.y,
        };
        let launch = ForcedMove {
            actor: u32::from(wire),
            speed: 40.,
            destination: [end.x, f32::from_bits(0x3d75be29), end.y],
            mode: ForcedMoveMode::Dash,
        };
        let mirror = &mut room.scene_views[0].mirror;
        mirror.mark_forced_move(
            id,
            ForcedMoveKind::Dash,
            origin,
            end,
            launch.speed,
            0.,
            checkpoint - 2,
        );
        mirror.observe_flush(&[launch.message()], checkpoint - 2);
        let resumed = Snapshot::capture(&room, 0, checkpoint);
        let heroes = checkpoint_heroes(&resumed.actors);
        let hero = heroes.iter().find(|h| h.actor == launch.actor).unwrap();
        assert!((hero.position[0] - (origin.x - 4.)).abs() < 0.0001);
        assert_eq!(hero.position[2], origin.y);
        let motions = |snapshot: &Snapshot| {
            snapshot
                .actors
                .iter()
                .filter_map(Message::forced_move)
                .filter(|m| m.actor == launch.actor)
                .collect::<Vec<_>>()
        };
        assert_eq!(motions(&resumed), [launch]);
        assert!(
            resumed
                .actors
                .iter()
                .any(|m| { m.is(Opcode::AutoMoveTo) && m.body.len() == 22 && m.body[21] == 0 })
        );
        assert!(motions(&Snapshot::capture(&room, 0, checkpoint + 1)).is_empty());
        room.scene_views[0].mirror.observe_flush(
            &[Message::position(wire, origin.x - 1., origin.y)],
            checkpoint - 1,
        );
        assert!(motions(&Snapshot::capture(&room, 0, checkpoint)).is_empty());
    }

    #[tokio::test]
    async fn rise_seek_replays_only_this_seats_registered_hero_rows_and_sent_positions() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.tick();
        room.world.tick = 10 * TICK_HZ;
        let index = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team != room.world.entities[0].team)
            .unwrap();
        let id = room.world.entities[index].id;
        let wire = messages::wire_id(id);
        let actor = u32::from(wire);
        assert!(!room.world.visible_index(0, index));
        let previous_hp = room.scene_views[0].mirror.get(id).unwrap().last_known_hp;
        room.world.entities.set_hp(index, 17.);
        let mirror = &mut room.scene_views[0].mirror;
        mirror.observe_flush(
            &[
                Message::position(wire, 11., -7.),
                Message::actor_visibility(actor, 0, 3, [2, 0]),
                Message::actor_visibility(actor, 7, 3, [2, 0]),
                Message::actor_visibility(actor, 1, 3, [0, 0]),
                Message::actor_visibility(actor, 8, 1, [15, 0]),
            ],
            199,
        );
        // Prediction can advance without sending a new position.
        mirror.get_mut(id).unwrap().last_known_pos.x = 99.;
        let frozen = Snapshot::capture(&room, 0, 200);
        room.scene_views[0]
            .mirror
            .observe_sent(&Message::actor_visibility(actor, 1, 1, [1, 0]), 201);
        let heroes = checkpoint_heroes(&frozen.actors);
        assert_eq!(heroes.len(), 10);
        let hidden = heroes.iter().find(|h| h.actor == actor).unwrap();
        assert_eq!([hidden.position[0], hidden.position[2]], [11., -7.]);
        assert_eq!(hidden.hp, previous_hp);
        assert_eq!(hidden.visibility_required, [3, 3, 1, 1, 1, 1, 1, 3]);
        assert_eq!(hidden.visibility_mask, [2, 0, 15, 0, 0, 0, 0, 2]);
        assert_eq!(hidden.visibility_aux, [0; 8]);
        assert!(!frozen.actors.iter().any(|m| m.is(Opcode::ModifyVisibility)
            && ModifyVisibilityBody::read_body(&m.body).unwrap().actor == actor));
        assert!(room.scene_views[0].release_effect(id));
        let next = Snapshot::capture(&room, 0, 400);
        assert!(
            !checkpoint_heroes(&next.actors)
                .iter()
                .any(|h| h.actor == actor)
        );
        assert!(!next.visible.contains(&actor));
    }

    #[tokio::test]
    async fn rise_seek_keeps_a_shielded_hero_after_public_impact_without_sampling_idle_hp() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let index = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team != room.world.entities[0].team)
            .unwrap();
        assert!(!room.world.visible_index(0, index));
        let id = room.world.entities[index].id;
        let actor = u32::from(messages::wire_id(id));
        // As in c65272bb Tony, the barrier absorbs the three 19.2 hits.
        // Subtracting the full operands from this low HP would drop the hero.
        room.world.entities.set_hp(index, 42.);
        room.scene_views[0]
            .mirror
            .get_mut(id)
            .unwrap()
            .last_known_hp = 42.;
        let hits = vec![Message::health_impact(actor, 1500, -19.2, 5, 0, 0); 3];
        let crate::Room {
            scene_views, world, ..
        } = &mut *room;
        scene_views[0].mirror.observe_flush(&hits, 100);
        assert_eq!(scene_views[0].mirror.get(id).unwrap().last_known_hp, 0.);
        scene_views[0].mirror.observe_rise_frame(world, &hits);
        world.entities.set_hp(index, 1.);
        let other = Message::health_impact(1500, actor, -15., 5, 0, 0);
        scene_views[0].mirror.observe_rise_frame(world, &[other]);
        let snapshot = Snapshot::capture(&room, 0, 200);
        let heroes = checkpoint_heroes(&snapshot.actors);
        let hidden = heroes.iter().find(|h| h.actor == actor).unwrap();
        assert_eq!(
            (hidden.hp, hidden.death_state),
            (42., HeroDeathState::Alive)
        );
    }

    #[tokio::test]
    async fn rise_seek_advances_hidden_walks_only_on_the_last_sent_corner() {
        use crate::transport::Delivery;
        use halcyon_protocol::MoveToBody;
        let (_rooms, _, shared, mut rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let mut sent = BTreeMap::new();
        // All five hidden enemies are walking in c65272bb chunk 2. A seek
        // restores their progress and repeats the previous live 03F8 corner.
        for _ in 0..20 * TICK_HZ {
            room.tick();
            for message in
                std::iter::from_fn(|| rx.try_recv().ok()).flat_map(Delivery::into_records)
            {
                if message.is(Opcode::MoveTo) {
                    let row = MoveToBody::read_body(&message.body).unwrap();
                    sent.insert(row.selector, (row.x, row.y));
                }
            }
        }
        let (index, actor, slot, destination) = room
            .world
            .entities
            .iter_views()
            .enumerate()
            .filter(|(i, actor)| actor.kind == Kind::Hero && !room.world.visible_index(0, *i))
            .find_map(|(i, actor)| {
                let slot = room.scene_views[0].slot(actor.id)?;
                let (point, _) = room.world.entities.movement_step(i, room.world.tick)?;
                (sent.get(&slot) == Some(&(point.x, point.y)) && point != actor.position())
                    .then_some((i, actor.id, slot, point))
            })
            .expect("at least one moving hidden bot with a published waypoint");
        let walked = room
            .world
            .entities
            .walked_position(index, room.world.tick)
            .unwrap();
        let actor = u32::from(messages::wire_id(actor));
        let snapshot = Snapshot::capture(&room, 0, room.world.tick);
        let hero = checkpoint_heroes(&snapshot.actors)
            .into_iter()
            .find(|h| h.actor == actor)
            .unwrap();
        assert_eq!([hero.position[0], hero.position[2]], [walked.x, walked.y]);
        assert_eq!(hero.visibility_mask[1], MASK_HIDDEN);
        let route = replication::slots::point_move::destination(slot, destination);
        assert_eq!(snapshot.actors.iter().filter(|m| **m == route).count(), 1);
        // A direct, unpublished displacement cannot leak into a later snapshot.
        room.world
            .entities
            .set_position(index, halcyon_sim::Position { x: 90., y: 1. });
        let next = Snapshot::capture(&room, 0, room.world.tick);
        assert_eq!(
            checkpoint_heroes(&next.actors)
                .iter()
                .find(|h| h.actor == actor)
                .unwrap()
                .position,
            hero.position,
        );
    }

    #[tokio::test]
    async fn rise_seek_follows_both_death_phases_and_keeps_alphas_reboot_deadline() {
        use halcyon_protocol::{ActorDeadBody, ActorRespawnBody};
        let (_rooms, _, shared, _rx, opening) =
            crate::protocol_invariants_tests::confirm_solo_roster(
                "5v5_bots_solo",
                Some(&["Alpha"]),
                None,
                None,
            );
        let mut room = shared.lock().unwrap();
        let mut effects = Effects::default();
        effects.observe(0, &opening);
        // c65272bb Alpha 1520 mapped to the owner. Instance 10202 starts at
        // 56.501s for 85s and remains on her second death at 99.435s.
        const REBOOT: u32 = 0xcd86_19d8;
        let cooldown = BuffApplication {
            prefix: BuffPrefix::timed_self(1500, 10202, BuffDefinition::RebootCooldown, 85.),
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        effects.observe(
            1130,
            &[
                ModifyCooldownBody::from_mode(1500, REBOOT, 85., CooldownMode::Set).encode(),
                cooldown,
            ],
        );
        room.world.tick = 2000;
        room.world.entities.set_hp(0, 0.);
        room.world.entities.set_respawn(0, 2146);
        let death = Message::actor_death(1500, 2009);
        room.scene_views[0].mirror.observe_sent(&death, 1989);
        effects.observe(1989, &[death]);
        let first = Snapshot::capture(&room, 0, 2000).render(&effects);
        let hero = checkpoint_heroes(&first)
            .into_iter()
            .find(|h| h.actor == 1500)
            .unwrap();
        assert_eq!(hero.death_state, HeroDeathState::Dead);
        assert_eq!((hero.hp, hero.respawn_seconds), (0., 7.3));
        let timers: Vec<_> = first
            .iter()
            .filter(|m| m.is(Opcode::InitCooldown))
            .map(|m| InitCooldownBody::read_exact(&m.body).unwrap())
            .filter(|cd| cd.owner == 1500)
            .collect();
        assert_eq!(timers.len(), 11);
        let timer = timers.iter().find(|cd| cd.key == REBOOT).unwrap();
        assert_eq!((timer.value, timer.flags[0]), (41.5, 0));
        assert!(
            first
                .iter()
                .any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
            if m.is(Opcode::ApplyBuffExtended) && b.prefix.target == 1500
                && b.prefix.instance == 10202 && b.prefix.definition == 684
                && b.prefix.duration() == 41.5))
        );
        room.world.tick = 2040;
        room.scene_views[0]
            .mirror
            .observe_sent(&ActorDeadBody { actor: 1500 }.encode_padded(), 2026);
        let corpse = Snapshot::capture(&room, 0, 2040);
        let hero = checkpoint_heroes(&corpse.actors)
            .into_iter()
            .find(|h| h.actor == 1500)
            .unwrap();
        assert_eq!(hero.death_state, HeroDeathState::CorpseOrPending);
        assert_eq!((hero.hp, hero.respawn_seconds), (0., 5.3));
        room.world.tick = 2146;
        room.world.entities.set_hp(0, 250.);
        room.scene_views[0].mirror.observe_sent(
            &ActorRespawnBody {
                actor: 1500,
                position: [1., 0., 2.],
            }
            .encode_padded(),
            2146,
        );
        let respawn = Snapshot::capture(&room, 0, 2146);
        let hero = checkpoint_heroes(&respawn.actors)
            .into_iter()
            .find(|h| h.actor == 1500)
            .unwrap();
        assert_eq!(hero.death_state, HeroDeathState::Alive);
        assert_eq!((hero.hp, hero.respawn_seconds), (250., -1.));
    }

    #[tokio::test]
    async fn rise_bosses_use_neutral_spawns_and_visibility_across_live_replay_and_rejoin() {
        use crate::replication::slots::tower_aggro::{ObserverScene, View};
        use crate::transport::recording::is_recordable_message;
        use halcyon_sim::map_5v5::{BLACKCLAW_SPAWN_TICK, GHOSTWING_SPAWN_TICK};

        for (tick, template) in [(GHOSTWING_SPAWN_TICK, 331), (BLACKCLAW_SPAWN_TICK, 332)] {
            let (_, _, shared, mut rx, _) =
                crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
            let mut room = shared.lock().unwrap();
            let mut drain = || {
                std::iter::from_fn(|| rx.try_recv().ok())
                    .flat_map(|delivery| delivery.into_records())
                    .collect::<Batch>()
            };
            room.world.tick = tick - 1;
            room.tick();
            let index = room
                .world
                .entities
                .iter()
                .position(|e| u32::from(e.type_id) == template)
                .expect("neutral boss spawned on schedule");
            let id = room.world.entities[index].id;
            let wire = u32::from(messages::wire_id(id));
            let viewer = room.world.entities[0].team;
            let declarations = |batch: &[Message]| {
                batch
                    .iter()
                    .filter(|m| m.is(Opcode::EntitySpawn))
                    .map(|m| EntitySpawnBody::read_body(&m.body).unwrap())
                    .filter(|spawn| spawn.actor == wire)
                    .collect::<Vec<_>>()
            };
            let rows = |batch: &[Message]| {
                batch
                    .iter()
                    .filter(|m| m.is(Opcode::ModifyVisibility))
                    .map(|m| ModifyVisibilityBody::read_body(&m.body).unwrap())
                    .filter(|row| row.actor == wire && row.index == viewer + 1)
                    .map(|row| row.masks[0] & VISIBILITY_BIT_NORMAL)
                    .collect::<Vec<_>>()
            };
            let birth = drain();
            let [spawn] = declarations(&birth)
                .try_into()
                .expect("one neutral declaration");
            assert_eq!((spawn.template, spawn.skin), (template, 0x4dd5_b7d0));
            assert_eq!(
                (spawn.team_index, spawn.lane_index),
                (0, EntitySpawnBody::NO_LANE_INDEX)
            );
            assert_eq!(spawn.visibility_mask, [15, 0, 0, 0, 0, 0, 0, 0]);
            assert_eq!(room.scene_views[0].slot(id), Some(spawn.slot));
            assert_eq!(rows(&birth), [MASK_HIDDEN]);
            assert!(is_recordable_message(spawn.encode()));
            let mut invalid = spawn.clone();
            invalid.skin = EntitySpawnBody::MINION_SKIN;
            assert!(!is_recordable_message(invalid.encode()));
            let replay = |room: &Room| Snapshot::capture(room, 0, tick).render(&Effects::default());
            assert!(declarations(&replay(&room)).is_empty());

            let mut observer = ObserverScene::new(&room).unwrap();
            let mut view = View::default();
            let mut opening = room.spawn_view(None);
            observer.prepare(
                &room.world,
                &room.picks,
                room.data.as_deref(),
                &mut view,
                &mut opening,
                false,
            );
            let [observed] = declarations(&opening).try_into().unwrap();
            assert_eq!((observed.template, observed.skin), (template, spawn.skin));
            assert_eq!(view.slot(id), Some(observed.slot));

            let home = room.world.entities.position(0);
            let pit = room.world.entities.position(index);
            room.world.entities.set_position(0, pit);
            room.replicate(&[]);
            let reveal = drain();
            assert!(declarations(&reveal).is_empty());
            assert_eq!(rows(&reveal), [VISIBILITY_BIT_NORMAL]);
            let snapshot = replay(&room);
            assert_eq!(declarations(&snapshot), std::slice::from_ref(&spawn));
            assert_eq!(rows(&snapshot), [VISIBILITY_BIT_NORMAL]);
            let reconnect = scene::solo_opening(&mut room, 0).unwrap();
            assert_eq!(declarations(&reconnect), [spawn]);
            assert_eq!(rows(&reconnect), [VISIBILITY_BIT_NORMAL]);

            room.world.entities.set_position(0, home);
            room.replicate(&[]);
            let hidden = drain();
            assert!(declarations(&hidden).is_empty());
            assert_eq!(rows(&hidden), [MASK_HIDDEN]);
        }
    }

    #[tokio::test]
    async fn rise_shop_seek_restores_both_teams_and_only_declared_rivers_once() {
        let (_, _, shared, _rx, opening) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.entities[0].bot = true;
        let mut effects = Effects::default();
        effects.observe(0, &opening);
        let river_tick = halcyon_sim::map_5v5::RIVER_SHOP_SPAWN_TICK;
        let mut river_slots = Vec::new();
        for tick in [1, 10 * TICK_HZ, river_tick - 1, river_tick, river_tick + 1] {
            room.world.tick = tick;
            let mut frame = replication::SeatTickFrame::default();
            scene::collect_shops_into_frames(&mut room, std::slice::from_mut(&mut frame));
            let live = frame.into_combined();
            let keepers = |messages: &[Message]| {
                messages
                    .iter()
                    .filter(|m| m.is(Opcode::EntitySpawn))
                    .map(|m| EntitySpawnBody::read_body(&m.body).unwrap())
                    .filter(|b| matches!(b.template, 329 | 330))
                    .collect::<Vec<_>>()
            };
            let new = keepers(&live);
            if tick == 1 {
                assert_eq!(
                    new.iter().map(|b| b.actor).collect::<Vec<_>>(),
                    [6530, 6531]
                );
            } else if tick == river_tick {
                assert_eq!(
                    new.iter().map(|b| b.actor).collect::<Vec<_>>(),
                    [6532, 6533]
                );
                river_slots = new.iter().rev().map(|b| b.slot).collect();
            } else {
                assert!(new.is_empty(), "duplicate live keepers at {tick}");
            }
            effects.observe(tick, &live);
            let snapshot = Snapshot::capture(&room, 0, tick);
            let replay = snapshot.render(&effects);
            let restored = keepers(&replay);
            let fixed_slots = replay
                .iter()
                .filter(|m| m.is(Opcode::EntitySpawn))
                .map(|m| EntitySpawnBody::read_body(&m.body).unwrap().slot)
                .filter(|slot| (36..=51).contains(slot))
                .collect::<Vec<_>>();
            assert_eq!(
                fixed_slots,
                [
                    51, 50, 49, 48, 47, 46, 45, 44, 43, 42, 41, 40, 39, 38, 37, 36
                ]
            );
            let expected = if tick < river_tick {
                vec![6531, 6530]
            } else {
                vec![6533, 6532, 6531, 6530]
            };
            assert_eq!(
                restored.iter().map(|b| b.actor).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(
                restored
                    .iter()
                    .filter(|b| b.template == 330)
                    .map(|b| b.slot)
                    .collect::<Vec<_>>(),
                river_slots
            );
            for keeper in &restored {
                assert_eq!(
                    (keeper.flag117, keeper.hp, keeper.max_hp, keeper.radius),
                    (0, 450., 450., 2.5)
                );
                assert_eq!(keeper.visibility_mask[usize::from(keeper.team_index)], 15);
                assert_eq!(keeper.visibility_required, [1; 8]);
            }
            let rows = replay
                .iter()
                .filter_map(|m| {
                    let Ok(Fields::BuffApplication(b)) = m.fields() else {
                        return None;
                    };
                    if !expected.contains(&b.prefix.target) {
                        return None;
                    }
                    assert_eq!(b.prefix.target, b.prefix.source);
                    assert_eq!(m.body.len(), 34);
                    assert_eq!(
                        b.extras,
                        Some(BuffExtras {
                            stacks: 1,
                            words: [0; 4]
                        })
                    );
                    Some((b.prefix.target, b.prefix.definition, b.prefix.instance))
                })
                .collect::<Vec<_>>();
            // c65272bb checkpoint 1, records 4784..4787.
            let mut expected_rows = vec![
                (6531, 177, 6599),
                (6531, 27, 6600),
                (6530, 177, 6592),
                (6530, 27, 6593),
            ];
            if tick >= river_tick {
                expected_rows.splice(
                    0..0,
                    [
                        (6533, 177, 6608),
                        (6533, 27, 6609),
                        (6532, 177, 6606),
                        (6532, 27, 6607),
                    ],
                );
            }
            assert_eq!(rows, expected_rows);
        }
    }

    #[test]
    fn rise_ambient_gold_snapshot_keeps_one_counter_without_replaying_credit() {
        use crate::replication::hero_progress;
        use halcyon_sim::{Command, Event, Position, ProgressionEvent, World};

        let mut world = World::new(13, 10);
        world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        world.use_sovereigns_rise_5v5(None).unwrap();
        world.tick = 19 * TICK_HZ - 1;
        world.step();
        let target = world
            .entities
            .iter()
            .position(|e| {
                e.kind == Kind::Minion
                    && e.team == 1
                    && e.type_id == halcyon_data::EntityTemplate::MinionMelee5v5.as_raw()
            })
            .unwrap();
        let victim = world.entities[target].id;
        let recipient = world.entities[0].id;
        let killer = world.entities[1].id;
        world.entities.set_position(0, Position::default());
        world.entities.set_position(1, Position::default());
        world
            .entities
            .set_position(target, Position { x: 1., y: 0. });
        world.entities.set_hp(target, 0.1);
        world.command(killer, Command::Attack(victim)).unwrap();
        let award = (0..16)
            .find_map(|_| {
                world.step().into_iter().find(|ev| {
                    matches!(ev,
                Event::Progression(ProgressionEvent::AmbientGold { id, .. }) if *id == recipient)
                })
            })
            .expect("nearby lane payout");
        let mut live = Vec::new();
        hero_progress::append(&world, &mut live, &award, |_| true);
        let mut effects = Effects::default();
        effects.observe(world.tick, &live);
        let visible = BTreeSet::from([u32::from(messages::wire_id(recipient))]);
        let mut hero = HeroSpawnBody::default();
        hero_progress::set_spawn(&world, &mut hero, world.entities.view(0));
        assert_eq!(hero.gold, world.entities.gold(0) as f32 + 0.5);
        assert_eq!(hero.cumulative_gold.fract(), 0.5);
        for (elapsed, definitions) in [(2, &[44, 45][..]), (5, &[45][..])] {
            world.tick += elapsed;
            let mut out = Vec::new();
            messages::append_hero_snapshot(&mut out, &world, world.entities.view(0));
            effects.append_snapshot(world.tick, &visible, &mut out, true);
            let buffs: Vec<_> = out
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(b)) => Some(b),
                    _ => None,
                })
                .collect();
            assert_eq!(
                buffs
                    .iter()
                    .map(|b| b.prefix.definition)
                    .collect::<Vec<_>>(),
                definitions
            );
            assert_eq!(buffs.last().unwrap().extras.unwrap().stacks, 18);
            if elapsed == 2 {
                assert!((buffs[0].prefix.duration() - 0.15).abs() < 0.001);
            }
            assert!(
                !out.iter()
                    .filter_map(halcyon_protocol::ResourceChange::read)
                    .any(|r| r.resource() == halcyon_protocol::ActorResource::SpendableGold)
            );
        }
    }

    #[test]
    fn keyframe_keeps_cooldown_presets_with_their_hero_in_registration_order() {
        // First two 048A bodies for actor 1523, Solo c65272bb chunk 0.
        // Ordering by key would reverse this pair.
        let first = InitCooldownBody::read_exact(&[
            0, 0, 5, 0xf3, 0xb8, 0x55, 0xd7, 0x52, 0, 0, 0, 0, 0x40, 0xa0, 0, 0, 1, 1, 1, 0, 1, 0,
        ])
        .unwrap();
        let second = InitCooldownBody::read_exact(&[
            0, 0, 5, 0xf3, 0x1e, 0x27, 0x5d, 0xc1, 0, 0, 0, 0, 0x3f, 0, 0, 0, 1, 1, 1, 0, 1, 0,
        ])
        .unwrap();
        let other = InitCooldownBody {
            owner: 1522,
            ..first
        };
        let unseen = InitCooldownBody {
            owner: 1521,
            ..first
        };
        let hero = HeroSpawnBody::new(261, 0, first.owner, 1, 1).encode();
        let teammate = HeroSpawnBody::new(0, 0, other.owner, 1, 2).encode();
        let snapshot = Snapshot {
            tick: TICK_HZ,
            solo_rise: false,
            ability_timers: RiseAbilityTimers::default(),
            roster: vec![],
            settings: Message::known(Opcode::MatchSettings, []),
            scene: Message::known(Opcode::SceneSettings, []),
            actors: vec![hero.clone(), teammate.clone()],
            visible: BTreeSet::from([first.owner, other.owner]),
        };
        let set_timer = |key, value| {
            ModifyCooldownBody::from_mode(first.owner, key, value, CooldownMode::Set).encode()
        };
        let mut effects = Effects::default();
        effects.observe(
            0,
            &[
                set_timer(first.key, 9.),
                first.encode(),
                second.encode(),
                other.encode(),
                unseen.encode(),
                first.encode(),
                set_timer(first.key, 3.),
                set_timer(42, 4.),
            ],
        );
        let rendered = snapshot.render(&effects);
        let start = rendered
            .iter()
            .position(|m| m.is(Opcode::HeroSpawn))
            .unwrap();
        assert_eq!(
            &rendered[start..],
            &[
                hero,
                InitCooldownBody { value: 2., ..first }.encode(),
                second.encode(),
                teammate,
                other.encode(),
                set_timer(42, 3.),
                Message::known(Opcode::SceneLoadedDismiss, [0]),
            ]
        );
        effects.observe(
            TICK_HZ,
            &[DestroyEntityBody { actor: first.owner }.encode()],
        );
        let remaining: Vec<_> = snapshot
            .render(&effects)
            .into_iter()
            .filter(|m| m.is(Opcode::InitCooldown) || m.is(Opcode::ModifyCooldown))
            .collect();
        assert_eq!(remaining, [other.encode()]);
    }

    #[tokio::test]
    async fn rise_seek_preserves_the_sent_speed_layers_for_subsequent_deltas() {
        let (_rooms, _, shared, _rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
            "5v5_bots_solo",
            Some(&["Tony"]),
            None,
            None,
        );
        let mut room = shared.lock().unwrap();
        let sent = room.scene_views[0].mirror.get_mut(1).unwrap();
        // At 1810s a capped flat bonus of 3.5995 was within 0.15 of the
        // published 3.5. Later updates subtract 2.5 and add 2.5995.
        sent.move_speed_base = 3.9;
        sent.move_speed_flat = 3.5;
        sent.move_speed_pct = 0.;
        let snapshot = Snapshot::capture(&room, 0, 1810 * TICK_HZ);
        room.scene_views[0]
            .mirror
            .get_mut(1)
            .unwrap()
            .move_speed_flat = 1.;
        let hero = snapshot
            .actors
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
            .find(|h| h.actor == 1500)
            .unwrap();
        assert_eq!(hero.move_speed_bonus, 3.5);
        assert_eq!(hero.move_speed_pct, 0.);
        let restored = hero.move_speed + (hero.move_speed_bonus - 2.5 + 2.5995);
        assert!((restored - 7.4995).abs() < 1e-5);
    }

    #[tokio::test]
    async fn blitz_seek_reconciles_public_items_without_regranting_known_instances() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("blitz_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let item = halcyon_sim::BasicItem::WeaponBlade;
        let friendly = room.world.purchase(1, item).unwrap().granted;
        let enemy = room.world.purchase(2, item).unwrap().granted;
        let destroyed = room.world.purchase(4, item).unwrap().granted;
        assert!(BlitzSettlement::capture(&room, 0).is_none());
        room.world.winner = Some(0);
        let settlement = BlitzSettlement::capture(&room, 0).unwrap();

        let mut inventory = BlitzInventory::default();
        let (known, owner_spawn, _) = &settlement.heroes[0];
        let duplicate = ItemGrantBody {
            actor: *known,
            item: 457,
            instance: 2000,
        };
        let stale = ItemGrantBody {
            actor: *known,
            item: item.template(),
            instance: friendly.instance + 1_000,
        };
        let (known_enemy, enemy_spawn, _) = &settlement.heroes[1];
        let (hidden, destroyed_spawn, _) = &settlement.heroes[3];
        inventory.observe(&[
            owner_spawn.clone(),
            duplicate.encode(),
            stale.encode(),
            enemy_spawn.clone(),
            destroyed_spawn.clone(),
            DestroyEntityBody { actor: *hidden }.encode(),
        ]);
        let mut batch = vec![
            crate::replication::result_frames::statistics_snapshot(&room.world).unwrap(),
            crate::replication::result_frames::score_or_time_end(&room.queue, &room.world).unwrap(),
        ];
        inventory.reconcile_terminal(&mut batch, &settlement);

        assert_eq!(inventory.0.len(), 6);
        for (actor, held) in [(known, friendly), (known_enemy, enemy), (hidden, destroyed)] {
            use halcyon_protocol::ItemStack;
            assert_eq!(
                inventory.0[actor],
                BTreeMap::from([
                    (2000, ItemStack::single(457)),
                    (2001, ItemStack::single(526)),
                    (held.instance, ItemStack::single(item.template())),
                ])
            );
        }
        let grants: Vec<_> = batch
            .iter()
            .filter(|frame| frame.is(Opcode::ItemGrant))
            .map(|frame| ItemGrantBody::read_exact(&frame.body).unwrap())
            .collect();
        assert!(!grants.iter().any(|grant| grant.actor == *known));
        assert!(
            !grants.iter().any(|grant| grant.actor == *known_enemy),
            "known_enemy item was already embedded in its HeroSpawn; must not re-grant"
        );
        assert!(!batch.iter().any(|frame| {
            frame.is(Opcode::HeroSpawn)
                && HeroSpawnBody::read_unpadded_or_padded(&frame.body)
                    .is_ok_and(|spawn| spawn.actor == *known_enemy)
        }));
        assert!(batch[0].is(Opcode::ConsumeItem));
        let spawn_idx = batch
            .iter()
            .position(|frame| {
                frame.is(Opcode::HeroSpawn)
                    && HeroSpawnBody::read_unpadded_or_padded(&frame.body)
                        .is_ok_and(|spawn| spawn.actor == *hidden)
            })
            .unwrap();
        let hidden_spawn = HeroSpawnBody::read_unpadded_or_padded(&batch[spawn_idx].body).unwrap();
        assert_eq!(hidden_spawn.item_count, 3);
        assert_eq!(
            &hidden_spawn.item_handles[..3],
            &[2000, 2001, destroyed.instance]
        );
        assert_eq!(
            batch.iter().filter(|m| m.is(Opcode::ConsumeItem)).count(),
            1
        );
        assert_eq!(
            ConsumeItemBody::read_exact_or_padded(&batch[0].body)
                .unwrap()
                .instance,
            stale.instance
        );
        assert!(!grants.iter().any(|grant| grant.actor == *hidden));
        assert!(batch[batch.len() - 2].is(Opcode::PostMatchStats));
        assert!(batch.last().unwrap().is(Opcode::EndMatch));
    }

    #[test]
    fn amael_zero_stack_meter_survives_a_seek_as_an_extended_declaration() {
        // c65272bb, 2.000 s initial meter and 5.116 s start-match reset.
        let mut effects = Effects::default();
        effects.observe(
            0,
            &[
                Message::known(
                    Opcode::ApplyBuffExtended,
                    [
                        0, 0, 5, 220, 0, 0, 5, 220, 188, 0, 0, 0, 8, 78, 5, 91, 0, 1, 0, 0, 0, 0,
                        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                ),
                Message::known(
                    Opcode::ModifyBuffStack,
                    [0, 0, 5, 220, 0, 0, 8, 78, 0, 0, 0, 0, 0, 0],
                ),
            ],
        );
        let mut out = Vec::new();
        effects.append(10 * TICK_HZ, &BTreeSet::from([1500]), &mut out);
        assert!(matches!(out.as_slice(), [msg] if matches!(
            msg.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.definition == 1371
                && b.prefix.instance == 2126 && b.extras.unwrap().stacks == 0
        )));
    }

    #[test]
    fn baron_tube_flashes_do_not_accumulate_as_permanent_controller_instances() {
        let mut prefix = BuffPrefix {
            target: 1500,
            source: 1500,
            duration_bits: BuffApplication::INFINITE_DURATION_BITS,
            definition: 586,
            instance: 0x30_1000 + 586,
        };
        let mut effects = Effects::default();
        let extended = BuffExtras {
            stacks: 1,
            words: [0, 0, 1, 0],
        };
        for (instance, extras) in [
            (prefix.instance, Some(extended)),
            (30_000, None),
            (30_001, Some(extended)),
        ] {
            prefix.instance = instance;
            let msg = BuffApplication {
                prefix,
                extras,
                suffix: &[],
            }
            .to_message()
            .unwrap();
            effects.observe(0, &[msg]);
        }
        let mut out = Vec::new();
        effects.append(TICK_HZ, &BTreeSet::from([1500]), &mut out);
        assert!(matches!(out.as_slice(), [message] if matches!(
            message.fields(), Ok(Fields::BuffApplication(buff))
                if buff.prefix.instance == 0x30_1000 + 586 && buff.extras == Some(extended)
        )));
    }

    #[test]
    fn rise_camp_reveal_checkpoints_refresh_the_first_instance_for_declared_actors() {
        // c65272bb, 48.629 s. Hits 9526 and 9559 extend the lifetime
        // of 9490 in the 50.042 s extended declaration.
        let first = Message::known(
            Opcode::ApplyBuffCompact,
            [
                0, 0, 0x23, 0xf3, 0, 0, 5, 0xed, 0x40, 0x66, 0, 0, 0x25, 0x12, 0, 62, 0, 0, 0, 0,
                0, 0,
            ],
        );
        let mut refresh = first.clone();
        refresh.body[10..14].copy_from_slice(&9559_u32.to_be_bytes());
        let mut effects = Effects::default();
        effects.observe(0, &[first]);
        effects.observe(TICK_HZ, &[refresh]);
        let mut out = vec![];
        for actor in [1517, 9203] {
            effects.append_snapshot(2 * TICK_HZ, &BTreeSet::from([actor]), &mut out, true);
            assert!(out.is_empty());
        }
        let both = BTreeSet::from([1517, 9203]);
        effects.append_snapshot(2 * TICK_HZ, &both, &mut out, true);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].body.len(), 34);
        assert!(matches!(out[0].fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.instance == 9490 && (b.prefix.duration() - 1.2).abs() < 0.002
                && b.extras == Some(BuffExtras { stacks: 1, words: [0; 4] })));
    }

    #[test]
    fn rise_base_respawn_checkpoint_preserves_first_self_grants_and_seven_recharge_stacks() {
        // c65272bb actor 1522 at 49.119, 49.627 and 49.720. The 50.042
        // checkpoint retains 9507, 9508 and 9511 despite the fresh IDs.
        let mut effects = Effects::default();
        effects.observe(
            0,
            &[
                Message::known(
                    Opcode::ApplyBuffExtended,
                    [
                        0, 0, 5, 242, 0, 0, 5, 242, 64, 0, 0, 0, 37, 35, 0, 251, 0, 7, 0, 0, 0, 0,
                        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                ),
                Message::known(
                    Opcode::ApplyBuffExtended,
                    [
                        0, 0, 5, 242, 0, 0, 5, 242, 62, 0, 0, 0, 37, 36, 0, 174, 0, 1, 0, 0, 0, 0,
                        0, 0, 0, 0, 0, 0, 1, 195, 0, 0, 0, 0, 0, 0, 0, 0,
                    ],
                ),
                Message::known(
                    Opcode::ApplyBuffCompact,
                    [
                        0, 0, 5, 242, 0, 0, 5, 242, 188, 0, 0, 0, 37, 39, 0, 173, 0, 0, 0, 0, 0, 0,
                    ],
                ),
                Message::known(
                    Opcode::ApplyBuffCompact,
                    [
                        0, 0, 5, 242, 0, 0, 5, 242, 62, 0, 0, 0, 37, 40, 0, 251, 0, 0, 0, 0, 0, 0,
                    ],
                ),
            ],
        );
        effects.observe(
            10,
            &[Message::known(
                Opcode::ApplyBuffExtended,
                [
                    0, 0, 5, 242, 0, 0, 5, 242, 62, 0, 0, 0, 37, 93, 0, 174, 0, 1, 0, 0, 0, 0, 0,
                    0, 0, 0, 0, 0, 1, 195, 0, 0, 0, 0, 0, 0, 0, 0,
                ],
            )],
        );
        effects.observe(
            12,
            &[Message::known(
                Opcode::ApplyBuffExtended,
                [
                    0, 0, 5, 242, 0, 0, 25, 131, 62, 0, 0, 0, 37, 109, 0, 174, 0, 1, 0, 0, 0, 0, 0,
                    0, 0, 0, 0, 0, 1, 195, 0, 0, 0, 0, 0, 0, 0, 0,
                ],
            )],
        );
        let actors = BTreeSet::from([1522, 6531]);
        let mut out = Vec::new();
        effects.append_snapshot(18, &actors, &mut out, true);
        let rows = out
            .iter()
            .map(|m| {
                assert_eq!(m.body.len(), 34);
                let Fields::BuffApplication(b) = m.fields().unwrap() else {
                    panic!("expected fountain buff")
                };
                assert_eq!((b.prefix.source, b.prefix.target), (1522, 1522));
                let extras = b.extras.unwrap();
                (
                    b.prefix.definition,
                    b.prefix.instance,
                    extras.stacks,
                    extras.words[2],
                    (b.prefix.duration() * TICK_HZ as f32).round() as i32,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                (251, 9507, 7, 0, 22),
                (174, 9508, 1, 451, 24),
                (173, 9511, 1, 0, -20)
            ]
        );
        out.clear();
        effects.append_snapshot(42, &actors, &mut out, true);
        assert_eq!(out.len(), 1);
        assert!(
            matches!(out[0].fields(), Ok(Fields::BuffApplication(b)) if b.prefix.instance == 9511)
        );
    }

    #[test]
    fn core_charge_checkpoints_keep_the_refreshed_instance_for_each_overload() {
        // c65272bb, 44.177 and 47.544. The second pair of live IDs never
        // appears in the 50.042 checkpoint. Both original IDs have two stacks.
        let apply = |instance: u32, def: u16| {
            let mut body = [0u8; 22];
            body[..10].copy_from_slice(&[0, 0, 5, 240, 0, 0, 5, 240, 0x48, 0]);
            body[10..14].copy_from_slice(&instance.to_be_bytes());
            body[14..16].copy_from_slice(&def.to_be_bytes());
            Message::known(Opcode::ApplyBuffCompact, body)
        };
        let refresh = |instance: u32| {
            let mut body = [0u8; 14];
            body[..4].copy_from_slice(&[0, 0, 5, 240]);
            body[4..8].copy_from_slice(&instance.to_be_bytes());
            body[8..12].copy_from_slice(&8f32.to_be_bytes());
            Message::known(Opcode::ModifyBuffDuration, body)
        };
        let mut effects = Effects::default();
        effects.observe(884, &[apply(9188, 689), apply(9189, 690)]);
        effects.observe(
            951,
            &[
                refresh(9188),
                refresh(9189),
                apply(9421, 689),
                apply(9422, 690),
            ],
        );
        effects.observe(990, &[refresh(9188), refresh(9189)]);
        let visible = BTreeSet::from([1520]);
        let mut out = vec![];
        effects.append_snapshot(1001, &visible, &mut out, true);
        assert_eq!(out.len(), 2);
        for (msg, (definition, instance)) in out.iter().zip([(689, 9188), (690, 9189)]) {
            let Fields::BuffApplication(app) = msg.fields().unwrap() else {
                panic!()
            };
            assert_eq!(
                (app.prefix.definition, app.prefix.instance),
                (definition, instance)
            );
            assert_eq!(app.extras.unwrap().stacks, 2);
            assert!((app.prefix.duration() - 7.441406).abs() < 1. / TICK_HZ as f32);
        }
        // A cancellation addresses the original negative half only.
        effects.observe(
            1002,
            &[Message::known(
                Opcode::CancelBuff,
                [0, 0, 5, 240, 0, 0, 0x23, 0xe5, 0, 0, 0, 0, 0, 0],
            )],
        );
        effects.observe(1003, &[refresh(9188), apply(9780, 689), apply(9781, 690)]);
        out.clear();
        effects.append_snapshot(1004, &visible, &mut out, true);
        let instances: Vec<_> = out
            .iter()
            .map(|msg| {
                let Fields::BuffApplication(app) = msg.fields().unwrap() else {
                    panic!()
                };
                (app.prefix.instance, app.extras.unwrap().stacks)
            })
            .collect();
        assert_eq!(instances, [(9188, 3), (9781, 1)]);
        out.clear();
        effects.append_snapshot(1163, &visible, &mut out, true);
        assert!(out.is_empty());
    }

    #[test]
    fn attack_reveal_checkpoints_keep_the_first_instance_and_latest_duration() {
        use BuffDefinition::{GloballyVisible, Revealed};
        // Solo c65272bb actor 1515, 35.020..39.644s rounded to 20 Hz.
        // At 40.032s both 043F rows have duration 0x3f3f and stacks=1.
        let pulse = |definition: BuffDefinition, instance| {
            BuffApplication {
                prefix: BuffPrefix {
                    target: 1515,
                    source: 1515,
                    duration_bits: 0x4066,
                    instance,
                    definition: definition.as_raw(),
                },
                extras: None,
                suffix: &[0; 6],
            }
            .to_message()
            .unwrap()
        };
        let mut effects = Effects::default();
        effects.observe(700, &[pulse(Revealed, 8741)]);
        for (tick, id) in [
            (715, 8767),
            (731, 8805),
            (752, 8844),
            (772, 8884),
            (793, 8935),
        ] {
            effects.observe(tick, &[pulse(Revealed, id), pulse(GloballyVisible, id + 1)]);
        }
        let visible = BTreeSet::from([1515]);
        let mut out = vec![];
        effects.append_snapshot(801, &visible, &mut out, true);
        assert_eq!(out.len(), 2);
        for (record, (definition, instance)) in
            out.iter().zip([(Revealed, 8741), (GloballyVisible, 8768)])
        {
            let Fields::BuffApplication(app) = record.fields().unwrap() else {
                panic!()
            };
            assert_eq!(
                (app.prefix.definition, app.prefix.instance),
                (definition.as_raw(), instance)
            );
            assert_eq!(
                app.extras,
                Some(BuffExtras {
                    stacks: 1,
                    words: [0; 4]
                })
            );
            assert!((app.prefix.duration() - 1.8115234).abs() < 1. / TICK_HZ as f32);
        }
        let next = 793 + halcyon_sim::ATTACK_REVEAL_TICKS;
        effects.observe(next, &[pulse(Revealed, 8999)]);
        out.clear();
        effects.append_snapshot(next, &visible, &mut out, true);
        assert_eq!(out.len(), 1);
        assert!(
            matches!(out[0].fields(), Ok(Fields::BuffApplication(app)) if app.prefix.instance == 8999)
        );
    }

    #[test]
    fn attack_reveals_do_not_replace_other_visibility_effects() {
        use BuffDefinition::{GloballyVisible, Revealed};
        let apply = |source, instance, definition, duration| {
            let mut prefix = BuffPrefix::timed_self(1500, instance, definition, duration);
            prefix.source = source;
            BuffApplication {
                prefix,
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap()
        };
        let mut effects = Effects::default();
        effects.observe(
            0,
            &[
                apply(1500, 1, GloballyVisible, -1.),
                apply(1500, 2, Revealed, 4.),
                apply(1501, 3, Revealed, 2.2),
                apply(1500, 4, Revealed, 2.2),
                apply(1500, 5, GloballyVisible, 2.2),
            ],
        );
        effects.observe(
            1,
            &[
                apply(1500, 6, Revealed, 2.2),
                apply(1500, 7, GloballyVisible, 2.2),
            ],
        );
        let mut out = vec![];
        let visible = BTreeSet::from([1500, 1501]);
        effects.append(2, &visible, &mut out);
        let ids = out
            .iter()
            .map(|message| {
                let Fields::BuffApplication(app) = message.fields().unwrap() else {
                    panic!()
                };
                app.prefix.instance
            })
            .collect::<Vec<_>>();
        assert_eq!(ids, [1, 2, 3, 4, 5]);
        out.clear();
        effects.append(5 * TICK_HZ, &visible, &mut out);
        assert_eq!(out.len(), 1);
        assert!(
            matches!(out[0].fields(), Ok(Fields::BuffApplication(app)) if app.prefix.instance == 1)
        );
    }

    #[test]
    fn rise_overlapping_refreshes_keep_the_first_instance_until_expiry() {
        // Solo c65272bb, Skye 1519 at 43.537 and 44.78. A compact
        // application has a fresh ID each time, even within one lifetime.
        let first = Message::known(
            Opcode::ApplyBuffCompact,
            [
                0, 0, 5, 239, 0, 0, 5, 239, 0x3e, 0xcc, 0, 0, 0x23, 0xbd, 2, 0x5d, 0, 0, 0, 0, 0, 0,
            ],
        );
        let mut second = first.clone();
        second.body[10..14].copy_from_slice(&9269_u32.to_be_bytes());
        let mut effects = Effects::default();
        let visible = BTreeSet::from([1519]);
        effects.observe(0, &[first]);
        effects.observe(TICK_HZ, std::slice::from_ref(&second));
        let mut out = vec![];
        effects.append_snapshot(2 * TICK_HZ, &visible, &mut out, true);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].body.len(), 34);
        assert!(matches!(out[0].fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.instance == 9149 && (b.prefix.duration() - 0.7).abs() < 0.002
                && b.extras == Some(BuffExtras { stacks: 1, words: [0;4] })));
        effects.observe(3 * TICK_HZ, &[second]);
        out.clear();
        effects.append_snapshot(3 * TICK_HZ, &visible, &mut out, true);
        assert_eq!(out.len(), 1);
        assert!(
            matches!(out[0].fields(), Ok(Fields::BuffApplication(b)) if b.prefix.instance == 9269)
        );
    }

    #[test]
    fn idris_crystal_path_replays_range_until_the_item_change_not_death() {
        // ARAL 01, 13529..13530, death at 27782, removal at 29307.
        // VGR compact applications omit the live frame's six alignment bytes.
        let prefix = [0, 0, 5, 220, 0, 0, 5, 220, 188, 0, 0, 0, 22, 15, 3, 55];
        let path = Message::known(Opcode::ApplyBuffCompact, [&prefix[..], &[0; 6]].concat());
        let range = Message::known(
            Opcode::ModifyActorAttribute,
            [
                0, 0, 5, 220, 255, 255, 255, 255, 64, 115, 51, 51, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        );
        let mut effects = Effects::default();
        effects.observe(1, &[path, range.clone()]);
        effects.observe(2, &[Message::actor_death(1500, 1504)]);
        let visible = BTreeSet::from([1500]);
        let mut out = Vec::new();
        effects.append(3, &BTreeSet::new(), &mut out);
        assert!(out.is_empty());
        effects.append(3, &visible, &mut out);
        assert_eq!(
            out,
            [Message::known(Opcode::ApplyBuffCompact, prefix), range]
        );
        effects.observe(
            4,
            &[Message::known(
                Opcode::CancelBuff,
                [0, 0, 5, 220, 0, 0, 22, 15, 0, 0, 0, 0, 0, 0],
            )],
        );
        out.clear();
        effects.append(5, &visible, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn solo_checkpoints_keep_intrinsic_passives_across_death_but_drop_temporary_buffs() {
        // Solo c65272bb chunk 0, Tony 1521. His durability and Rise tuning
        // have the same instances throughout all fourteen checkpoints.
        let durability = Message::known(
            Opcode::ApplyBuffExtended,
            [
                0, 0, 5, 241, 0, 0, 5, 241, 188, 0, 0, 0, 8, 94, 3, 91, 0, 1, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        );
        let tuning = Message::known(
            Opcode::ApplyBuffExtended,
            [
                0, 0, 5, 241, 0, 0, 5, 241, 188, 0, 0, 0, 8, 95, 4, 37, 0, 1, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        );
        let temporary = BuffApplication::shopping_delay(1521, 2176, 15.)
            .to_message()
            .unwrap();
        let mut effects = Effects::default();
        effects.observe(0, &[durability, tuning, temporary]);
        effects.observe(1, &[Message::actor_death(1521, 1517)]);
        let mut out = Vec::new();
        effects.append(2, &BTreeSet::from([1521]), &mut out);
        let observed = out
            .iter()
            .map(|msg| {
                let Fields::BuffApplication(b) = msg.fields().unwrap() else {
                    panic!("expected effect")
                };
                assert_eq!(
                    b.extras,
                    Some(BuffExtras {
                        stacks: 1,
                        words: [0; 4]
                    })
                );
                (b.prefix.definition, b.prefix.instance)
            })
            .collect::<Vec<_>>();
        assert_eq!(observed, [(859, 2142), (1061, 2143)]);
    }

    #[test]
    fn map_sourced_effects_survive_seeking_to_a_visible_target() {
        let mut prefix = BuffPrefix::timed_self(
            2013,
            6542,
            halcyon_protocol::BuffDefinition::TurretDamageReduction5v5,
            300.,
        );
        prefix.source = u32::MAX;
        let application = BuffApplication {
            prefix,
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        let mut effects = Effects::default();
        effects.observe(0, &[application]);
        let mut out = Vec::new();
        effects.append(10 * TICK_HZ, &BTreeSet::from([2013]), &mut out);
        assert!(
            matches!(out.as_slice(), [message] if matches!(message.fields(), Ok(Fields::BuffApplication(buff)) if buff.prefix.source == u32::MAX && buff.prefix.duration() == 290.))
        );
        out.clear();
        effects.append(10 * TICK_HZ, &BTreeSet::new(), &mut out);
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn keyframe_keeps_own_hero_visibility_and_native_minion_and_camp_profiles() {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: vec![Uuid::new_v4()],
                teams: vec![0],
                mode: "solo".into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world.use_sovereigns_rise_5v5(None).unwrap();

        room.world.tick = 19 * TICK_HZ - 1;
        room.world.step();
        room.world.tick = halcyon_sim::map_5v5::CAMP_SPAWN_TICK - 1;
        room.world.step();
        let hero = room.world.entities.view(0);
        let viewer = hero.team;
        let home = hero.position();
        let hero_wire = u32::from(messages::wire_id(hero.id));
        let (minion, minion_side) = room
            .world
            .entities
            .iter_views()
            .enumerate()
            .find_map(|(i, actor)| {
                (actor.kind == Kind::Minion && actor.team == viewer && actor.solo_side() == -1)
                    .then_some((i, actor.solo_side()))
            })
            .expect("friendly side-lane minion");
        let camp = room
            .world
            .entities
            .iter()
            .position(|actor| actor.kind == Kind::Neutral)
            .expect("5v5 camp unit");
        room.world.entities.set_position(camp, home);
        let mut visibility = room.world.entities.visibility_state(0);
        visibility.stealthed = true;
        room.world.entities.set_visibility_state(0, visibility);

        let actor_wire = |index| u32::from(messages::wire_id(room.world.entities[index].id));
        let (minion_wire, camp_wire) = (actor_wire(minion), actor_wire(camp));
        let declarations = [
            EntitySpawnBody::new(0, 0, minion_wire, 52, viewer + 1).encode(),
            EntitySpawnBody::new(0, 0, camp_wire, 53, 0).encode(),
        ];
        room.scene_views[0].declarations(&declarations);
        let snapshot = Snapshot::capture(&room, 0, room.world.tick);
        let mut rows: Vec<_> = snapshot
            .actors
            .iter()
            .filter(|message| message.is(Opcode::ModifyVisibility))
            .filter_map(|message| ModifyVisibilityBody::read_body(&message.body).ok())
            .filter(|row| row.actor == hero_wire)
            .collect();
        rows.sort_unstable_by_key(|row| row.index == viewer + 1);
        let state = VISIBILITY_BIT_NORMAL | VISIBILITY_BIT_STEALTH;
        assert_eq!(
            rows,
            [
                ModifyVisibilityBody {
                    actor: hero_wire,
                    index: 2 - viewer,
                    state,
                    masks: [MASK_HIDDEN, 0]
                },
                ModifyVisibilityBody {
                    actor: hero_wire,
                    index: viewer + 1,
                    state,
                    masks: [MASK_FULL, 0]
                },
            ]
        );

        let spawn = |wire| {
            snapshot
                .actors
                .iter()
                .filter(|message| message.is(Opcode::EntitySpawn))
                .filter_map(|message| EntitySpawnBody::read_body(&message.body).ok())
                .find(|body| body.actor == wire)
                .expect("dynamic declaration in keyframe")
        };
        let lane = spawn(minion_wire);
        assert_eq!(lane.lane_index, (3 * viewer as i8 + 1 + minion_side) as u8);
        assert_eq!(lane.skin, EntitySpawnBody::MINION_SKIN);
        assert_eq!(lane.slot, 52);
        let camp = spawn(camp_wire);
        assert_eq!(camp.lane_index, EntitySpawnBody::NO_LANE_INDEX);
        assert_eq!(camp.skin, EntitySpawnBody::JUNGLE_MINION_SKIN);
        assert_eq!(camp.slot, 53);
    }

    #[test]
    fn shopping_delay_keyframe_decrements_remaining_seconds_and_drops_after_expiry() {
        let mut effects = Effects::default();
        let initial = BuffApplication::shopping_delay(1500, 2250, 15.0)
            .to_message()
            .expect("shopping delay message");
        effects.observe(0, &[initial]);

        let visible: BTreeSet<u32> = [1500].into_iter().collect();
        let mut at_10s = Vec::new();
        effects.append(10 * halcyon_sim::TICK_HZ, &visible, &mut at_10s);
        assert_eq!(at_10s.len(), 1);
        let Fields::BuffApplication(buff) = at_10s[0].fields().unwrap() else {
            panic!("expected extended BuffApplication");
        };
        assert_eq!(
            buff.prefix.definition,
            halcyon_protocol::BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw()
        );
        assert_eq!(
            buff.prefix.duration_bits,
            BuffApplication::INFINITE_DURATION_BITS
        );
        let remaining = f32::from_bits(buff.extras.expect("shopping delay extras").words[0]);
        assert!(
            (remaining - 5.0).abs() < 1e-3,
            "t=10.0s keyframe must store 5.0s remaining, got {remaining}"
        );

        let mut at_15s = Vec::new();
        effects.append(15 * halcyon_sim::TICK_HZ, &visible, &mut at_15s);
        assert!(
            at_15s.is_empty(),
            "expired ShoppingDelay must be omitted at t=15.0s"
        );
    }
}
