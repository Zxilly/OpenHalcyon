//! ARAL sequences spanning the movement, combat and ability projectors.
//! Work only on packets already addressed to this viewer.
use super::wire_id;
use crate::Room;
use crate::replication::{Batch, attack_reveal_buff_message, buff_grant_key, npc_attack};
use halcyon_data::{
    CombatChildTemplate, EntityTemplate, GWEN_BOOMSTICK_PROJECTILE, hero_basic_attack_profile,
};
use halcyon_protocol::{
    ActorResource, AttributeChange, BuffApplication, BuffChange, BuffDefinition as Def, BuffExtras,
    BuffMutation, BuffPrefix, ClearAbilityOverrideBody, EntitySpawnBody, Fields, ImpactBody,
    Message, Opcode, PlayPointAbilityBody, ProjectileAction, ResourceChange,
};
use halcyon_sim::NativeItemStat;

// 8033dd36 #6019..24: each victim receives its Star Hit immediately
// after its own impact, even when the same pulse catches a whole wave.
fn order_star_hits(actor: u32, batch: &mut [Message]) {
    for i in 0..batch.len() {
        let Some((target, source, definition)) = buff_grant_key(&batch[i]) else {
            continue;
        };
        if source == actor
            && definition == Def::CelesteStarHit.as_raw()
            && let Some(hit) = batch[..i].iter().rposition(|m| {
                m.is(Opcode::HealthImpact)
                    && ImpactBody::read_body(&m.body)
                        .is_ok_and(|h| h.source == actor && h.target == target && h.operand < 0.)
            })
        {
            batch[hit + 1..=i].rotate_right(1);
        }
    }
}

// Multi-contact Arc Recursion rewards are spliced from the last impact
// backwards. A later contact's own shield delta can strand the earlier
// rewards at the end of the group. Move the residual back only across
// the matching outgoing beams, never across an incoming hit or a set.
fn order_arc_rewards(actor: u32, batch: &mut Batch) {
    let barrier = |m: &Message| {
        ResourceChange::read(m).filter(|c| {
            c.actor == actor
                && c.resource() == ActorResource::Barrier
                && c.set_mode == 0
                && c.value > 0.
        })
    };
    let Some(last) = batch
        .iter()
        .rposition(|m| grant(m, actor, Def::VaryaBBarrier))
    else {
        return;
    };
    let Some(share) = batch.get(last + 1).and_then(barrier) else {
        return;
    };
    let Some(rest) = batch.get(last + 2).and_then(barrier) else {
        return;
    };
    let mut previous = last;
    let mut anchors = Vec::new();
    while let Some(i) = batch[..previous]
        .iter()
        .rposition(|m| grant(m, actor, Def::VaryaBBarrier))
    {
        let group = &batch[i + 1..previous];
        let [beam, hit, refund] = group else { break };
        let Some((target, source, def)) = buff_grant_key(beam) else {
            break;
        };
        if source != actor
            || def != Def::VaryaBDamageBeam.as_raw()
            || !hit.is(Opcode::HealthImpact)
            || !ImpactBody::read_body(&hit.body)
                .is_ok_and(|h| h.source == actor && h.target == target && h.operand < 0.)
            || !ResourceChange::read(refund).is_some_and(|c| {
                c.actor == actor && c.resource() == ActorResource::Energy && c.value > 0.
            })
        {
            break;
        }
        anchors.push(i);
        previous = i;
    }
    if anchors.is_empty() {
        return;
    }
    // 2becf48d #16614..23: the first layer pays twice on opening.
    let extra = rest.value - share.value * anchors.len() as f32;
    if extra.abs() > 0.001 && (extra - share.value).abs() > 0.001 {
        return;
    }
    batch.remove(last + 2);
    for i in anchors {
        batch.insert(i + 1, share.message());
    }
    if extra > 0.001 {
        batch.insert(previous + 1, share.message());
    }
}

fn grant(m: &Message, actor: u32, def: Def) -> bool {
    buff_grant_key(m) == Some((actor, actor, def.as_raw()))
}

fn cancel(target: u32, instance: u32) -> Message {
    BuffMutation {
        target,
        instance,
        change: BuffChange::Cancel,
        padding: &[0; 6],
    }
    .to_message()
    .expect("fixed buff cancellation")
}

fn point(m: &Message, actor: u32) -> bool {
    m.is(Opcode::PlayPointAbility)
        && PlayPointAbilityBody::read_exact_or_padded(&m.body).is_ok_and(|p| p.actor == actor)
}

fn debit(m: &Message, actor: u32, resource: ActorResource) -> bool {
    ResourceChange::read(m)
        .is_some_and(|r| r.actor == actor && r.resource() == resource && r.value < 0.)
}

pub(crate) fn remember_skye(
    room: &Room,
    events: &[halcyon_sim::Event],
    frames: &mut [crate::replication::SeatTickFrame],
) {
    use halcyon_sim::{CombatEvent, Event, ImpactEffect};
    if !events.iter().any(|e| {
        matches!(
            e,
            Event::Combat(
                CombatEvent::BuffRemoved { .. }
                    | CombatEvent::Damage {
                        effect: ImpactEffect::SkyeBarrage {
                            lock_refresh: Some(_),
                            ..
                        },
                        ..
                    }
            )
        )
    }) {
        return;
    }
    let mut grants = Vec::new();
    room.ability_wire
        .resume_skye(room.world.tick, &|_| true, &mut grants);
    if grants.is_empty() {
        return;
    }
    let before: std::sync::Arc<[_]> = grants
        .iter()
        .filter_map(|m| match m.fields() {
            Ok(Fields::BuffApplication(b)) => Some(b.prefix),
            _ => None,
        })
        .collect();
    for frame in frames {
        frame.skye_before = Some(before.clone());
    }
}

/// A grant projected into several seats in the same flush must keep a
/// single instance, including when one seat has a private movement history.
#[derive(Default)]
pub(crate) struct Grants(std::collections::HashMap<(u32, u16), u32>);

impl Grants {
    fn instance(&mut self, room: &Room, actor: u32, def: Def) -> u32 {
        self.by_definition(room, actor, def.as_raw())
    }
    fn by_definition(&mut self, room: &Room, actor: u32, def: u16) -> u32 {
        *self
            .0
            .entry((actor, def))
            .or_insert_with(|| room.allocate_combat_buff_instance())
    }
}

pub(crate) fn finish(
    room: &Room,
    seat: usize,
    batch: &mut Batch,
    before: &[BuffPrefix],
    grants: &mut Grants,
) {
    dragon_breath(room, seat, batch, grants);
    // 8454884c #23917..24. A remote MoveTo was already delivered between
    // ticks. If stunned before taking a step, the client needs both the
    // route's origin and the interrupt's own correction.
    for index in (0..batch.len().saturating_sub(1)).rev() {
        if let Some((actor, _, definition)) = buff_grant_key(&batch[index])
            && definition == Def::Stunned.as_raw()
            && batch[index + 1].is(Opcode::MoveToCorrection)
            && let Ok(anchor) = halcyon_protocol::PositionBody::read_body(&batch[index + 1].body)
            && anchor.actor == actor
            && let Some(hero) = room
                .world
                .entities
                .iter()
                .take(room.seats.len())
                .find(|hero| u32::from(wire_id(hero.id)) == actor)
            && let Some(route) = room.scene_views[seat]
                .mirror
                .get(hero.id)
                .and_then(|m| m.active_move.as_ref())
            && route.target.is_none()
            && route.tick + 1 == room.world.tick
            && !room.scene_views[seat]
                .mirror
                .in_forced_move(hero.id, room.world.tick)
            && !batch[..index].contains(&batch[index + 1])
        {
            batch.insert(index, batch[index + 1].clone());
        }
    }
    if !batch.iter().any(|m| {
        matches!(
            m.known_opcode(),
            Some(
                Opcode::ApplyBuffExtended
                    | Opcode::PlayTargetAbility
                    | Opcode::PlayPointAbility
                    | Opcode::EntitySpawn
                    | Opcode::CancelBuff
                    | Opcode::ApplyBuffCompact
                    | Opcode::ModifyBuffStack
                    | Opcode::FireProjectile
                    | Opcode::MoveTo
                    | Opcode::MoveToCorrection
            )
        )
    }) {
        return;
    }
    for (index, hero) in room
        .world
        .entities
        .iter()
        .take(room.seats.len())
        .enumerate()
    {
        let actor = u32::from(wire_id(hero.id));
        match EntityTemplate::from_raw(hero.type_id) {
            // 8033dd36 #41959: the binary16 windup truncates 1.2 to
            // 3ccc. Use the mark deadline before half precision rounding.
            Some(EntityTemplate::Ylva) => {
                if let Some(msg) = batch
                    .iter_mut()
                    .find(|m| grant(m, actor, Def::YlvaACharging))
                    && let Ok(Fields::BuffApplication(mut app)) = msg.fields()
                    && let Some(windup) = room
                        .world
                        .active_actor_buffs(hero.id)
                        .iter()
                        .find(|buff| buff.kind == halcyon_sim::SimBuffKind::YlvaCharging)
                {
                    app.prefix.duration_bits =
                        BuffPrefix::truncated_duration_bits(windup.remaining_seconds);
                    *msg = app.to_message().expect("Ylva windup");
                }
            }
            Some(EntityTemplate::Varya) => order_arc_rewards(actor, batch),
            Some(EntityTemplate::Celeste) => order_star_hits(actor, batch),
            Some(EntityTemplate::Saw) => saw(room, seat, index, batch, grants),
            Some(EntityTemplate::Skye) => skye(room, seat, index, batch, before, grants),
            Some(EntityTemplate::Gwen) => gwen(room, seat, index, batch),
            Some(EntityTemplate::Ardan) => {
                // 8454884c #22517..22. The warning belongs to the caster
                // even though the marker is addressed to the child.
                if let Some(marker) = batch.iter().position(|m| {
                    m.is(Opcode::EntitySpawn)
                        && EntitySpawnBody::read_body(&m.body).is_ok_and(|spawn| {
                            spawn.template
                                == u32::from(
                                    CombatChildTemplate::ArdanArenaWarningIndicator.as_raw(),
                                )
                                && spawn.owner_actor() == Some(actor)
                        })
                }) && !batch[..marker]
                    .iter()
                    .any(|m| grant(m, actor, Def::Revealed))
                    && let Some(reveal) = attack_reveal_buff_message(
                        hero.id,
                        grants.instance(room, actor, Def::Revealed),
                        Def::Revealed,
                    )
                {
                    batch.insert(marker, reveal);
                }
            }
            Some(EntityTemplate::Blackfeather) => blackfeather(room, index, batch),
            Some(EntityTemplate::Skaarf) => {
                // A paid Goop deferred behind regeneration must retain
                // the cast stop between debit and play (#9542..44).
                // Require the visible caster's anchor, never a fog-only play.
                const GOOP_WINDUP_TICKS: u64 = 3;
                if let Some(cost) = batch.windows(3).position(|w| {
                    debit(&w[0], actor, ActorResource::Energy)
                        && point(&w[1], actor)
                        && w[2].is(Opcode::MoveToCorrection)
                        && halcyon_protocol::PositionBody::read_body(&w[2].body)
                            .is_ok_and(|p| p.actor == actor)
                }) && room.scene_views[seat]
                    .mirror
                    .get(hero.id)
                    .and_then(|m| m.last_stop_tick)
                    .is_some_and(|tick| room.world.tick.saturating_sub(tick) < GOOP_WINDUP_TICKS)
                {
                    let origin = room.world.entities.position(index);
                    batch.insert(
                        cost + 1,
                        crate::replication::slots::point_move::stop(&room.world, hero.id, origin),
                    );
                }
            }
            Some(EntityTemplate::Rona) if room.world.entities.ability_ranks(index)[2] == 1 => {
                // Rank one (#25545 and #25776) pays before subsequent
                // layers. The opening pair and rank two (#50957) do not.
                for i in 0..batch.len().saturating_sub(2) {
                    if batch[i]
                        .buff_stack()
                        .is_some_and(|s| s.target == actor && s.count > 2)
                        && ResourceChange::read(&batch[i + 1]).is_some_and(|r| {
                            r.actor == actor
                                && r.resource() == ActorResource::FortifiedHealth
                                && r.value > 0.
                        })
                        && debit(&batch[i + 2], actor, ActorResource::SecondaryResource)
                        && room.world.rona_whirlwind_active(hero.id)
                    {
                        batch[i..=i + 2].rotate_right(1);
                    }
                }
            }
            _ => {}
        }
    }
}

// 36d93919 #22186..22406. Refresh applications have their own IDs.
// A movement interruption retires the first grant twice, never a refresh.
fn saw(room: &Room, seat: usize, index: usize, batch: &mut Batch, grants: &mut Grants) {
    let id = room.world.entities[index].id;
    let actor = u32::from(wire_id(id));
    let view = &room.scene_views[seat];
    let first = crate::modes::scene::spawn_stage::periodic_instance(Def::SawStrafe, id);
    let live = view
        .mirror
        .get(id)
        .and_then(|a| a.active_buffs.get(&first))
        .is_some_and(|&end| end > room.world.tick);
    let Some((play, target)) = batch.iter().enumerate().find_map(|(i, m)| {
        npc_attack::actors(m).and_then(|(source, target)| (source == id).then_some((i, target)))
    }) else {
        if live
            && room
                .world
                .entities
                .walked_position(index, room.world.tick)
                .is_some()
        {
            batch.extend([cancel(actor, first), cancel(actor, first)]);
        }
        return;
    };
    let mut end = play + 1;
    while batch.get(end).is_some_and(|m| {
        (m.is(Opcode::MoveToCorrection)
            && halcyon_protocol::PositionBody::read_body(&m.body).is_ok_and(|p| p.actor == actor))
            || grant(m, actor, Def::Revealed)
            || grant(m, actor, Def::GloballyVisible)
    }) {
        end += 1;
    }
    let instance = if live {
        grants.instance(room, actor, Def::SawStrafe)
    } else {
        first
    };
    let strafe = strafe_message(id, target, instance, STRAFE_SECONDS);
    batch.insert(end, strafe);
    order_spin_up(batch, play, end, actor);
}

const STRAFE_SECONDS: f32 = 1.5;

fn strafe_message(id: u32, target: u32, instance: u32, seconds: f32) -> Message {
    let actor = u32::from(wire_id(id));
    BuffApplication {
        prefix: BuffPrefix::timed_self(actor, instance, Def::SawStrafe, seconds),
        extras: Some(BuffExtras {
            stacks: 1,
            words: [0, 0, u32::from(wire_id(target)), 0],
        }),
        suffix: &[0; 4],
    }
    .to_message()
    .expect("SAW target marker")
}

fn order_spin_up(batch: &mut [Message], play: usize, end: usize, actor: u32) {
    // Spin Up was collected with the stat changes in phase one. It is
    // part of this release, between the target marker and the muzzle.
    if let Some(i) = batch[..play]
        .iter()
        .position(|m| grant(m, actor, Def::SawHeroicPerkSpinUp) && m.is(Opcode::ApplyBuffCompact))
    {
        let mut n = 1;
        while i + n < play
            && AttributeChange::read(&batch[i + n]).is_some_and(|a| {
                a.actor == actor
                    && (a.index == NativeItemStat::AttackSpeed.wire_index()
                        || a.index == NativeItemStat::MoveSpeedFlat.wire_index())
            })
        {
            n += 1;
        }
        batch[i..=end].rotate_left(n);
    }
}

// A moving hit grants Jump Jets before either victim marker. The
// movement pass can also consume the pending grant on a route change
// while Jets are active (#39670..72, #39752..54 and #39873..75).
fn barrage(room: &Room, index: usize, batch: &mut Batch, refresh: bool, grants: &mut Grants) {
    let id = room.world.entities[index].id;
    let actor = u32::from(wire_id(id));
    let Some(start) = batch
        .iter()
        .position(|m| grant(m, actor, Def::SkyeJumpJetsPending))
    else {
        return;
    };
    let Ok(Fields::BuffApplication(pending)) = batch[start].fields() else {
        return;
    };
    let Some(pair) = batch.windows(2).position(|w| {
        w[0].is(Opcode::CancelBuff)
            && w[0]
                .buff_mutation()
                .is_some_and(|m| m.target == actor && m.instance == pending.prefix.instance)
            && grant(&w[1], actor, Def::SkyeJumpJets)
    }) else {
        return;
    };
    let Some(last) = batch[start + 1..]
        .iter()
        .position(|m| {
            buff_grant_key(m).is_some_and(|(_, source, def)| {
                source == actor && def == Def::SkyeBarrageHit.as_raw()
            })
        })
        .map(|i| i + start + 1)
    else {
        return;
    };
    if pair != start + 1 && pair <= last {
        return;
    }
    if pair > last {
        batch[start + 1..pair + 2].rotate_right(2);
    }
    if refresh && grant(&batch[start + 2], actor, Def::SkyeJumpJets) {
        let end = last + if pair > last { 2 } else { 0 };
        let Ok(Fields::BuffApplication(mut jets)) = batch[start + 2].fields() else {
            return;
        };
        jets.prefix.instance = grants.instance(room, actor, Def::SkyeJumpJets);
        let pos = room.world.entities.position(index);
        let update = [
            Message::position(wire_id(id), pos.x, pos.y),
            batch[start + 1].clone(),
            jets.to_message().expect("refreshed Jump Jets"),
        ];
        batch.splice(end + 1..end + 1, update);
    }
}

fn skye(
    room: &Room,
    seat: usize,
    index: usize,
    batch: &mut Batch,
    before: &[BuffPrefix],
    grants: &mut Grants,
) {
    let id = room.world.entities[index].id;
    let actor = u32::from(wire_id(id));
    let now = room.world.tick;
    let walking = room
        .world
        .entities
        .walked_position(index, now.saturating_sub(1));
    if room.world.skye_barrage_remaining_ticks(id).is_some() {
        let turn = room.scene_views[seat].slot(id).is_some_and(|slot| {
            batch.iter().any(|m| {
                m.is(Opcode::MoveTo)
                    && halcyon_protocol::MoveToBody::read_body(&m.body)
                        .is_ok_and(|b| b.selector == slot)
            })
        });
        barrage(
            room,
            index,
            batch,
            turn && before
                .iter()
                .any(|b| b.target == actor && b.definition == Def::SkyeJumpJets.as_raw()),
            grants,
        );
    }
    // The two-shot salvo's first launch and the dash grant precede
    // physical movement (#8611..14, #19006..9).
    if let Some(dash) = batch
        .iter()
        .position(|m| grant(m, actor, Def::SkyeSuriStrike))
        && let Some(motion) = batch[..dash]
            .iter()
            .position(|m| m.forced_move().is_some_and(|f| f.actor == actor))
    {
        batch[motion..=dash].rotate_left(1);
        if let Some(reveal) = batch[..dash]
            .iter()
            .position(|m| grant(m, actor, Def::Revealed))
        {
            if walking.is_some()
                && let Ok(Fields::BuffApplication(mut travel)) = batch[dash - 1].fields()
            {
                travel.extras = None;
                travel.suffix = &[0; 6];
                batch[dash - 1] = travel.to_message().expect("moving Suri Strike");
            }
            if !batch[..reveal].iter().any(|m| {
                m.is(Opcode::MoveToCorrection)
                    && halcyon_protocol::PositionBody::read_body(&m.body)
                        .is_ok_and(|b| b.actor == actor)
            }) {
                let pos = walking.unwrap_or_else(|| room.world.entities.position(index));
                batch.insert(reveal, Message::position(wire_id(id), pos.x, pos.y));
            }
        }
    }
    // 2f7085e8 #13500..05. A live range break clears both pairs.
    // Death, expiry and retarget do not carry all four cancellations.
    let Some(i) = batch.windows(4).position(|w| {
        if !w.iter().all(|m| m.is(Opcode::CancelBuff)) {
            return false;
        }
        let [Some(a), Some(b), Some(c), Some(d)] =
            [&w[0], &w[1], &w[2], &w[3]].map(|m| m.buff_mutation())
        else {
            return false;
        };
        a.target != actor
            && a.target == b.target
            && c.target == actor
            && d.target == actor
            && [
                (a, Def::SkyeLockedOnTarget),
                (b, Def::SkyeHardLockIndicator),
                (c, Def::SkyeLockedOnSkye),
                (d, Def::SkyeCircleStrafing),
            ]
            .iter()
            .all(|(m, def)| {
                before.iter().any(|p| {
                    p.target == m.target
                        && p.source == actor
                        && p.instance == m.instance
                        && p.definition == def.as_raw()
                })
            })
    }) else {
        return;
    };
    batch[i..i + 4].rotate_left(2);
    batch.insert(i + 4, batch[i + 2].clone());
    batch.insert(i + 2, batch[i].clone());
}

fn timeout(target: u32, instance: u32) -> Message {
    BuffMutation {
        target,
        instance,
        change: BuffChange::Timeout,
        padding: &[0; 6],
    }
    .to_message()
    .expect("Boomstick timer expiry")
}

fn gwen(room: &Room, seat: usize, index: usize, batch: &mut Batch) {
    let id = room.world.entities[index].id;
    let actor = u32::from(wire_id(id));
    let Some(slot) = room.scene_views[seat].slot(id) else {
        return;
    };
    let profile = hero_basic_attack_profile(EntityTemplate::Gwen).expect("Gwen attack profile");
    if room.world.entities.hp(index) <= 0. {
        return;
    }
    let charged = room.world.gwen_boomstick_ready(id);
    if charged {
        // A reconnect can occur partway through recharge. Close its
        // timer as soon as the authoritative ready override returns.
        let timer = crate::modes::scene::spawn_stage::periodic_instance(Def::GwenPerkTimer, id);
        if let Some(ready) = batch
            .iter()
            .position(|m| grant(m, actor, Def::GwenPerkReady))
            && room.scene_views[seat]
                .mirror
                .get(id)
                .is_some_and(|a| a.active_buffs.contains_key(&timer))
        {
            batch.insert(ready, timeout(actor, timer));
        }
    }
    // Every ordinary shot restarts 808 at the muzzle, including the
    // two surrounding Skedaddle (2f7085e8 #6588..89 and #6755..56).
    let mut ordinary_launch = None;
    for (i, message) in batch
        .iter_mut()
        .enumerate()
        .filter(|(_, m)| m.is(Opcode::FireProjectile))
    {
        if let Ok(Fields::Projectile(ProjectileAction::FireTracked(mut shot))) = message.fields()
            && shot.slots[0] == slot
            && profile
                .projectile
                .is_some_and(|p| p.operand == shot.operand)
        {
            if charged {
                shot.profile_word = GWEN_BOOMSTICK_PROJECTILE.muzzle_primary;
                shot.operand = GWEN_BOOMSTICK_PROJECTILE.operand;
                *message = ProjectileAction::FireTracked(shot)
                    .message()
                    .expect("charged shot");
            } else {
                ordinary_launch = Some(i);
            }
        }
    }
    // The timer belongs to the cancellation/override group, before
    // the impact on the victim (#21478..84, #21531).
    if let Some(clear) = batch.windows(5).position(|w| {
        w[0].is(Opcode::CancelBuff)
            && w[0].buff_mutation().is_some_and(|m| m.target == actor)
            && w[1..]
                .iter()
                .zip([
                    0,
                    profile.default_selector,
                    profile.alt_selector,
                    profile.crit_selector,
                ])
                .all(|(m, key)| {
                    m.is(Opcode::ClearAbilityOverride)
                        && ClearAbilityOverrideBody::read_exact_or_padded(&m.body)
                            .is_ok_and(|b| b.actor == actor && b.key == u32::from(key))
                })
    }) {
        batch.insert(clear + 5, boomstick_timer(&room.world, id));
        if let Some(hit) = batch[..clear].iter().position(|m| {
            m.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&m.body).is_ok_and(|h| h.source == actor && h.operand < 0.)
        }) {
            batch[hit..clear + 6].rotate_right(6);
        }
    } else if let Some(launch) = ordinary_launch {
        batch.insert(launch + 1, boomstick_timer(&room.world, id));
    }
}

pub(super) fn resume_boomstick(world: &halcyon_sim::World, id: u32) -> Message {
    if let Some(ticks) = world.gwen_boomstick_remaining_ticks(id).filter(|&t| t > 0) {
        return boomstick_timer_seconds(id, ticks as f32 / halcyon_sim::TICK_HZ as f32);
    }
    // The attack reveal and recharge start on the same attack. A reveal
    // can be renewed by another action, so the ready override also closes
    // a timer that would otherwise run past the authoritative deadline.
    let elapsed = world
        .active_actor_buffs(id)
        .into_iter()
        .find(|b| b.kind == halcyon_sim::SimBuffKind::Revealed)
        .map_or(0., |b| {
            (halcyon_sim::ATTACK_REVEAL_TICKS as f32 / halcyon_sim::TICK_HZ as f32
                - b.remaining_seconds)
                .max(0.)
        });
    // Standard Blitz renews reveal on impact. The play cooldown,
    // unlike that reveal, is measured from the beginning of the shot.
    let elapsed = if world.uses_deferred_gwen_projectile()
        && let Some(left) = world
            .basic_attack_recovery_ticks(id)
            .filter(|&ticks| ticks > 0)
        && let Some(index) = world.entities.gameplay_index(id)
    {
        const ATTACK_INTERVAL_TICKS: f32 = 17.;
        const CHARGED_MUZZLE_TICKS: u64 = 2;
        let speed = world.entities.view(index).replicated_stats().attack_speed;
        let period = (ATTACK_INTERVAL_TICKS / speed.max(0.05)).ceil() as u64;
        period.saturating_sub(left + CHARGED_MUZZLE_TICKS) as f32 / halcyon_sim::TICK_HZ as f32
    } else {
        elapsed
    };
    recharge(world, id, elapsed)
}

fn boomstick_timer(world: &halcyon_sim::World, id: u32) -> Message {
    if let Some(ticks) = world.gwen_boomstick_remaining_ticks(id).filter(|&t| t > 0) {
        return boomstick_timer_seconds(id, ticks as f32 / halcyon_sim::TICK_HZ as f32);
    }
    recharge(world, id, 0.)
}

fn boomstick_timer_seconds(id: u32, seconds: f32) -> Message {
    let instance = crate::modes::scene::spawn_stage::periodic_instance(Def::GwenPerkTimer, id);
    BuffApplication {
        prefix: BuffPrefix::timed_self(
            u32::from(wire_id(id)),
            instance,
            Def::GwenPerkTimer,
            seconds.max(1. / halcyon_sim::TICK_HZ as f32),
        ),
        extras: None,
        suffix: &[0; 6],
    }
    .to_message()
    .expect("Boomstick timer")
}

fn recharge(world: &halcyon_sim::World, id: u32, elapsed: f32) -> Message {
    let index = world.entities.gameplay_index(id).expect("Gwen actor");
    let seconds = if world.is_aral_lane() || world.uses_standard_blitz_basic_attack_phases() {
        1.4 / world
            .entities
            .view(index)
            .replicated_stats()
            .attack_speed
            .max(0.05)
    } else {
        1.6 / (1. + world.entities[index].item_stats.attack_speed.max(0.))
    };
    boomstick_timer_seconds(id, seconds - elapsed)
}

pub(crate) fn attack_markers(
    room: &Room,
    seat: usize,
    batch: &mut Batch,
    cleanup: &mut Batch,
    grants: &mut Grants,
) {
    for (index, hero) in room
        .world
        .entities
        .iter()
        .take(room.seats.len())
        .enumerate()
    {
        if hero.type_id == EntityTemplate::Saw.as_raw() {
            saw(room, seat, index, batch, grants);
        }
        if hero.type_id == EntityTemplate::Gwen.as_raw() {
            let actor = u32::from(wire_id(hero.id));
            let timer =
                crate::modes::scene::spawn_stage::periodic_instance(Def::GwenPerkTimer, hero.id);
            let Some(sent) = room.scene_views[seat].mirror.get(hero.id) else {
                continue;
            };
            let charged = room.world.gwen_boomstick_ready(hero.id);
            let mut published = false;
            // Blitz and Fold separate removals from the impact group.
            // A native projectile can already carry the recharge at launch.
            for group in [&mut *batch, &mut *cleanup] {
                if let Some(i) = group
                    .iter()
                    .position(|m| grant(m, actor, Def::GwenPerkTimer))
                    && let Ok(Fields::BuffApplication(mut app)) = group[i].fields()
                {
                    app.prefix.instance = timer;
                    group[i] = app.to_message().expect("Boomstick recharge");
                    published = true;
                }
                if !published
                    && !charged
                    && room.world.entities.hp(index) > 0.
                    && let Some(ready) = sent.gwen_boomstick
                    && let Some(i) = group.iter().position(|m| {
                        m.buff_mutation().is_some_and(|change| {
                            change.target == actor
                                && change.instance == ready
                                && matches!(change.change, BuffChange::Cancel)
                        })
                    })
                {
                    group.insert(i + 1, boomstick_timer(&room.world, hero.id));
                    published = true;
                }
                if charged
                    && sent.active_buffs.contains_key(&timer)
                    && let Some(i) = group
                        .iter()
                        .position(|m| grant(m, actor, Def::GwenPerkReady))
                {
                    group.insert(i, timeout(actor, timer));
                }
            }
        }
    }
}

pub(super) fn resume_strafe(world: &halcyon_sim::World, id: u32, out: &mut Batch) {
    let Some(index) = world.entities.gameplay_index(id) else {
        return;
    };
    let Some(target) = world.entities.attack_target(index) else {
        return;
    };
    let Some(victim) = world.entities.gameplay_index(target) else {
        return;
    };
    let hero = world.entities.view(index);
    if !world.visible(hero.team, &world.entities.view(victim))
        || !world.visible(world.entities[victim].team, &hero)
    {
        return;
    }
    // Both clocks start at the release. Spin Up outlasts the stance by two seconds.
    const SPIN_UP_SECONDS: f32 = 3.5;
    if let Some(spin) = world
        .active_actor_buffs(id)
        .into_iter()
        .find(|b| b.kind == halcyon_sim::SimBuffKind::SawSpinUp)
    {
        let remaining = spin.remaining_seconds - (SPIN_UP_SECONDS - STRAFE_SECONDS);
        if remaining > 0. {
            let first = crate::modes::scene::spawn_stage::periodic_instance(Def::SawStrafe, id);
            out.push(strafe_message(id, target, first, remaining));
        }
    }
}

// A virtual player supplies a logical slot, without a stored catalog reply.
// As for the stamina heroes, play only on the actual spend and release.
pub(crate) fn automated_focus_play(
    world: &halcyon_sim::World,
    events: &[halcyon_sim::Event],
    id: u32,
    cost: &Message,
) -> Option<Message> {
    use halcyon_sim::{AbilitySlot, CastTarget, CombatEvent, Event};
    let actor = wire_id(id).into();
    let hero = &world.entities[world.entities.gameplay_index(id)?];
    if !hero.bot
        || hero.type_id != EntityTemplate::Blackfeather.as_raw()
        || !debit(cost, actor, ActorResource::SecondaryResource)
    {
        return None;
    }
    events.iter().find_map(|e| {
        let Event::Combat(CombatEvent::CastReleased {
            source,
            slot: slot @ (AbilitySlot::B | AbilitySlot::C),
            target: CastTarget::Point(p),
            ..
        }) = *e
        else {
            return None;
        };
        if source != id {
            return None;
        }
        let (selector, _) = crate::abilities::catalog::primary_request(hero.type_id, slot)?;
        Some(
            PlayPointAbilityBody {
                actor,
                coordinates: super::movement_point(world, p),
                selector,
            }
            .encode_padded(),
        )
    })
}

// 8454884c #7097 and #7108, 2f7085e8 #8946 and #8950. The lunge
// repeats the play's origin, even when the two records share a tick.
fn feint_origin(actor: u32, batch: &mut Batch) {
    let Some((selector, _)) = crate::abilities::catalog::primary_request(
        EntityTemplate::Blackfeather.as_raw(),
        halcyon_sim::AbilitySlot::A,
    ) else {
        return;
    };
    let Some(play) = batch.iter().position(|m| {
        m.is(Opcode::PlayTargetAbility)
            && halcyon_protocol::PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                .is_ok_and(|p| p.actor == actor && p.selector == selector)
    }) else {
        return;
    };
    let Some(origin) = batch.get(play + 1).filter(|m| {
        m.is(Opcode::MoveToCorrection)
            && halcyon_protocol::PositionBody::read_body(&m.body).is_ok_and(|p| p.actor == actor)
    }) else {
        return;
    };
    let Some(dash) = (play + 2..batch.len()).find(|&i| {
        batch[i]
            .forced_move()
            .is_some_and(|m| m.actor == actor && m.mode == halcyon_protocol::ForcedMoveMode::Dash)
    }) else {
        return;
    };
    // Keep any attached Focus pulse next to its movement record.
    let mut end = dash + 1;
    if batch
        .get(end)
        .and_then(ResourceChange::read)
        .is_some_and(|c| {
            c.actor == actor && c.resource() == ActorResource::SecondaryResource && c.value > 0.
        })
    {
        end += 1;
    }
    if !batch.get(end).is_some_and(|m| m == origin) {
        batch.insert(end, origin.clone());
    }
}

// 8454884c #7282..7313 and 2f7085e8 #22250..59. Focus precedes
// the play. The thrust marks its victim before the refund and barrier.
fn blackfeather(room: &Room, index: usize, batch: &mut Batch) {
    let actor = wire_id(room.world.entities[index].id).into();
    feint_origin(actor, batch);
    let Some(cost) = batch
        .iter()
        .position(|m| debit(m, actor, ActorResource::SecondaryResource))
    else {
        return;
    };
    let start = batch[..cost]
        .iter()
        .position(|m| {
            point(m, actor)
                || grant(m, actor, Def::Revealed)
                || grant(m, actor, Def::BlackfeatherUltBonusDefense)
        })
        .unwrap_or(cost);
    // Rose Offensive's origin belongs to the launch group. Keep the
    // anchor immediately ahead of Reveal (2f7085e8 #22252..58).
    let anchor = start.checked_sub(1).filter(|&i| {
        batch[i].is(Opcode::MoveToCorrection)
            && halcyon_protocol::PositionBody::read_body(&batch[i].body)
                .is_ok_and(|p| p.actor == actor)
    });
    batch[anchor.unwrap_or(start)..=cost].rotate_right(1);
    let Some(barrier) = batch
        .iter()
        .position(|m| grant(m, actor, Def::BlackfeatherSlashBarrier))
    else {
        return;
    };
    if let Some(change) = batch.iter().position(|m| {
        ResourceChange::read(m).is_some_and(|c| {
            c.actor == actor && c.resource() == ActorResource::Barrier && c.value > 0.
        })
    }) && barrier < change
    {
        batch[barrier..change].rotate_left(1);
    }
    if let Some(mark) = batch.iter().position(|m| {
        buff_grant_key(m).is_some_and(|(_, source, def)| {
            source == actor && def == Def::BlackfeatherHeartThrob.as_raw()
        })
    }) && let Some(refund) = batch[..mark].iter().rposition(|m| {
        ResourceChange::read(m).is_some_and(|c| {
            c.actor == actor && c.resource() == ActorResource::SecondaryResource && c.value > 0.
        })
    }) {
        batch[refund..=mark].rotate_right(1);
    }
    if let Some(reveal) = batch.iter().position(|m| grant(m, actor, Def::Revealed)) {
        let p = room.world.entities.position(index);
        batch.insert(
            reveal,
            Message::position(wire_id(room.world.entities[index].id), p.x, p.y),
        );
    }
}

// 2becf48d #48248..50, #48563..66. The second reveal belongs to
// exhalation, not the initial fortification.
#[derive(Clone, Copy)]
#[repr(u16)]
enum Breath {
    Inhale = 482,
    Exhale = 485,
    ExhaleStart = 486,
    Reveal = Def::Revealed.as_raw(),
}
fn dragon_breath(room: &Room, seat: usize, batch: &mut Batch, grants: &mut Grants) {
    const INHALE_SECONDS: f32 = 1.5;
    const EXHALE_SECONDS: f32 = 3.;
    for (index, hero) in room
        .world
        .entities
        .iter()
        .take(room.seats.len())
        .enumerate()
    {
        if hero.type_id != EntityTemplate::Skaarf.as_raw() || room.world.entities.hp(index) <= 0. {
            continue;
        }
        let actor = wire_id(hero.id).into();
        let clock = crate::modes::scene::spawn_stage::periodic_instance(
            Def::SkaarfUltFortifiedHealth,
            hero.id,
        );
        let marker = |kind: Breath, instance, seconds| {
            BuffApplication {
                prefix: BuffPrefix {
                    source: actor,
                    target: actor,
                    definition: kind as u16,
                    instance,
                    duration_bits: BuffPrefix::truncated_duration_bits(seconds),
                },
                extras: None,
                suffix: &[0; 6],
            }
            .to_message()
            .expect("Dragon Breath")
        };
        if let Some(i) = batch
            .iter()
            .position(|m| grant(m, actor, Def::SkaarfUltFortifiedHealth))
        {
            const FORTIFICATION_SECONDS: f32 = 5.;
            if let Ok(Fields::BuffApplication(mut buff)) = batch[i].fields() {
                buff.prefix.duration_bits =
                    BuffPrefix::truncated_duration_bits(FORTIFICATION_SECONDS);
                batch[i] = buff.to_message().expect("Dragon Breath fortification");
            }
            batch.insert(
                i,
                marker(
                    Breath::Reveal,
                    grants.instance(room, actor, Def::Revealed),
                    INHALE_SECONDS,
                ),
            );
            batch.insert(i + 2, marker(Breath::Inhale, clock, INHALE_SECONDS));
        } else if room.scene_views[seat]
            .mirror
            .get(hero.id)
            .and_then(|a| a.active_buffs.get(&clock))
            == Some(&room.world.tick)
            && room.visible[usize::from(room.world.entities[seat].team)].contains(&hero.id)
        {
            batch.extend([
                marker(
                    Breath::Exhale,
                    grants.by_definition(room, actor, Breath::Exhale as u16),
                    EXHALE_SECONDS,
                ),
                marker(
                    Breath::ExhaleStart,
                    grants.by_definition(room, actor, Breath::ExhaleStart as u16),
                    INHALE_SECONDS,
                ),
                marker(
                    Breath::Reveal,
                    grants.instance(room, actor, Def::Revealed),
                    EXHALE_SECONDS,
                ),
            ]);
        }
    }
}

#[test]
fn arc_rewards_follow_their_own_beams_without_crossing_incoming_damage() {
    // 2becf48d, #16614..23 including the original padding and instance IDs.
    let actor = 1502;
    let retail = [
        Message::from_plain(b"\x04\x1e\x00\x00\x13\xc8\x00\x00\x05\xde\xc2\x42\x00\x00\x00\x4a\x01\x00\x00\x00\x00\x00\x00\x00").unwrap(),
        Message::from_plain(b"\x04\x1d\x00\x00\x05\xde\x42\x66\x00\x00\x02\x00\x01\x00\x00\x00").unwrap(),
        Message::from_plain(b"\x04\x3e\x00\x00\x05\xde\x00\x00\x05\xde\x40\x00\x00\x00\x15\xda\x03\xcf\x00\x00\x00\x00\x00\x00").unwrap(),
        Message::from_plain(b"\x04\x1d\x00\x00\x05\xde\x42\x0d\xd7\x0a\x04\x00\x01\x00\x00\x00").unwrap(),
        Message::from_plain(b"\x04\x1d\x00\x00\x05\xde\x42\x0d\xd7\x0a\x04\x00\x01\x00\x00\x00").unwrap(),
        Message::from_plain(b"\x04\x3f\x00\x00\x13\xe9\x00\x00\x05\xde\x34\xcc\x00\x00\x15\xd8\x03\xd0\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x05\xde\x00\x00\x00\x00\x00\x00\x00\x00").unwrap(),
        Message::from_plain(b"\x04\x1e\x00\x00\x13\xe9\x00\x00\x05\xde\xc2\x42\x00\x00\x00\x4a\x01\x00\x00\x00\x00\x00\x00\x00").unwrap(),
        Message::from_plain(b"\x04\x1d\x00\x00\x05\xde\x42\x66\x00\x00\x02\x00\x01\x00\x00\x00").unwrap(),
        Message::from_plain(b"\x04\x3e\x00\x00\x05\xde\x00\x00\x05\xde\x40\x00\x00\x00\x15\xdb\x03\xcf\x00\x00\x00\x00\x00\x00").unwrap(),
        Message::from_plain(b"\x04\x1d\x00\x00\x05\xde\x42\x0d\xd7\x0a\x04\x00\x01\x00\x00\x00").unwrap(),

    ];
    let share = ResourceChange::read(&retail[3]).unwrap();
    let mut projected = retail[..3].to_vec();
    projected.extend_from_slice(&retail[5..]);
    projected.push(
        ResourceChange {
            value: 2. * share.value,
            ..share
        }
        .message(),
    );
    let mut interrupted = projected.clone();
    let mut incoming = ImpactBody::read_body(&retail[0].body).unwrap();
    std::mem::swap(&mut incoming.source, &mut incoming.target);
    interrupted.insert(
        3,
        Message::health_impact(
            incoming.target,
            incoming.source,
            incoming.operand,
            incoming.word,
            incoming.byte,
            incoming.flag,
        ),
    );
    let original = interrupted.clone();
    order_arc_rewards(actor, &mut interrupted);
    assert_eq!(interrupted, original);
    order_arc_rewards(actor, &mut projected);
    assert_eq!(projected, retail);
}
