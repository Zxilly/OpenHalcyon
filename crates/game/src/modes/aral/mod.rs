pub(crate) mod announcements;
pub(crate) mod attack_items;
pub(crate) mod bonesaw;
pub(crate) mod death;
#[cfg(test)]
pub(crate) mod fixtures;
pub(crate) mod guard;
pub(crate) mod inventory;
pub(crate) mod item_actions;
pub(crate) mod item_debuffs;
pub(crate) mod shop;
pub(crate) mod spawn;
pub(crate) mod spin_up;
pub(crate) mod stun;

use crate::abilities::cooldowns as native_cooldown;
use crate::modes::scene;
use crate::replication::{Batch, messages, structure_effects};
use crate::room::authorize_talent_level;
use crate::transport;
use crate::{Message, Room, RoomPhase};

pub(crate) use halcyon_data::LEGACY_ARAL_SEATS as SEATS;
pub(crate) const DRAFT_SECONDS: f32 = 20.;
const MODE: &str = halcyon_protocol::ce::NativeMode::Aral.asset();

/// A hero's last bolt or lingering ability can hit a structure after
/// their death takes it out of sight. Preserve those hits in the same
/// seats that witnessed the launch or own the lingering effect.
pub(crate) fn finish_structure_shots(
    room: &Room,
    events: &[halcyon_sim::Event],
    frames: &mut [crate::replication::SeatTickFrame],
) {
    use halcyon_sim::{CombatEvent, Event, ProjectileId};
    // Compare only with the original projection. Two bolts in this
    // batch can hit the same structure for the same amount.
    let mut projected = [None; SEATS];
    for event in events {
        let Event::Combat(CombatEvent::Damage {
            source,
            target,
            projectile,
            presentation: Some(hit),
            ..
        }) = *event
        else {
            continue;
        };
        let Some(shooter) = room.world.entities.gameplay_index(source) else {
            continue;
        };
        if !messages::is_structure(&room.world, target)
            || room.world.entities.hp(shooter) > 0.
            || hit.source_kind != Some(halcyon_sim::Kind::Hero)
        {
            continue;
        }
        for (seat, (view, frame)) in room.scene_views.iter().zip(&mut *frames).enumerate() {
            let Some(peer) = room.seats[seat].gameplay_peer() else {
                continue;
            };
            let team = room.world.entities[seat].team;
            let witnessed = match projectile {
                Some(shot @ ProjectileId::Hero(_))
                    if hit.basic_projectile_release_tick.is_some() =>
                {
                    view.saw_projectile(shot, peer.generation)
                }
                // Goop and Fan the Flames keep ticking after Skaarf dies.
                // Never reveal an enemy caster through a hidden structure.
                None if hit.origin == halcyon_sim::DamageOrigin::Ability => {
                    room.world.entities[shooter].team == team
                }
                _ => false,
            };
            let sight = &room.visible[usize::from(team)];
            if view.knows(target)
                && witnessed
                && !sight.contains(&source)
                && !sight.contains(&target)
            {
                // The ordinary projector retains prior sight when either
                // actor dies this tick. Both can be absent from current
                // sight even when it already sent the full impact.
                let batch = &mut frame.phase4_impacts_health;
                let end = *projected[seat].get_or_insert(batch.len());
                let pair = (
                    u32::from(messages::wire_id(source)),
                    u32::from(messages::wire_id(target)),
                );
                if batch[..end].iter().any(|m| {
                    m.is(crate::Opcode::HealthImpact)
                        && halcyon_protocol::ImpactBody::read_body(&m.body)
                            .is_ok_and(|h| (h.source, h.target) == pair && h.operand < 0.)
                }) {
                    continue;
                }
                messages::append_combat(batch, &room.world, event, |id| {
                    id == source || id == target
                });
            }
        }
    }
}

#[tokio::test]
async fn lingering_structure_damage_follows_the_dead_casters_team_once() {
    use halcyon_sim::{CombatEvent, DamageOrigin, DamagePresentation, DamageSchool, Kind};
    crate::abilities::aral_input_tests::aral(halcyon_data::EntityTemplate::Skaarf, |room, _| {
        let tower = room
            .world
            .entities
            .iter_views()
            .find(|actor| actor.kind == Kind::Tower && actor.team == 1)
            .unwrap();
        let target = tower.id;
        let declaration = spawn::structure(&room.world, tower).unwrap();
        room.scene_views[0].declarations(&[declaration]);
        room.visible[0].clear();
        room.world.entities.set_hp(0, 0.);
        let enemy = room
            .world
            .entities
            .iter()
            .take(SEATS)
            .position(|hero| hero.team == 1)
            .unwrap();
        room.world.entities.set_hp(enemy, 0.);
        for (source, expected) in [(1, 1), (room.world.entities[enemy].id, 0)] {
            let event = CombatEvent::Damage {
                source,
                target,
                amount: 22.,
                hp: 900.,
                projectile: None,
                effect: halcyon_sim::ImpactEffect::Standard,
                presentation: Some(DamagePresentation {
                    origin: DamageOrigin::Ability,
                    school: DamageSchool::Crystal,
                    source_kind: Some(Kind::Hero),
                    basic_projectile_release_tick: None,
                    critical: false,
                    unclamped_hp_damage: 22.,
                    absorbed: 0.,
                    shield_before: Default::default(),
                    shield_after: Default::default(),
                }),
            }
            .into();
            let mut frames = [crate::replication::SeatTickFrame::default()];
            for _ in 0..2 {
                finish_structure_shots(room, std::slice::from_ref(&event), &mut frames);
                assert_eq!(frames[0].phase4_impacts_health.len(), expected);
            }
        }
    });
}

#[tokio::test]
async fn last_crystal_shot_follows_the_launch_across_loss_of_sight() {
    use halcyon_sim::{
        CombatEvent, DamageOrigin, DamagePresentation, DamageSchool, Kind, ProjectileId,
    };
    crate::abilities::aral_input_tests::aral(halcyon_data::EntityTemplate::Caine, |room, _| {
        let index = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Crystal && e.team == 1)
            .unwrap();
        let crystal = room.world.entities.view(index);
        let target = crystal.id;
        let declaration = spawn::structure(&room.world, crystal).unwrap();
        room.scene_views[0].declarations(&[declaration]);
        room.world.entities.set_hp(0, 0.);
        room.visible[0].remove(&1);
        let shot = ProjectileId::Hero(73);
        let event = CombatEvent::Damage {
            source: 1,
            target,
            amount: 399.,
            hp: 1000.,
            projectile: Some(shot),
            effect: halcyon_sim::ImpactEffect::Standard,
            presentation: Some(DamagePresentation {
                origin: DamageOrigin::BasicAttack,
                school: DamageSchool::Weapon,
                source_kind: Some(Kind::Hero),
                basic_projectile_release_tick: Some(room.world.tick - 10),
                critical: false,
                unclamped_hp_damage: 399.,
                absorbed: 0.,
                shield_before: Default::default(),
                shield_after: Default::default(),
            }),
        }
        .into();
        let generation = room.seats[0].gameplay_peer().unwrap().generation;
        for (seen, visible, expected) in [
            (generation - 1, false, 0),
            (generation, true, 0),
            (generation, false, 1),
        ] {
            room.scene_views[0].remember_projectile(shot, seen);
            room.visible[0].clear();
            if visible {
                room.visible[0].insert(target);
            }
            let mut frames = [crate::replication::SeatTickFrame::default()];
            finish_structure_shots(room, std::slice::from_ref(&event), &mut frames);
            // A lethal contact may already be in the frame even when
            // the post-step sight set contains neither actor.
            finish_structure_shots(room, std::slice::from_ref(&event), &mut frames);
            let impacts = &frames[0].phase4_impacts_health;
            assert_eq!(impacts.len(), expected);
            if let Some(message) = impacts.first() {
                let hit = halcyon_protocol::ImpactBody::read_body(&message.body).unwrap();
                assert_eq!(
                    (hit.source, hit.target, hit.operand),
                    (1500, messages::wire_id(target).into(), -399.)
                );
            }
        }
    });
}

/// The contact projector restarts Boomstick on an ordinary muzzle release.
/// Retire the previous timer on exactly the seats which received it. When
/// the ready override wins, it replaces the timer without a timeout callback.
pub(crate) fn retire_boomstick_timer(
    room: &mut Room,
    frames: &mut [crate::replication::SeatTickFrame],
) {
    use halcyon_data::{EntityTemplate, hero_basic_attack_profile};
    use halcyon_protocol::{
        BuffChange, BuffDefinition, BuffMutation, Fields, Opcode, ProjectileAction,
    };
    let legacy = room.legacy_aral();
    for (index, hero) in room
        .world
        .entities
        .iter()
        .take(room.seats.len())
        .enumerate()
    {
        if hero.type_id != EntityTemplate::Gwen.as_raw() || room.world.entities.hp(index) <= 0. {
            continue;
        }
        let timer = scene::spawn_stage::periodic_instance(BuffDefinition::GwenPerkTimer, hero.id);
        let actor = u32::from(messages::wire_id(hero.id));
        let ready = room.world.gwen_boomstick_ready(hero.id);
        let projectile = hero_basic_attack_profile(EntityTemplate::Gwen)
            .and_then(|profile| profile.projectile)
            .expect("Gwen ranged attack");
        for (view, frame) in room.scene_views.iter_mut().zip(&mut *frames) {
            let Some(slot) = view.slot(hero.id) else {
                continue;
            };
            let Some(sent) = view.mirror.get_mut(hero.id) else {
                continue;
            };
            let Some(&end) = sent.active_buffs.get(&timer) else {
                continue;
            };
            let replaces = [
                &frame.phase1_declare_aoi,
                &frame.phase2_movement,
                &frame.phase3_cast_launch,
                &frame.phase4_impacts_health,
                &frame.phase5_cleanup_clock,
            ].into_iter().flatten().any(|m| {
                // In modern modes the projectile already carries a fresh
                // recharge. attack_markers binds it to the periodic slot
                // during flush, after the seat's replacement decisions.
                if m.is(Opcode::ApplyBuffCompact)
                    && let Ok(Fields::BuffApplication(b)) = m.fields()
                    && b.prefix.target == actor
                {
                    return b.prefix.definition == BuffDefinition::GwenPerkReady.as_raw()
                        || (!legacy && b.prefix.definition == BuffDefinition::GwenPerkTimer.as_raw());
                }
                legacy && !ready && m.is(Opcode::FireProjectile)
                    && matches!(m.fields(), Ok(Fields::Projectile(ProjectileAction::FireTracked(shot)))
                        if shot.slots[0] == slot && shot.operand == projectile.operand)
            });
            if replaces || (ready && sent.visible) {
                sent.active_buffs.remove(&timer);
                if end > room.world.tick {
                    frame.phase1_declare_aoi.push(
                        BuffMutation {
                            target: actor,
                            instance: timer,
                            change: BuffChange::Cancel,
                            padding: &[0; 6],
                        }
                        .to_message()
                        .expect("cancel previous Boomstick timer"),
                    );
                }
            }
        }
    }
}

/// The level belongs to the reserved seat and selected hero. The client supplies only a slot.
pub(crate) fn talent_response(
    room: &mut Room,
    seat: usize,
    channel: usize,
    selection: halcyon_protocol::TalentSelection,
) -> Batch {
    use halcyon_protocol::EquippedTalent;
    let session = &room.seats[seat];
    if !room.legacy_aral()
        || channel != 0
        || session.peers[0].is_none()
        || !session.world_actor_written
        || !session.preamble.confirmed()
        || room.phase != RoomPhase::Running
    {
        return Vec::new();
    }
    let hero = room.world.entities.view(seat);
    let Some(level) = authorize_talent_level(room, seat, hero.type_id, selection) else {
        return Vec::new();
    };
    let actor = hero.id;
    let hero_type_id = hero.type_id;
    // Always resolve the same hero and slot as the 03F3 picker, including
    // private inventory grants. The room has already authorized the level.
    if let Some(data) = room.data.as_deref() {
        let resolved = selection
            .slot()
            .and_then(|slot| halcyon_sim::World::hero_talent_id(hero_type_id, slot, Some(data)))
            .zip(std::num::NonZeroU8::new(level));
        if room.world.set_named_talent(actor, resolved, data).is_err() {
            return Vec::new();
        }
    }
    let equipped = EquippedTalent {
        actor: u32::from(messages::wire_id(actor)),
        selection,
        level,
    };
    let mut batch = vec![
        selection.request(),
        equipped.message().expect("validated numeric equip"),
    ];
    let restored = std::mem::take(&mut room.seats[seat].talent_invalidated);
    if room.seats[seat].equipped_talent.replace(equipped) != Some(equipped) || restored {
        crate::room::apply_talent_wire_effects(
            room,
            seat,
            hero_type_id,
            equipped.actor,
            selection,
            level,
            &mut batch,
        );
        let tick = room.world.tick;
        if let Some(view) = room.scene_views.get_mut(seat) {
            view.mirror.observe_batch(&batch, tick);
        }
        let shared = transport::TeamBatch::new(batch.clone());
        for (i, other) in room.seats.iter().enumerate() {
            if i != seat
                && let Some(peer) = other.gameplay_peer()
            {
                if let Some(view) = room.scene_views.get_mut(i) {
                    view.mirror.observe_batch(&batch, tick);
                }
                peer.send(transport::Delivery::Team(shared.clone()));
            }
        }
        room.publish_observers(&batch);
    }
    batch
}

pub(crate) fn talent_snapshot(room: &Room) -> Vec<Message> {
    let mut out = Vec::new();
    for seat in &room.seats {
        let Some(equipped) = seat.equipped_talent else {
            continue;
        };
        if let Ok(msg) = equipped.message() {
            out.push(msg);
        }
        if seat.talent_invalidated {
            let actor = equipped.actor;
            out.push(halcyon_protocol::InvalidateTalentBody { actor }.encode());
        }
        if let Some((instance, def_id, level)) = seat.active_talent_buff
            && let Ok(msg) = halcyon_protocol::BuffApplication::talent_extended(
                equipped.actor,
                instance,
                def_id,
                level,
            )
            .to_message()
        {
            out.push(msg);
        }
        for change in &seat.active_talent_stat_deltas {
            out.push(change.message());
        }
    }
    out
}

pub(crate) fn roster(room: &Room, remaining: f32, private: bool) -> Message {
    use halcyon_protocol::DraftRosterBody;
    let slots = std::array::from_fn(|index| {
        messages::draft_slot_entry(
            &room.world,
            &room.players,
            &room.picks,
            index,
            messages::DraftRosterKind::Aral { private },
        )
    });
    DraftRosterBody::aral(remaining.clamp(0., DRAFT_SECONDS), DRAFT_SECONDS, slots).encode_aral()
}

pub(crate) fn setup(room: &Room, seat: usize, remaining: f32) -> Batch {
    let settings = messages::draft_three_settings(
        seat,
        &room.queue,
        room.world.entities[seat].team + 1,
        room.difficulty,
    );
    let mut batch = vec![settings];
    batch.extend(draft_catalog(room, remaining));
    batch
}

pub(crate) fn draft_catalog(room: &Room, remaining: f32) -> Batch {
    use halcyon_protocol::{DraftCatalogEntryBody, DraftModeAnnouncementBody, FixedAscii};
    let mut batch = Vec::with_capacity(room.catalog.len() + 2);
    batch.push(DraftModeAnnouncementBody::new(3, MODE).encode());
    batch.extend(room.catalog.iter().map(|entry| {
        DraftCatalogEntryBody {
            name: FixedAscii(*entry),
        }
        .encode()
    }));
    batch.push(roster(room, remaining, false));
    batch
}

pub(crate) fn reroll(room: &mut Room, seat: usize) -> Batch {
    if !room.free_aral_reroll
        || !room.legacy_aral()
        || room.phase != crate::RoomPhase::HeroSelect
        || room.aral_remaining() <= 0.
        || room.seats[seat].peers[0].is_none()
        || room.seats[seat].locked
        || room.seats[seat].used_aral_reroll
    {
        return Vec::new();
    }
    let Some(data) = &room.data else {
        return Vec::new();
    };
    let candidates = data.hero_names.len();
    if candidates < 2 {
        return Vec::new();
    }
    let template = room.world.entities[seat].type_id;
    // Room identity is the match seed. This rotates its bits by seat so
    // retries and connection changes cannot rerandomize a draft.
    let seed = room.id.as_u128().rotate_right(7 * seat as u32);
    let start = (seed % candidates as u128) as usize;
    let Some(next) = data
        .hero_names
        .iter()
        .cycle()
        .skip(start)
        .take(candidates)
        .find(|name| {
            data.type_id(name).is_some_and(|id| id != template)
                && room.world.select_hero(seat, name, data).is_ok()
        })
    else {
        return Vec::new();
    };
    let skin = data
        .indexed_skin(next, None)
        .unwrap_or_else(|| halcyon_data::skins::default_skin_hash(next));
    room.picks[seat].name.clone_from(next);
    room.picks[seat].skin = skin;
    room.seats[seat].used_aral_reroll = true;
    let echo = Message::known(crate::Opcode::DraftRerollHero, [0]);
    let roster = room.roster_with_echo(Some(seat), Some(&echo));
    vec![
        roster,
        echo,
        halcyon_protocol::DraftAction::SelectSkin {
            skin_id: skin,
            flags: 0,
        }
        .encode(),
    ]
}

pub(crate) fn refresh(room: &mut Room, seat: usize) -> Batch {
    let mut batch = draft_catalog(room, room.aral_remaining());
    if !room.seats[seat].draft_sync_sent {
        // The first refresh of all eight recorded ARAL connections sent this reroll state
        // (verified at 0xad4250): cost=1 (+0), limit=5 (+4), used=0 (+8),
        // allow_override=1 (+76), balance=3 (+77), locked=0 (+81).
        batch.push(halcyon_protocol::AralRerollStateBody::new(1, 5, 0, 1, 3, 0).encode());
        batch.push(roster(room, room.aral_remaining(), false));
        room.seats[seat].draft_sync_sent = true;
    }
    batch
}

/// 8033dd36 #1727..1740 and six other original starts. Each hero
/// finishes its own reset or initial reload before the next actor.
pub(crate) fn match_started(world: &mut halcyon_sim::World, out: &mut Batch) {
    use halcyon_data::EntityTemplate as Hero;
    use halcyon_protocol::{AttributeChange, BuffDefinition as Buff};
    use scene::hero_passives::controller_stack;
    if world.tick != 0 || !world.is_aral_lane() {
        return;
    }
    for index in (0..world.entities.len().min(SEATS)).rev() {
        let hero = &world.entities[index];
        if hero.kind != halcyon_sim::Kind::Hero {
            continue;
        }
        let id = hero.id;
        match Hero::from_raw(hero.type_id) {
            Some(Hero::Amael) => out.push(scene::hero_passives::meter_update(id, 0)),
            Some(Hero::Kinetic) => {
                out.push(controller_stack(id, Buff::KineticBasicAttackMiniControl, 0))
            }
            Some(Hero::Shin) => out.push(controller_stack(id, Buff::ShinSetFlameMeter, 0)),
            Some(Hero::Baptiste) => out.push(controller_stack(id, Buff::BaptistePerkSoulStacks, 0)),
            Some(Hero::Saw) => spin_up::reset(id, out),
            Some(Hero::Caine) => {
                if let Some(change) = world.start_aral_caine(id) {
                    crate::replication::caine::append(out, id, change);
                }
            }
            _ => {}
        }
        out.push(AttributeChange::aral_start(u32::from(messages::wire_id(id))).message());
    }
}

pub(crate) fn opening(room: &mut Room, seat: usize, team: Option<u8>) -> Batch {
    let mut batch: Batch = Vec::new();
    let initial = room.world.tick == 0 && team.is_none();
    batch.push(messages::scene_mode_at(&room.queue, 0, room.world.tick));
    batch.extend(scene::players(room));
    batch.push(messages::world_clock(room.world.tick));
    let mut map_objects: Vec<_> = spawn::scenery().collect();
    // A running client can request its first snapshot before tick one.
    if room.world.tick == 0 && room.legacy_aral() {
        room.ability_wire.seed_boomstick(&room.world);
    }
    let mut heroes = Vec::with_capacity(SEATS);
    let mut lane_minions = Vec::new();
    let mut statuses = crate::replication::mirror::StatusSnapshot::default();
    for (index, actor) in room.world.entities.iter_views().enumerate() {
        let visible = team.is_none_or(|side| room.world.visible_index(side, index));
        if !initial && actor.kind == halcyon_sim::Kind::Hero {
            let hidden = team.is_some_and(|side| side != actor.team && !visible);
            if let Some(hero) = spawn::roster_hero(room, actor, hidden) {
                heroes.push((index, actor, hero.encode(), visible));
            }
            continue;
        }
        if !initial
            && matches!(
                actor.kind,
                halcyon_sim::Kind::Tower | halcyon_sim::Kind::Crystal
            )
        {
            if let Some(declaration) = spawn::structure(&room.world, actor) {
                map_objects.push(declaration);
                if visible && actor.hp() > 0. {
                    statuses.declare(actor.id);
                }
            }
            continue;
        }
        if actor.hp() <= 0.0 || !visible {
            continue;
        }
        if let Some(declaration) = room.aral_slots.declaration(
            &room.world,
            actor,
            &room.picks,
            room.data.as_deref(),
            team.unwrap_or(actor.team),
            false,
        ) {
            match actor.kind {
                halcyon_sim::Kind::Hero => {
                    heroes.push((
                        index,
                        actor,
                        crate::room::populate_hero_spawn(room, actor, declaration),
                        visible,
                    ));
                }
                halcyon_sim::Kind::Minion => {
                    if !initial {
                        statuses.declare(actor.id);
                    }
                    lane_minions.push(declaration);
                }
                _ => map_objects.push(declaration),
            }
        }
    }
    // The native scene visits the six hero slots in descending order,
    // with each 03F3 immediately followed by its 048A declarations.
    for (index, actor, declaration, visible) in heroes.into_iter().rev() {
        if initial {
            batch.push(inventory::defer_starters(actor, declaration));
            native_cooldown::opening(&mut batch, &actor, halcyon_protocol::ce::NativeMode::Aral);
        } else {
            batch.push(declaration);
        }
        let target = if visible {
            messages::HeroSnapshot::Client(None)
        } else {
            messages::HeroSnapshot::MaskedAralClient
        };
        messages::append_hero_snapshot_for(&mut batch, &room.world, actor, target);
        if actor.hp() <= 0.0 {
            statuses.declare_dead_hero(actor.id);
            messages::append_dead_hero_reconnect_state(&mut batch, &room.world, actor.id);
            continue;
        }
        if !visible {
            continue;
        }
        if let Some(viewer) = team {
            let special = crate::replication::append_special_hero_visibility(
                &mut batch,
                &room.world,
                index,
                actor,
                viewer,
            );
            if actor.team != viewer && !special {
                batch.push(crate::replication::actor_visibility_message(
                    actor.id, viewer, true,
                ));
            }
        }
        if !initial {
            statuses.declare(actor.id);
        }
        crate::abilities::hero_wire::rona_whirlwind_opening_from_state(
            &room.world,
            &room.ability_wire,
            actor.id,
            &mut batch,
        );
    }
    let spawn_slot = |message: &Message| {
        halcyon_protocol::EntitySpawnBody::read_body(&message.body).map_or(0, |body| body.slot)
    };
    map_objects.sort_unstable_by_key(|m| std::cmp::Reverse(spawn_slot(m)));
    let slots = map_objects
        .iter()
        .filter_map(|message| 1_u16.checked_shl(u32::from(spawn_slot(message))))
        .fold(0, |map, mask| map | mask);
    batch.extend(map_objects);
    if room.legacy_aral() {
        shop::opening(room, seat, initial, &mut batch);
        if initial {
            room.ability_wire.append_boomstick_overrides(&mut batch);
        }
    }
    batch.extend(lane_minions);
    statuses.append(&room.world, &room.ability_wire, &mut batch);
    // Every fresh scene needs the permanent attachments. Only the guard
    // count depends on which prerequisites the receiver can still see.
    for slot in (0..16).rev().filter(|slot| slots & (1 << slot) != 0) {
        if let Some(group) = structure_effects::Opening::aral(slot) {
            batch.extend(group.messages());
        }
        batch.extend(if initial {
            guard::opening(slot)
        } else {
            guard::restore(&room.world, team, slot)
        });
    }
    if initial {
        batch.extend(scene::mode_variables::Opening::Aral.messages());
    }
    batch.extend(room.recommended_paths(team));
    batch.extend(talent_snapshot(room));
    if let Some(team) = team {
        batch.extend(room.surrender_snapshot(team));
    }
    batch
}

#[cfg(test)]
mod reroll_tests;
#[cfg(test)]
mod shop_tests;
#[cfg(test)]
mod tests;
/// Continue the remaining slide from the public reveal point. A leap
/// already in flight must not restart its vertical bounce on sight gain.
pub(crate) fn resume_visible_dashes(
    room: &mut Room,
    frames: &mut [crate::replication::SeatTickFrame],
) {
    use halcyon_protocol::{BuffDefinition, Fields, Opcode, PositionBody};
    use halcyon_sim::Position;
    let tick = room.world.tick;
    for (index, hero) in room.world.entities.iter().take(SEATS).enumerate() {
        let Some((point, motion, kind)) = room
            .scene_views
            .get(index)
            .and_then(|view| view.mirror.get(hero.id))
            .and_then(|sent| sent.sight_entry_motion(tick))
        else {
            continue;
        };
        if motion.speed <= 0. {
            continue;
        }
        let dest = Position {
            x: motion.destination[0],
            y: motion.destination[2],
        };
        for (view, frame) in room.scene_views.iter_mut().zip(&mut *frames) {
            // A stun must correct the victim at the current point of the
            // leap. Continue the horizontal leg after the controller sweep
            // so the next correction does not snap straight to the landing.
            let impacts = &mut frame.phase4_impacts_health;
            if kind == halcyon_sim::ForcedMoveKind::Bounce
                && view.mirror.get(hero.id).is_some_and(|sent| {
                    sent.visible && sent.sight_entry_motion(tick) == Some((point, motion, kind))
                })
                && !impacts.iter().any(|m| m.forced_move().is_some_and(|f| f.actor == motion.actor))
                && let Some(at) = impacts.windows(3).position(|group| {
                    group[0].is(Opcode::ApplyBuffCompact)
                        && matches!(group[0].fields(), Ok(Fields::BuffApplication(b))
                            if b.prefix.target == motion.actor && b.prefix.definition == BuffDefinition::Stunned.as_raw())
                        && group[1].is(Opcode::MoveToCorrection)
                        && PositionBody::read_body(&group[1].body).is_ok_and(|p|
                            p.actor == motion.actor && (p.x, p.y) == (point.x, point.y))
                        && group[2].is(Opcode::CancelAbility)
                })
            {
                let end = at + 2 + impacts[at + 2..].iter()
                    .take_while(|m| m.is(Opcode::CancelAbility)).count();
                view.mirror.mark_forced_move(
                    hero.id, kind, point, dest, motion.speed,
                    (point.x - dest.x).hypot(point.y - dest.y) / motion.speed, tick,
                );
                impacts.insert(end, motion.encode_padded());
                continue;
            }
            if view.mirror.in_forced_move(hero.id, tick)
                || !view.mirror.get(hero.id).is_some_and(|a| a.visible)
            {
                continue;
            }
            let Some(anchor) = frame.phase1_declare_aoi.iter().find_map(|m| {
                m.is(crate::Opcode::MoveToCorrection)
                    .then(|| PositionBody::read_body(&m.body).ok())
                    .flatten()
                    .filter(|p| p.actor == motion.actor)
            }) else {
                continue;
            };
            let origin = Position {
                x: anchor.x,
                y: anchor.y,
            };
            if (origin.x - point.x).hypot(origin.y - point.y)
                > motion.speed / halcyon_sim::TICK_HZ as f32
                || origin == dest
                || frame
                    .phase2_movement
                    .iter()
                    .any(|m| m.forced_move().is_some_and(|f| f.actor == motion.actor))
            {
                continue;
            }
            view.mirror.mark_forced_move(
                hero.id,
                kind,
                origin,
                dest,
                motion.speed,
                (origin.x - dest.x).hypot(origin.y - dest.y) / motion.speed,
                tick,
            );
            frame.phase2_movement.insert(0, motion.encode_padded());
        }
    }
}

#[tokio::test]
async fn sight_entry_continues_jump_jets_without_replaying_the_bounce_or_a_knockback() {
    use crate::replication::SeatTickFrame;
    use halcyon_data::EntityTemplate;
    use halcyon_protocol::{ForcedMove, ForcedMoveMode, HeroSpawnBody};
    use halcyon_sim::{ForcedMoveKind, Position};

    for kind in [ForcedMoveKind::Knockback, ForcedMoveKind::Bounce] {
        crate::abilities::aral_input_tests::aral(EntityTemplate::Baron, |room, _| {
            let slide = ForcedMove {
                actor: 1500,
                speed: 13.,
                destination: [6.5, 0.037, 0.],
                mode: ForcedMoveMode::Knockback,
            };
            let mut spawn =
                HeroSpawnBody::new(EntityTemplate::Baron.as_raw().into(), 0, 1500, 1, 16);
            spawn.hp = 100.;
            for view in &mut room.scene_views[..2] {
                view.mirror.observe_declaration(&spawn.encode(), 10, true);
            }
            let owner = &mut room.scene_views[0].mirror;
            owner.mark_forced_move(
                1,
                kind,
                Position::default(),
                Position { x: 6.5, y: 0. },
                13.,
                0.5,
                10,
            );
            owner.observe_flush(&[slide.encode_padded()], 10);
            room.world.tick = 12;
            let mut frames = [SeatTickFrame::default(), SeatTickFrame::default()];
            let stun = crate::abilities::hero_wire::packets::apply_buff(
                1500,
                1502,
                9040,
                halcyon_protocol::BuffDefinition::Stunned,
                1.,
            )
            .unwrap();
            let cancel = halcyon_protocol::CancelAbilityBody {
                actor: 1500,
                reference: 0,
                cancel_shared: 0,
                is_item: 0,
            }
            .encode_padded();
            let point = owner.get(1).unwrap().slide_position(12).unwrap();
            let group = vec![stun, Message::position(1500, point.x, point.y), cancel];
            frames[0].phase4_impacts_health.clone_from(&group);
            frames[1]
                .phase1_declare_aoi
                .push(Message::position(1500, 1.3, 0.));
            resume_visible_dashes(room, &mut frames);
            resume_visible_dashes(room, &mut frames);
            assert!(frames[0].phase2_movement.is_empty());
            let mut expected = group;
            if kind == ForcedMoveKind::Bounce {
                expected.push(slide.encode_padded());
            }
            assert_eq!(frames[0].phase4_impacts_health, expected);
            if kind == ForcedMoveKind::Bounce {
                assert_eq!(frames[1].phase2_movement, [slide.encode_padded()]);
                let mirror = &mut room.scene_views[1].mirror;
                mirror.observe_flush(&frames[1].phase2_movement, 12);
                assert!(
                    mirror
                        .get(1)
                        .unwrap()
                        .leap_covers(14, Position { x: 2.6, y: 0. })
                );
                assert!(!mirror.in_forced_move(1, 20));
            } else {
                assert!(frames[1].phase2_movement.is_empty());
            }
        });
    }
}
