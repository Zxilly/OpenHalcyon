#[cfg(test)]
mod aral_tests;
pub(crate) mod aral_towers;
pub(crate) mod baptiste;
pub(crate) mod caine;
pub(crate) mod camp_markers;
use halcyon_sim::{CombatEvent, HeroAbilityEvent, ItemEvent, LifecycleEvent, ProgressionEvent};
pub(crate) mod ace;
pub(crate) mod captain;
pub(crate) mod compact;
mod feedback;
pub(crate) mod hero_progress;
pub(crate) mod impact;
pub(crate) mod messages;
pub(crate) mod mirror;
pub(crate) mod motion;
pub(crate) mod npc_attack;
pub(crate) mod npc_projectile;
pub(crate) mod result_frames;
pub(crate) mod rise_map;
mod shields;
pub(crate) mod slots;
pub(crate) mod structure_effects;
pub(crate) mod treant_reward;
pub(crate) mod wire_buffs;

use crate::abilities::hero_wire::contacts;
use crate::modes::{aral, fold_blitz};
use crate::room::{Room, Seat};
use crate::transport;
use halcyon_data::EntityTemplate;
use halcyon_protocol::{
    MASK_FULL, MASK_HIDDEN, MASK_NORMAL, Message, VISIBILITY_BIT_BRUSH, VISIBILITY_BIT_NORMAL,
    VisibilityBody, ce::KnownQueue,
};
use halcyon_sim::{ActorDeltaBatch, ActorIdentity, ActorView, Entity, Event, Kind, World};
use messages::{snapshot, wire_id};
use std::collections::{BTreeSet, HashSet};

pub(crate) type Batch = Vec<Message>;

/// Into the Fray resolves its contacts and Bloodrage before it creates the
/// ground warning (8454884c #3240..43, #6344..52). The ability pass emits
/// the child before phase four. Keep its declaration, marker and visibility
/// together, moving them only past contacts this viewer actually received.
fn order_ruptured_ground(batch: &mut [Message]) {
    use halcyon_data::CombatChildTemplate;
    use halcyon_protocol::{
        ActorResource, BuffDefinition, EntitySpawnBody, Fields, ImpactBody, Opcode, ResourceChange,
    };

    for start in (0..batch.len().saturating_sub(1)).rev() {
        let message = &batch[start];
        if !message.is(Opcode::EntitySpawn) {
            continue;
        }
        let Ok((child, _)) = EntitySpawnBody::read_padded(&message.body) else {
            continue;
        };
        if child.template != u32::from(CombatChildTemplate::RonaRupturedGround.as_raw()) {
            continue;
        }
        let Ok(Fields::BuffApplication(warning)) = batch[start + 1].fields() else {
            continue;
        };
        if warning.prefix.target != child.actor
            || warning.prefix.definition != BuffDefinition::RonaRuptureWarning.as_raw()
        {
            continue;
        }
        let source = warning.prefix.source;
        // Fold, Rise and Blitz publish the secondary delta with the cast.
        // Place it immediately after the final landing contact.
        let landing = batch.iter().rposition(|m| {
            m.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&m.body)
                    .is_ok_and(|h| h.source == source && h.operand < 0.)
        });
        if let Some(hit) = landing
            && let Some(gain) = batch[..hit].iter().rposition(|m| {
                ResourceChange::read(m).is_some_and(|c| {
                    c.actor == source
                        && c.resource() == ActorResource::SecondaryResource
                        && c.value > 0.
                        && c.set_mode == 0
                })
            })
            && (hit < start || gain > start + 1)
        {
            batch[gain..=hit].rotate_left(1);
        }
        let mut end = start + 2;
        while batch.get(end).is_some_and(|m| {
            m.is(Opcode::ModifyVisibility)
                && VisibilityBody::read_body(&m.body).is_ok_and(|v| v.actor == child.actor)
        }) {
            end += 1;
        }
        let contact = batch[end..].iter().enumerate().rev().find_map(|(i, m)| {
            if !m.is(Opcode::HealthImpact) {
                return None;
            }
            let hit = ImpactBody::read_body(&m.body).ok()?;
            (hit.source == source).then_some((end + i, hit.target))
        });
        // A tower's reciprocal targeting grant closes the contact (#50666..69).
        // Rage earned from its return shot belongs after the warning (#78018..25).
        if let Some((i, target)) = contact
            && let Some(next) = batch.get(i + 1)
            && let Ok(Fields::BuffApplication(grant)) = next.fields()
            && grant.prefix.target == source
            && grant.prefix.source == target
            && grant.prefix.definition == BuffDefinition::TurretAttackableTarget.as_raw()
        {
            batch[start..=i + 1].rotate_left(end - start);
            continue;
        }
        // A spell shield can suppress the impact but still award rage (#93434..39).
        let after = contact.map_or(end, |(i, _)| i + 1);
        let gain = batch[after..].iter().position(|m| {
            ResourceChange::read(m).is_some_and(|gain| {
                gain.actor == source
                    && gain.resource() == ActorResource::SecondaryResource
                    && gain.value > 0.
            })
        });
        let stop = gain.map_or(after, |i| after + i + 1);
        batch[start..stop].rotate_left(end - start);
    }
}

/// In ff8a37e1 (#74466..69, #100091..94) the two Fountain orbs grant
/// 270 in ascending seat order, then heal in descending order. The simulation
/// visits both allies in ascending order for each pulse. Only swap adjacent
/// ally heals from this item, after filtering for the recipient's visibility.
fn order_fountain_pulses(events: &[Event], batch: &mut [Message]) {
    let pulses = events.iter().filter_map(|event| match *event {
        Event::Combat(CombatEvent::Heal {
            source,
            target,
            kind: halcyon_sim::HealKind::Item,
            ..
        }) if source != target => Some((u32::from(wire_id(source)), u32::from(wire_id(target)))),
        _ => None,
    });
    if pulses.clone().take(2).count() < 2 {
        return;
    }
    let pulse = |msg: &Message| {
        if !msg.is(halcyon_protocol::Opcode::HealthImpact) {
            return None;
        }
        let hit = halcyon_protocol::ImpactBody::read_body(&msg.body).ok()?;
        (hit.operand > 0. && pulses.clone().any(|pair| pair == (hit.source, hit.target)))
            .then_some(hit)
    };
    for i in 1..batch.len() {
        if let (Some(a), Some(b)) = (pulse(&batch[i - 1]), pulse(&batch[i]))
            && a.source == b.source
            && a.target < b.target
        {
            batch.swap(i - 1, i);
        }
    }
}

/// Rise resolves the killing impact before the ability pass has supplied
/// the hit marker or retired the attack overrides. Keep one shared plan
/// for the tick, but require the impact and death on each connection.
pub(crate) struct CampFinisher {
    source: u32,
    target: u32,
    effect: CampEffect,
}

enum CampEffect {
    Stormguard,
    Jawbreaker {
        reveal: Message,
        mark: Message,
        stun: Message,
    },
}

impl CampFinisher {
    fn from_event(room: &Room, event: &Event, events: &[Event]) -> Option<Self> {
        use halcyon_protocol::BuffDefinition;
        use halcyon_sim::ImpactEffect;
        let Event::Combat(CombatEvent::Damage {
            source,
            target,
            hp,
            effect,
            ..
        }) = *event
        else {
            return None;
        };
        if hp > 0.
            || !matches!(
                effect,
                ImpactEffect::StormguardHit | ImpactEffect::TonyFinalPunch
            )
        {
            return None;
        }
        // The simulation can have despawned the camp by projection time.
        // The last-hit reward retains both its identity and its template.
        let template = events.iter().find_map(|event| match *event {
            Event::Progression(ProgressionEvent::GoldAward {
                id,
                reward: halcyon_sim::RewardSource::CampLastHit { victim, template },
                ..
            }) if (id, victim) == (source, target) => Some(template),
            _ => None,
        })?;
        let actor = u32::from(wire_id(source));
        let victim = u32::from(wire_id(target));
        let effect = match effect {
            ImpactEffect::StormguardHit => CampEffect::Stormguard,
            ImpactEffect::TonyFinalPunch if template == EntityTemplate::CrystalTreant.as_raw() => {
                // c65272bb #35317..42. A lethal punch leaves no live stun
                // in the status snapshot, but still interrupts the treant.
                let entities = &room.world.entities;
                let [rank, _, _] = entities.ability_ranks(entities.gameplay_index(source)?);
                let seconds = room
                    .data
                    .as_deref()?
                    .ability_ranks_for_slot(
                        EntityTemplate::Tony,
                        halcyon_data::AbilitySlot::A,
                        halcyon_data::AbilityParameter::AreaStunDuration.as_str(),
                    )?
                    .get(usize::from(rank.checked_sub(1)?))?;
                CampEffect::Jawbreaker {
                    reveal: attack_reveal_buff_message(
                        source,
                        room.allocate_combat_buff_instance(),
                        BuffDefinition::Revealed,
                    )?,
                    mark: attack_sight_message(
                        source,
                        target,
                        room.allocate_combat_buff_instance(),
                        BuffDefinition::RevealToBestowersTeam,
                    )?,
                    stun: crate::abilities::hero_wire::packets::apply_buff(
                        victim,
                        actor,
                        room.allocate_combat_buff_instance(),
                        BuffDefinition::Stunned,
                        *seconds,
                    )?,
                }
            }
            _ => return None,
        };
        Some(Self {
            source: actor,
            target: victim,
            effect,
        })
    }

    fn place(&self, batch: &mut Batch) {
        use halcyon_protocol::{
            BuffDefinition, CancelAbilityBody, DeathBody, ImpactBody, Opcode, PlayTargetAbilityBody,
        };
        let (source, target) = (self.source, self.target);
        let Some(death) = batch.iter().position(|m| {
            m.is(Opcode::ActorDeath)
                && DeathBody::read_body(&m.body)
                    .is_ok_and(|d| (d.source, d.victim) == (source, target))
        }) else {
            return;
        };
        let Some(hit) = batch[..death].iter().rposition(|m| {
            m.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&m.body)
                    .is_ok_and(|h| (h.source, h.target) == (source, target) && h.operand < 0.)
        }) else {
            return;
        };
        match &self.effect {
            CampEffect::Stormguard => {
                // #14155..74: weapon hit, item hit, 334, then death.
                let key = (
                    target,
                    source,
                    BuffDefinition::ItemStormguardBannerHitPfx.as_raw(),
                );
                if let Some(at) = batch[death..]
                    .iter()
                    .position(|m| buff_grant_key(m) == Some(key))
                {
                    batch[hit + 1..=death + at].rotate_right(1);
                }
            }
            CampEffect::Jawbreaker { reveal, mark, stun } => {
                let Some(play) = batch[..hit].iter().rposition(|m| {
                    m.is(Opcode::PlayTargetAbility)
                        && PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                            .is_ok_and(|p| (p.actor, p.target) == (source, target))
                }) else {
                    return;
                };
                if let Some(teardown) = jawbreaker_teardown(&batch[death..], source) {
                    batch[death..death + teardown.end].rotate_right(teardown.len());
                }
                let stunned = (target, source, BuffDefinition::Stunned.as_raw());
                if !batch[hit + 1..death]
                    .iter()
                    .any(|m| buff_grant_key(m) == Some(stunned))
                {
                    // The Crystal Treant has five controller entries.
                    const TREANT_SLOTS: u32 = 5;
                    let cancels = (0..TREANT_SLOTS).map(|reference| {
                        CancelAbilityBody {
                            actor: target,
                            reference,
                            cancel_shared: 0,
                            is_item: 0,
                        }
                        .encode_padded()
                    });
                    batch.splice(
                        hit + 1..hit + 1,
                        std::iter::once(stun.clone()).chain(cancels),
                    );
                }
                let marked = (
                    target,
                    source,
                    BuffDefinition::RevealToBestowersTeam.as_raw(),
                );
                if !batch[play + 1..hit]
                    .iter()
                    .any(|m| buff_grant_key(m) == Some(marked))
                {
                    batch.insert(hit, mark.clone());
                }
                let sight = (source, source, BuffDefinition::Revealed.as_raw());
                if !batch[play + 1..hit]
                    .iter()
                    .any(|m| buff_grant_key(m) == Some(sight))
                {
                    batch.insert(play + 1, reveal.clone());
                }
            }
        }
    }
}

/// Only move a complete, contiguous retirement of this caster's punch
/// and speed buff. Other same-tick cancellations stay with their owners.
fn jawbreaker_teardown(batch: &[Message], source: u32) -> Option<std::ops::Range<usize>> {
    use halcyon_protocol::{AttributeChange, ClearAbilityOverrideBody, Opcode};
    const PUNCH_KEYS: [u32; 6] = [1, 2, 3, 10, 11, 12];
    const RANGE_INDEX: u8 = 16;
    let cancel = |m: &Message| {
        m.is(Opcode::CancelBuff) && m.buff_mutation().is_some_and(|b| b.target == source)
    };
    for (start, m) in batch.iter().enumerate() {
        if !cancel(m) {
            continue;
        }
        let mut tail = batch[start + 1..].iter();
        if PUNCH_KEYS.iter().all(|&key| {
            tail.next().is_some_and(|m| {
                m.is(Opcode::ClearAbilityOverride)
                    && ClearAbilityOverrideBody::read_exact_or_padded(&m.body)
                        .is_ok_and(|c| (c.actor, c.key) == (source, key))
            })
        }) && tail
            .next()
            .and_then(AttributeChange::read)
            .is_some_and(|a| {
                a.actor == source
                    && a.index == RANGE_INDEX
                    && a.value == -halcyon_data::ability_profiles::TONY_JAWBREAKER_RANGE_BONUS
            })
            && tail.next().is_some_and(cancel)
        {
            return Some(start..batch.len() - tail.len());
        }
    }
    None
}

/// Single-tick causally ordered outbound frame buffer for one human seat.
///
/// Declare actors before referencing them. Ordinary launches precede impacts.
/// A release caused by, or following, a movement in the impact stream stays
/// with that movement. Cleanup and the world clock close the tick.
#[derive(Clone, Default)]
pub(crate) struct SeatTickFrame {
    pub(crate) rona_landing: bool,
    /// Previously visible opponents whose HP may have changed out of sight.
    pub(crate) aral_returns: Vec<usize>,
    /// Lock holders and live Jump Jets before this tick's ability updates.
    pub(crate) skye_before: Option<std::sync::Arc<[halcyon_protocol::BuffPrefix]>>,
    /// Actors who died this tick and were actually in sight immediately
    /// beforehand. A retained declaration or visibility hold does not qualify.
    pub(crate) visible_deaths: Vec<u32>,
    pub(crate) camp_finishers: Option<std::sync::Arc<[CampFinisher]>>,
    /// Causal positions in phase 4, recorded only for late contact projections.
    pub(crate) delivered: Vec<impact::Delivered>,
    /// Phase-4 offsets at the exact simulation position of each `IdrisAttach`
    /// (`(source, offset)`), used when earlier same-tick damage precedes the heal.
    pub(crate) shimmer_attach_splits: Vec<(u32, usize)>,
    /// A missile cannot leave the muzzle before the release that owns it.
    pub(crate) displaced_shots: Vec<halcyon_sim::ProjectileId>,
    pub(crate) impact_prelude: Option<impact::Prelude>,
    pub(crate) target_feedback: Option<impact::TargetFeedback>,
    /// Phase 1: Declarations (`0x03F3`/`0x03F2`), Enter-AoI 4-step prefix
    /// (`0x0409(0)`, `0x042E(pos)`, `0x042B`), fog-penetrating hero state
    /// (items, `0x041C(attr=18)` move speed, travel speed, counters, shields, active buffs).
    pub(crate) phase1_declare_aoi: Batch,
    /// Phase 2: Forced moves (`0x0403`/`0x0409(1)`/`0x0402`), unified movement projector
    /// (`0x03F8`/`0x03F9`/`0x03FB(0)`), protective `0x042E`, lane routes and tower aggro.
    pub(crate) phase2_movement: Batch,
    /// Pre-cast economy progression (`XpGain`/`EnergyRestored`/`LevelUp`) that ran in
    /// `SpawnersAndEconomy` before a same-tick `ActorTurns` cast debit in Phase 3.
    pub(crate) phase2b_pre_cast_progress: Batch,
    /// Phase 3: Basic attack releases, NPC/hero projectiles (`0x040D`/`0x040E`/`0x040F`),
    /// ability cast start & launch (`0x0415`/`0x0416`, child `0x03F2`, startup buffs, `0x0428`),
    /// and `AttackReveal` buffs.
    pub(crate) phase3_cast_launch: Batch,
    /// Phase 4: Detonations (`0x0410`), health impacts (`0x041E`), HP/shields/gold/XP (`0x041D`),
    /// hit buffs/CC, deaths (`0x0430`), guard links (`0x0447`), respawns (`0x0432`), and level-ups (`0x042D`).
    pub(crate) phase4_impacts_health: Batch,
    /// Phase 5: Buff ends (`0x0445`/`0x0446`), zone destruction (`0x0423`),
    /// camp markers, shop buffs, periodic snapshot, and `WorldClock`.
    pub(crate) phase5_cleanup_clock: Batch,
}

impl SeatTickFrame {
    /// Remember the first prefix actually visible to this seat. Several
    /// controllers or a sight grant may precede the same impact.
    fn note_prelude(&mut self, event: usize, first: usize) -> &mut impact::Prelude {
        if self.impact_prelude.is_some_and(|p| p.event != event) {
            self.impact_prelude = None;
        }
        self.impact_prelude.get_or_insert(impact::Prelude {
            event,
            first,
            before_cancel: None,
        })
    }

    // Shared events may accumulate until a seat-specific write. Flush
    // *all* team seats at that boundary so filtered impacts, deaths and
    // payments cannot leapfrog earlier messages on any connection.
    fn flush_impacts(shared: &mut Batch, seats: &[usize], frames: &mut [Self]) {
        if shared.is_empty() {
            return;
        }
        for &seat in seats {
            frames[seat].phase4_impacts_health.extend_from_slice(shared);
        }
        shared.clear();
    }

    pub(crate) fn into_combined(self) -> Batch {
        self.into_combined_for_mode(false)
    }

    fn into_combined_for_mode(mut self, aral_lane: bool) -> Batch {
        if aral_lane {
            order_gust_before_travel(&mut self.phase4_impacts_health);
        }
        let phase1_len = self.phase1_declare_aoi.len();
        let len = phase1_len
            + self.phase2_movement.len()
            + self.phase2b_pre_cast_progress.len()
            + self.phase3_cast_launch.len()
            + self.phase4_impacts_health.len()
            + self.phase5_cleanup_clock.len();
        let mut out = Vec::with_capacity(len);
        out.extend(self.phase1_declare_aoi);
        out.extend(self.phase2_movement);
        out.extend(self.phase2b_pre_cast_progress);
        out.extend(self.phase3_cast_launch);
        out.extend(self.phase4_impacts_health);
        out.extend(self.phase5_cleanup_clock);
        order_pre_stun_debuffs(&mut out);
        dedup_same_tick_position_corrections(&mut out, phase1_len, aral_lane);
        dedup_same_tick_stop_actors(&mut out);
        out
    }
}

/// ARAL 8454884c #59791..59795 and #5552..5553: Gust lands before
/// its victim loses Travel. Keep the ensuing sight pair after the debit.
/// Only cross contiguous debits for this victim in the impact stream.
fn order_gust_before_travel(impacts: &mut [Message]) {
    use halcyon_protocol::{AttributeChange, BuffDefinition};

    for index in 1..impacts.len() {
        let Some((target, _, definition)) = buff_grant_key(&impacts[index]) else {
            continue;
        };
        if definition != BuffDefinition::KarasGustSlow.as_raw() {
            continue;
        }
        let mut first = index;
        while first > 0
            && let Some(change) = AttributeChange::read(&impacts[first - 1])
            && change.value < 0.
            && change == AttributeChange::flat_move_speed(target, change.value)
        {
            first -= 1;
        }
        if first < index {
            impacts[first..=index].rotate_right(1);
        }
    }
}

/// Ability-applied debuffs whose simulation and retail wire order precedes a
/// same-tick `Stunned (22)` from the same `(source, target)` contact.
///
/// `field::contacts` runs in `route_aral` after `project_replication_frames`
/// has already placed `contacts::Plan` stuns, so `ReimCSlow (658)` would
/// otherwise trail `Stunned (22) -> 0x042E -> CancelAbility` (`8033dd36`
/// #33685..33690: `Impact -> ReimCSlow (658) -> Stunned (22) -> 0x042E -> CancelAbility`).
/// Post-stun markers like `CelesteCoreHit (535)` (`8033dd36` #7123..7130) stay after `Stunned`.
const fn is_pre_stun_debuff(definition: u16) -> bool {
    definition == halcyon_protocol::BuffDefinition::ReimCSlow.as_raw()
}

fn buff_grant_key(msg: &Message) -> Option<(u32, u32, u16)> {
    if !matches!(
        msg.known_opcode(),
        Some(crate::Opcode::ApplyBuffCompact | crate::Opcode::ApplyBuffExtended)
    ) {
        return None;
    }
    let Ok(halcyon_protocol::Fields::BuffApplication(buff)) = msg.fields() else {
        return None;
    };
    Some((
        buff.prefix.target,
        buff.prefix.source,
        buff.prefix.definition,
    ))
}

fn order_pre_stun_debuffs(batch: &mut [Message]) {
    let stunned = halcyon_protocol::BuffDefinition::Stunned.as_raw();
    for idx in 0..batch.len() {
        let Some((target, source, def)) = buff_grant_key(&batch[idx]) else {
            continue;
        };
        if !is_pre_stun_debuff(def) {
            continue;
        }
        if let Some(stun_idx) = batch[..idx]
            .iter()
            .position(|m| buff_grant_key(m) == Some((target, source, stunned)))
        {
            batch[stun_idx..=idx].rotate_right(1);
        }
    }
}

/// Ensures at most one `0x03FB StopActor` per actor in a single tick's flush.
/// Keeps the latest authoritative stop so a later stun group's `0x03FB -> 0x042E`
/// pair is never broken by an earlier walk-stop in the same tick.
fn dedup_same_tick_stop_actors(batch: &mut Batch) {
    let mut last_idx: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    let mut has_dup = false;
    for (idx, msg) in batch.iter().enumerate() {
        if !msg.is(crate::Opcode::StopActor) {
            continue;
        }
        if let Ok((body, _)) = halcyon_protocol::StopActorBody::read_with_padding(&msg.body)
            && last_idx.insert(body.actor, idx).is_some()
        {
            has_dup = true;
        }
    }
    if !has_dup {
        return;
    }
    let mut idx = 0;
    batch.retain(|msg| {
        let cur = idx;
        idx += 1;
        if !msg.is(crate::Opcode::StopActor) {
            return true;
        }
        halcyon_protocol::StopActorBody::read_with_padding(&msg.body)
            .map_or(true, |(body, _)| last_idx.get(&body.actor) == Some(&cur))
    });
}

/// Deduplicates ordinary `0x042E MoveToCorrection` within a single tick's flush.
/// An ARAL lane attack and a stun can each require their own position.
/// - If Phase 1 emitted `0x042E(pos)`, preserve that Phase 1 packet and drop any later
///   redundant/pre-step `0x042E` in Phases 2–5 for that actor (both heroes and non-heroes).
/// - Otherwise, for non-hero actors (`wire_actor >= 2000`), if Phases 2–5 emitted multiple
///   `0x042E` frames (e.g. `append_blitz_path` pre-step `origin` followed by `reached_contact`
///   or `npc_attack` post-step `pos`), keep only the latest authoritative `0x042E`.
fn dedup_same_tick_position_corrections(batch: &mut Batch, phase1_len: usize, aral_lane: bool) {
    const FIRST_NON_HERO_WIRE: u32 = 2000;
    let mut keep_idx: std::collections::HashMap<u32, (usize, bool)> =
        std::collections::HashMap::new();
    let mut required_positions = Vec::new();
    let mut has_drop = false;
    for (idx, msg) in batch.iter().enumerate() {
        if !msg.is(crate::Opcode::MoveToCorrection) {
            continue;
        }
        let Ok(body) = halcyon_protocol::PositionBody::read_body(&msg.body) else {
            continue;
        };
        // An impact later in the tick can anchor the same minion again.
        // Neither that position nor a prior entry correction replaces the
        // one attached to the release (ARAL 00 #6265..6267).
        if aral_lane
            && idx > 0
            && (body.actor >= FIRST_NON_HERO_WIRE
                && npc_attack::actors(&batch[idx - 1])
                    .is_some_and(|(source, _)| u32::from(wire_id(source)) == body.actor)
                || motion::requires_anchor(&batch[idx - 1], body.actor))
        {
            required_positions.push(idx);
            continue;
        }
        // The lane controller's own 042E completes the birth sequence, so a
        // step or impact position later in the tick does not stand in for it.
        if idx > 0
            && matches!(batch[idx - 1].fields(),
                Ok(halcyon_protocol::Fields::BuffApplication(buff))
                if buff.prefix.target == body.actor
                    && buff.prefix.definition
                        == halcyon_protocol::BuffDefinition::AralMinionStats.as_raw())
        {
            required_positions.push(idx);
            continue;
        }
        // The stun's 042E belongs to its cancellation sequence. A separate
        // 0403 launch origin in the same tick cannot substitute for it.
        if idx > 0
            && batch[idx - 1].is(crate::Opcode::ApplyBuffCompact)
            && matches!(batch[idx - 1].fields(),
                Ok(halcyon_protocol::Fields::BuffApplication(buff))
                if buff.prefix.target == body.actor
                    && buff.prefix.definition == halcyon_protocol::BuffDefinition::Stunned.as_raw())
            && batch.get(idx + 1).is_some_and(|m| {
                m.is(crate::Opcode::CancelAbility)
                    && halcyon_protocol::CancelAbilityBody::read_with_padding(&m.body).is_ok_and(
                        |(cancel, _)| cancel.actor == body.actor && cancel.reference == 0,
                    )
            })
        {
            required_positions.push(idx);
            continue;
        }
        let in_phase1 = idx < phase1_len;
        match keep_idx.get_mut(&body.actor) {
            None => {
                if in_phase1 || body.actor >= FIRST_NON_HERO_WIRE {
                    keep_idx.insert(body.actor, (idx, in_phase1));
                }
            }
            Some((kept, kept_phase1)) => {
                has_drop = true;
                if !*kept_phase1 {
                    // Keep the latest post-step authoritative 0x042E in Phases 2–5.
                    *kept = idx;
                }
            }
        }
    }
    if !has_drop {
        return;
    }
    let mut idx = 0usize;
    batch.retain(|msg| {
        let cur = idx;
        idx += 1;
        if !msg.is(crate::Opcode::MoveToCorrection) {
            return true;
        }
        let Ok(body) = halcyon_protocol::PositionBody::read_body(&msg.body) else {
            return true;
        };
        required_positions.contains(&cur)
            || keep_idx
                .get(&body.actor)
                .is_none_or(|&(kept, _)| cur == kept)
    });
}

const VISIBILITY_HOLD_TICKS: u64 = 36;

/// Closed replication mode vocabulary derived once per tick from queue and control state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplicationMode {
    /// Legacy dual-stream ARAL (`casual_aral` with Ringo facing, guard links, and respawn timers).
    AralLegacy,
    /// Single-player ARAL bots mode (`BattleRoyaleBotsSolo`) on solo dynamic slots.
    AralSolo,
    /// 3v3 Halcyon Fold or Blitz on solo control stream or dual-stream PvP.
    FoldBlitz,
    /// 5v5 Sovereign's Rise (native solo control stream or dual-stream PvP / Practice).
    FiveVFive,
}

/// Per-tick replication capabilities selected by [`ReplicationMode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReplicationModeProfile {
    pub(crate) mode: ReplicationMode,
    pub(crate) control_stream: bool,
    pub(crate) uses_solo_slots: bool,
    pub(crate) solo_hero_profile: bool,
}

impl ReplicationModeProfile {
    /// Computes the active [`ReplicationModeProfile`] for `room` for the current tick.
    pub(crate) fn for_room(room: &Room) -> Self {
        let native_solo = room.solo_scene() && room.seats[0].control_world;
        if room.legacy_aral() {
            Self {
                mode: ReplicationMode::AralLegacy,
                control_stream: true,
                uses_solo_slots: false,
                solo_hero_profile: false,
            }
        } else if room.known_queue == Some(KnownQueue::BattleRoyaleBotsSolo) {
            Self {
                mode: ReplicationMode::AralSolo,
                control_stream: native_solo,
                uses_solo_slots: true,
                solo_hero_profile: native_solo,
            }
        } else if fold_blitz::is_managed(room.known_queue) {
            Self {
                mode: ReplicationMode::FoldBlitz,
                control_stream: native_solo,
                uses_solo_slots: true,
                solo_hero_profile: native_solo,
            }
        } else {
            Self {
                mode: ReplicationMode::FiveVFive,
                control_stream: native_solo,
                uses_solo_slots: room.solo_scene()
                    || (room.shared_rise_scene() && room.world.is_5v5_enabled()),
                solo_hero_profile: native_solo,
            }
        }
    }

    const fn uses_legacy_aral(self) -> bool {
        matches!(self.mode, ReplicationMode::AralLegacy)
    }
}

/// Returns true for non-own-team mobile and neutral actors whose client visibility
/// is toggled via `0x042B` (`Opcode::ModifyVisibility`). Own-team units and static
/// lane structures (`Tower`, `Crystal`, `Armory`) remain visible via their spawn masks.
pub(crate) fn uses_visibility_toggle(viewer_team: u8, entity: &Entity) -> bool {
    entity.team != viewer_team
        && matches!(
            entity.kind,
            halcyon_sim::Kind::Hero | halcyon_sim::Kind::Minion | halcyon_sim::Kind::Neutral
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct VisibilityRow {
    state: u8,
    mask: u8,
    aux: u8,
}

impl VisibilityRow {
    pub(crate) fn message(self, actor_id: u32, team: u8) -> Message {
        self.wire_message(actor_id, team + 1)
    }

    fn wire_message(self, actor_id: u32, index: u8) -> Message {
        Message::actor_visibility(
            u32::from(wire_id(actor_id)),
            index,
            self.state,
            [self.mask, self.aux],
        )
    }
}

fn blitz_unit_rows(
    world: &World,
    actor: ActorView<'_>,
    team_visible: &[HashSet<u32>; 2],
) -> [VisibilityRow; 8] {
    let owner = if actor.team < 2 { actor.team + 1 } else { 0 };
    let revealed = actor.visibility_state().attack_revealed_mask != 0
        || (actor.kind == Kind::Neutral && world.blitz_camp_spawn_revealed(actor.id));
    std::array::from_fn(|index| {
        let row = index as u8;
        let normal = match row {
            1 => team_visible[0].contains(&actor.id),
            2 => team_visible[1].contains(&actor.id),
            _ => false,
        };
        let mask = if row == owner {
            MASK_FULL
        } else {
            (u8::from(normal) * VISIBILITY_BIT_NORMAL) | (u8::from(revealed) * VISIBILITY_BIT_BRUSH)
        };
        VisibilityRow {
            state: VISIBILITY_BIT_NORMAL,
            mask,
            aux: MASK_HIDDEN,
        }
    })
}

pub(crate) fn actor_visibility_message(actor_id: u32, viewer_team: u8, visible: bool) -> Message {
    VisibilityRow {
        state: VISIBILITY_BIT_NORMAL,
        mask: if visible { MASK_NORMAL } else { MASK_HIDDEN },
        aux: MASK_HIDDEN,
    }
    .message(actor_id, viewer_team)
}

/// Cache key for a hero's neutral-team (`0`) visibility row inside `Room::visibility_rows`.
const HERO_NEUTRAL_VIEWER_CACHE_KEY: u8 = u8::MAX - 1;
/// Cache key for a hero's shared spectator (`3..=7`) visibility row (or ARAL tower/minion
/// non-owner visibility row) inside `Room::visibility_rows`, keeping sim-team keys `0` and `1`
/// (wire indices `1` and `2`) intact.
const HERO_AUX_VIEWER_CACHE_KEY: u8 = u8::MAX;

/// Default `0x042B` visibility row held by an actor's own team (`actor.team + 1`) at spawn.
const DEFAULT_HERO_OWNER_ROW: VisibilityRow = VisibilityRow {
    state: VISIBILITY_BIT_NORMAL,
    mask: MASK_FULL,
    aux: MASK_HIDDEN,
};

/// Default `0x042B` visibility row held by non-team viewer slots (`0, 3..=7`) at hero spawn.
const DEFAULT_HERO_AUX_ROW: VisibilityRow = VisibilityRow {
    state: VISIBILITY_BIT_NORMAL,
    mask: MASK_HIDDEN,
    aux: MASK_HIDDEN,
};

/// Default `0x042B` visibility row held by non-owner viewer slots of an ARAL turret at spawn.
const DEFAULT_ARAL_TOWER_NON_OWNER_ROW: VisibilityRow = VisibilityRow {
    state: VISIBILITY_BIT_NORMAL,
    mask: MASK_NORMAL,
    aux: MASK_HIDDEN,
};

fn neutral_sees_actor(world: &World, pos: halcyon_sim::Position) -> bool {
    const SOLO_RISE_NEUTRAL_SIGHT_RADIUS: f32 = 11.0;
    if !world.is_solo_rise() {
        return false;
    }
    world.entities.iter_views().any(|e| {
        e.kind == Kind::Neutral
            && e.hp() > 0.0
            && (e.position().x - pos.x).hypot(e.position().y - pos.y)
                <= SOLO_RISE_NEUTRAL_SIGHT_RADIUS
    })
}

fn hero_aux_visibility_rows(
    world: &World,
    wire: &crate::abilities::AbilityWireState,
    actor: ActorView<'_>,
) -> (VisibilityRow, VisibilityRow) {
    let flags = actor.visibility_state();
    let pos = actor.position();
    let in_brush = world.in_brush(pos);
    let state = VisibilityBody::state_from_flags(in_brush, flags.stealthed);
    let globally_visible = wire.has_global_reveal(actor.id, world.tick);
    let global_true_sight = wire.has_global_true_sight(actor.id, world.tick);
    let attack_revealed = flags.attack_revealed_mask != 0;
    let neutral_sees = neutral_sees_actor(world, pos);
    let neutral_row = VisibilityRow {
        state,
        mask: VisibilityBody::neutral_viewer_mask(
            neutral_sees,
            globally_visible,
            attack_revealed,
            global_true_sight,
        ),
        aux: MASK_HIDDEN,
    };
    let spectator_row = VisibilityRow {
        state,
        mask: VisibilityBody::aux_viewer_mask(globally_visible, attack_revealed, global_true_sight),
        aux: MASK_HIDDEN,
    };
    (neutral_row, spectator_row)
}

#[cfg(test)]
fn hero_aux_visibility_row(
    world: &World,
    wire: &crate::abilities::AbilityWireState,
    actor: ActorView<'_>,
) -> VisibilityRow {
    hero_aux_visibility_rows(world, wire, actor).1
}

fn update_hero_cached_row(
    cache: &mut std::collections::HashMap<(u32, u8), VisibilityRow>,
    actor_id: u32,
    cache_key: u8,
    default_row: VisibilityRow,
    row: VisibilityRow,
) -> bool {
    let key = (actor_id, cache_key);
    let previous = cache.get(&key).copied().unwrap_or(default_row);
    if row == previous {
        return false;
    }
    if row == default_row {
        cache.remove(&key);
    } else {
        cache.insert(key, row);
    }
    true
}

fn append_hero_viewer_rows(
    out: &mut Vec<Message>,
    actor_id: u32,
    neutral_row: Option<VisibilityRow>,
    team_rows: [Option<VisibilityRow>; 2],
    spectator_row: Option<VisibilityRow>,
) {
    if let Some(neutral) = neutral_row {
        out.push(neutral.wire_message(actor_id, VisibilityBody::NEUTRAL_VIEWER));
    }
    if let Some(blue) = team_rows[0] {
        out.push(blue.message(actor_id, 0));
    }
    if let Some(red) = team_rows[1] {
        out.push(red.message(actor_id, 1));
    }
    if let Some(spectator) = spectator_row {
        for &index in &VisibilityBody::SPECTATOR_VIEWERS {
            out.push(spectator.wire_message(actor_id, index));
        }
    }
}

#[cfg(test)]
fn append_hero_visibility_rows(
    out: &mut Vec<Message>,
    actor_id: u32,
    viewer_team: u8,
    team_rows: Option<(VisibilityRow, Option<VisibilityRow>)>,
    aux_row: Option<VisibilityRow>,
) {
    let mut ordered_teams = [None, None];
    if let Some((row, enemy_row)) = team_rows {
        ordered_teams[usize::from(viewer_team)] = Some(row);
        if let Some(enemy_row) = enemy_row {
            ordered_teams[usize::from(1 - viewer_team)] = Some(enemy_row);
        }
    }
    append_hero_viewer_rows(out, actor_id, aux_row, ordered_teams, aux_row);
}

/// True-sight radius of living lane turrets (`Kind::Tower`, matching `aral_tower.stats.sight()`).
const TOWER_TRUE_SIGHT_RADIUS: f32 = 10.625;
/// Maximum vision radius of a deployed Scout Cam (`VisionTotem 392`).
const SCOUT_CAM_VISION_RADIUS: f32 = 10.0;
/// Maximum vision radius of a deployed Scout Trap (`ScoutTrap 388`).
const SCOUT_TRAP_SIGHT_RADIUS: f32 = 6.0;
/// Maximum vision radius of a deployed Ylva mine (`YlvaTrap 437` / `YlvaShatteredFangTrap 438`).
const YLVA_MINE_SIGHT_RADIUS: f32 = 6.0;

/// Returns whether any living turret (`Kind::Tower`) belonging to `team` grants open-ground true
/// sight (`VISIBILITY_BIT_STEALTH` `0x04`) over `pos` (retail ARAL `ff8a37e1` #32030..#32429,
/// `8033dd36` #27225..#27623, and Solo Rise `c65272bb` emit `ma = 5/7` on enemy heroes and lane
/// minions inside turret sight range).
fn turret_has_true_sight(world: &World, team: u8, pos: halcyon_sim::Position) -> bool {
    if !(world.is_aral_lane() || world.is_solo_rise()) || world.in_brush(pos) {
        return false;
    }
    (0..world.entities.len()).any(|i| {
        let e = &world.entities[i];
        let tower_pos = world.entities.position(i);
        e.kind == Kind::Tower
            && e.team == team
            && world.entities.hp(i) > 0.0
            && (tower_pos.x - pos.x).hypot(tower_pos.y - pos.y) <= TOWER_TRUE_SIGHT_RADIUS
    })
}

/// Returns whether `team` has a deployed Scout Cam (`VisionTotem 392`) within
/// [`SCOUT_CAM_VISION_RADIUS`] of `pos` regardless of brush boundaries (where `nav.can_see`
/// rejects cross-brush sight). Retail ARAL (`ff8a37e1` #50931/#51027/#51436, `8033dd36` #5689)
/// sets `masks[1] = MASK_NORMAL` (`1`) and `VISIBILITY_BIT_STEALTH` (`0x04`) on brush actors
/// within range of an opposing cam outside that brush without granting brush bit `0x02`.
fn has_scout_cam_radius_sight(world: &World, team: u8, pos: halcyon_sim::Position) -> bool {
    world.vision_devices().any(|device| {
        device.kind == halcyon_sim::VisionDeviceKind::ScoutCam
            && device.team == team
            && (device.point.x - pos.x).hypot(device.point.y - pos.y) <= SCOUT_CAM_VISION_RADIUS
    })
}

/// Returns whether `team` has a stationary non-true-sight vision trap (`ScoutTrap 388` or Ylva
/// mine `437`/`438`) covering `pos` on ARAL, setting `masks[1] = MASK_NORMAL` (`1`) without
/// raising `VISIBILITY_BIT_STEALTH` (`0x04`) (`8033dd36` #6353: `2/1/{0,1,2,3}/1`, `2/3/{0,2}/1`).
fn has_aral_trap_sight(world: &World, team: u8, pos: halcyon_sim::Position) -> bool {
    if !world.is_aral_lane() {
        return false;
    }
    let has_scout_trap = world.vision_devices().any(|device| {
        device.kind == halcyon_sim::VisionDeviceKind::ScoutTrap
            && device.team == team
            && (device.point.x - pos.x).hypot(device.point.y - pos.y) <= SCOUT_TRAP_SIGHT_RADIUS
    });
    if has_scout_trap {
        return true;
    }
    world.active_combat_children().any(|child| {
        matches!(
            child.template,
            halcyon_data::CombatChildTemplate::YlvaTrap
                | halcyon_data::CombatChildTemplate::YlvaShatteredFangTrap
        ) && world
            .entities
            .gameplay_index(child.owner)
            .is_some_and(|idx| world.entities[idx].team == team)
            && (child.position.x - pos.x).hypot(child.position.y - pos.y) <= YLVA_MINE_SIGHT_RADIUS
    })
}

pub(crate) fn actor_visibility_rows(
    world: &World,
    idx: usize,
    actor: ActorView<'_>,
    viewer: u8,
    visible: bool,
) -> (VisibilityRow, Option<VisibilityRow>) {
    actor_visibility_rows_with_global(world, None, idx, actor, viewer, visible)
}

fn actor_visibility_rows_with_global(
    world: &World,
    wire: Option<&crate::abilities::AbilityWireState>,
    idx: usize,
    actor: ActorView<'_>,
    viewer: u8,
    visible: bool,
) -> (VisibilityRow, Option<VisibilityRow>) {
    let flags = actor.visibility_state();
    let pos = actor.position();
    let in_brush = world.in_brush(pos);
    // ARAL 00 #65471 and #65478, 07 #41704 and #41719; Solo Rise c65272bb.
    // Normal sight (0x01), brush / attack reveal (0x02), and true sight / stealth
    // detection (0x04) compose as independent bitflags: open-ground true sight
    // without brush or attack reveal produces 0x05 (`MASK_NORMAL_STEALTH`),
    // while adding brush or attack reveal produces 0x07 (`MASK_TRUE_SIGHT`).
    // In ARAL (`ff8a37e1` #5659/#5905/#6405, `8033dd36`, `b98d3255`), scout-camera
    // vision additionally sets `masks[1]` (`0x01` open ground, `0x07` brush) while
    // `masks[0]` tracks unit sight independently (`4/5/6/7` open ground, `0/1/2/3` brush),
    // and ScoutTrap vision sets `masks[1] = 0x01` without raising bit `0x04` (`0/1/2/3`).
    let state = VisibilityBody::state_from_flags(in_brush, flags.stealthed);
    let globally_visible = wire.is_some_and(|w| w.has_global_reveal(actor.id, world.tick));
    let global_true_sight = wire.is_some_and(|w| w.has_global_true_sight(actor.id, world.tick));
    let team_row = |team: u8, team_sees: bool| {
        let attack_revealed = ((actor.kind == Kind::Hero
            && (world.is_aral_lane() || world.is_solo_rise()))
            || (actor.kind == Kind::Minion && world.is_aral_lane()))
            && flags.attack_revealed_mask & (1 << team) != 0;
        let scout_cam_sight = world.is_aral_lane() && world.has_scout_cam_sight(team, pos);
        let cross_brush_cam_sight = world.is_aral_lane()
            && in_brush
            && !scout_cam_sight
            && has_scout_cam_radius_sight(world, team, pos);
        let scout_trap_sight =
            !scout_cam_sight && !cross_brush_cam_sight && has_aral_trap_sight(world, team, pos);
        let turret_ts = turret_has_true_sight(world, team, pos);
        let aux = if scout_cam_sight {
            VisibilityBody::aux_mask_from_flags(true, in_brush)
        } else if cross_brush_cam_sight || (scout_trap_sight && (team_sees || in_brush)) {
            MASK_NORMAL
        } else {
            MASK_HIDDEN
        };
        if global_true_sight {
            return VisibilityRow {
                state,
                mask: halcyon_protocol::MASK_TRUE_SIGHT,
                aux,
            };
        }
        const BRUSH_UNIT_SIGHT_RADIUS: f32 = 13.0;
        let unit_normal = world.any_ally_within_sight(team, pos);
        let unit_in_brush = in_brush
            && unit_normal
            && world.entities.iter_views().any(|ally| {
                if ally.team != team || ally.hp() <= 0.0 {
                    return false;
                }
                let ally_pos = ally.position();
                if !world.in_brush(ally_pos)
                    || (ally_pos.x - pos.x).hypot(ally_pos.y - pos.y) > BRUSH_UNIT_SIGHT_RADIUS
                {
                    return false;
                }
                let mid = halcyon_sim::Position {
                    x: (ally_pos.x + pos.x) * 0.5,
                    y: (ally_pos.y + pos.y) * 0.5,
                };
                world.in_brush(mid)
            });
        if !team_sees {
            let normal = globally_visible || (in_brush && unit_normal);
            let mask =
                VisibilityBody::mask_from_flags(normal, attack_revealed, cross_brush_cam_sight);
            return VisibilityRow { state, mask, aux };
        }
        if scout_cam_sight || cross_brush_cam_sight || scout_trap_sight {
            let normal = unit_normal || globally_visible;
            let flare_true_sight = world.sees_stealth(team, pos);
            let stealth = if in_brush {
                cross_brush_cam_sight
                    || flags.stealthed
                    || flare_true_sight
                    || (!scout_cam_sight && flags.true_sight_mask & (1 << team) != 0)
            } else {
                scout_cam_sight || flags.stealthed || flare_true_sight || turret_ts
            };
            let brush = if in_brush {
                attack_revealed || unit_in_brush
            } else {
                attack_revealed
            };
            let mask = VisibilityBody::mask_from_flags(normal, brush, stealth);
            return VisibilityRow { state, mask, aux };
        }
        let has_true_sight = flags.true_sight_mask & (1 << team) != 0 || turret_ts;
        let brush = in_brush || attack_revealed;
        let stealth = flags.stealthed || has_true_sight;
        VisibilityRow {
            state,
            mask: VisibilityBody::mask_from_flags(true, brush, stealth),
            aux: MASK_HIDDEN,
        }
    };
    let owner_row_for = |owner_team: u8| {
        let owner_aux =
            if world.is_aral_lane() && in_brush && world.has_scout_cam_sight(owner_team, pos) {
                VisibilityBody::aux_mask_from_flags(true, true)
            } else {
                MASK_HIDDEN
            };
        VisibilityRow {
            state,
            mask: MASK_FULL,
            aux: owner_aux,
        }
    };
    if actor.team == viewer {
        let enemy_team = 1 - viewer;
        let enemy_row = team_row(enemy_team, world.visible_index(enemy_team, idx));
        return (owner_row_for(viewer), Some(enemy_row));
    }
    let other_row = (actor.kind == Kind::Hero && actor.team < 2).then(|| owner_row_for(actor.team));
    (team_row(viewer, visible), other_row)
}

/// Special hero visibility needs explicit rows even when the actor is already declared.
pub(crate) fn append_special_hero_visibility(
    out: &mut Batch,
    world: &World,
    index: usize,
    actor: ActorView<'_>,
    viewer: u8,
) -> bool {
    if actor.kind != Kind::Hero {
        return false;
    }
    let flags = actor.visibility_state();
    let marked = world.is_aral_lane() && flags.attack_revealed_mask != 0;
    if !flags.stealthed
        && flags.true_sight_mask == 0
        && !marked
        && !world.in_brush(actor.position())
    {
        return false;
    }
    let (row, enemy_row) = actor_visibility_rows(world, index, actor, viewer, true);
    out.push(row.message(actor.id, viewer));
    if let Some(row) = enemy_row {
        out.push(row.message(actor.id, 1 - viewer));
    }
    true
}

/// Native attack visibility effects share a self-targeted compact buff with a 2.2 s duration.
pub(crate) fn attack_reveal_buff_message(
    actor_id: u32,
    instance: u32,
    definition: halcyon_protocol::BuffDefinition,
) -> Option<Message> {
    attack_sight_message(actor_id, actor_id, instance, definition)
}

fn attack_sight_message(
    source: u32,
    target: u32,
    instance: u32,
    definition: halcyon_protocol::BuffDefinition,
) -> Option<Message> {
    let (source, target) = (wire_id(source), wire_id(target));
    if source == u16::MAX || target == u16::MAX {
        return None;
    }
    halcyon_protocol::BuffApplication {
        prefix: halcyon_protocol::BuffPrefix {
            target: u32::from(target),
            source: u32::from(source),
            duration_bits: halcyon_sim::ATTACK_REVEAL_DURATION_BITS,
            instance,
            definition: definition.as_raw(),
        },
        extras: None,
        suffix: &[0; 6],
    }
    .to_message()
    .ok()
}

pub(crate) use npc_attack::AttackReveal;
#[cfg(test)]
use npc_attack::{AttackReleaseEffects, release_reveals_globally};
struct ReplicationFrame<'a> {
    profile: ReplicationModeProfile,
    contacts: &'a contacts::Plan<'a>,
    deltas: &'a ActorDeltaBatch,
    events: &'a [Event],
    releases: &'a npc_attack::Releases,
    fallen: HashSet<u32>,
    postgame: Option<u32>,
    facing_targets: [Option<u32>; aral::SEATS],
}

impl ReplicationFrame<'_> {
    fn is_born(&self, id: u32) -> bool {
        self.deltas.added.contains(&id)
    }
}

impl Room {
    /// Allocates an initial entity spawn declaration driven by `profile`.
    pub(crate) fn allocate_declaration_for_profile(
        &mut self,
        profile: ReplicationModeProfile,
        index: usize,
        team: u8,
        born: bool,
    ) -> Option<Message> {
        match profile.mode {
            ReplicationMode::FoldBlitz => {
                fold_blitz::allocate_declaration(self, index, profile.solo_hero_profile, born)
            }
            ReplicationMode::AralSolo => fold_blitz::allocate_aral_solo_declaration(self, index),
            ReplicationMode::AralLegacy => {
                let e = self.world.entities.view(index);
                self.aral_slots
                    .declaration(
                        &self.world,
                        e,
                        &self.picks,
                        self.data.as_deref(),
                        team,
                        born,
                    )
                    .map(|msg| crate::room::populate_hero_spawn(self, e, msg))
            }
            ReplicationMode::FiveVFive => {
                let e = self.world.entities.view(index);
                let known_summon = e.kind == Kind::Minion
                    && e.owner.is_some()
                    && crate::modes::scene::spawn_common::summon_skin_for_template(e.type_id)
                        .is_some();
                let decl = if profile.control_stream || profile.uses_solo_slots || known_summon {
                    self.solo_slots.declaration_at(
                        &self.world,
                        e,
                        &self.picks,
                        self.data.as_deref(),
                        born,
                    )
                } else {
                    Some(
                        messages::hero_spawn_body(
                            Some(&self.world),
                            e,
                            &self.picks,
                            self.data.as_deref(),
                        )
                        .encode(),
                    )
                };
                decl.map(|msg| crate::room::populate_hero_spawn(self, e, msg))
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn allocate_entity_declaration(
        &mut self,
        index: usize,
        team: u8,
        native_solo: bool,
        legacy_aral: bool,
        born: bool,
    ) -> Option<Message> {
        let mut profile = ReplicationModeProfile::for_room(self);
        if legacy_aral {
            profile.mode = ReplicationMode::AralLegacy;
            profile.control_stream = true;
        } else if matches!(profile.mode, ReplicationMode::FiveVFive) {
            profile.control_stream = native_solo;
            profile.solo_hero_profile = native_solo;
        } else {
            profile.solo_hero_profile = native_solo;
        }
        self.allocate_declaration_for_profile(profile, index, team, born)
    }

    pub(crate) fn collect_camp_messages(&mut self) -> (Batch, [Batch; 2]) {
        let _ = self.world.take_5v5_camp_transitions();
        self.camp_markers.update(&self.world)
    }

    pub(crate) fn next_attack_parities(&mut self, events: &[Event]) -> Vec<bool> {
        let mut parities = Vec::with_capacity(events.len());
        for ev in events {
            let alt = match *ev {
                Event::Combat(CombatEvent::Attack {
                    source, projectile, ..
                }) if self
                    .world
                    .entities
                    .gameplay_index(source)
                    .is_some_and(|idx| {
                        self.world.entities[idx].type_id == EntityTemplate::Idris.as_raw()
                    }) =>
                {
                    self.ability_wire.select_idris_swing(
                        source,
                        self.world.tick,
                        projectile.is_some(),
                    )
                }
                Event::Combat(CombatEvent::Attack { source, .. }) => {
                    let entry = self.attack_swing_parity.entry(source).or_insert(false);
                    let current = *entry;
                    *entry = !current;
                    current
                }
                _ => false,
            };
            parities.push(alt);
        }
        parities
    }

    // Snapshot builders also need fresh grants while borrowing the world.
    pub(crate) fn allocate_combat_buff_instance(&self) -> u32 {
        use std::sync::atomic::Ordering::Relaxed;
        self.next_combat_buff_instance
            .try_update(Relaxed, Relaxed, |id| {
                Some(if id >= 1_000_000 { 100_000 } else { id + 1 })
            })
            .expect("buff instance allocation always advances")
    }

    #[cfg(test)]
    pub(crate) fn replicate(&mut self, events: &[Event]) {
        let _ = self.world.take_actor_deltas();
        let empty = ActorDeltaBatch::default();
        self.replicate_with_camps(events, &empty, &[Vec::new(), Vec::new()]);
    }

    #[cfg(test)]
    pub(crate) fn replicate_with_camps(
        &mut self,
        events: &[Event],
        actor_deltas: &ActorDeltaBatch,
        team_camps: &[Batch; 2],
    ) {
        let parities = self.next_attack_parities(events);
        let reveals = self.next_attack_reveals(events);
        self.replicate_with_camps_and_parities(
            events,
            actor_deltas,
            team_camps,
            &parities,
            &reveals,
        );
    }

    #[cfg(test)]
    pub(crate) fn replicate_with_camps_and_parities(
        &mut self,
        events: &[Event],
        actor_deltas: &ActorDeltaBatch,
        team_camps: &[Batch; 2],
        attack_parities: &[bool],
        attack_reveals: &[AttackReveal],
    ) {
        let frames = self.build_replication_frames(
            events,
            actor_deltas,
            team_camps,
            attack_parities,
            attack_reveals,
        );
        self.flush_seat_frames(frames);
    }

    #[cfg(test)]
    pub(crate) fn build_replication_frames(
        &mut self,
        events: &[Event],
        actor_deltas: &ActorDeltaBatch,
        team_camps: &[Batch; 2],
        attack_parities: &[bool],
        attack_reveals: &[AttackReveal],
    ) -> Vec<SeatTickFrame> {
        let contacts = contacts::Plan::prepare(self, events);
        let releases =
            npc_attack::Releases::prepare(self, &contacts, attack_parities, attack_reveals);
        let mut frames =
            self.project_replication_frames(&contacts, actor_deltas, team_camps, &releases);
        if self.legacy_aral() {
            let frame = crate::abilities::hero_wire::prepare_aral(self, &contacts, &frames);
            crate::abilities::hero_wire::route_aral(self, frame, &mut frames);
        }
        // This test path builds impacts without the later launch pass.
        npc_projectile::retire(self, events);
        frames
    }

    /// Build all teams using the exact plan already prepared for observers.
    /// No network writes occur until each recipient has its ordered phases.
    pub(crate) fn project_replication_frames(
        &mut self,
        contacts: &contacts::Plan<'_>,
        actor_deltas: &ActorDeltaBatch,
        team_camps: &[Batch; 2],
        releases: &npc_attack::Releases,
    ) -> Vec<SeatTickFrame> {
        let events = contacts.events();
        let fallen: HashSet<u32> = events
            .iter()
            .filter_map(|event| match event {
                Event::Lifecycle(LifecycleEvent::Death { id, .. }) => Some(*id),
                _ => None,
            })
            .collect();
        self.wire_buff_instances.mark_deaths(&fallen);
        // The death, its recovery shot and the stat orb come from separate
        // passes. Seats combine them; let observers do the same.
        if self.known_queue == Some(KnownQueue::SoloBots)
            && self.world.is_5v5_enabled()
            && events.iter().any(|event| {
                matches!(
                    event,
                    Event::Objective(halcyon_sim::ObjectiveEvent::TreantReward {
                        change: halcyon_sim::map_5v5::TreantRewardChange::Launched {
                            orb: halcyon_sim::map_5v5::TreantOrb::Recovery,
                        },
                        ..
                    })
                )
            })
        {
            self.hold_observers();
        }
        let profile = ReplicationModeProfile::for_room(self);
        let postgame = result_frames::lost_crystal(&self.world);
        let facing_targets = if profile.uses_legacy_aral() {
            self.ringo_attacks.observe(events, &self.world)
        } else {
            [None; aral::SEATS]
        };
        let frame = ReplicationFrame {
            profile,
            contacts,
            deltas: actor_deltas,
            events,
            releases,
            fallen,
            postgame,
            facing_targets,
        };
        let mut seat_frames = vec![SeatTickFrame::default(); self.seats.len()];
        if profile.uses_legacy_aral() {
            messages::aral_contacts::remember_skye(self, events, &mut seat_frames);
        }
        if events.iter().any(|event| {
            matches!(
                event,
                Event::Combat(CombatEvent::Damage {
                    effect: halcyon_sim::ImpactEffect::RonaIntoTheFray,
                    ..
                })
            )
        }) {
            self.hold_observers();
            for frame in &mut seat_frames {
                frame.rona_landing = true;
            }
        }
        if self.world.is_5v5_enabled() && !frame.fallen.is_empty() {
            let finishes: Vec<_> = events
                .iter()
                .filter_map(|event| CampFinisher::from_event(self, event, events))
                .collect();
            if !finishes.is_empty() {
                self.hold_observers();
                let shared: std::sync::Arc<[_]> = finishes.into();
                for frame in &mut seat_frames {
                    frame.camp_finishers = Some(shared.clone());
                }
            }
            // Team visibility below drops dead actors and clears their holds.
            for (delivery, viewer) in seat_frames.iter_mut().zip(&self.world.entities) {
                let team = usize::from(viewer.team);
                if team < self.visible.len() {
                    delivery
                        .visible_deaths
                        .extend(frame.fallen.iter().copied().filter(|id| {
                            self.visible[team].contains(id)
                                && !self.visibility_hold_until[team].contains_key(id)
                        }));
                }
            }
        }
        let team_visible = self.compute_team_visibility(profile);
        for (team, camps) in team_camps.iter().enumerate() {
            self.replicate_team_into_frames(team, &frame, &team_visible, camps, &mut seat_frames);
        }
        if frame.profile.uses_solo_slots {
            for &id in &actor_deltas.removed {
                self.solo_slots.released(id);
            }
            for ev in events {
                if let Event::Lifecycle(LifecycleEvent::Death { id, .. }) = *ev {
                    self.solo_slots.released(id);
                }
            }
        }
        seat_frames
    }

    /// Flushes each seat's single causally ordered [`SeatTickFrame`] in one `peer.send()`.
    /// Teammates receiving identical batches share one encrypted [`transport::TeamBatch`].
    pub(crate) fn flush_seat_frames(&mut self, seat_frames: Vec<SeatTickFrame>) {
        if let Some(finishes) = seat_frames
            .first()
            .and_then(|frame| frame.camp_finishers.as_deref())
        {
            self.splice_observer_scenes(|_, batch| {
                for finisher in finishes {
                    finisher.place(batch);
                }
            });
        }
        let rona_landing = seat_frames.first().is_some_and(|frame| frame.rona_landing);
        self.release_observers(|batch| {
            crate::abilities::hero_wire::order_treant_orbs(batch);
            if rona_landing {
                order_ruptured_ground(batch);
            }
        });
        let tick = self.world.tick;
        let mut combined_per_seat: Vec<Option<(u8, Batch)>> = Vec::with_capacity(seat_frames.len());
        let standard_blitz = self.is_standard_blitz();
        let fold_solo_bots = matches!(
            self.known_queue,
            Some(KnownQueue::StandardBotsSolo | KnownQueue::SoloBotsFold)
        );
        let reconciles_hp = standard_blitz || fold_solo_bots;
        let hp_cap_world = (self.world.is_aral_lane() || reconciles_hp).then_some(&self.world);
        let mut grants = messages::aral_contacts::Grants::default();
        for (seat_idx, mut frame) in seat_frames.into_iter().enumerate() {
            // Leave room for HP reconciliation after observed impacts and
            // before the final cleanup/clock phase.
            let mut cleanup = if reconciles_hp {
                std::mem::take(&mut frame.phase5_cleanup_clock)
            } else {
                Vec::new()
            };
            let applied_items = frame
                .phase1_declare_aoi
                .iter()
                .filter(|m| {
                    matches!(
                        m.known_opcode(),
                        Some(
                            crate::Opcode::ItemGrant
                                | crate::Opcode::ConsumeItem
                                | crate::Opcode::ItemActivated
                        )
                    )
                })
                .count();
            let returns = std::mem::take(&mut frame.aral_returns);
            let finishes = frame.camp_finishers.take();
            let skye_before = frame.skye_before.take();
            let mut combined = frame.into_combined_for_mode(self.world.is_aral_lane());
            if rona_landing {
                order_ruptured_ground(&mut combined);
            }
            crate::abilities::hero_wire::order_dash_plays(&self.world, &mut combined);
            if let Some(view) = self.scene_views.get(seat_idx) {
                crate::abilities::hero_wire::afterburn::order(&self.world, view, &mut combined);
            }
            if self.world.is_5v5_enabled() && self.solo_scene() {
                slots::point_move::pair_solo_cast_stops(&self.world, &mut combined);
            }
            if self.world.is_5v5_enabled() {
                if let Some(finishes) = finishes {
                    for finisher in finishes.iter() {
                        finisher.place(&mut combined);
                    }
                }
                crate::abilities::hero_wire::order_treant_orbs(&mut combined);
            }
            if !self.legacy_aral() && (!combined.is_empty() || !cleanup.is_empty()) {
                messages::aral_contacts::attack_markers(
                    self,
                    seat_idx,
                    &mut combined,
                    &mut cleanup,
                    &mut grants,
                );
            }
            if self.legacy_aral() {
                messages::aral_contacts::finish(
                    self,
                    seat_idx,
                    &mut combined,
                    skye_before.as_deref().unwrap_or_default(),
                    &mut grants,
                );
            }
            if let Some(view) = self.scene_views.get_mut(seat_idx) {
                view.mirror
                    .observe_frame(&combined, tick, applied_items, hp_cap_world);
                if self.known_queue == Some(KnownQueue::SoloBots) && self.world.is_5v5_enabled() {
                    view.mirror.observe_rise_frame(&self.world, &combined);
                    // The pad boost decays between route updates. Only a
                    // viewer with the pulse can predict the boosted walk.
                    for (index, hero) in self
                        .world
                        .entities
                        .iter()
                        .take_while(|h| h.kind == Kind::Hero)
                        .enumerate()
                    {
                        if view.mirror.get(hero.id).is_some_and(|a| {
                            a.active_move.is_some()
                                && a.rise_homeguard
                                    .and_then(|handle| a.active_buffs.get(&handle))
                                    .is_some_and(|&end| end > tick)
                        }) {
                            view.mirror.update_active_move_speed(
                                hero.id,
                                self.world.actor_move_speed_snapshot(index).effective,
                            );
                        }
                    }
                }
                if reconciles_hp && self.seats[seat_idx].gameplay_peer().is_some() {
                    if standard_blitz {
                        view.mirror.observe_published_walks(&self.world);
                    }
                    hero_progress::reconcile_hp(&self.world, &mut view.mirror, &mut combined);
                }
                // Recover hidden healing after this tick's hits and public
                // regen. An ordinary reveal never resets bars or discloses
                // damage taken in fog (see aral_tests).
                for index in returns {
                    let hero = self.world.entities.view(index);
                    if let Some(sent) = view.mirror.get_mut(hero.id)
                        && !sent.dead
                        && hero.hp() > 0.
                        && sent.last_known_hp > 0.
                        && hero.hp() - sent.last_known_hp >= messages::MIN_HP_RESOURCE_DELTA
                    {
                        combined.push(
                            halcyon_protocol::ResourceChange {
                                actor: wire_id(hero.id).into(),
                                value: hero.hp() - sent.last_known_hp,
                                index: halcyon_protocol::ActorResource::Hp.raw(),
                                set_mode: 0,
                                flags: [1, 0],
                            }
                            .message(),
                        );
                        sent.last_known_hp = hero.hp();
                    }
                }
                view.mirror.observe_flush(&cleanup, tick);
                view.mirror.reconcile_view_pace(
                    &self.world,
                    (self.known_queue == Some(KnownQueue::CasualAral)).then_some(seat_idx),
                    &mut combined,
                );
            }
            combined.extend(cleanup);
            for msg in &combined {
                if !matches!(
                    msg.known_opcode(),
                    Some(crate::Opcode::ApplyBuffCompact | crate::Opcode::ApplyBuffExtended)
                ) {
                    continue;
                }
                let Ok(halcyon_protocol::Fields::BuffApplication(app)) = msg.fields() else {
                    continue;
                };
                let def = app.prefix.definition;
                let is_true_sight =
                    def == halcyon_protocol::BuffDefinition::GloballyVisibleTrueSight.as_raw();
                let is_global_reveal =
                    def == halcyon_protocol::BuffDefinition::GloballyVisible.as_raw();
                if (!is_true_sight && !is_global_reveal)
                    || app.prefix.duration_bits
                        == halcyon_protocol::BuffApplication::INFINITE_DURATION_BITS
                {
                    continue;
                }
                let seconds = app.prefix.duration();
                if !seconds.is_finite() || seconds <= 0.0 {
                    continue;
                }
                let Some(sim_id) = self
                    .world
                    .entities
                    .iter()
                    .find(|e| u32::from(wire_id(e.id)) == app.prefix.target)
                    .map(|e| e.id)
                else {
                    continue;
                };
                let dur_ticks = (seconds * halcyon_sim::TICK_HZ as f32).ceil().max(1.0) as u64;
                if is_true_sight {
                    self.ability_wire
                        .record_global_true_sight(sim_id, tick + dur_ticks);
                } else {
                    self.ability_wire
                        .record_global_reveal(sim_id, tick + dur_ticks);
                }
            }
            if combined.is_empty() {
                combined_per_seat.push(None);
                continue;
            }
            let team = self.world.entities.get(seat_idx).map_or(0, |e| e.team);
            combined_per_seat.push(Some((team, combined)));
        }
        let mut sent = vec![false; combined_per_seat.len()];
        for i in 0..combined_per_seat.len() {
            if sent[i] {
                continue;
            }
            let Some((team, batch)) = combined_per_seat[i].take() else {
                continue;
            };
            sent[i] = true;
            let mut matching = vec![i];
            for j in (i + 1)..combined_per_seat.len() {
                if !sent[j]
                    && let Some((other_team, other_batch)) = &combined_per_seat[j]
                    && *other_team == team
                    && *other_batch == batch
                {
                    sent[j] = true;
                    combined_per_seat[j] = None;
                    matching.push(j);
                }
            }
            if matching.len() > 1 {
                let shared = transport::TeamBatch::new(batch);
                for seat_idx in matching {
                    if let Some(peer) = self.seats.get(seat_idx).and_then(Seat::gameplay_peer) {
                        peer.send(transport::Delivery::Team(shared.clone()));
                    }
                }
            } else if let Some(peer) = self.seats.get(i).and_then(Seat::gameplay_peer) {
                peer.send(transport::Delivery::Private(batch));
            }
        }
    }

    fn compute_team_visibility(&mut self, profile: ReplicationModeProfile) -> [HashSet<u32>; 2] {
        let tick = self.world.tick;
        let standard_blitz = self.is_standard_blitz();
        let legacy_aral = profile.uses_legacy_aral();
        let mut active_team = [false; 2];
        for (seat, actor) in self.seats.iter().zip(&self.world.entities) {
            if seat.gameplay_peer().is_some() && usize::from(actor.team) < 2 {
                active_team[usize::from(actor.team)] = true;
            }
        }
        let mut sets = [HashSet::new(), HashSet::new()];
        for team in 0..2 {
            // In modern full-broadcast modes, compute both teams' visibility even if only one
            // team has an attached human seat so `blitz_unit_rows` and hero rows stay identical.
            if legacy_aral && !active_team[team] {
                continue;
            }
            for idx in 0..self.world.entities.len() {
                let (id, hp, mut is_visible) = {
                    let e = self.world.entities.view(idx);
                    (
                        e.id,
                        e.hp(),
                        e.hp() > 0.
                            && ((standard_blitz && matches!(e.kind, Kind::Tower | Kind::Crystal))
                                || self.world.visible(team as u8, &e)),
                    )
                };
                if hp <= 0. {
                    self.visibility_hold_until[team].remove(&id);
                    continue;
                }
                if is_visible {
                    self.visibility_hold_until[team].remove(&id);
                } else if self.visible[team].contains(&id)
                    && uses_visibility_toggle(team as u8, &self.world.entities.view(idx))
                {
                    let e = self.world.entities.view(idx);
                    let stealthed = self.world.is_stealthed(idx);
                    // Hold open-ground visibility for `VISIBILITY_HOLD_TICKS` (1.80s) across
                    // wall-LOS and sight-radius edges when an ally is still within `<= 22.0u`,
                    // eliminating 0x042B flicker on smooth walkers while hiding immediately on
                    // brush/stealth or teleports.
                    let e_pos = e.position();
                    let near_ally_vision = self.world.any_ally_within_sight(team as u8, e_pos)
                        || self.world.entities.iter_views().any(|ally| {
                            ally.team == team as u8
                                && ally.hp() > 0.0
                                && (ally.position().x - e_pos.x).hypot(ally.position().y - e_pos.y)
                                    <= 22.0
                        });
                    let hold_eligible =
                        !stealthed && !self.world.in_brush(e_pos) && near_ally_vision;
                    if hold_eligible {
                        let until = *self.visibility_hold_until[team]
                            .entry(id)
                            .or_insert(tick + VISIBILITY_HOLD_TICKS);
                        if tick < until {
                            is_visible = true;
                        }
                    } else {
                        self.visibility_hold_until[team].remove(&id);
                    }
                } else {
                    self.visibility_hold_until[team].remove(&id);
                }
                if is_visible {
                    sets[team].insert(id);
                }
            }
        }
        sets
    }

    fn append_sight_snapshot(
        &self,
        actor_id: u32,
        team_seats: &[usize],
        seat_frames: &mut [SeatTickFrame],
        secondary_redeclared: bool,
    ) {
        let mut shared = Vec::new();
        // Incremental clients already hold the live payout and stack grants.
        if !self.world.uses_incremental_counters() {
            hero_progress::append_counter_snapshot(&mut shared, &self.world, actor_id);
        }
        let mut reconcile = None;
        if !secondary_redeclared
            && let Some((current, _)) = self.world.actor_secondary_resource(actor_id)
        {
            if hero_progress::uses_secondary_deltas(&self.world, self.known_queue, actor_id) {
                reconcile = Some(current);
            } else {
                shared.push(hero_progress::secondary_change(actor_id, current, true));
            }
        }
        for &seat in team_seats {
            let out = &mut seat_frames[seat].phase1_declare_aoi;
            out.extend_from_slice(&shared);
            if let Some(current) = reconcile {
                out.extend(hero_progress::reconcile_secondary(
                    &self.scene_views[seat].mirror,
                    actor_id,
                    current,
                ));
            }
        }
    }

    fn replicate_team_into_frames(
        &mut self,
        team: usize,
        frame: &ReplicationFrame<'_>,
        team_visible: &[HashSet<u32>; 2],
        team_camps: &Batch,
        seat_frames: &mut [SeatTickFrame],
    ) {
        let team_seats: Vec<usize> = self
            .seats
            .iter()
            .zip(&self.world.entities)
            .enumerate()
            .filter(|(_, (seat, actor))| {
                usize::from(actor.team) == team && seat.gameplay_peer().is_some()
            })
            .map(|(i, _)| i)
            .collect();
        if team_seats.is_empty() {
            return;
        }
        let tick = self.world.tick;
        let legacy_aral = frame.profile.uses_legacy_aral();
        let standard_blitz = self.is_standard_blitz();
        let hide_human_paths = self.shared_scene();
        let declaration_seats: Vec<usize> = if frame.profile.control_stream
            || matches!(frame.profile.mode, ReplicationMode::FoldBlitz)
            || (self.shared_rise_scene() && self.world.is_5v5_enabled())
        {
            team_seats
                .iter()
                .copied()
                .filter(|&i| {
                    let seat = &self.seats[i];
                    !frame.profile.control_stream
                        || (seat.peers[1].is_none()
                            && (seat.preamble.confirmed() || seat.control_events_ready()))
                })
                .collect()
        } else {
            Vec::new()
        };
        // Once registered, these actors stay in the stream through fog. A
        // 042B mask change is not a deletion or a second 03F2.
        let full_broadcast = !legacy_aral && !declaration_seats.is_empty();
        // A native Rise player has fewer free effect objects than actor
        // slots. An idle ten-player game reached 1024/1024 at 115 dynamic
        // declarations. Delay first sight of opposing waves and camp units
        // just as on reconnect. Keep roster, structures, markers, summons,
        // the observer feed and measured Solo birth sequence independent.
        let first_sight = full_broadcast && self.shared_rise_scene() && self.world.is_5v5_enabled();

        // ------------------------------------------------------------------
        // Phase 1: Declarations, center shop birth, authoritative 0x042B visibility
        // ------------------------------------------------------------------
        let mut shared_decls = Vec::new();
        if standard_blitz && tick == halcyon_sim::map_blitz::BLITZ_WAVE_START {
            fold_blitz::append_center_shop_birth(&mut shared_decls);
        }
        let mut per_seat_decls: Vec<(usize, Batch)> = declaration_seats
            .iter()
            .map(|&seat| (seat, Vec::new()))
            .collect();
        let mut newly_declared = HashSet::new();
        let mut partial_spawns = HashSet::new();
        let mut secondary_redeclared = HashSet::new();

        // Team sight drives 042B and the opposing players' Blitz movement stream.
        let mut current = std::mem::take(&mut self.next_visible[team]);
        current.clear();
        // Full-map living gameplay entities broadcast continuously in `full_broadcast` modes.
        let mut broadcast_actors = HashSet::new();
        for idx in 0..self.world.entities.len() {
            let (id, hp) = {
                let e = self.world.entities.view(idx);
                (e.id, e.hp())
            };
            if hp <= 0. {
                continue;
            }
            let is_visible = team_visible[team].contains(&id);
            if !is_visible && !full_broadcast {
                continue;
            }
            if !declaration_seats.is_empty() {
                let missing = declaration_seats
                    .iter()
                    .filter(|&&seat| !self.scene_views[seat].knows(id))
                    .count();
                if first_sight && !is_visible && missing == declaration_seats.len() {
                    let e = &self.world.entities[idx];
                    if e.kind == Kind::Neutral
                        || (e.kind == Kind::Minion
                            && e.owner.is_none()
                            && EntityTemplate::from_raw(e.type_id)
                                .is_some_and(EntityTemplate::is_solo_lane_minion))
                    {
                        continue;
                    }
                }
                if missing == 0 {
                    if is_visible {
                        current.insert(id);
                    }
                    if full_broadcast {
                        broadcast_actors.insert(id);
                    }
                    continue;
                }
                let Some(message) = self.allocate_declaration_for_profile(
                    frame.profile,
                    idx,
                    team as u8,
                    frame.is_born(id),
                ) else {
                    continue;
                };
                if is_visible {
                    current.insert(id);
                }
                if full_broadcast {
                    broadcast_actors.insert(id);
                }
                let e = self.world.entities.view(idx);
                if missing == declaration_seats.len() {
                    newly_declared.insert(id);
                    fold_blitz::append_unit_declaration(
                        &self.world,
                        self.world.entities.view(idx),
                        message,
                        frame.is_born(id),
                        &mut shared_decls,
                    );
                    messages::append_hero_snapshot(&mut shared_decls, &self.world, e);
                    fold_blitz::append_blitz_score_snapshot(&mut shared_decls, e);
                } else {
                    let secondary = self
                        .world
                        .actor_secondary_resource(id)
                        .map(|(current, _)| current);
                    if secondary.is_some() {
                        secondary_redeclared.insert(id);
                    }
                    let secondary_changed = !self.visible[team].contains(&id)
                        || frame.events.iter().any(|event| {
                            matches!(
                                event,
                                Event::Progression(
                                    ProgressionEvent::Bloodrage { id: actor, .. }
                                        | ProgressionEvent::SecondaryResource { id: actor, .. }
                                ) if *actor == id
                            )
                        });
                    for (seat, decls) in &mut per_seat_decls {
                        if !self.scene_views[*seat].knows(id) {
                            partial_spawns.insert((*seat, id));
                            fold_blitz::append_unit_declaration(
                                &self.world,
                                e,
                                message.clone(),
                                frame.is_born(id),
                                decls,
                            );
                            messages::append_hero_snapshot(decls, &self.world, e);
                            // Only units on the shared stream need a common
                            // baseline. Fortified health decays locally, so a
                            // lower snapshot must never be rewound upward.
                            if shields::HeroShields::for_actor(&self.world, id).is_none() {
                                let current = e.shield_state();
                                let mut previous = self.actor_shields[team]
                                    .get(&id)
                                    .copied()
                                    .unwrap_or_default();
                                previous.fortified_health =
                                    previous.fortified_health.min(current.fortified_health);
                                messages::append_shields(decls, id, current, previous);
                            }
                            fold_blitz::append_blitz_score_snapshot(decls, e);
                            let viewer = team as u8;
                            let enemy_toggle = uses_visibility_toggle(viewer, &e);
                            if standard_blitz && matches!(e.kind, Kind::Minion | Kind::Neutral) {
                                for (index, row) in blitz_unit_rows(&self.world, e, team_visible)
                                    .into_iter()
                                    .enumerate()
                                {
                                    decls.push(row.wire_message(id, index as u8));
                                }
                            } else if enemy_toggle || (e.kind == Kind::Hero && e.team == viewer) {
                                let (row, enemy_row) =
                                    actor_visibility_rows(&self.world, idx, e, viewer, is_visible);
                                if enemy_toggle || row.state != VISIBILITY_BIT_NORMAL {
                                    decls.push(row.message(id, viewer));
                                    if let Some(enemy_row) = enemy_row {
                                        decls.push(enemy_row.message(id, 1 - viewer));
                                    }
                                }
                            }
                        } else if secondary_changed && let Some(value) = secondary {
                            if hero_progress::uses_secondary_deltas(
                                &self.world,
                                self.known_queue,
                                id,
                            ) {
                                // Keep ADD out of declarations_at so flush applies it once.
                                seat_frames[*seat].phase1_declare_aoi.extend(
                                    hero_progress::reconcile_secondary(
                                        &self.scene_views[*seat].mirror,
                                        id,
                                        value,
                                    ),
                                );
                            } else {
                                decls.push(hero_progress::secondary_change(id, value, true));
                            }
                        }
                    }
                }
            } else {
                if !self.visible[team].contains(&id) {
                    let Some(message) = self.allocate_declaration_for_profile(
                        frame.profile,
                        idx,
                        team as u8,
                        frame.is_born(id),
                    ) else {
                        continue;
                    };
                    newly_declared.insert(id);
                    fold_blitz::append_unit_declaration(
                        &self.world,
                        self.world.entities.view(idx),
                        message,
                        frame.is_born(id),
                        &mut shared_decls,
                    );
                    messages::append_hero_snapshot(
                        &mut shared_decls,
                        &self.world,
                        self.world.entities.view(idx),
                    );
                }
                current.insert(id);
            }
        }
        self.solo_structure_snapshot.append(&mut shared_decls);
        if self.world.is_5v5_enabled() {
            structure_effects::append_turret_effects(&mut shared_decls, &self.world);
        }
        for (seat, decls) in &mut per_seat_decls {
            if !decls.is_empty() {
                self.solo_structure_snapshot.append(decls);
                if self.world.is_5v5_enabled() {
                    structure_effects::append_turret_effects(decls, &self.world);
                }
                self.scene_views[*seat].declarations_at(decls, tick);
                seat_frames[*seat]
                    .phase1_declare_aoi
                    .extend(decls.iter().cloned());
            }
        }
        if !shared_decls.is_empty() {
            if !declaration_seats.is_empty() {
                for &seat in &declaration_seats {
                    self.scene_views[seat].declarations_at(&shared_decls, tick);
                }
            } else {
                for &seat in &team_seats {
                    self.scene_views[seat].declarations_at(&shared_decls, tick);
                }
            }
            for &seat in &team_seats {
                let out = &mut seat_frames[seat].phase1_declare_aoi;
                if self.world.is_solo_rise() {
                    self.scene_views[seat].append_rise_births(&self.world, &shared_decls, out);
                } else {
                    out.extend(shared_decls.iter().cloned());
                }
            }
        }

        if first_sight && (!newly_declared.is_empty() || !partial_spawns.is_empty()) {
            for &seat in &declaration_seats {
                let view = &self.scene_views[seat];
                captain::on_declaration(
                    &mut seat_frames[seat].phase1_declare_aoi,
                    &self.world,
                    |id| view.knows(id),
                    |id| newly_declared.contains(&id) || partial_spawns.contains(&(seat, id)),
                );
            }
        }

        // Authoritative `0x042B ModifyVisibility` updates.
        let viewer_team = team as u8;
        for id in &frame.deltas.removed {
            for index in 0..8 {
                self.visibility_rows[team].remove(&(*id, index));
            }
            self.visibility_rows[team].remove(&(*id, HERO_NEUTRAL_VIEWER_CACHE_KEY));
            self.visibility_rows[team].remove(&(*id, HERO_AUX_VIEWER_CACHE_KEY));
        }
        for idx in 0..self.world.entities.len() {
            let (actor_id, kind, actor_team, alive, vis_flags, actor_pos) = {
                let e = self.world.entities.view(idx);
                (
                    e.id,
                    e.kind,
                    e.team,
                    e.lifecycle().alive,
                    e.visibility_state(),
                    e.position(),
                )
            };
            if self.world.is_solo_rise()
                && matches!(kind, Kind::Tower | Kind::Minion | Kind::Neutral)
                && alive
                && !frame.fallen.contains(&actor_id)
            {
                let normal_sight = std::array::from_fn(|t| {
                    if !team_visible[t].contains(&actor_id) {
                        return false;
                    }
                    let sim_team = t as u8;
                    if vis_flags.attack_revealed_mask & (1 << sim_team) == 0 {
                        return true;
                    }
                    self.world.any_ally_within_sight(sim_team, actor_pos)
                        || self.world.sees_position(sim_team, actor_pos)
                        || vis_flags.true_sight_mask & (1 << sim_team) != 0
                });
                let true_sight = std::array::from_fn(|t| {
                    let sim_team = t as u8;
                    vis_flags.true_sight_mask & (1 << sim_team) != 0
                        || (kind != Kind::Tower
                            && turret_has_true_sight(&self.world, sim_team, actor_pos))
                });
                let mut handled = false;
                for &seat in &declaration_seats {
                    let view = &mut self.scene_views[seat];
                    if let Some(sent) = view.mirror.get(actor_id)
                        && sent.append_rise_visibility_with_sight(
                            self.world.entities.view(idx),
                            tick,
                            normal_sight,
                            true_sight,
                            &mut seat_frames[seat].phase1_declare_aoi,
                        )
                    {
                        handled = true;
                        view.mirror
                            .set_visible(actor_id, current.contains(&actor_id), tick);
                    }
                }
                if handled {
                    continue;
                }
            }
            if legacy_aral && kind == Kind::Tower && actor_team < 2 {
                let enemy_team = 1 - actor_team;
                if !alive || frame.fallen.contains(&actor_id) {
                    self.visibility_rows[team].remove(&(actor_id, HERO_AUX_VIEWER_CACHE_KEY));
                    self.visibility_rows[team].remove(&(actor_id, enemy_team));
                    continue;
                }
                let known_by_any = team_seats
                    .iter()
                    .any(|&seat| self.scene_views[seat].knows(actor_id));
                if !known_by_any {
                    continue;
                }
                let revealed = vis_flags.attack_revealed_mask != 0;
                let aux_row = VisibilityRow {
                    state: VISIBILITY_BIT_NORMAL,
                    mask: if revealed {
                        halcyon_protocol::MASK_BRUSH
                    } else {
                        MASK_NORMAL
                    },
                    aux: MASK_HIDDEN,
                };
                let enemy_cam = self.world.has_scout_cam_sight(enemy_team, actor_pos)
                    || has_scout_cam_radius_sight(&self.world, enemy_team, actor_pos);
                let enemy_trap =
                    !enemy_cam && has_aral_trap_sight(&self.world, enemy_team, actor_pos);
                let enemy_flare = self.world.sees_stealth(enemy_team, actor_pos);
                let enemy_row = VisibilityRow {
                    state: VISIBILITY_BIT_NORMAL,
                    mask: VisibilityBody::mask_from_flags(true, revealed, enemy_cam || enemy_flare),
                    aux: if enemy_cam || enemy_trap {
                        MASK_NORMAL
                    } else {
                        MASK_HIDDEN
                    },
                };
                let aux_changed = update_hero_cached_row(
                    &mut self.visibility_rows[team],
                    actor_id,
                    HERO_AUX_VIEWER_CACHE_KEY,
                    DEFAULT_ARAL_TOWER_NON_OWNER_ROW,
                    aux_row,
                );
                let enemy_changed = update_hero_cached_row(
                    &mut self.visibility_rows[team],
                    actor_id,
                    enemy_team,
                    DEFAULT_ARAL_TOWER_NON_OWNER_ROW,
                    enemy_row,
                );
                if aux_changed || enemy_changed {
                    let owner_wire = actor_team + 1;
                    let enemy_wire = enemy_team + 1;
                    let mut tower_vis = Vec::with_capacity(7);
                    for index in 0..8u8 {
                        if index == owner_wire {
                            continue;
                        }
                        if index == enemy_wire {
                            if enemy_changed {
                                tower_vis.push(enemy_row.wire_message(actor_id, index));
                            }
                        } else if aux_changed {
                            tower_vis.push(aux_row.wire_message(actor_id, index));
                        }
                    }
                    for &seat in &team_seats {
                        if self.scene_views[seat].knows(actor_id) {
                            seat_frames[seat]
                                .phase1_declare_aoi
                                .extend(tower_vis.iter().cloned());
                        }
                    }
                }
                continue;
            }
            if standard_blitz
                && matches!(kind, Kind::Minion | Kind::Neutral)
                && !declaration_seats.is_empty()
            {
                if !alive || frame.fallen.contains(&actor_id) {
                    for index in 0..8 {
                        self.visibility_rows[team].remove(&(actor_id, index));
                    }
                    continue;
                }
                let known_by_any = declaration_seats
                    .iter()
                    .any(|&seat| self.scene_views[seat].knows(actor_id));
                if !known_by_any {
                    continue;
                }
                let now_visible = current.contains(&actor_id);
                let unit_rows = {
                    let e = self.world.entities.view(idx);
                    blitz_unit_rows(&self.world, e, team_visible)
                };
                let mut changed_vis = Vec::new();
                for (index, row) in unit_rows.into_iter().enumerate() {
                    let index = index as u8;
                    if self.visibility_rows[team].insert((actor_id, index), row) != Some(row)
                        || newly_declared.contains(&actor_id)
                    {
                        changed_vis.push(row.wire_message(actor_id, index));
                    }
                }
                for &seat in &team_seats {
                    if self.scene_views[seat].knows(actor_id) {
                        if !changed_vis.is_empty() {
                            seat_frames[seat]
                                .phase1_declare_aoi
                                .extend(changed_vis.iter().cloned());
                        }
                        self.scene_views[seat]
                            .mirror
                            .set_visible(actor_id, now_visible, tick);
                    }
                }
                continue;
            }

            let enemy_toggle = uses_visibility_toggle(viewer_team, &self.world.entities[idx]);
            let ally_hero = kind == Kind::Hero && actor_team == viewer_team;
            let aral_minion = legacy_aral && kind == Kind::Minion && actor_team < 2;
            if !enemy_toggle && !ally_hero && !aral_minion {
                continue;
            }
            if !alive || frame.fallen.contains(&actor_id) {
                let prev_viewer = self.visibility_rows[team].remove(&(actor_id, viewer_team));
                let prev_other = self.visibility_rows[team].remove(&(actor_id, 1 - viewer_team));
                let prev_neutral =
                    self.visibility_rows[team].remove(&(actor_id, HERO_NEUTRAL_VIEWER_CACHE_KEY));
                let prev_spectator =
                    self.visibility_rows[team].remove(&(actor_id, HERO_AUX_VIEWER_CACHE_KEY));
                self.ability_wire.clear_global_reveals(actor_id);
                if kind == Kind::Hero && actor_team < 2 {
                    let neutral_clear = prev_neutral
                        .is_some_and(|r| r != DEFAULT_HERO_AUX_ROW)
                        .then_some(DEFAULT_HERO_AUX_ROW);
                    let spectator_clear = prev_spectator
                        .is_some_and(|r| r != DEFAULT_HERO_AUX_ROW)
                        .then_some(DEFAULT_HERO_AUX_ROW);
                    let mut team_clears = [None, None];
                    for (sim_t, prev) in [(viewer_team, prev_viewer), (1 - viewer_team, prev_other)]
                    {
                        let Some(prev) = prev else {
                            continue;
                        };
                        if sim_t == actor_team {
                            if prev != DEFAULT_HERO_OWNER_ROW {
                                team_clears[usize::from(sim_t)] = Some(DEFAULT_HERO_OWNER_ROW);
                            }
                        } else if prev.state != VISIBILITY_BIT_NORMAL
                            || (prev.mask & !MASK_NORMAL) != 0
                            || prev.aux != MASK_HIDDEN
                        {
                            team_clears[usize::from(sim_t)] = Some(VisibilityRow {
                                state: VISIBILITY_BIT_NORMAL,
                                mask: prev.mask & MASK_NORMAL,
                                aux: MASK_HIDDEN,
                            });
                        }
                    }
                    let mut clear_msgs = Vec::new();
                    append_hero_viewer_rows(
                        &mut clear_msgs,
                        actor_id,
                        neutral_clear,
                        team_clears,
                        spectator_clear,
                    );
                    if !clear_msgs.is_empty() {
                        for &seat in &team_seats {
                            if self.scene_views[seat].knows(actor_id) {
                                seat_frames[seat]
                                    .phase1_declare_aoi
                                    .extend(clear_msgs.iter().cloned());
                            }
                        }
                    }
                }
                continue;
            }
            if aral_minion && !enemy_toggle {
                // Allied ARAL lane minion: emit non-owner aux viewers (`0, 3..=7`) and opposing
                // team attack-reveal / scout-device transitions when declared.
                let known_by_any = team_seats
                    .iter()
                    .any(|&seat| self.scene_views[seat].knows(actor_id));
                if !known_by_any {
                    continue;
                }
                let enemy_team = 1 - viewer_team;
                let globally_visible = self.ability_wire.has_global_reveal(actor_id, tick);
                let global_true_sight = self.ability_wire.has_global_true_sight(actor_id, tick);
                let aux = VisibilityRow {
                    state: VISIBILITY_BIT_NORMAL,
                    mask: VisibilityBody::aux_viewer_mask(
                        globally_visible,
                        vis_flags.attack_revealed_mask != 0,
                        global_true_sight,
                    ),
                    aux: MASK_HIDDEN,
                };
                let aux_changed = update_hero_cached_row(
                    &mut self.visibility_rows[team],
                    actor_id,
                    HERO_AUX_VIEWER_CACHE_KEY,
                    DEFAULT_HERO_AUX_ROW,
                    aux,
                );
                let mut enemy_row_changed = None;
                let enemy_key = (actor_id, enemy_team);
                if vis_flags.attack_revealed_mask & (1 << enemy_team) != 0
                    || globally_visible
                    || global_true_sight
                    || turret_has_true_sight(&self.world, enemy_team, actor_pos)
                    || self.world.has_scout_cam_sight(enemy_team, actor_pos)
                    || has_scout_cam_radius_sight(&self.world, enemy_team, actor_pos)
                    || has_aral_trap_sight(&self.world, enemy_team, actor_pos)
                    || self.visibility_rows[team].contains_key(&enemy_key)
                {
                    let (_, enemy_row) = {
                        let e = self.world.entities.view(idx);
                        actor_visibility_rows_with_global(
                            &self.world,
                            Some(&self.ability_wire),
                            idx,
                            e,
                            viewer_team,
                            true,
                        )
                    };
                    if let Some(enemy_row) = enemy_row {
                        let prev = self.visibility_rows[team].insert(enemy_key, enemy_row);
                        if prev.unwrap_or(DEFAULT_HERO_AUX_ROW) != enemy_row {
                            enemy_row_changed = Some(enemy_row);
                        }
                    }
                }
                if aux_changed || enemy_row_changed.is_some() {
                    let mut minion_msgs = Vec::new();
                    let mut team_rows = [None, None];
                    team_rows[usize::from(enemy_team)] = enemy_row_changed;
                    append_hero_viewer_rows(
                        &mut minion_msgs,
                        actor_id,
                        aux_changed.then_some(aux),
                        team_rows,
                        aux_changed.then_some(aux),
                    );
                    for &seat in &team_seats {
                        if self.scene_views[seat].knows(actor_id) {
                            seat_frames[seat]
                                .phase1_declare_aoi
                                .extend(minion_msgs.iter().cloned());
                        }
                    }
                }
                continue;
            }
            let was_visible = self.visible[team].contains(&actor_id);
            let now_visible = current.contains(&actor_id);
            if !now_visible && !was_visible {
                let hidden_hero_aux_changed = full_broadcast
                    && kind == Kind::Hero
                    && !newly_declared.contains(&actor_id)
                    && {
                        let e = self.world.entities.view(idx);
                        let (neutral, spectator) =
                            hero_aux_visibility_rows(&self.world, &self.ability_wire, e);
                        let prev_neutral = self.visibility_rows[team]
                            .get(&(actor_id, HERO_NEUTRAL_VIEWER_CACHE_KEY))
                            .copied()
                            .unwrap_or(DEFAULT_HERO_AUX_ROW);
                        let prev_spectator = self.visibility_rows[team]
                            .get(&(actor_id, HERO_AUX_VIEWER_CACHE_KEY))
                            .copied()
                            .unwrap_or(DEFAULT_HERO_AUX_ROW);
                        neutral != prev_neutral || spectator != prev_spectator
                    };
                // Newly declared hidden enemy unit (3v3 Fold / 5v5 / ARAL Solo) must receive
                // an immediate `0x042B(MASK_HIDDEN)` row right after `0x03F2` so client hides it.
                if full_broadcast && enemy_toggle && newly_declared.contains(&actor_id) {
                    let (row, _) = {
                        let e = self.world.entities.view(idx);
                        actor_visibility_rows_with_global(
                            &self.world,
                            Some(&self.ability_wire),
                            idx,
                            e,
                            viewer_team,
                            false,
                        )
                    };
                    self.visibility_rows[team].insert((actor_id, viewer_team), row);
                    let vis_msg = row.message(actor_id, viewer_team);
                    for &seat in &team_seats {
                        if self.scene_views[seat].knows(actor_id) {
                            seat_frames[seat].phase1_declare_aoi.push(vis_msg.clone());
                            self.scene_views[seat]
                                .mirror
                                .set_visible(actor_id, false, tick);
                        }
                    }
                    continue;
                }
                if !hidden_hero_aux_changed {
                    continue;
                }
            }
            let key = (actor_id, viewer_team);
            if ally_hero
                && !(vis_flags.stealthed
                    || vis_flags.true_sight_mask != 0
                    || self.world.in_brush(actor_pos)
                    || self.visibility_rows[team].contains_key(&key))
            {
                if !full_broadcast
                    && now_visible
                    && !was_visible
                    && !newly_declared.contains(&actor_id)
                {
                    self.append_sight_snapshot(
                        actor_id,
                        &team_seats,
                        seat_frames,
                        secondary_redeclared.contains(&actor_id),
                    );
                }
                // In modern modes (Blitz / Fold / 5v5), emit the enemy-spotted `0x042B` row
                // (`hero/other_row`, `mask=1` when spotted / `mask=0` when back in fog) whenever
                // enemy visibility of an allied hero actually changes from its initial hidden state.
                let enemy_key = (actor_id, 1 - viewer_team);
                let (neutral_row, spectator_row) = {
                    let e = self.world.entities.view(idx);
                    hero_aux_visibility_rows(&self.world, &self.ability_wire, e)
                };
                let neutral_changed = update_hero_cached_row(
                    &mut self.visibility_rows[team],
                    actor_id,
                    HERO_NEUTRAL_VIEWER_CACHE_KEY,
                    DEFAULT_HERO_AUX_ROW,
                    neutral_row,
                );
                let spectator_changed = update_hero_cached_row(
                    &mut self.visibility_rows[team],
                    actor_id,
                    HERO_AUX_VIEWER_CACHE_KEY,
                    DEFAULT_HERO_AUX_ROW,
                    spectator_row,
                );
                let mut enemy_changed_row = None;
                // A marked hero also sees their own enemy-facing row
                // return to its ordinary mask on expiry (#66420).
                if !legacy_aral
                    || vis_flags.attack_revealed_mask & (1 << enemy_key.1) != 0
                    || self.ability_wire.has_global_reveal(actor_id, tick)
                    || self.ability_wire.has_global_true_sight(actor_id, tick)
                    || turret_has_true_sight(&self.world, enemy_key.1, actor_pos)
                    || self.world.has_scout_cam_sight(enemy_key.1, actor_pos)
                    || has_scout_cam_radius_sight(&self.world, enemy_key.1, actor_pos)
                    || has_aral_trap_sight(&self.world, enemy_key.1, actor_pos)
                    || self.visibility_rows[team]
                        .get(&enemy_key)
                        .is_some_and(|row| {
                            (row.mask
                                & (VISIBILITY_BIT_BRUSH | halcyon_protocol::VISIBILITY_BIT_STEALTH))
                                != 0
                                || row.aux != MASK_HIDDEN
                        })
                {
                    let (_, enemy_row) = {
                        let e = self.world.entities.view(idx);
                        actor_visibility_rows_with_global(
                            &self.world,
                            Some(&self.ability_wire),
                            idx,
                            e,
                            viewer_team,
                            now_visible,
                        )
                    };
                    if let Some(enemy_row) = enemy_row {
                        let prev = self.visibility_rows[team].insert(enemy_key, enemy_row);
                        let changed = match prev {
                            Some(old) => old != enemy_row,
                            None => enemy_row.mask != MASK_HIDDEN || enemy_row.aux != MASK_HIDDEN,
                        };
                        if changed {
                            enemy_changed_row = Some(enemy_row);
                        }
                    }
                }
                if neutral_changed || spectator_changed || enemy_changed_row.is_some() {
                    let mut fast_msgs = Vec::with_capacity(7);
                    let mut team_rows = [None, None];
                    team_rows[usize::from(1 - viewer_team)] = enemy_changed_row;
                    append_hero_viewer_rows(
                        &mut fast_msgs,
                        actor_id,
                        neutral_changed.then_some(neutral_row),
                        team_rows,
                        spectator_changed.then_some(spectator_row),
                    );
                    for &seat in &team_seats {
                        seat_frames[seat]
                            .phase1_declare_aoi
                            .extend(fast_msgs.iter().cloned());
                    }
                }
                continue;
            }
            let (mut row, enemy_row) = {
                let e = self.world.entities.view(idx);
                actor_visibility_rows_with_global(
                    &self.world,
                    Some(&self.ability_wire),
                    idx,
                    e,
                    viewer_team,
                    now_visible,
                )
            };
            if standard_blitz
                && kind == Kind::Hero
                && enemy_toggle
                && now_visible
                && vis_flags.attack_revealed_mask & (1 << viewer_team) != 0
            {
                row.mask |= VISIBILITY_BIT_BRUSH;
            }
            let is_newly_declared = newly_declared.contains(&actor_id);
            let viewer_changed = if kind == Kind::Hero && ally_hero {
                update_hero_cached_row(
                    &mut self.visibility_rows[team],
                    actor_id,
                    viewer_team,
                    DEFAULT_HERO_OWNER_ROW,
                    row,
                )
            } else {
                self.visibility_rows[team].insert(key, row) != Some(row)
            };
            let other_changed = if let Some(other_row) = enemy_row {
                let other_team = 1 - viewer_team;
                if kind == Kind::Hero && actor_team == other_team {
                    update_hero_cached_row(
                        &mut self.visibility_rows[team],
                        actor_id,
                        other_team,
                        DEFAULT_HERO_OWNER_ROW,
                        other_row,
                    )
                } else {
                    let enemy_key = (actor_id, other_team);
                    self.visibility_rows[team].insert(enemy_key, other_row) != Some(other_row)
                }
            } else {
                false
            };
            let (neutral_row, spectator_row) = if kind == Kind::Hero
                && (ally_hero || now_visible || was_visible || full_broadcast)
            {
                let (neutral, spectator) = {
                    let e = self.world.entities.view(idx);
                    hero_aux_visibility_rows(&self.world, &self.ability_wire, e)
                };
                let n = update_hero_cached_row(
                    &mut self.visibility_rows[team],
                    actor_id,
                    HERO_NEUTRAL_VIEWER_CACHE_KEY,
                    DEFAULT_HERO_AUX_ROW,
                    neutral,
                )
                .then_some(neutral);
                let s = update_hero_cached_row(
                    &mut self.visibility_rows[team],
                    actor_id,
                    HERO_AUX_VIEWER_CACHE_KEY,
                    DEFAULT_HERO_AUX_ROW,
                    spectator,
                )
                .then_some(spectator);
                (n, s)
            } else if aral_minion && now_visible {
                let globally_visible = self.ability_wire.has_global_reveal(actor_id, tick);
                let global_true_sight = self.ability_wire.has_global_true_sight(actor_id, tick);
                let aux = VisibilityRow {
                    state: VISIBILITY_BIT_NORMAL,
                    mask: VisibilityBody::aux_viewer_mask(
                        globally_visible,
                        vis_flags.attack_revealed_mask != 0,
                        global_true_sight,
                    ),
                    aux: MASK_HIDDEN,
                };
                let changed = update_hero_cached_row(
                    &mut self.visibility_rows[team],
                    actor_id,
                    HERO_AUX_VIEWER_CACHE_KEY,
                    DEFAULT_HERO_AUX_ROW,
                    aux,
                );
                let opt = changed.then_some(aux);
                (opt, opt)
            } else {
                (None, None)
            };
            let emit_viewer = viewer_changed || is_newly_declared;
            let emit_other =
                other_changed || (is_newly_declared && ally_hero && enemy_row.is_some());
            let team_emitted = emit_viewer || emit_other;
            let mut vis_msgs = Vec::new();
            if team_emitted || neutral_row.is_some() || spectator_row.is_some() {
                if kind == Kind::Hero || aral_minion {
                    let mut team_rows = [None, None];
                    if emit_viewer {
                        team_rows[usize::from(viewer_team)] = Some(row);
                    }
                    if emit_other && let Some(other_row) = enemy_row {
                        team_rows[usize::from(1 - viewer_team)] = Some(other_row);
                    }
                    append_hero_viewer_rows(
                        &mut vis_msgs,
                        actor_id,
                        neutral_row,
                        team_rows,
                        spectator_row,
                    );
                } else if team_emitted {
                    vis_msgs = mirror::ClientActorMirror::visibility_rows_for_actor(
                        actor_id,
                        viewer_team,
                        row,
                        enemy_row,
                    );
                }
            }
            if ally_hero
                && row.state == VISIBILITY_BIT_NORMAL
                && row.aux == MASK_HIDDEN
                && enemy_row.is_none_or(|e| {
                    e.aux == MASK_HIDDEN && (e.mask & halcyon_protocol::VISIBILITY_BIT_STEALTH) == 0
                })
                && vis_flags.true_sight_mask == 0
                && vis_flags.attack_revealed_mask == 0
            {
                self.visibility_rows[team].remove(&key);
                self.visibility_rows[team].remove(&(actor_id, 1 - viewer_team));
            }
            // ARAL 01 #3431..3433 and #3466..3469 put the current
            // position before the reveal. A rejoining client may only
            // know the enemy's public pad, even if the hero is at rest.
            let aral_enemy = legacy_aral && enemy_toggle && kind == Kind::Hero;
            let masked = |view: &slots::tower_aggro::View| {
                view.mirror
                    .get(actor_id)
                    .is_some_and(|sent| sent.last_visible_tick.is_none())
            };
            let needs_sight = aral_enemy
                && now_visible
                && (!was_visible
                    || team_seats
                        .iter()
                        .any(|&seat| masked(&self.scene_views[seat])));
            let held = needs_sight && !self.world.visible_index(viewer_team, idx);
            // Blitz usually broadcasts to declared actors through fog, but a
            // masked opening can still have omitted an active grant.
            let blitz_reveal = enemy_toggle
                && kind == Kind::Hero
                && now_visible
                && !was_visible
                && fold_blitz::is_blitz(self.known_queue)
                && self.world.visible_index(viewer_team, idx);
            if (needs_sight || blitz_reveal) && !held && !newly_declared.contains(&actor_id) {
                let hero = self.world.entities.view(idx);
                // A kick reveals the victim at the launch point. Its
                // simulated destination still belongs to the upcoming trip.
                let actor_pos = frame
                    .contacts
                    .departure(actor_id, actor_pos)
                    .unwrap_or(actor_pos);
                for &seat in &team_seats {
                    let view = &mut self.scene_views[seat];
                    let Some(sent) = view.mirror.get(actor_id) else {
                        continue;
                    };
                    let masked = aral_enemy && sent.last_visible_tick.is_none();
                    if was_visible && !masked {
                        continue;
                    }
                    let reveal = &mut seat_frames[seat].phase1_declare_aoi;
                    let start = reveal.len();
                    if aral_enemy
                        && sent.last_known_pos != actor_pos
                        && !view.mirror.in_forced_move(actor_id, tick)
                    {
                        reveal.push(Message::position(
                            wire_id(actor_id),
                            actor_pos.x,
                            actor_pos.y,
                        ));
                    }
                    // Even a continuous viewer can miss form and perk changes in fog.
                    if hero.type_id == EntityTemplate::Malene.as_raw() {
                        self.ability_wire
                            .reconcile_malene(actor_id, sent, tick, reveal);
                    } else if aral_enemy && hero.type_id == EntityTemplate::Gwen.as_raw() {
                        reveal.extend(self.ability_wire.skedaddle_on_reveal(
                            actor_id,
                            sent,
                            tick,
                            viewer_team,
                        ));
                        self.ability_wire
                            .reconcile_boomstick(actor_id, sent, reveal);
                    }
                    self.ability_wire.reconcile_revealed_buffs(
                        &self.world,
                        view,
                        viewer_team,
                        actor_id,
                        sent,
                        reveal,
                    );
                    // The team row can be unchanged across a visibility hold.
                    if masked && !team_emitted {
                        reveal.push(row.message(actor_id, viewer_team));
                    }
                    view.mirror.observe_batch(&reveal[start..], tick);
                    // Only a masked rejoin needs to replace placeholder bars.
                    // Restore them after any impacts on this tick.
                    if masked {
                        hero_progress::append_revealed_bars(
                            &mut seat_frames[seat].phase5_cleanup_clock,
                            hero,
                        );
                    } else if aral_enemy {
                        seat_frames[seat].aral_returns.push(idx);
                    }
                }
            }
            if !vis_msgs.is_empty() {
                for &seat in &team_seats {
                    if held && masked(&self.scene_views[seat]) {
                        continue;
                    }
                    seat_frames[seat]
                        .phase1_declare_aoi
                        .extend(vis_msgs.iter().cloned());
                }
            }
            if enemy_toggle {
                let visible_rise_hero = full_broadcast
                    && now_visible
                    && kind == Kind::Hero
                    && self.known_queue == Some(KnownQueue::SoloBots)
                    && self.world.is_5v5_enabled();
                for &seat in &team_seats {
                    if visible_rise_hero && self.scene_views[seat].knows(actor_id)
                        // Visibility hold can outlive actual team sight.
                        && self.world.visible_index(viewer_team, idx)
                        && !self.world.in_spawn_stage(actor_team, actor_pos)
                        && let Some(speed) = crate::modes::scene::spawn_stage::visible_rise_homeguard(
                            self, actor_id, was_visible, &self.scene_views[seat].mirror,
                        )
                    {
                        seat_frames[seat].phase1_declare_aoi.push(speed);
                    }
                    let view = &mut self.scene_views[seat];
                    if hide_human_paths
                        && full_broadcast
                        && kind == Kind::Hero
                        && !self.world.entities[idx].bot
                        && now_visible
                        && !was_visible
                        && !newly_declared.contains(&actor_id)
                        && view.knows(actor_id)
                    {
                        // Seed the first visible path at the authoritative
                        // location, never at the last position before fog.
                        let pos = Message::position(wire_id(actor_id), actor_pos.x, actor_pos.y);
                        view.mirror.observe_sent(&pos, tick);
                        seat_frames[seat].phase1_declare_aoi.push(pos);
                    }
                    // The team hold extends prior sight. A masked reconnect
                    // has never seen this actor and still needs first sight.
                    if !held || !masked(view) {
                        view.mirror.set_visible(actor_id, now_visible, tick);
                    }
                }
            }
            if !full_broadcast
                && now_visible
                && !was_visible
                && !newly_declared.contains(&actor_id)
                && kind == Kind::Hero
            {
                self.append_sight_snapshot(
                    actor_id,
                    &team_seats,
                    seat_frames,
                    secondary_redeclared.contains(&actor_id),
                );
            }
        }

        // Fog-penetrating hero state: purchases and travel speed for ALL declared heroes.
        for ev in frame.events {
            match ev {
                Event::Item(ItemEvent::Purchase(receipt)) => {
                    if legacy_aral && newly_declared.contains(&receipt.actor) {
                        continue;
                    }
                    for &seat in &team_seats {
                        let declared = self.scene_views[seat].knows(receipt.actor);
                        let visible_or_fallen = current.contains(&receipt.actor)
                            || (frame.fallen.contains(&receipt.actor)
                                && self.visible[team].contains(&receipt.actor));
                        if declared || visible_or_fallen {
                            let mut buf = Vec::new();
                            messages::append_purchase_for(
                                &mut buf,
                                &self.world,
                                receipt,
                                !newly_declared.contains(&receipt.actor),
                                Some(&self.scene_views[seat].mirror),
                            );
                            self.scene_views[seat].mirror.observe_batch_with_world(
                                &buf,
                                tick,
                                &self.world,
                            );
                            seat_frames[seat].phase1_declare_aoi.extend(buf);
                        }
                    }
                }
                Event::Progression(ProgressionEvent::TravelSpeedChanged { id, delta }) => {
                    if newly_declared.contains(id) {
                        continue;
                    }
                    // Reserve the exact ARAL deltas before reconciliation.
                    // Phase four will emit each at its own contact, even
                    // with two controllers on one layer (#7436..37).
                    if legacy_aral {
                        let message = halcyon_protocol::AttributeChange::flat_move_speed(
                            u32::from(messages::wire_id(*id)),
                            *delta,
                        )
                        .message();
                        for &seat in &team_seats {
                            let view = &mut self.scene_views[seat];
                            if view.knows(*id) && !partial_spawns.contains(&(seat, *id)) {
                                view.mirror.observe_sent(&message, tick);
                            }
                        }
                        continue;
                    }
                    for &seat in &team_seats {
                        if self.scene_views[seat].knows(*id) {
                            // Reconcile only the remaining difference below.
                            continue;
                        }
                        let known_now = current.contains(id)
                            || (frame.fallen.contains(id) && self.visible[team].contains(id));
                        if known_now {
                            let mut buf = Vec::new();
                            hero_progress::append(&self.world, &mut buf, ev, |_| true);
                            seat_frames[seat].phase1_declare_aoi.extend(buf);
                        }
                    }
                }
                Event::Combat(CombatEvent::DynamicStatDelta {
                    actor, stat, delta, ..
                }) => {
                    if newly_declared.contains(actor)
                        || !delta.is_finite()
                        || delta.abs() <= 1e-4
                        || matches!(
                            stat,
                            halcyon_sim::NativeItemStat::MoveSpeedFlat
                                | halcyon_sim::NativeItemStat::MoveSpeedAmplifier
                        )
                    {
                        continue;
                    }
                    let wire_actor = u32::from(messages::wire_id(*actor));
                    if wire_actor == u32::from(u16::MAX) {
                        continue;
                    }
                    let msg = messages::modifier(wire_actor, *stat, *delta);
                    let payload = rise_map::power_increment(&self.world, wire_actor, *stat, *delta);
                    for &seat in &team_seats {
                        if self.scene_views[seat].knows(*actor) {
                            seat_frames[seat].phase1_declare_aoi.extend(payload.clone());
                            seat_frames[seat].phase1_declare_aoi.push(msg.clone());
                        }
                    }
                }
                _ => {}
            }
        }

        // Authoritative StatBlock[18] move-speed diff for every declared living hero.
        // Non-hero units (minions/neutrals) retain their spawn/lane speed attributes and are
        // never overwritten with `set_mode=1` here.
        for idx in 0..self.world.entities.len() {
            let e = self.world.entities.view(idx);
            if e.kind != Kind::Hero || e.hp() <= 0.0 || newly_declared.contains(&e.id) {
                continue;
            }
            for &seat in &team_seats {
                if self.scene_views[seat].knows(e.id) {
                    self.scene_views[seat].mirror.reconcile_view_speed(
                        &self.world,
                        idx,
                        legacy_aral && seat != idx,
                        // Spin Up moves in 0.09 increments, below the live
                        // speed threshold. Retail reports each stack.
                        legacy_aral && e.type_id == EntityTemplate::Saw.as_raw(),
                        &mut seat_frames[seat].phase1_declare_aoi,
                    );
                }
            }
        }

        // ------------------------------------------------------------------
        // Phase 2: ForcedMove, unified movement projector, protective 0x042E
        // ------------------------------------------------------------------
        // Six-seat Blitz declares the whole roster. Its hidden lane units
        // keep moving on every client, but a human player's route must not
        // be disclosed to the other team until that hero is revealed.
        let mut hidden_players = Vec::new();
        if hide_human_paths && full_broadcast {
            for actor in self.world.entities.iter().take(self.seats.len()) {
                if actor.kind == Kind::Hero
                    && !actor.bot
                    && usize::from(actor.team) != team
                    && !current.contains(&actor.id)
                    && broadcast_actors.remove(&actor.id)
                {
                    hidden_players.push(actor.id);
                }
            }
        }
        let stream_set = if full_broadcast {
            &broadcast_actors
        } else {
            &current
        };
        let receives_secondary_delta = |id: u32| {
            (full_broadcast || self.visible[team].contains(&id))
                && !newly_declared.contains(&id)
                && !secondary_redeclared.contains(&id)
        };
        let mut pending_motion = motion::Pending::default();
        // The mirror sees phase 3 grants only when the whole frame flushes.
        let mut recall_started_this_tick: BTreeSet<(usize, u32)> = BTreeSet::new();
        for (event_index, ev) in frame.events.iter().enumerate() {
            match *ev {
                // The debit carries its own stop. Retire the walk before the
                // movement pass can send an immediate or debounced second stop.
                Event::Progression(ProgressionEvent::SecondaryResource { id, .. })
                    if stream_set.contains(&id)
                        && receives_secondary_delta(id)
                        && frame
                            .contacts
                            .stamina_play(event_index)
                            .is_some_and(|play| play.stops_walk) =>
                {
                    for &seat in &team_seats {
                        if self.scene_views[seat].knows(id) {
                            self.scene_views[seat].movement.remove(id);
                        }
                    }
                }
                Event::Combat(
                    CombatEvent::CastStarted { source, .. } | CombatEvent::Cast { source, .. },
                ) if stream_set.contains(&source) => {
                    for &seat in &team_seats {
                        self.scene_views[seat].movement.record_cast(source, tick);
                    }
                }
                Event::Combat(
                    CombatEvent::ForcedMove { actor, .. }
                    | CombatEvent::ForcedMoveRedirected { actor, .. }
                    | CombatEvent::ForcedMoveInterrupted { actor, .. },
                ) if stream_set.contains(&actor) => {
                    if let Some(change) = frame.contacts.movement(event_index) {
                        for &seat in &team_seats {
                            pending_motion.route(
                                event_index,
                                seat,
                                change,
                                &mut self.scene_views[seat],
                                &mut seat_frames[seat].phase2_movement,
                            );
                        }
                    }
                }
                Event::Lifecycle(LifecycleEvent::RecallStarted { id, duration_ticks })
                    if stream_set.contains(&id) =>
                {
                    if let Some(idx) = self.world.entities.gameplay_index(id) {
                        let pos = self.world.entities.position(idx);
                        let type_id = self.world.entities[idx].type_id;
                        let mut cast_and_buffs = Vec::new();
                        mirror::encode_recall_started_cast_and_buffs(
                            id,
                            type_id,
                            duration_ticks,
                            &mut cast_and_buffs,
                        );
                        for &seat in &team_seats {
                            if self.scene_views[seat].knows(id)
                                || self.seats[seat].peers[1].is_some()
                            {
                                self.scene_views[seat].movement.remove(id);
                                if self.scene_views[seat]
                                    .mirror
                                    .try_emit_tracked_stop(id, pos, tick)
                                {
                                    seat_frames[seat]
                                        .phase2_movement
                                        .push(slots::point_move::stop(&self.world, id, pos));
                                }
                                seat_frames[seat]
                                    .phase3_cast_launch
                                    .extend(cast_and_buffs.iter().cloned());
                                recall_started_this_tick.insert((seat, id));
                            }
                        }
                    }
                }
                Event::Lifecycle(LifecycleEvent::EmoteTauntStarted {
                    id,
                    application,
                    starts_voice_cooldown,
                    was_moving,
                }) if stream_set.contains(&id) => {
                    if let Some(start) = mirror::TauntStart::new(
                        &self.world,
                        id,
                        application,
                        starts_voice_cooldown,
                        was_moving,
                    ) {
                        for &seat in &team_seats {
                            let view = &mut self.scene_views[seat];
                            if view.knows(id) || self.seats[seat].peers[1].is_some() {
                                start.deliver(
                                    &self.world,
                                    view,
                                    &mut seat_frames[seat].phase2_movement,
                                );
                                seat_frames[seat]
                                    .phase3_cast_launch
                                    .extend(start.messages.iter().cloned());
                            }
                        }
                    }
                }
                Event::Lifecycle(LifecycleEvent::EmoteTauntInterrupted { id, application }) => {
                    for &seat in &team_seats {
                        mirror::interrupt_taunt(
                            &mut self.scene_views[seat],
                            id,
                            application,
                            &mut seat_frames[seat].phase5_cleanup_clock,
                        );
                    }
                }
                Event::Lifecycle(LifecycleEvent::RecallInterrupted { id }) => {
                    let mut cancel_buf = Vec::new();
                    let pos = self
                        .world
                        .entities
                        .gameplay_index(id)
                        .map(|idx| self.world.entities.position(idx));
                    for &seat in &team_seats {
                        let view = &mut self.scene_views[seat];
                        let had_recall = recall_started_this_tick.remove(&(seat, id))
                            || view.mirror.has_active_recall(id, tick);
                        if had_recall && (view.knows(id) || self.seats[seat].peers[1].is_some()) {
                            if cancel_buf.is_empty() {
                                mirror::encode_recall_cancel_buffs(id, &mut cancel_buf);
                            }
                            // A second interruption in this frame must see the grant as ended.
                            view.mirror.observe_batch(&cancel_buf, tick);
                            seat_frames[seat]
                                .phase5_cleanup_clock
                                .extend(cancel_buf.iter().cloned());
                            if stream_set.contains(&id)
                                && let Some(cur_pos) = pos
                                && let Some(slot) = view.slot(id)
                            {
                                seat_frames[seat]
                                    .phase2_movement
                                    .push(slots::point_move::destination(slot, cur_pos));
                            }
                        }
                    }
                }
                Event::Lifecycle(LifecycleEvent::RecallComplete { id, position }) => {
                    let mut complete_buf = Vec::new();
                    let height = messages::spawn_stage_height(&self.world, position, 0.0);
                    let cleanup = mirror::encode_recall_complete(
                        self.known_queue,
                        id,
                        position,
                        height,
                        &mut complete_buf,
                    );
                    for &seat in &team_seats {
                        recall_started_this_tick.remove(&(seat, id));
                        if self.scene_views[seat].knows(id) || self.seats[seat].peers[1].is_some() {
                            if stream_set.contains(&id) {
                                seat_frames[seat]
                                    .phase2_movement
                                    .extend(complete_buf.iter().cloned());
                                seat_frames[seat]
                                    .phase5_cleanup_clock
                                    .extend(cleanup.iter().cloned());
                            }
                            self.scene_views[seat].mirror.mark_forced_move(
                                id,
                                halcyon_sim::ForcedMoveKind::Blink,
                                position,
                                position,
                                0.0,
                                0.0,
                                tick,
                            );
                            self.scene_views[seat].movement.remove(id);
                        }
                    }
                }
                _ => {}
            }
        }

        // Unified movement projector (both humans & bots; solo_bot_paths removed).
        let dedicated_lane_paths = frame.profile.uses_legacy_aral() || self.solo_scene();
        for &seat in &team_seats {
            let seat_state = &self.seats[seat];
            let viewer = &self.world.entities[seat];
            let native_lane_routes = dedicated_lane_paths
                && seat_state.control_events_ready()
                && seat_state.peers[1].is_none();
            let predicting_actor = (!viewer.bot).then_some(viewer.id);
            #[cfg(feature = "qa-ai-owner")]
            let predicting_actor =
                predicting_actor.filter(|_| !crate::room::qa_ai_owner::owns_match(self.id));
            slots::point_move::append_movement(
                &self.world,
                predicting_actor,
                &mut self.scene_views[seat],
                stream_set,
                native_lane_routes,
                &mut seat_frames[seat].phase2_movement,
            );
        }

        // Non-walk position changes (e.g. scripted displacement/set_position) routed through
        // protective sync so >5u hero jumps snap via 0x0409(0) + 0x042E and ForcedMove suppresses 0x042E.
        // Owned summons (e.g. Fortress wolves `tpl=284`, Petal munions `tpl=247`) advance via
        // `set_position` without `movement_step`; emit throttled `0x03F8 MoveTo` toward their
        // chase target / move goal so clients animate smooth running instead of sliding on 0x042E.
        const SUMMON_ROUTE_UPDATE_DIST: f32 = 0.5;
        const SUMMON_ROUTE_UPDATE_TICKS: u64 = 4;
        // A 0406 orbit owns the hero's movement until 0407. Intermediate
        // corrections fight the client-side tracking and can snap to a host
        // before the attachment is declared.
        let orbiting = |idx: usize| {
            self.world.entities[idx].type_id == EntityTemplate::Idris.as_raw()
                && self.world.entities.visibility_state(idx).untargetable
                && self
                    .world
                    .actor_ability_recast_stage(
                        self.world.entities[idx].id,
                        halcyon_sim::AbilitySlot::C,
                    )
                    .is_some()
        };
        let use_delta_moved = !frame.deltas.moved.is_empty();
        if use_delta_moved {
            for &id in &frame.deltas.moved {
                if stream_set.contains(&id)
                    && !newly_declared.contains(&id)
                    && let Ok(idx) = self.world.entities.binary_search_by_key(&id, |e| e.id)
                {
                    let pos = self.world.entities.position(idx);
                    if !orbiting(idx) && self.world.entities.walked_position(idx, tick) != Some(pos)
                    {
                        let actor_view = self.world.entities.view(idx);
                        let is_owned_summon =
                            actor_view.kind == Kind::Minion && actor_view.owner.is_some();
                        let summon_goal = if is_owned_summon {
                            let speed = self.world.actor_move_speed_snapshot(idx).effective;
                            let (dest, target) = match actor_view.order() {
                                halcyon_sim::Command::Attack(tid) => {
                                    if stream_set.contains(&tid)
                                        && let Some(tidx) = self.world.entities.gameplay_index(tid)
                                    {
                                        (self.world.entities.position(tidx), Some(tid))
                                    } else {
                                        (pos, None)
                                    }
                                }
                                halcyon_sim::Command::MoveTo(goal) => (goal, None),
                                _ => (pos, None),
                            };
                            Some((dest, target, speed))
                        } else {
                            None
                        };
                        for &seat in &team_seats {
                            if is_owned_summon
                                && self.scene_views[seat].mirror.in_forced_move(id, tick)
                            {
                                continue;
                            }
                            if let Some((dest, target, speed)) = summon_goal
                                && let Some(slot) = self.scene_views[seat].slot(id)
                                && let Some(mirrored) = self.scene_views[seat].mirror.get(id)
                            {
                                let seat_target =
                                    target.filter(|&tid| self.scene_views[seat].knows(tid));
                                let should_emit = mirrored.active_move.is_none_or(|active| {
                                    active.target != seat_target
                                        || (active.destination.x - dest.x)
                                            .hypot(active.destination.y - dest.y)
                                            >= SUMMON_ROUTE_UPDATE_DIST
                                        || (active.destination != dest
                                            && tick.saturating_sub(active.tick)
                                                >= SUMMON_ROUTE_UPDATE_TICKS)
                                });
                                if should_emit {
                                    seat_frames[seat]
                                        .phase2_movement
                                        .push(slots::point_move::destination(slot, dest));
                                    self.scene_views[seat].mirror.record_move_issued(
                                        id,
                                        dest,
                                        seat_target,
                                        speed,
                                        tick,
                                    );
                                } else {
                                    self.scene_views[seat]
                                        .mirror
                                        .update_active_move_speed(id, speed);
                                }
                            }
                            if self.scene_views[seat].mirror.get(id).is_some() {
                                self.scene_views[seat].mirror.protective_position_sync(
                                    id,
                                    pos,
                                    || messages::movement_point(&self.world, pos)[1],
                                    tick,
                                    &mut seat_frames[seat].phase2_movement,
                                );
                            } else {
                                seat_frames[seat].phase2_movement.push(Message::position(
                                    wire_id(id),
                                    pos.x,
                                    pos.y,
                                ));
                            }
                        }
                    }
                }
            }
        } else {
            for ev in frame.events {
                if let Event::Lifecycle(LifecycleEvent::Move { id, position }) = ev
                    && stream_set.contains(id)
                    && let Some(index) = self.world.entities.gameplay_index(*id)
                    && !orbiting(index)
                    && self.world.entities.walked_position(index, tick) != Some(*position)
                {
                    for &seat in &team_seats {
                        let mirrored = self.scene_views[seat].mirror.get(*id);
                        if mirrored.is_some_and(|m| {
                            m.forced_move_until_tick.is_some_and(|until| tick < until)
                        }) {
                            continue;
                        }
                        let large_jump = !newly_declared.contains(id)
                            && mirrored.is_some_and(|m| {
                                m.is_hero
                                    && (m.last_known_pos.x - position.x)
                                        .hypot(m.last_known_pos.y - position.y)
                                        > mirror::PROTECTIVE_CORRECTION_MAX_DIST
                            });
                        if large_jump {
                            seat_frames[seat]
                                .phase2_movement
                                .push(Message::actor_relocation(
                                    u32::from(wire_id(*id)),
                                    messages::movement_point(&self.world, *position),
                                    0,
                                ));
                        }
                        seat_frames[seat].phase2_movement.push(Message::position(
                            wire_id(*id),
                            position.x,
                            position.y,
                        ));
                    }
                }
            }
        }

        for &seat in &team_seats {
            npc_attack::append_landed_positions(
                &self.world,
                &mut self.scene_views[seat],
                stream_set,
                &mut seat_frames[seat].phase2_movement,
            );
        }

        // ------------------------------------------------------------------
        // Phase 3 (basic attacks & AttackReveal) + Phase 4 (impacts, HP, deaths)
        // ------------------------------------------------------------------
        broadcast_actors.extend(hidden_players);
        let stream_set = if full_broadcast {
            &broadcast_actors
        } else {
            &current
        };
        let previous = &self.visible[team];
        // A death can occur before first sight. Only sockets that were
        // given that actor can consume its impacts, 0430 and deferred 040B.
        let fallen_known: HashSet<_> = frame
            .fallen
            .iter()
            .copied()
            .filter(|&id| {
                if first_sight {
                    declaration_seats
                        .iter()
                        .all(|&seat| self.scene_views[seat].knows(id))
                } else {
                    full_broadcast || previous.contains(&id)
                }
            })
            .collect();
        let known = |actor: u32| stream_set.contains(&actor) || fallen_known.contains(&actor);
        let mut attacks = Vec::new();
        let mut phase4_shared = Vec::new();
        let hero_shields = |id| shields::HeroShields::for_actor(&self.world, id);
        // Hero declarations (including reconnects) already seed the seat
        // mirror. Only the other units use the shared balance.
        for &id in &newly_declared {
            if hero_shields(id).is_none()
                && let Some(index) = self.world.entities.gameplay_index(id)
            {
                self.actor_shields[team].insert(id, self.world.entities.shield_state(index));
            }
        }

        for &actor in current.difference(previous) {
            if !newly_declared.contains(&actor)
                && let Some(hero) = hero_shields(actor)
                && let Some(index) = self.world.entities.gameplay_index(actor)
            {
                // Re-enter with the balance before this tick's first visible
                // impact. Its 041E will spend the rest in phase four.
                let balance = frame
                    .events
                    .iter()
                    .find_map(|event| match event {
                        Event::Combat(CombatEvent::Damage {
                            target,
                            presentation: Some(damage),
                            ..
                        }) if *target == actor => Some(damage.shield_before),
                        _ => None,
                    })
                    .unwrap_or_else(|| self.world.entities.shield_state(index));
                for &seat in &team_seats {
                    if !partial_spawns.contains(&(seat, actor)) {
                        hero.reveal(
                            &mut seat_frames[seat].phase1_declare_aoi,
                            &mut self.scene_views[seat],
                            balance,
                        );
                    }
                }
            }
            let Some(clip) = self.world.caine_magazine(actor) else {
                continue;
            };
            // A reload or shot on this same tick supplies its own
            // pre-mutation state at the actual event boundary.
            if newly_declared.contains(&actor)
                || frame.events.iter().any(|event| {
                    matches!(
                        event,
                        Event::Combat(CombatEvent::CaineAmmo { actor: source, .. })
                            if *source == actor
                    )
                })
            {
                continue;
            }
            for &seat in &team_seats {
                if self.seats[seat].scene_events_ready() && !partial_spawns.contains(&(seat, actor))
                {
                    caine::reveal(
                        &mut self.scene_views[seat],
                        actor,
                        clip,
                        tick,
                        &mut seat_frames[seat].phase1_declare_aoi,
                    );
                }
            }
        }
        if legacy_aral {
            for &seat in &team_seats {
                aral::bonesaw::resume(
                    &mut self.scene_views[seat],
                    known,
                    &mut seat_frames[seat].phase4_impacts_health,
                );
            }
        }
        // In non-legacy modes, casts emit their energy debit in Phase 3 while
        // `SpawnersAndEconomy` progression normally lands in Phase 4. If a hero
        // levels up before casting on the same tick, stage its pre-cast
        // progression before Phase 3 so `0x0434 LevelUp` precedes the debit.
        let mut pre_cast_level_cutoff: std::collections::HashMap<u32, usize> =
            std::collections::HashMap::new();
        if !legacy_aral {
            let mut last_level: std::collections::HashMap<u32, usize> =
                std::collections::HashMap::new();
            for (idx, event) in frame.events.iter().enumerate() {
                match *event {
                    Event::Progression(ProgressionEvent::Level { id, .. }) => {
                        last_level.insert(id, idx);
                    }
                    Event::Combat(
                        CombatEvent::CastStarted { source, .. }
                        | CombatEvent::CastReleased { source, .. }
                        | CombatEvent::Cast { source, .. },
                    )
                    | Event::HeroAbility(
                        HeroAbilityEvent::HellfireStarted { source, .. }
                        | HeroAbilityEvent::VaryaSpearStarted { source, .. }
                        | HeroAbilityEvent::VaryaStormStarted { source, .. },
                    ) => {
                        if let Some(&lvl_idx) = last_level.get(&source) {
                            pre_cast_level_cutoff.insert(source, lvl_idx);
                        }
                    }
                    _ => {}
                }
            }
        }
        for step in frame.contacts.iter() {
            let (ev_idx, ev) = match step {
                contacts::Step::Event(index, event) => (index, event),
                contacts::Step::Project(action) => {
                    SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                    for &seat in &team_seats {
                        let state = &self.seats[seat];
                        let ready = if action.requires_guard_scene() {
                            state.control_events_ready() && state.peers[1].is_none()
                        } else {
                            state.scene_events_ready()
                        };
                        let frame = &mut seat_frames[seat];
                        let out = if action.launches() {
                            &mut frame.phase3_cast_launch
                        } else {
                            &mut frame.phase4_impacts_health
                        };
                        let first = out.len();
                        let generation = state
                            .gameplay_peer()
                            .filter(|_| ready)
                            .map(|peer| peer.generation);
                        action.seat(
                            &self.world,
                            &mut self.scene_views[seat],
                            seat,
                            generation,
                            known,
                            out,
                        );
                        if let Some(event) = action.impact()
                            && first < out.len()
                        {
                            frame.note_prelude(event, first);
                        }
                    }
                    continue;
                }
            };
            if legacy_aral && !self.ability_wire.deferred_legacy_casts.is_empty() {
                let mut has_match = false;
                for deferred in &self.ability_wire.deferred_legacy_casts {
                    if deferred.event_index == ev_idx {
                        if !has_match {
                            SeatTickFrame::flush_impacts(
                                &mut phase4_shared,
                                &team_seats,
                                seat_frames,
                            );
                            has_match = true;
                        }
                        for (seat, batch) in &deferred.seat_batches {
                            if team_seats.contains(seat) {
                                seat_frames[*seat]
                                    .phase4_impacts_health
                                    .extend(batch.iter().cloned());
                            }
                        }
                    }
                }
            }
            if let Event::HeroAbility(HeroAbilityEvent::IdrisAttach { source, .. }) = *ev {
                SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                for &seat in &team_seats {
                    let split = seat_frames[seat].phase4_impacts_health.len();
                    seat_frames[seat]
                        .shimmer_attach_splits
                        .push((source, split));
                }
            }
            if matches!(ev, Event::Combat(CombatEvent::ForcedMove { .. })) {
                pending_motion.project(
                    ev_idx,
                    &self.scene_views,
                    |id| current.contains(&id),
                    seat_frames,
                    &mut phase4_shared,
                    &team_seats,
                );
            }
            if legacy_aral && let Some(id) = aral::shop::interruption(frame.events, ev_idx) {
                SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                for &seat in &team_seats {
                    let view = &self.scene_views[seat];
                    if view.knows(id)
                        && !partial_spawns.contains(&(seat, id))
                        && let Some(cancel) = view.aral_shop.cancel_speed(id)
                    {
                        let out = &mut seat_frames[seat];
                        if matches!(ev, Event::Combat(CombatEvent::Damage { .. })) {
                            let at = out.phase4_impacts_health.len();
                            out.note_prelude(ev_idx, at).before_cancel = Some(at);
                        }
                        out.phase4_impacts_health.push(cancel);
                    }
                }
            }
            if legacy_aral
                && let Some(update) = crate::abilities::hero_wire::impact_update::update(
                    &self.world,
                    &self.ability_wire,
                    ev,
                )
            {
                if known(update.source)
                    && previous.contains(&update.source)
                    && !newly_declared.contains(&update.source)
                {
                    SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                    for &seat in &team_seats {
                        if !partial_spawns.contains(&(seat, update.source))
                            && let Some(actor) =
                                self.scene_views[seat].mirror.get_mut(update.source)
                        {
                            update.append(
                                &mut actor.shields,
                                &mut seat_frames[seat].phase4_impacts_health,
                            );
                        }
                    }
                }
                continue;
            }
            if let Event::Combat(CombatEvent::BaptisteReap { actor, .. }) = *ev
                && newly_declared.contains(&actor)
            {
                // The declaration includes the current perk counters.
                continue;
            }
            if let Event::Combat(CombatEvent::CaineAmmo { actor, change }) = *ev {
                if known(actor) {
                    SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                    for &seat in &team_seats {
                        let declared_now = newly_declared.contains(&actor)
                            || partial_spawns.contains(&(seat, actor));
                        if self.seats[seat].scene_events_ready()
                            && let Some(change) = caine::for_seat(change, declared_now)
                        {
                            caine::deliver(
                                &mut self.scene_views[seat],
                                &self.world,
                                actor,
                                change,
                                &mut seat_frames[seat].phase4_impacts_health,
                            );
                        }
                    }
                }
                continue;
            }
            // The hit lands before its equipment counters and the associated
            // heal. A new declaration already carries the post-tick counts.
            if let Event::Item(item) = ev
                && let Some((actor, updates)) =
                    aral::inventory::equipment::progress(&self.world, item)
            {
                if !newly_declared.contains(&actor) {
                    SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                    for &seat in &team_seats {
                        if self.scene_views[seat].knows(actor)
                            && !partial_spawns.contains(&(seat, actor))
                        {
                            let frame = &mut seat_frames[seat];
                            impact::TargetFeedback::equipment(
                                frame.target_feedback.take(),
                                &mut frame.phase4_impacts_health,
                                ev_idx,
                                item,
                                updates.iter().cloned(),
                            );
                        }
                    }
                }
                continue;
            }
            if let Some((id, msg)) =
                hero_progress::secondary_update(&self.world, self.known_queue, ev)
            {
                if !stream_set.contains(&id)
                    && let Some(actor) = self.world.entities.gameplay_index(id)
                    && (full_broadcast || usize::from(self.world.entities[actor].team) == team)
                    && self.world.entities.hp(actor) <= 0.0
                {
                    SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                    for &seat in &team_seats {
                        if self.scene_views[seat].knows(id) {
                            seat_frames[seat].phase4_impacts_health.push(msg.clone());
                        }
                    }
                } else if stream_set.contains(&id) && receives_secondary_delta(id) {
                    if let Some(play) = frame.contacts.stamina_play(ev_idx) {
                        // Use the same event-time anchor as 0415. A later
                        // contact owns the endpoint only after its 0403.
                        let departure = self.world.entities.gameplay_index(id).and_then(|i| {
                            let point = self.world.entities.position(i);
                            let origin = frame.contacts.at_release(ev_idx, id, point);
                            (origin != point).then_some(origin)
                        });
                        let cast = play.messages.iter().map(|message| match departure {
                            Some(p) if message.is(crate::Opcode::MoveToCorrection) => {
                                Message::position(wire_id(id), p.x, p.y)
                            }
                            Some(p) if message.is(crate::Opcode::StopActor) => {
                                slots::point_move::stop(&self.world, id, p)
                            }
                            _ => message.clone(),
                        });
                        for &seat in &team_seats {
                            if self.scene_views[seat].knows(id) {
                                let out = &mut seat_frames[seat].phase1_declare_aoi;
                                out.push(msg.clone());
                                out.extend(cast.clone());
                            }
                        }
                    } else if legacy_aral
                        && let Some(play) = messages::aral_contacts::automated_focus_play(
                            &self.world,
                            frame.events,
                            id,
                            &msg,
                        )
                    {
                        for &seat in &team_seats {
                            if self.scene_views[seat].knows(id) {
                                seat_frames[seat]
                                    .phase1_declare_aoi
                                    .extend([msg.clone(), play.clone()]);
                            }
                        }
                    } else {
                        phase4_shared.push(msg);
                    }
                }
                continue;
            }
            // Already handled in Phase 1C / Phase 2.
            if !legacy_aral
                && matches!(
                    ev,
                    Event::Progression(ProgressionEvent::TravelSpeedChanged { .. })
                )
                || matches!(
                    ev,
                    Event::Item(ItemEvent::Purchase(_))
                        | Event::Lifecycle(LifecycleEvent::Move { .. })
                        | Event::Combat(
                            CombatEvent::ForcedMove { .. } | CombatEvent::DynamicStatDelta { .. }
                        )
                )
            {
                continue;
            }
            if let Event::Combat(CombatEvent::AttackSwingCancelled { source, .. }) = *ev {
                if stream_set.contains(&source) {
                    let alt_swing = !self
                        .attack_swing_parity
                        .get(&source)
                        .copied()
                        .unwrap_or(true);
                    let aa_override = self.ability_wire.swing_selector(source);
                    if let Some(cancel) =
                        npc_attack::cancel_swing(&self.world, source, alt_swing, aa_override)
                    {
                        for &seat in &team_seats {
                            if self.scene_views[seat].knows(source)
                                || self.seats[seat].peers[1].is_some()
                            {
                                seat_frames[seat].phase3_cast_launch.push(cancel.clone());
                            }
                        }
                    }
                }
                continue;
            }
            if matches!(
                ev,
                Event::Combat(
                    CombatEvent::AttackSwingStarted { .. } | CombatEvent::ChannelPulse { .. }
                )
            ) {
                continue;
            }
            if let Some(release) = frame.releases.get(ev_idx) {
                let audience = npc_attack::Audience {
                    world: &self.world,
                    facing: &frame.facing_targets,
                    visible: known(release.source) && known(release.target),
                    reveal: stream_set.contains(&release.source),
                };
                for &seat in &team_seats {
                    if pending_motion.precedes(ev_idx, seat, release.source) {
                        SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                        release.seat(
                            npc_attack::Recipient {
                                seat: &self.seats[seat],
                                view: &mut self.scene_views[seat],
                                frame: &mut seat_frames[seat],
                            },
                            &audience,
                            npc_attack::Timing::AfterDisplacement,
                        );
                    }
                }
                attacks.push((ev_idx, release, audience));
                continue;
            }
            result_frames::append_postgame(&mut phase4_shared, ev, frame.postgame, legacy_aral);
            if let Event::Objective(halcyon_sim::ObjectiveEvent::RiverEffect {
                actor,
                effect,
                cancel,
            }) = *ev
            {
                if known(actor) {
                    rise_map::append_river(&mut phase4_shared, actor, effect, cancel, tick, false);
                }
                continue;
            }
            if let Event::Objective(halcyon_sim::ObjectiveEvent::CaptainEffect { actor, effect }) =
                *ev
            {
                if known(actor) && known(effect.source) {
                    phase4_shared.push(captain::apply(actor, effect, tick, false));
                }
                continue;
            }
            if let Event::Objective(halcyon_sim::ObjectiveEvent::AceEffect {
                actor,
                effect,
                change,
            }) = *ev
            {
                // A new declaration already includes current levels and buffs.
                if newly_declared.contains(&actor) {
                    continue;
                }
                let receives = |seat: usize| {
                    !partial_spawns.contains(&(seat, actor))
                        && (self.scene_views[seat].knows(actor)
                            || self.seats[seat].peers[1].is_some() && known(actor))
                };
                if team_seats.iter().all(|&seat| receives(seat)) {
                    ace::append(&mut phase4_shared, actor, effect, change);
                } else if team_seats.iter().any(|&seat| receives(seat)) {
                    SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                    for &seat in &team_seats {
                        if receives(seat) {
                            let out = &mut seat_frames[seat].phase4_impacts_health;
                            ace::append(out, actor, effect, change);
                        }
                    }
                }
                continue;
            }
            // The orb's recipient decides visibility. Its source is already dead.
            if let Event::Objective(halcyon_sim::ObjectiveEvent::TreantReward {
                actor,
                source,
                change,
            }) = *ev
            {
                if newly_declared.contains(&actor) {
                    continue;
                }
                let hero = hero_shields(actor);
                SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                for &seat in &team_seats {
                    let declared = self.scene_views[seat].knows(actor)
                        || self.seats[seat].peers[1].is_some() && known(actor);
                    if !declared || partial_spawns.contains(&(seat, actor)) {
                        continue;
                    }
                    let view = &mut self.scene_views[seat];
                    treant_reward::append(
                        &mut seat_frames[seat].phase4_impacts_health,
                        actor,
                        source,
                        change,
                        |out, current| {
                            if let Some(hero) = hero {
                                hero.change(current, current).append(out, view);
                            }
                        },
                    );
                }
                continue;
            }
            // All six ARAL declarations receive travel, income, XP, and regen
            // deltas through fog and death (retail ff8a37e1/8033dd36/b98d3255
            // stream enemy 0x041D HP/Energy regen continuously in fog instead of
            // sending absolute bars on fog reveal). A new 03F3 already contains
            // this tick's final values.
            if legacy_aral
                && let Event::Progression(
                    ProgressionEvent::GoldAward {
                        id,
                        reward:
                            halcyon_sim::RewardSource::PeriodicIncome
                            | halcyon_sim::RewardSource::TowerTeam
                            | halcyon_sim::RewardSource::LaneLastHit
                            | halcyon_sim::RewardSource::ScoutCam { .. }
                            | halcyon_sim::RewardSource::HeroKill { .. },
                        ..
                    }
                    | ProgressionEvent::AmbientGold { id, .. }
                    | ProgressionEvent::CreepScore { id, .. }
                    | ProgressionEvent::RespawnTimer { id, .. }
                    | ProgressionEvent::TravelSpeedChanged { id, .. }
                    | ProgressionEvent::HealthRegenerated { id, .. }
                    | ProgressionEvent::EnergyRestored { id, .. }
                    | ProgressionEvent::Assist { id, .. }
                    | ProgressionEvent::PassiveIncomePulse { id, .. }
                    | ProgressionEvent::XpGain { id, .. }
                    | ProgressionEvent::Level { id, .. },
                ) = *ev
                && self
                    .world
                    .entities
                    .gameplay_index(id)
                    .is_some_and(|i| self.world.entities[i].kind == Kind::Hero)
            {
                if newly_declared.contains(&id) {
                    continue;
                }
                let receives = |seat: usize| {
                    self.scene_views[seat].knows(id) && !partial_spawns.contains(&(seat, id))
                };
                if let Some(event) = frame.contacts.travel_impact(ev_idx) {
                    for &seat in &team_seats {
                        if receives(seat) {
                            let out = &mut seat_frames[seat];
                            out.note_prelude(
                                event,
                                out.phase4_impacts_health.len() + phase4_shared.len(),
                            );
                        }
                    }
                }
                if team_seats.iter().all(|&seat| receives(seat)) {
                    hero_progress::append_declared_award(&self.world, &mut phase4_shared, ev);
                } else if team_seats.iter().any(|&seat| receives(seat)) {
                    SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                    for &seat in &team_seats {
                        if receives(seat) {
                            let out = &mut seat_frames[seat].phase4_impacts_health;
                            hero_progress::append_declared_award(&self.world, out, ev);
                        }
                    }
                }
                continue;
            }
            // The Rise stream and solo ARAL drop a hero from the living set
            // after the death tick, and non-full-broadcast solo ARAL also hides
            // fogged enemies from `known(id)`. Passive payments (c65272bb),
            // level-ups (0x0434), and credit for a projectile still in flight
            // continue on already-declared heroes without making them visible.
            let pre_cast_progress_actor = (!pre_cast_level_cutoff.is_empty())
                .then(|| match *ev {
                    Event::Progression(
                        ProgressionEvent::XpGain { id, .. }
                        | ProgressionEvent::GoldAward { id, .. }
                        | ProgressionEvent::PassiveIncomePulse { id, .. }
                        | ProgressionEvent::HealthRegenerated { id, .. }
                        | ProgressionEvent::EnergyRestored { id, .. }
                        | ProgressionEvent::Level { id, .. },
                    ) if pre_cast_level_cutoff
                        .get(&id)
                        .is_some_and(|&lvl_idx| ev_idx <= lvl_idx) =>
                    {
                        Some(id)
                    }
                    _ => None,
                })
                .flatten();
            let aral_solo = frame.profile.mode == ReplicationMode::AralSolo;
            let dead_fold_blitz_level = full_broadcast
                && !self.world.is_5v5_enabled()
                && matches!(ev, Event::Progression(ProgressionEvent::Level { .. }));
            if ((full_broadcast && self.world.is_5v5_enabled())
                || aral_solo
                || dead_fold_blitz_level)
                && let Event::Progression(
                    ProgressionEvent::GoldAward { id, .. }
                    | ProgressionEvent::PassiveIncomePulse { id, .. }
                    | ProgressionEvent::XpGain { id, .. }
                    | ProgressionEvent::Level { id, .. }
                    | ProgressionEvent::Assist { id, .. }
                    | ProgressionEvent::CreepScore { id, .. },
                ) = *ev
                && !known(id)
                && !newly_declared.contains(&id)
                && self.world.entities.gameplay_index(id).is_some_and(|i| {
                    self.world.entities[i].kind == Kind::Hero
                        && (aral_solo || self.world.entities.hp(i) <= 0.)
                })
            {
                let seats = if full_broadcast {
                    &declaration_seats
                } else {
                    &team_seats
                };
                if pre_cast_progress_actor.is_none() {
                    SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                }
                for &seat in seats {
                    if !self.scene_views[seat].knows(id) || partial_spawns.contains(&(seat, id)) {
                        continue;
                    }
                    let out = if pre_cast_progress_actor.is_some() {
                        &mut seat_frames[seat].phase2b_pre_cast_progress
                    } else {
                        &mut seat_frames[seat].phase4_impacts_health
                    };
                    hero_progress::append_declared_award(&self.world, out, ev);
                }
                continue;
            }
            if pre_cast_progress_actor.is_some() {
                let mut staged = Batch::new();
                if hero_progress::append(&self.world, &mut staged, ev, |id| {
                    !newly_declared.contains(&id)
                        && (known(id)
                            || self.world.entities.gameplay_index(id).is_some_and(|i| {
                                let actor = &self.world.entities[i];
                                actor.kind == Kind::Hero
                                    && actor.team == viewer_team
                                    && !previous.contains(&id)
                            }))
                }) {
                    for &seat in &team_seats {
                        seat_frames[seat]
                            .phase2b_pre_cast_progress
                            .extend(staged.iter().cloned());
                    }
                    continue;
                }
                if let Event::Progression(ProgressionEvent::GoldAward { id, amount, reward }) = *ev
                {
                    if known(id)
                        || self.world.entities.gameplay_index(id).is_some_and(|index| {
                            let actor = &self.world.entities[index];
                            actor.kind == Kind::Hero && actor.team == viewer_team
                        })
                    {
                        let msg = hero_progress::reward_change(
                            id,
                            amount as f32,
                            halcyon_protocol::ActorResource::SpendableGold,
                            reward,
                        );
                        for &seat in &team_seats {
                            seat_frames[seat]
                                .phase2b_pre_cast_progress
                                .push(msg.clone());
                        }
                    }
                    continue;
                }
                if matches!(ev, Event::Progression(ProgressionEvent::Level { .. })) {
                    messages::append_combat(&mut staged, &self.world, ev, known);
                    for &seat in &team_seats {
                        seat_frames[seat]
                            .phase2b_pre_cast_progress
                            .extend(staged.iter().cloned());
                    }
                    continue;
                }
            }
            if hero_progress::append(&self.world, &mut phase4_shared, ev, |id| {
                !newly_declared.contains(&id)
                    && (known(id)
                        || self.world.entities.gameplay_index(id).is_some_and(|i| {
                            let actor = &self.world.entities[i];
                            actor.kind == Kind::Hero
                                && actor.team == viewer_team
                                && !previous.contains(&id)
                        }))
            }) {
                continue;
            }
            if let Event::Progression(ProgressionEvent::GoldAward { id, amount, reward }) = *ev {
                if legacy_aral && newly_declared.contains(&id) {
                    continue;
                }
                if known(id)
                    || self.world.entities.gameplay_index(id).is_some_and(|index| {
                        let actor = &self.world.entities[index];
                        actor.kind == Kind::Hero && actor.team == viewer_team
                    })
                {
                    phase4_shared.push(hero_progress::reward_change(
                        id,
                        amount as f32,
                        halcyon_protocol::ActorResource::SpendableGold,
                        reward,
                    ));
                }
                continue;
            }
            if let Event::Lifecycle(LifecycleEvent::Respawn { id, position }) = *ev {
                let msg = messages::actor_respawn(&self.world, self.known_queue, id, position);
                let rise_hero = self.world.entities.gameplay_index(id).filter(|&idx| {
                    full_broadcast
                        && self.known_queue == Some(KnownQueue::SoloBots)
                        && self.world.is_5v5_enabled()
                        && self.world.entities[idx].kind == Kind::Hero
                });
                // The dead actor left both sight sets, but the receiver still
                // has its pre-death mask. All six c65272bb enemy respawns have
                // a hidden 042B before 0432. Leave ordinary transitions to phase 1.
                let hidden_row = rise_hero.and_then(|idx| {
                    let actor = self.world.entities.view(idx);
                    (actor.team != viewer_team
                        && !previous.contains(&id)
                        && !current.contains(&id)
                        && !newly_declared.contains(&id)
                        && !self.world.visible_index(viewer_team, idx))
                    .then(|| actor_visibility_rows(&self.world, idx, actor, viewer_team, false).0)
                });
                // In all six first post-respawn checkpoints HP is full without
                // an absolute 041D. Later deltas are relative to this maximum.
                let respawn_hp = rise_hero.map(|idx| self.world.entities.max_hp(idx));
                SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                for &seat in &team_seats {
                    let view = &mut self.scene_views[seat];
                    if view.mirror.can_emit_respawn(id) {
                        if let Some(row) = hidden_row
                            && view.knows(id)
                            && let Some(hero) = view.mirror.get(id).and_then(|a| a.hero.as_ref())
                            && hero.mask[team + 1] != MASK_HIDDEN
                        {
                            self.visibility_rows[team].insert((id, viewer_team), row);
                            seat_frames[seat]
                                .phase1_declare_aoi
                                .push(row.message(id, viewer_team));
                            view.mirror.set_visible(id, false, tick);
                        }
                        seat_frames[seat].phase4_impacts_health.push(msg.clone());
                        frame
                            .contacts
                            .after_respawn(ev_idx, &mut seat_frames[seat].phase4_impacts_health);
                        view.mirror
                            .mark_respawn_emitted(id, position, tick, respawn_hp);
                    }
                }
                continue;
            }
            if let Event::Lifecycle(LifecycleEvent::Death { id, killer }) = *ev {
                let is_hero = self
                    .world
                    .entities
                    .gameplay_index(id)
                    .is_some_and(|idx| self.world.entities[idx].kind == Kind::Hero);
                let mut death_sent = false;
                if known(id) {
                    let before = phase4_shared.len();
                    // The last hit may come from a minion that fired before
                    // it died. Retain the actor while every receiver still
                    // has the witnessed declaration, never across reconnect.
                    let witnessed = |actor| {
                        actor == killer
                            && team_seats.iter().all(|&seat| {
                                self.seats[seat].gameplay_peer().is_some_and(|peer| {
                                    self.dead_actors
                                        .iter()
                                        .any(|d| d.witnessed_by(actor, seat, peer.generation))
                                })
                            })
                    };
                    messages::append_combat_with_source(
                        &mut phase4_shared,
                        &self.world,
                        ev,
                        known,
                        Some(&witnessed),
                    );
                    death_sent = phase4_shared.len() != before;
                    if death_sent {
                        aral::death::append_presentation(
                            &self.world,
                            &self.dead_actors,
                            id,
                            &mut phase4_shared,
                            before,
                        );
                        if self.world.is_solo_rise() {
                            for &seat in &team_seats {
                                if let Some(sent) = self.scene_views[seat].mirror.get(id) {
                                    sent.append_rise_death_visibility(
                                        &mut seat_frames[seat].phase5_cleanup_clock,
                                    );
                                }
                            }
                        }
                        aral::death::witness(
                            &mut self.dead_actors,
                            id,
                            team as u8,
                            &self.seats,
                            &self.world,
                        );
                    }
                } else if is_hero {
                    SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                    for &seat in &team_seats {
                        if self.scene_views[seat].knows(id) {
                            let before = seat_frames[seat].phase4_impacts_health.len();
                            let view = &self.scene_views[seat];
                            let declared = |actor_id: u32| view.knows(actor_id);
                            messages::append_combat_with_source(
                                &mut seat_frames[seat].phase4_impacts_health,
                                &self.world,
                                ev,
                                known,
                                Some(&declared),
                            );
                            if seat_frames[seat].phase4_impacts_health.len() != before {
                                aral::death::append_presentation(
                                    &self.world,
                                    &self.dead_actors,
                                    id,
                                    &mut seat_frames[seat].phase4_impacts_health,
                                    before,
                                );
                                death_sent = true;
                            }
                        }
                    }
                    if death_sent {
                        aral::death::witness(
                            &mut self.dead_actors,
                            id,
                            team as u8,
                            &self.seats,
                            &self.world,
                        );
                    }
                }
                if !death_sent {
                    let known_ally = self
                        .world
                        .entities
                        .binary_search_by_key(&id, |actor| actor.id)
                        .ok()
                        .is_some_and(|idx| {
                            let actor = self.world.entities.view(idx);
                            let (kind, actor_team) = self
                                .world
                                .entities
                                .component::<ActorIdentity>(idx)
                                .map_or((actor.kind, actor.team), |ident| (ident.kind, ident.team));
                            kind == halcyon_sim::Kind::Hero && usize::from(actor_team) == team
                        });
                    if known_ally {
                        messages::append_respawn_timer(&mut phase4_shared, &self.world, id);
                    }
                }
                continue;
            }
            if let Event::HeroAbility(HeroAbilityEvent::ReimFortified {
                source,
                amount,
                after,
            }) = *ev
            {
                if known(source)
                    && !newly_declared.contains(&source)
                    && (full_broadcast || previous.contains(&source))
                {
                    SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                    for &seat in &team_seats {
                        if !partial_spawns.contains(&(seat, source))
                            && let Some(actor) = self.scene_views[seat].mirror.get_mut(source)
                        {
                            messages::append_fortified_delta(
                                &mut seat_frames[seat].phase4_impacts_health,
                                &mut actor.shields,
                                source,
                                amount,
                                after,
                            );
                        }
                    }
                }
                continue;
            }
            // ARAL heroes receive Lifespring 0x041D HP writes through fog and
            // death (retail ff8a37e1/8033dd36/b98d3255 stream enemy HP regen
            // continuously in fog). Use only existing declarations, without
            // restoring vision or duplicating newly declared hero bars.
            if let Event::Item(ItemEvent::LifespringPulse {
                actor,
                during_respawn,
                ..
            }) = *ev
                && (during_respawn || (legacy_aral && !newly_declared.contains(&actor)))
            {
                let receives = |seat: usize| {
                    self.scene_views[seat].knows(actor)
                        && (during_respawn || !partial_spawns.contains(&(seat, actor)))
                };
                if !during_respawn && team_seats.iter().all(|&seat| receives(seat)) {
                    messages::append_combat(&mut phase4_shared, &self.world, ev, |id| id == actor);
                } else if team_seats.iter().any(|&seat| receives(seat)) {
                    SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                    for &seat in &team_seats {
                        if receives(seat) {
                            messages::append_combat(
                                &mut seat_frames[seat].phase4_impacts_health,
                                &self.world,
                                ev,
                                |id| id == actor,
                            );
                        }
                    }
                }
                continue;
            }
            // ARAL 01 #15969..70. The last Flask heal follows removal of
            // the unspent barrier. Each seat owns its previous shield value.
            // Retail ARAL captures (ff8a37e1 #13690, 8033dd36 #14820) stream
            // enemy Flask pulses through fog on existing declarations.
            if let Event::Item(ItemEvent::FlaskPulse { actor, shields, .. }) = *ev
                && let Some(hero) = hero_shields(actor)
            {
                if !newly_declared.contains(&actor) {
                    if known(actor) {
                        if let Some(current) = shields {
                            SeatTickFrame::flush_impacts(
                                &mut phase4_shared,
                                &team_seats,
                                seat_frames,
                            );
                            for &seat in &team_seats {
                                hero.change(current, current).append(
                                    &mut seat_frames[seat].phase4_impacts_health,
                                    &mut self.scene_views[seat],
                                );
                            }
                        }
                        messages::append_combat(&mut phase4_shared, &self.world, ev, known);
                    } else if legacy_aral {
                        if let Some(current) = shields {
                            SeatTickFrame::flush_impacts(
                                &mut phase4_shared,
                                &team_seats,
                                seat_frames,
                            );
                            for &seat in &team_seats {
                                if self.scene_views[seat].knows(actor)
                                    && !partial_spawns.contains(&(seat, actor))
                                {
                                    hero.change(current, current).append(
                                        &mut seat_frames[seat].phase4_impacts_health,
                                        &mut self.scene_views[seat],
                                    );
                                }
                            }
                        }
                        let receives = |seat: usize| {
                            self.scene_views[seat].knows(actor)
                                && !partial_spawns.contains(&(seat, actor))
                        };
                        if team_seats.iter().all(|&seat| receives(seat)) {
                            messages::append_combat(&mut phase4_shared, &self.world, ev, |id| {
                                id == actor
                            });
                        } else if team_seats.iter().any(|&seat| receives(seat)) {
                            SeatTickFrame::flush_impacts(
                                &mut phase4_shared,
                                &team_seats,
                                seat_frames,
                            );
                            for &seat in &team_seats {
                                if receives(seat) {
                                    messages::append_combat(
                                        &mut seat_frames[seat].phase4_impacts_health,
                                        &self.world,
                                        ev,
                                        |id| id == actor,
                                    );
                                }
                            }
                        }
                    }
                }
                continue;
            }
            // Retail ARAL captures stream enemy equipment and ability heals
            // through fog on declared heroes (ff8a37e1 #19297..99).
            if legacy_aral
                && let Event::Item(ItemEvent::EquipmentHeal { actor, .. }) = *ev
                && !known(actor)
                && !newly_declared.contains(&actor)
                && self
                    .world
                    .entities
                    .gameplay_index(actor)
                    .is_some_and(|i| self.world.entities[i].kind == Kind::Hero)
            {
                let receives = |seat: usize| {
                    self.scene_views[seat].knows(actor) && !partial_spawns.contains(&(seat, actor))
                };
                if team_seats.iter().all(|&seat| receives(seat)) {
                    messages::append_combat(&mut phase4_shared, &self.world, ev, |id| id == actor);
                } else if team_seats.iter().any(|&seat| receives(seat)) {
                    SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                    for &seat in &team_seats {
                        if receives(seat) {
                            messages::append_combat(
                                &mut seat_frames[seat].phase4_impacts_health,
                                &self.world,
                                ev,
                                |id| id == actor,
                            );
                        }
                    }
                }
                continue;
            }
            if legacy_aral
                && let Event::Combat(CombatEvent::Heal {
                    source,
                    target,
                    kind,
                    ..
                }) = *ev
                && (!known(target) || !known(source))
                && !newly_declared.contains(&target)
                && self
                    .world
                    .entities
                    .gameplay_index(target)
                    .is_some_and(|i| self.world.entities[i].kind == Kind::Hero)
            {
                let receives = |seat: usize| {
                    let view = &self.scene_views[seat];
                    view.knows(target)
                        && !partial_spawns.contains(&(seat, target))
                        && (kind == halcyon_sim::HealKind::Lifesteal || view.knows(source))
                };
                if team_seats.iter().all(|&seat| receives(seat)) {
                    messages::append_combat(&mut phase4_shared, &self.world, ev, |id| {
                        id == target || id == source
                    });
                } else if team_seats.iter().any(|&seat| receives(seat)) {
                    SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                    for &seat in &team_seats {
                        if receives(seat) {
                            messages::append_combat(
                                &mut seat_frames[seat].phase4_impacts_health,
                                &self.world,
                                ev,
                                |id| id == target || id == source,
                            );
                        }
                    }
                }
                continue;
            }
            // An unseen attacker's gift is emitted next to the corresponding
            // private impact below. Do not also send a team-wide copy.
            if let Event::HeroAbility(HeroAbilityEvent::JuliasGift { attacker, .. }) = *ev
                && !known(attacker)
            {
                continue;
            }
            // A contact may reveal and kill a previously unseen hero
            // in one tick. Its own damage and shield changes share that
            // brief grant. No movement or other attack inherits it.
            let revealed_fatal = legacy_aral
                && frame.contacts.saw_fatal_impact(ev_idx, viewer_team)
                && matches!(*ev, Event::Combat(CombatEvent::Damage { source, target, .. })
                    if frame.fallen.contains(&target) && !known(target) && known(source));
            // Retail ARAL captures (8033dd36 #5315/#5385, #43991/#44021;
            // b98d3255 #11581/#11583) stream non-hero (turret/minion/neutral)
            // and friendly-team hero (DoT/delayed spell) 0x041E damage on
            // fogged declared heroes so client HP tracks accurately without
            // disclosing enemy-vs-enemy brush contacts.
            let aral_fog_declared_hero_damage = legacy_aral
                && matches!(
                    *ev,
                    Event::Combat(CombatEvent::Damage {
                        source,
                        target,
                        presentation,
                        ..
                    }) if !known(target)
                        && !newly_declared.contains(&target)
                        && self
                            .world
                            .entities
                            .gameplay_index(target)
                            .is_some_and(|i| self.world.entities[i].kind == Kind::Hero)
                        && (self
                            .world
                            .entities
                            .gameplay_index(source)
                            .is_some_and(|i| self.world.entities[i].team == viewer_team)
                            || (presentation.is_none_or(|d| d.source_kind != Some(Kind::Hero))
                                && self
                                    .world
                                    .entities
                                    .gameplay_index(source)
                                    .is_none_or(|i| self.world.entities[i].kind != Kind::Hero)))
                );
            let private_shield = if let Event::Combat(CombatEvent::Damage {
                source,
                target,
                amount,
                presentation: Some(damage),
                ..
            }) = *ev
                && (known(target) || revealed_fatal || aral_fog_declared_hero_damage)
                && let Some(hero) = hero_shields(target)
            {
                let change = hero.impact(amount, damage);
                change.order_after_shared(
                    &mut phase4_shared,
                    &team_seats,
                    &self.scene_views,
                    seat_frames,
                );
                if known(source) && !revealed_fatal && !aral_fog_declared_hero_damage {
                    for &seat in &team_seats {
                        change.append(
                            &mut seat_frames[seat].phase4_impacts_health,
                            &mut self.scene_views[seat],
                        );
                    }
                    None
                } else {
                    // The private delivery decision below determines how each
                    // seat learns about shield consumption.
                    Some(change)
                }
            } else {
                messages::prepare_shield_impact(
                    &mut phase4_shared,
                    &mut self.actor_shields[team],
                    ev,
                    known,
                );
                None
            };
            let mut lockout = |batch: &mut Batch, start| {
                self.ability_wire
                    .append_idris_lockout(&self.world, ev, ev_idx, batch, start)
            };
            let start = phase4_shared.len();
            messages::append_combat(&mut phase4_shared, &self.world, ev, known);
            if let Some(contact) = impact::Delivered::at(&self.world, ev, &phase4_shared, start) {
                for &seat in &team_seats {
                    let frame = &mut seat_frames[seat];
                    frame.delivered.push(contact.on_seat(
                        frame.phase4_impacts_health.len(),
                        ev_idx,
                        frame.impact_prelude,
                    ));
                }
            }
            if let Some(feedback) = lockout(&mut phase4_shared, start) {
                for &seat in &team_seats {
                    let frame = &mut seat_frames[seat];
                    frame.target_feedback =
                        Some(feedback.on_seat(frame.phase4_impacts_health.len()));
                }
            }
            if let Event::Combat(CombatEvent::Damage {
                source,
                target,
                presentation,
                projectile,
                ..
            }) = *ev
                && (revealed_fatal
                    || aral_fog_declared_hero_damage
                    || !known(source)
                        && (current.contains(&target)
                    // A lane bolt may outlive its minion. Hero spells on a
                    // hidden structure keep the sight rule.
                    || (messages::is_structure(&self.world, target)
                        && presentation.is_none_or(|d| d.source_kind != Some(Kind::Hero)))
                    // Solo continues to replicate registered heroes through
                    // fog. A delayed spell or burn may outlive its caster.
                    // Dropping the contact here also loses its 048D damage.
                    || (full_broadcast
                        && (self.world.is_solo_rise() || self.world.is_aral_lane())
                        && known(target)
                        && self.world.entities.gameplay_index(target)
                            .is_some_and(|i| self.world.entities[i].kind == Kind::Hero))
                    || frame.fallen.contains(&target) && previous.contains(&target)))
            {
                // A lethal projectile can outlive its shooter. The victim is
                // absent from the new sight set, but still has its declaration
                // until 0430. Keep 041E between earlier hits and that death.
                SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
                // ARAL 04 pairs the positive and negative 041E with the
                // same attacker. Use this connection's exact knowledge of
                // the launch, including posthumous projectiles.
                let gift = frame.events.get(ev_idx + 1).filter(|event| {
                    matches!(event, Event::HeroAbility(HeroAbilityEvent::JuliasGift {
                        source: hero, attacker, ..
                    }) if *hero == target && *attacker == source)
                });
                let append_gift = |batch: &mut Batch, declared: bool| {
                    if let Some(event) = gift {
                        messages::append_combat(batch, &self.world, event, |id| {
                            id == target || (id == source && declared)
                        });
                    }
                };
                let source_idx = self.world.entities.gameplay_index(source);
                let dead_basic_projectile = presentation
                    .and_then(|d| d.basic_projectile_release_tick)
                    .is_some()
                    && projectile.is_some()
                    && source_idx.is_some_and(|idx| self.world.entities.hp(idx) <= 0.0);
                if dead_basic_projectile
                    && !aral_fog_declared_hero_damage
                    && let Some(projectile) = projectile
                {
                    // Every surviving connection that received the launch
                    // needs the impact, including the defending crystal's team.
                    for &seat in &team_seats {
                        if let Some(peer) = self.seats[seat].gameplay_peer()
                            && self.scene_views[seat].knows(target)
                        {
                            let frame = &mut seat_frames[seat];
                            let batch = &mut frame.phase4_impacts_health;
                            if !self.scene_views[seat].saw_projectile(projectile, peer.generation) {
                                if current.contains(&target)
                                    && let Some(change) = private_shield
                                {
                                    change.append_missed_impact(batch, &mut self.scene_views[seat]);
                                }
                                continue;
                            }
                            if let Some(change) = private_shield {
                                change.append(batch, &mut self.scene_views[seat]);
                            }
                            let start = batch.len();
                            messages::append_combat(batch, &self.world, ev, |id| {
                                id == source || id == target
                            });
                            if let Some(contact) =
                                impact::Delivered::at(&self.world, ev, batch, start)
                            {
                                frame.delivered.push(contact.on_seat(
                                    0,
                                    ev_idx,
                                    frame.impact_prelude,
                                ));
                            }
                            append_gift(batch, true);
                            frame.target_feedback = lockout(batch, start);
                        }
                    }
                } else {
                    // Visible victim taking damage from a dead or fog/brush-hidden source
                    // (e.g. bush ability, delayed blast, DoT, or post-death spell): always
                    // deliver 0x041E HealthImpact so the player's HUD and HP stay authoritative.
                    for &seat in &team_seats {
                        if aral_fog_declared_hero_damage
                            && (!self.scene_views[seat].knows(target)
                                || partial_spawns.contains(&(seat, target)))
                        {
                            continue;
                        }
                        if revealed_fatal
                            && !(self.seats[seat].scene_events_ready()
                                && self.scene_views[seat].knows(target)
                                && self.scene_views[seat].knows(source))
                        {
                            continue;
                        }
                        if self.scene_views[seat].knows(target)
                            || self.seats[seat].peers[1].is_some()
                        {
                            let knows_source = self.scene_views[seat].knows(source)
                                || self.seats[seat].gameplay_peer().is_some_and(|peer| {
                                    self.dead_actors
                                        .iter()
                                        .any(|d| d.witnessed_by(source, seat, peer.generation))
                                });
                            let frame = &mut seat_frames[seat];
                            let batch = &mut frame.phase4_impacts_health;
                            if let Some(change) = private_shield {
                                change.append(batch, &mut self.scene_views[seat]);
                            }
                            let start = batch.len();
                            messages::append_combat_damage_for_visible_target(
                                batch,
                                &self.world,
                                ev,
                                |id| id == target,
                                |id| id == source && knows_source,
                            );
                            if knows_source
                                && let Some(contact) =
                                    impact::Delivered::at(&self.world, ev, batch, start)
                            {
                                frame.delivered.push(contact.on_seat(
                                    0,
                                    ev_idx,
                                    frame.impact_prelude,
                                ));
                            }
                            append_gift(batch, knows_source);
                            frame.target_feedback = lockout(batch, start);
                        }
                    }
                }
            }
        }

        // Shield deltas (Phase 4).
        let shields = &mut self.actor_shields[team];
        let extra_shield_actors: Box<dyn Iterator<Item = u32> + '_> = if full_broadcast {
            Box::new(newly_declared.iter().copied())
        } else {
            Box::new(current.difference(previous).copied())
        };
        for id in frame
            .deltas
            .shield_changed
            .iter()
            .copied()
            .chain(extra_shield_actors)
        {
            if !stream_set.contains(&id) {
                continue;
            }
            if let Some(index) = self.world.entities.gameplay_index(id) {
                let shield = self.world.entities.shield_state(index);
                if let Some(hero) = hero_shields(id) {
                    let change = hero.change(shield, shield);
                    change.order_after_shared(
                        &mut phase4_shared,
                        &team_seats,
                        &self.scene_views,
                        seat_frames,
                    );
                    for &seat in &team_seats {
                        change.append(
                            &mut seat_frames[seat].phase4_impacts_health,
                            &mut self.scene_views[seat],
                        );
                    }
                    continue;
                }
                let seen = shields.insert(id, shield).unwrap_or_default();
                messages::append_shield_delta(&mut phase4_shared, id, seen, shield);
            }
        }
        shields.retain(|id, shield| {
            !frame.fallen.contains(id)
                && !frame.deltas.removed.contains(id)
                && *shield != halcyon_sim::ActorShieldState::default()
        });

        // A Double Down turn may need the cancellation from this same
        // impact pass. Keep ordinary launches together in the launch phase.
        for &seat in &team_seats {
            for (event, release, audience) in &attacks {
                if !pending_motion.precedes(*event, seat, release.source) {
                    release.seat(
                        npc_attack::Recipient {
                            seat: &self.seats[seat],
                            view: &mut self.scene_views[seat],
                            frame: &mut seat_frames[seat],
                        },
                        audience,
                        npc_attack::Timing::Normal,
                    );
                }
            }
            frame.releases.finish(
                |id| stream_set.contains(&id) && self.scene_views[seat].knows(id),
                &mut seat_frames[seat].phase3_cast_launch,
            );
            if self.legacy_aral() && self.scene_views[seat].knows(self.world.entities[seat].id) {
                seat_frames[seat]
                    .phase3_cast_launch
                    .extend(self.bloodrage_owner_contact(seat, frame.events));
            }
        }

        SeatTickFrame::flush_impacts(&mut phase4_shared, &team_seats, seat_frames);
        if matches!(
            frame.profile.mode,
            ReplicationMode::AralLegacy | ReplicationMode::AralSolo
        ) {
            for &seat in &team_seats {
                order_fountain_pulses(frame.events, &mut seat_frames[seat].phase4_impacts_health);
                aral::item_debuffs::sync(
                    &self.world,
                    &mut self.scene_views[seat],
                    known,
                    &mut seat_frames[seat].phase4_impacts_health,
                );
                aral_towers::append(
                    &self.world,
                    &self.scene_views[seat],
                    &mut seat_frames[seat].phase4_impacts_health,
                );
            }
        }

        // Commit visibility set for this team.
        self.visible[team] = current;
        self.next_visible[team] = HashSet::new();

        // ------------------------------------------------------------------
        // Phase 5: Cleanup, camp markers, snapshot & clock
        // ------------------------------------------------------------------
        let mut phase5_shared = Vec::new();
        // Both archived Pure games stop DraftRosterFull with the loading
        // transition. The running HUD is driven by 041F and the world clock.
        if !frame.profile.control_stream
            && !self.pvp_blitz_scene()
            && tick.is_multiple_of(halcyon_sim::TICK_HZ)
            && !self.seats.iter().any(|seat| seat.control_world)
        {
            phase5_shared.push(snapshot(&self.world, &self.players, &self.picks));
        }
        if (frame.profile.control_stream
            || self.shared_scene()
            || self.world.uses_standard_blitz_basic_attack_phases())
            && tick.is_multiple_of(10 * halcyon_sim::TICK_HZ)
        {
            phase5_shared.push(messages::world_clock(tick));
        }
        phase5_shared.extend(team_camps.iter().cloned());
        if !phase5_shared.is_empty() {
            for &seat in &team_seats {
                seat_frames[seat]
                    .phase5_cleanup_clock
                    .extend(phase5_shared.iter().cloned());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Peer, host::manager::Rooms, transport::Delivery};
    use halcyon_sim::{Command, Kind, Position};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    #[test]
    fn rise_releases_reveal_hero_and_outer_turret_attackers() {
        assert!(release_reveals_globally(true, Kind::Hero, 265));
        assert!(release_reveals_globally(true, Kind::Tower, 340));
        assert!(!release_reveals_globally(false, Kind::Tower, 340));
        assert!(!release_reveals_globally(true, Kind::Neutral, 324));
        assert!(!release_reveals_globally(true, Kind::Minion, 336));
    }

    #[test]
    fn baron_normal_rockets_charge_after_visibility_buffs_only_on_release() {
        for (selector, target, global) in [(8, 1518, true), (9, 11584, false)] {
            let reveal = AttackReveal {
                actor: 24,
                instance: 9024,
                release: Some(AttackReleaseEffects {
                    event: 0,
                    global: global.then_some(9025),
                    baron_charge: Some(9026),
                }),
            };
            let play = halcyon_protocol::PlayTargetAbilityBody {
                actor: 1523,
                target,
                selector,
            };
            let mut batch = vec![play.encode()];
            reveal.grants(Some(play)).append(true, &mut batch);
            batch.push(Message::ability_target_used(1500, 1501, 8));
            let effects = batch
                .iter()
                .filter_map(|m| match m.fields().ok()? {
                    halcyon_protocol::Fields::BuffApplication(b) => Some(b.prefix.definition),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                effects,
                if global {
                    vec![61, 66, 590]
                } else {
                    vec![61, 590]
                }
            );
            let charge = &batch[effects.len()];
            assert!(charge.is(crate::Opcode::ApplyBuffExtended));
            // c65272bb at 41.088s, instance 9026. All 22 trailing bytes are zero.
            assert_eq!(
                &charge.body[..16],
                &[0, 0, 5, 243, 0, 0, 5, 243, 56, 0, 0, 0, 35, 66, 2, 78]
            );
            assert_eq!(&charge.body[16..], &[0; 22]);
            for presented in [
                None,
                Some(halcyon_protocol::PlayTargetAbilityBody {
                    selector: 0,
                    ..play
                }),
            ] {
                let mut absent = Vec::new();
                reveal.grants(presented).append(true, &mut absent);
                assert!(
                    !absent
                        .iter()
                        .any(|m| m.is(crate::Opcode::ApplyBuffExtended))
                );
            }
        }
    }

    #[test]
    fn hero_attack_visibility_effects_follow_the_release_position() {
        let mut batch = vec![
            Message::ability_target_used(1500, 1501, 8),
            Message::position(1500, 2.0, 4.5),
        ];
        AttackReveal {
            actor: 1,
            instance: 100_000,
            release: Some(AttackReleaseEffects {
                event: 0,
                global: Some(100_001),
                baron_charge: None,
            }),
        }
        .grants(None)
        .append(true, &mut batch);
        batch.push(Message::ability_target_used(1501, 1500, 9));
        for (message, definition) in batch[2..4].iter().zip([
            halcyon_protocol::BuffDefinition::Revealed,
            halcyon_protocol::BuffDefinition::GloballyVisible,
        ]) {
            let halcyon_protocol::Fields::BuffApplication(effect) = message.fields().unwrap()
            else {
                panic!("missing native attack visibility effect");
            };
            assert_eq!(effect.prefix.definition, definition.as_raw());
            assert_eq!((effect.prefix.source, effect.prefix.target), (1500, 1500));
        }
        assert_eq!(npc_attack::actors(&batch[4]), Some((2, 1)));
    }

    #[tokio::test]
    async fn blitz_pvp_neutral_reentry_uses_visibility_without_redeclaring() {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 2, None);
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: (0..6).map(|_| Uuid::new_v4()).collect(),
                teams: vec![0, 0, 0, 1, 1, 1],
                mode: "blitz_pvp_pure".into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world.use_blitz().unwrap();
        let home = room.world.entities.position(0);
        let camp = &room.world.blitz_state().unwrap().objectives[0];
        let (anchor, spawn_tick) = (camp.anchor, camp.respawn_tick.unwrap());
        room.world.entities.set_position(0, anchor);
        room.world.tick = spawn_tick - 1;
        let events = room.world.step();
        let actor = room.world.blitz_state().unwrap().objectives[0].members[0].unwrap();
        let wire = u32::from(wire_id(actor));
        let (tx, mut rx) = mpsc::channel(32);
        room.seats[0].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });

        let drain = |rx: &mut mpsc::Receiver<Delivery>| -> Vec<Message> {
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect()
        };
        let is_spawn = |m: &Message| {
            m.is(crate::Opcode::EntitySpawn)
                && halcyon_protocol::EntitySpawnBody::read_body(&m.body)
                    .is_ok_and(|body| body.actor == wire)
        };
        room.replicate(&events);
        assert!(drain(&mut rx).iter().any(is_spawn));
        room.world.entities.set_position(0, home);
        room.replicate(&[]);
        let _ = drain(&mut rx);
        assert!(!room.visible[0].contains(&actor));
        room.world.entities.set_position(0, anchor);
        room.replicate(&[]);
        let entered = drain(&mut rx);
        assert!(!entered.iter().any(is_spawn));
        assert!(entered.iter().any(|m| {
            m.is(crate::Opcode::ModifyVisibility) && m.body[..4] == wire.to_be_bytes()
        }));
    }

    #[tokio::test]
    async fn replication_mode_profile_and_multi_team_actor_delta_batch_survive_team0_early_exit() {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 2, None);
        let id = Uuid::new_v4();
        let players: Vec<Uuid> = (0..6).map(|_| Uuid::new_v4()).collect();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players,
                teams: vec![0, 0, 0, 1, 1, 1],
                mode: "3v3_pvp_casual".into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world.use_halcyon_fold().unwrap();
        let profile = ReplicationModeProfile::for_room(&room);
        assert_eq!(profile.mode, ReplicationMode::FoldBlitz);
        assert!(!profile.control_stream);
        assert!(profile.uses_solo_slots);

        let team1_seat = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team == 1)
            .unwrap();
        let team1_id = room.world.entities[team1_seat].id;
        let team1_wire = u32::from(wire_id(team1_id));

        // Attach a peer ONLY on team 1 so replicate_team(0, ..) hits !has_peers early exit.
        let (tx1, mut rx1) = mpsc::channel(64);
        room.seats[team1_seat].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx: tx1,
            stalled: watch::channel(false).0,
        });

        let events0 = room.world.step();
        let deltas0 = room.world.take_actor_deltas();
        assert!(!deltas0.added.is_empty());
        room.replicate_with_camps(&events0, &deltas0, &[Vec::new(), Vec::new()]);
        let Delivery::Private(initial_t1) = rx1.try_recv().unwrap() else {
            panic!("expected single team-1 peer batch");
        };
        assert!(initial_t1.iter().any(|m| {
            m.is(crate::Opcode::HeroSpawn)
                && u32::from_be_bytes(m.body[8..12].try_into().unwrap()) == team1_wire
        }));

        // Step until the wave spawns, then directly reposition team 1's hero. The next
        // movement delta must reach that team even though team 0 has no view.
        for _ in 0..800 {
            if room
                .world
                .entities
                .iter_views()
                .any(|e| e.kind == Kind::Minion && e.team == 0)
            {
                break;
            }
            let ev = room.world.step();
            let d = room.world.take_actor_deltas();
            room.replicate_with_camps(&ev, &d, &[Vec::new(), Vec::new()]);
            while rx1.try_recv().is_ok() {}
        }
        let target_pos = {
            let hero = room.world.entities.view(team1_seat);
            Position {
                x: hero.position().x + 2.0,
                y: hero.position().y,
            }
        };
        room.world.entities.set_position(team1_seat, target_pos);
        let move_events = room.world.step();
        let move_deltas = room.world.take_actor_deltas();
        assert!(
            move_deltas.moved.contains(&team1_id),
            "expected moved ActorDeltaBatch for team 1 hero"
        );
        room.replicate_with_camps(&move_events, &move_deltas, &[Vec::new(), Vec::new()]);
        let moved_batch: Vec<_> = std::iter::from_fn(|| rx1.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect();
        assert!(
            moved_batch.iter().any(|m| {
                m.is(crate::Opcode::MoveToCorrection)
                    && u32::from_be_bytes(m.body[..4].try_into().unwrap()) == team1_wire
            }),
            "team 0 early exit must not drop ActorDeltaBatch::moved for team 1"
        );

        // Kill a declared dynamic minion near team 1 hero and verify removed delta frees solo_slots.
        let minion_idx = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Minion && e.team == 0)
            .unwrap();
        let minion_id = room.world.entities[minion_idx].id;
        let position = room.world.entities.position(team1_seat);
        room.world.entities.set_position(minion_idx, position);
        room.world.entities.set_hp(minion_idx, 1.0);
        let reveal_ev = room.world.step();
        let reveal_deltas = room.world.take_actor_deltas();
        room.replicate_with_camps(&reveal_ev, &reveal_deltas, &[Vec::new(), Vec::new()]);
        assert!(room.solo_slots.assigned_dynamic(minion_id).is_some());

        room.world
            .command(team1_id, Command::Attack(minion_id))
            .unwrap();
        let mut saw_removed = false;
        for _ in 0..40 {
            let step_ev = room.world.step();
            let step_deltas = room.world.take_actor_deltas();
            if step_deltas.removed.contains(&minion_id) {
                saw_removed = true;
                room.replicate_with_camps(&step_ev, &step_deltas, &[Vec::new(), Vec::new()]);
                break;
            }
            room.replicate_with_camps(&step_ev, &step_deltas, &[Vec::new(), Vec::new()]);
        }
        assert!(
            saw_removed,
            "expected ActorDeltaBatch::removed for defeated minion"
        );
        assert_eq!(
            room.solo_slots.assigned_dynamic(minion_id),
            None,
            "removed ActorDeltaBatch must release solo_slots allocation even with team 0 early-exit"
        );
    }

    #[test]
    fn seat_tick_frame_deduplicates_same_tick_042e_preserving_enter_aoi_and_latest_pos() {
        let mut frame = SeatTickFrame::default();
        // Actor 2085: Phase 1 Enter-AoI 0x0409 + 0x042E(pos=5.66), followed by stale Phase 2 origin 0x042E(5.84).
        frame
            .phase1_declare_aoi
            .push(Message::actor_relocation(2085, [5.66, 0.0, 4.5], 0));
        frame
            .phase1_declare_aoi
            .push(Message::position(2085, 5.66, 4.5));
        frame
            .phase2_movement
            .push(Message::position(2085, 5.84, 4.5));
        frame
            .phase3_cast_launch
            .push(Message::position(2085, 5.66, 4.5));

        // Actor 2086: No Phase 1 0x042E; Phase 2 emits origin (0.81) then Phase 3 emits post-step pos (0.50).
        frame
            .phase2_movement
            .push(Message::position(2086, 0.81, 4.55));
        frame
            .phase3_cast_launch
            .push(Message::position(2086, 0.50, 4.50));

        let combined = frame.into_combined();
        let corrs: Vec<(u32, f32, f32)> = combined
            .iter()
            .filter(|m| m.is(crate::Opcode::MoveToCorrection))
            .map(|m| {
                let b = halcyon_protocol::PositionBody::read_body(&m.body).unwrap();
                (b.actor, b.x, b.y)
            })
            .collect();
        assert_eq!(corrs, vec![(2085, 5.66, 4.5), (2086, 0.50, 4.50)]);
    }

    #[test]
    fn seat_tick_frame_deduplicates_same_tick_03fb_stop_actor() {
        let mut frame = SeatTickFrame::default();
        let pos = Position { x: 2.5, y: 4.5 };
        let world = World::new(1, 6);
        frame
            .phase2_movement
            .push(slots::point_move::stop(&world, 6, pos));
        frame
            .phase3_cast_launch
            .push(slots::point_move::stop(&world, 6, pos));
        let combined = frame.into_combined();
        let stops: Vec<_> = combined
            .iter()
            .filter(|m| m.is(crate::Opcode::StopActor))
            .collect();
        assert_eq!(stops.len(), 1);
    }

    #[tokio::test]
    async fn owned_summon_delta_move_emits_smooth_move_to_without_rapid_backjumps() {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 2, None);
        let id = Uuid::new_v4();
        let players: Vec<Uuid> = (0..6).map(|_| Uuid::new_v4()).collect();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players,
                teams: vec![0, 0, 0, 1, 1, 1],
                mode: "3v3_pvp_casual".into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world.use_halcyon_fold().unwrap();
        let (tx, mut rx) = mpsc::channel(512);
        room.seats[0].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });

        let enemy_idx = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team == 1)
            .unwrap();
        // Place both heroes near each other so both and the wolf are visible to seat 0.
        room.world
            .entities
            .set_position(0, Position { x: 0.0, y: 0.0 });
        room.world
            .entities
            .set_position(enemy_idx, Position { x: 6.0, y: 0.0 });
        let owner_id = room.world.entities[0].id;
        let target_id = room.world.entities[enemy_idx].id;

        // Spawn an owned Fortress Wolf (tpl=284).
        let wolf_id = 692u32;
        let mut wolf = room.world.entities[0].clone();
        wolf.id = wolf_id;
        wolf.kind = Kind::Minion;
        wolf.type_id = 284;
        wolf.team = 0;
        wolf.owner = Some(owner_id);
        let wolf_idx = room.world.entities.len();
        room.world.entities.push(wolf);
        room.world
            .entities
            .set_position(wolf_idx, Position { x: 1.0, y: 0.0 });
        let wolf_wire = u32::from(wire_id(wolf_id));
        let ev0 = room.world.step();
        let d0 = room.world.take_actor_deltas();
        room.replicate_with_camps(&ev0, &d0, &[Vec::new(), Vec::new()]);
        while rx.try_recv().is_ok() {}
        let wolf_slot = room.scene_views[0]
            .slot(wolf_id)
            .expect("wolf declared with dynamic slot");

        // Simulate 8 ticks of SummonPet direct `set_position` + `Command::Attack` chase with a
        // sudden target juke backwards mid-chase.
        let wolf_steps = [
            (Position { x: 1.325, y: 0.0 }, Position { x: 6.0, y: 0.0 }),
            (Position { x: 1.650, y: 0.0 }, Position { x: 6.0, y: 0.0 }),
            (Position { x: 1.975, y: 0.0 }, Position { x: 6.0, y: 0.0 }),
            (Position { x: 2.300, y: 0.0 }, Position { x: 6.0, y: 0.0 }),
            // Target jukes behind the wolf!
            (Position { x: 1.975, y: 0.0 }, Position { x: -2.0, y: 0.0 }),
            (Position { x: 1.650, y: 0.0 }, Position { x: -2.0, y: 0.0 }),
            (Position { x: 1.325, y: 0.0 }, Position { x: -2.0, y: 0.0 }),
            (Position { x: 1.000, y: 0.0 }, Position { x: -2.0, y: 0.0 }),
        ];
        let mut move_to_count = 0usize;
        let mut corr_ticks = Vec::new();
        for (wolf_pos, target_pos) in wolf_steps {
            room.world.tick += 1;
            let wolf_idx = room.world.entities.gameplay_index(wolf_id).unwrap();
            room.world.entities.set_position(enemy_idx, target_pos);
            room.world.entities.set_position(wolf_idx, wolf_pos);
            room.world
                .entities
                .set_order(wolf_idx, Command::Attack(target_id));
            let mut deltas = halcyon_sim::ActorDeltaBatch::default();
            deltas.moved.push(wolf_id);
            room.replicate_with_camps(&[], &deltas, &[Vec::new(), Vec::new()]);
            let batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect();
            for msg in &batch {
                if msg.is(crate::Opcode::MoveTo)
                    && let Ok(body) = halcyon_protocol::MoveToBody::read_body(&msg.body)
                    && body.selector == wolf_slot
                {
                    move_to_count += 1;
                }
                if msg.is(crate::Opcode::MoveToCorrection)
                    && let Ok(body) = halcyon_protocol::PositionBody::read_body(&msg.body)
                    && body.actor == wolf_wire
                {
                    corr_ticks.push(room.world.tick);
                }
            }
        }
        assert!(
            move_to_count >= 2,
            "owned summon should emit smooth 0x03F8 MoveTo on chase start and target juke, got {move_to_count}"
        );
        for pair in corr_ticks.windows(2) {
            assert!(
                pair[1] - pair[0] >= 4,
                "owned summon 0x042E corrections must be >= 4 ticks apart, got {corr_ticks:?}"
            );
        }
    }

    fn recall_cancels(rx: &mut mpsc::Receiver<Delivery>, id: u32) -> Vec<u32> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .filter(|m| m.is(crate::Opcode::CancelBuff))
            .filter_map(|m| m.buff_mutation().map(|b| b.instance))
            .filter(|instance| mirror::recall_buff_instances(id).contains(instance))
            .collect()
    }

    #[tokio::test]
    async fn rise_recall_interrupt_only_cancels_delivered_grants_once() {
        let (_, _, shared, mut rx, _) = crate::protocol_invariants_tests::confirm_solo_room(
            KnownQueue::SoloBots.as_str(),
            None,
            None,
        );
        let mut room = shared.lock().unwrap();
        let id = room.world.entities[0].id;
        let start = || {
            LifecycleEvent::RecallStarted {
                id,
                duration_ticks: 4 * halcyon_sim::TICK_HZ,
            }
            .into()
        };
        let interrupt = || LifecycleEvent::RecallInterrupted { id }.into();
        room.replicate(&[start()]);
        assert!(
            room.scene_views[0]
                .mirror
                .has_active_recall(id, room.world.tick)
        );
        room.world.tick += 4;
        room.replicate(&[interrupt(), interrupt()]);
        assert_eq!(
            recall_cancels(&mut rx, id),
            mirror::recall_buff_instances(id)
        );
        room.world.tick += 1;
        room.replicate(&[interrupt()]);
        assert!(recall_cancels(&mut rx, id).is_empty());

        room.world.tick += 1;
        room.replicate(&[start(), interrupt()]);
        assert_eq!(
            recall_cancels(&mut rx, id),
            mirror::recall_buff_instances(id)
        );

        // A lethal retry skips the grant and must not cancel the old pair again.
        room.world.tick += 1;
        room.world.entities.set_hp(0, 0.);
        let killer = room.world.entities[5].id;
        room.replicate(&[
            start(),
            interrupt(),
            LifecycleEvent::Death { id, killer }.into(),
        ]);
        assert!(room.scene_views[0].mirror.get(id).unwrap().dead);
        assert!(recall_cancels(&mut rx, id).is_empty());
    }

    #[tokio::test]
    async fn rise_recall_started_in_fog_has_no_cancel_on_reveal() {
        let (_, _, shared, mut rx, _) = crate::protocol_invariants_tests::confirm_solo_room(
            KnownQueue::SoloBots.as_str(),
            None,
            None,
        );
        let mut room = shared.lock().unwrap();
        // A separate gameplay stream receives only actors in team sight.
        room.seats[0].peers.swap(0, 1);
        let enemy = 5;
        let id = room.world.entities[enemy].id;
        assert!(room.scene_views[0].knows(id));
        assert!(!room.world.visible_index(0, enemy));
        room.replicate(&[LifecycleEvent::RecallStarted {
            id,
            duration_ticks: 4 * halcyon_sim::TICK_HZ,
        }
        .into()]);
        assert!(
            !room.scene_views[0]
                .mirror
                .has_active_recall(id, room.world.tick)
        );
        room.world.tick += 1;
        let position = room.world.entities.position(0);
        room.world.entities.set_position(enemy, position);
        assert!(room.world.visible_index(0, enemy));
        room.replicate(&[LifecycleEvent::RecallInterrupted { id }.into()]);
        assert!(recall_cancels(&mut rx, id).is_empty());
    }

    #[tokio::test]
    async fn rise_respawn_syncs_stale_sight_before_returning_from_fog() {
        use halcyon_protocol::{ActorDeadBody, ActorResource, ResourceChange, VisibilityBody};

        for (old_mask, in_sight, expected_hidden) in [(7, false, 1), (0, false, 0), (1, true, 0)] {
            let (_rooms, _, shared, mut rx, _) =
                crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
            let mut room = shared.lock().unwrap();
            let index = room
                .world
                .entities
                .iter()
                .position(|e| e.kind == Kind::Hero && e.team != room.world.entities[0].team)
                .unwrap();
            let id = room.world.entities[index].id;
            let actor = u32::from(wire_id(id));
            let position = room
                .world
                .entities
                .position(if in_sight { 0 } else { index });
            room.world.entities.set_position(index, position);
            assert_eq!(room.world.visible_index(0, index), in_sight);
            room.visible[0].remove(&id);
            let max_hp = room.world.entities.max_hp(index);
            room.scene_views[0].mirror.observe_flush(
                &[
                    Message::actor_visibility(actor, 1, 1, [old_mask, 0]),
                    Message::actor_death(actor, 1500),
                    ActorDeadBody { actor }.encode_padded(),
                ],
                1,
            );
            room.world.tick = 100;
            let respawn = Event::Lifecycle(LifecycleEvent::Respawn { id, position });
            room.replicate_with_camps(
                &[respawn.clone(), respawn],
                &ActorDeltaBatch::default(),
                &[Vec::new(), Vec::new()],
            );
            let batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect();
            let returns: Vec<_> = batch
                .iter()
                .enumerate()
                .filter(|(_, m)| m.is(crate::Opcode::ActorRespawn))
                .collect();
            assert_eq!(returns.len(), 1);
            assert_eq!(
                halcyon_protocol::ActorRespawnBody::read_padded_zero(&returns[0].1.body)
                    .unwrap()
                    .position,
                [position.x, 0., position.y]
            );
            let hidden: Vec<_> = batch
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    m.is(crate::Opcode::ModifyVisibility)
                        && VisibilityBody::read_body(&m.body)
                            .is_ok_and(|v| v.actor == actor && v.index == 1 && v.masks == [0, 0])
                })
                .collect();
            assert_eq!(hidden.len(), expected_hidden);
            assert!(hidden.iter().all(|(i, _)| *i < returns[0].0));
            let mirror = &mut room.scene_views[0].mirror;
            let sent = mirror.get(id).unwrap();
            assert_eq!(sent.hero.as_ref().unwrap().mask[1] != 0, in_sight);
            assert_eq!(sent.last_known_hp, max_hp);
            let delta = ResourceChange {
                actor,
                index: ActorResource::Hp.raw(),
                value: -37.,
                set_mode: 0,
                flags: [1, 0],
            };
            mirror.observe_sent(&delta.message(), 101);
            assert_eq!(mirror.get(id).unwrap().last_known_hp, max_hp - 37.);
        }
    }

    #[tokio::test]
    async fn fog_enemy_hero_death_emits_0430_before_0432_and_blocks_duplicate_0432() {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 2, None);
        let id = Uuid::new_v4();
        let players: Vec<Uuid> = (0..6).map(|_| Uuid::new_v4()).collect();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players,
                teams: vec![0, 0, 0, 1, 1, 1],
                mode: "3v3_pvp_casual".into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world.use_halcyon_fold().unwrap();
        let (tx, mut rx) = mpsc::channel(512);
        room.seats[0].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });

        let enemy_idx = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team == 1)
            .unwrap();
        let enemy_id = room.world.entities[enemy_idx].id;
        let enemy_wire = u32::from(wire_id(enemy_id));

        // Declare all heroes into seat 0 (as real opening does), then move enemy hero deep into fog.
        let mut opening = Vec::new();
        crate::modes::fold_blitz::append_opening(&mut room, None, false, &mut opening);
        room.scene_views[0].declarations(&opening);
        assert!(room.scene_views[0].knows(enemy_id));
        room.world
            .entities
            .set_position(enemy_idx, Position { x: 80.0, y: 0.0 });
        room.visible[0].remove(&enemy_id);

        // An unpaired Respawn before any 0x0430 must be suppressed (0 orphan 0x0432).
        room.replicate_with_camps(
            &[Event::Lifecycle(LifecycleEvent::Respawn {
                id: enemy_id,
                position: Position { x: 80.0, y: 0.0 },
            })],
            &halcyon_sim::ActorDeltaBatch::default(),
            &[Vec::new(), Vec::new()],
        );
        let orphan_batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect();
        assert!(
            orphan_batch
                .iter()
                .all(|m| !m.is(crate::Opcode::ActorRespawn)),
            "unpaired 0x0432 must never be emitted before 0x0430"
        );

        // Enemy hero dies in fog (killed by an undeclared jungle creep id=999):
        // seat 0 MUST receive 0x0430(victim=enemy_wire, source=u32::MAX) through fog.
        room.world.tick += 1;
        room.world.entities.set_hp(enemy_idx, 0.0);
        room.replicate_with_camps(
            &[Event::Lifecycle(LifecycleEvent::Death {
                id: enemy_id,
                killer: 999,
            })],
            &halcyon_sim::ActorDeltaBatch::default(),
            &[Vec::new(), Vec::new()],
        );
        let death_batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect();
        assert!(
            death_batch.iter().any(|m| matches!(
                m.fields(),
                Ok(halcyon_protocol::Fields::ActorDeath { victim, source, .. })
                    if victim == enemy_wire && source == u32::MAX
            )),
            "fog enemy hero death must broadcast 0x0430 with source=u32::MAX for undeclared killer"
        );
        assert!(room.scene_views[0].mirror.can_emit_respawn(enemy_id));

        // Enemy hero respawns in fog: first 0x0432 succeeds, duplicate 0x0432 is blocked.
        room.world.tick += 1;
        room.world.entities.set_hp(enemy_idx, 900.0);
        let respawn_ev = Event::Lifecycle(LifecycleEvent::Respawn {
            id: enemy_id,
            position: Position { x: 80.0, y: 0.0 },
        });
        room.replicate_with_camps(
            &[respawn_ev.clone(), respawn_ev],
            &halcyon_sim::ActorDeltaBatch::default(),
            &[Vec::new(), Vec::new()],
        );
        let respawn_batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect();
        let respawn_count = respawn_batch
            .iter()
            .filter(|m| {
                m.is(crate::Opcode::ActorRespawn)
                    && halcyon_protocol::ActorRespawnBody::read_with_padding(&m.body)
                        .is_ok_and(|(b, _)| b.actor == enemy_wire)
            })
            .count();
        assert_eq!(
            respawn_count, 1,
            "paired fog death -> respawn must emit exactly one 0x0432"
        );
    }

    #[tokio::test]
    async fn official_full_map_broadcast_streams_hidden_actors_and_flips_042b_with_zero_enter_aoi_0409()
     {
        let (_rooms, _id, shared, mut rx, _opening) =
            crate::protocol_invariants_tests::confirm_solo_room("blitz_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        for seat in 1..6 {
            room.world.entities[seat].bot = false;
        }
        let blue_base = room.world.entities.position(0);
        let enemy_seats: Vec<usize> = (1..6)
            .filter(|&s| room.world.entities[s].team != room.world.entities[0].team)
            .collect();
        let red_base = room.world.entities.position(enemy_seats[0]);

        // Advance past prep & wave birth while all heroes stay at base (`> 50u` deep in fog).
        // Verify enemy lane minions stream `0x03F8` movement continuously while `vis=0` deep in fog
        // (no 6.0u halo) and NEVER emit `0x0409`.
        let mut minion_id = None;
        let mut minion_deep_fog_moves = 0usize;
        let mut minion_any_0409 = false;
        for _ in 0..(25 * halcyon_sim::TICK_HZ) {
            for seat in 0..6 {
                let home = if room.world.entities[seat].team == 0 {
                    blue_base
                } else {
                    red_base
                };
                room.world.entities.set_position(seat, home);
            }
            for idx in 0..room.world.entities.len() {
                let e = room.world.entities.view(idx);
                if e.kind == Kind::Minion && e.team == 0 {
                    room.world.entities.set_position(idx, blue_base);
                }
            }
            room.tick();
            let batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect();
            if minion_id.is_none() {
                minion_id = (0..room.world.entities.len()).find_map(|idx| {
                    let e = room.world.entities.view(idx);
                    (e.kind == Kind::Minion && e.team == 1 && e.owner.is_none() && e.hp() > 0.0)
                        .then_some(e.id)
                });
            }
            if let Some(mid) = minion_id {
                let mwire = u32::from(wire_id(mid));
                let mslot = room.scene_views[0].slot(mid);
                for msg in &batch {
                    if msg.is(crate::Opcode::MoveTo)
                        && let Ok(body) = halcyon_protocol::MoveToBody::read_body(&msg.body)
                        && Some(body.selector) == mslot
                        && !room.visible[0].contains(&mid)
                    {
                        minion_deep_fog_moves += 1;
                    }
                    if msg.is(crate::Opcode::TeleportTo)
                        && halcyon_protocol::TeleportToBody::read_with_padding(&msg.body)
                            .is_ok_and(|(b, _)| b.actor == mwire)
                    {
                        minion_any_0409 = true;
                    }
                }
                if let Some(idx) = room.world.entities.gameplay_index(mid)
                    && room.world.entities.position(idx).x <= 13.5
                {
                    break;
                }
            }
        }
        let minion_id = minion_id.expect("enemy Blitz lane minion spawned");
        let minion_idx = room.world.entities.gameplay_index(minion_id).unwrap();
        let minion_pos = room.world.entities.position(minion_idx);
        let minion_wire = u32::from(wire_id(minion_id));
        assert!(
            minion_deep_fog_moves > 0,
            "official full-map broadcast must stream enemy lane minion 0x03F8 while hidden deep in fog"
        );
        assert!(
            !room.visible[0].contains(&minion_id),
            "enemy lane minion must still be hidden (`vis=0`) before viewer approaches"
        );

        // Place viewer 22u west so the marching enemy minion crosses into vision cleanly.
        let viewer_pos = Position {
            x: minion_pos.x - 22.0,
            y: minion_pos.y,
        };
        room.world.entities.set_position(0, viewer_pos);
        let mut minion_crossed = false;
        let mut minion_enter_had_corr = false;
        for _ in 0..60 {
            room.tick();
            let batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect();
            let became_visible = batch.iter().any(|m| {
                m.is(crate::Opcode::ModifyVisibility)
                    && halcyon_protocol::ModifyVisibilityBody::read_body(&m.body).is_ok_and(|b| {
                        b.actor == minion_wire
                            && b.index == 1
                            && (b.masks[0] & halcyon_protocol::VISIBILITY_BIT_NORMAL) != 0
                    })
            });
            let had_0409 = batch.iter().any(|m| {
                m.is(crate::Opcode::TeleportTo)
                    && halcyon_protocol::TeleportToBody::read_with_padding(&m.body)
                        .is_ok_and(|(b, _)| b.actor == minion_wire)
            });
            let had_corr = batch.iter().any(|m| {
                m.is(crate::Opcode::MoveToCorrection)
                    && halcyon_protocol::PositionBody::read_body(&m.body)
                        .is_ok_and(|b| b.actor == minion_wire)
            });
            minion_any_0409 |= had_0409;
            if became_visible {
                minion_crossed = true;
                minion_enter_had_corr = had_corr;
                break;
            }
        }
        assert!(
            !minion_any_0409,
            "unowned enemy lane minion must NEVER emit 0x0409 TeleportTo (Gate #38)"
        );
        assert!(minion_crossed, "enemy lane minion must flip 0x042B(vis=1)");
        assert!(
            !minion_enter_had_corr,
            "enemy lane minion crossing fog edge must NOT emit Enter-AoI 0x042E slingshot"
        );

        // --- Part B: Enemy hero walks from 35u deep in fog straight into vision ---
        let walk_enemy_seat = enemy_seats[0];
        let enemy_hero_id = room.world.entities[walk_enemy_seat].id;
        let enemy_hero_wire = u32::from(wire_id(enemy_hero_id));
        let enemy_hero_slot = room.scene_views[0]
            .slot(enemy_hero_id)
            .expect("enemy hero declared");
        room.world.entities.set_position(
            walk_enemy_seat,
            Position {
                x: viewer_pos.x + 35.0,
                y: viewer_pos.y,
            },
        );
        // Tick once to sync test placement, then walk naturally from 35u deep fog into vision.
        room.tick();
        while rx.try_recv().is_ok() {}
        assert!(!room.visible[0].contains(&enemy_hero_id));
        room.world
            .command(enemy_hero_id, Command::MoveTo(viewer_pos))
            .unwrap();

        let mut hero_fog_moves = 0usize;
        let mut hero_any_0409 = false;
        let mut hero_enter_had_snap_or_corr = false;
        let mut hero_crossed = false;
        for _ in 0..120 {
            room.tick();
            let batch: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect();
            let became_visible = batch.iter().any(|m| {
                m.is(crate::Opcode::ModifyVisibility)
                    && halcyon_protocol::ModifyVisibilityBody::read_body(&m.body).is_ok_and(|b| {
                        b.actor == enemy_hero_wire
                            && b.index == 1
                            && (b.masks[0] & halcyon_protocol::VISIBILITY_BIT_NORMAL) != 0
                    })
            });
            let had_0409 = batch.iter().any(|m| {
                m.is(crate::Opcode::TeleportTo)
                    && halcyon_protocol::TeleportToBody::read_with_padding(&m.body)
                        .is_ok_and(|(b, _)| b.actor == enemy_hero_wire)
            });
            let had_corr = batch.iter().any(|m| {
                m.is(crate::Opcode::MoveToCorrection)
                    && halcyon_protocol::PositionBody::read_body(&m.body)
                        .is_ok_and(|b| b.actor == enemy_hero_wire)
            });
            let had_move = batch.iter().any(|m| {
                m.is(crate::Opcode::MoveTo)
                    && halcyon_protocol::MoveToBody::read_body(&m.body)
                        .is_ok_and(|b| b.selector == enemy_hero_slot)
            });
            hero_any_0409 |= had_0409;
            if became_visible {
                hero_crossed = true;
                hero_enter_had_snap_or_corr = had_0409 || had_corr;
                break;
            }
            if had_move {
                hero_fog_moves += 1;
            }
        }
        assert!(
            hero_fog_moves > 0,
            "official full-map broadcast must stream enemy hero 0x03F8 continuously from deep fog"
        );
        assert!(
            !hero_any_0409,
            "walking enemy hero must NEVER emit Enter-AoI 0x0409 TeleportTo"
        );
        assert!(hero_crossed, "enemy hero must flip 0x042B(vis=1)");
        assert!(
            !hero_enter_had_snap_or_corr,
            "enemy hero crossing fog edge must emit ONLY 0x042B(vis=1) with zero 0x0409/0x042E pop-in"
        );
    }

    #[tokio::test]
    async fn official_full_map_broadcast_delivers_identical_blitz_gameplay_stream_to_both_teams() {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 2, None);
        let id = Uuid::new_v4();
        let players: Vec<Uuid> = (0..6).map(|_| Uuid::new_v4()).collect();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players,
                teams: vec![0, 0, 0, 1, 1, 1],
                mode: "blitz_pvp_pure".into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world.use_blitz().unwrap();
        let (tx0, mut rx0) = mpsc::channel(512);
        let (tx3, mut rx3) = mpsc::channel(512);
        room.seats[0].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx: tx0,
            stalled: watch::channel(false).0,
        });
        room.seats[3].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx: tx3,
            stalled: watch::channel(false).0,
        });
        room.seats[0].world_actor_written = true;
        room.seats[3].world_actor_written = true;
        // Declare identical initial roster to both seats, then advance through wave spawn + march.
        let mut opening = Vec::new();
        crate::modes::fold_blitz::append_opening(&mut room, None, false, &mut opening);
        room.scene_views[0].declarations(&opening);
        room.scene_views[3].declarations(&opening);
        room.phase = crate::RoomPhase::Running;

        let mut team0_stream = Vec::new();
        let mut team1_stream = Vec::new();
        // Step across wave birth (t=5.05s) and opening march (t=15..18s).
        room.world.tick = halcyon_sim::map_blitz::BLITZ_WAVE_START - 2;
        for _ in 0..10 {
            room.tick();
            for batch in std::iter::from_fn(|| rx0.try_recv().ok()) {
                team0_stream.extend(batch.into_records());
            }
            for batch in std::iter::from_fn(|| rx3.try_recv().ok()) {
                team1_stream.extend(batch.into_records());
            }
        }
        // Exclude seat-private shop proximity UI buffs (`def=173`/`174`, per-seat own hero only);
        // every shared gameplay packet (`0x03F2`, `0x041C`, `0x042B` 8-row, `0x03F8`, `0x042E`,
        // `0x043E`, `0x048C`, `0x0459`) must be 100% byte-identical and order-identical across teams.
        let is_seat_private_shop_buff = |m: &Message| {
            matches!(
                m.fields(),
                Ok(halcyon_protocol::Fields::BuffApplication(b))
                    if matches!(b.prefix.definition, 173 | 174)
            )
        };
        let team0_gameplay: Vec<_> = team0_stream
            .into_iter()
            .filter(|m| !is_seat_private_shop_buff(m))
            .collect();
        let team1_gameplay: Vec<_> = team1_stream
            .into_iter()
            .filter(|m| !is_seat_private_shop_buff(m))
            .collect();
        assert!(
            team0_gameplay
                .iter()
                .any(|m| m.is(crate::Opcode::EntitySpawn)),
            "both teams must receive wave EntitySpawn declarations"
        );
        assert!(
            team0_gameplay.iter().any(|m| m.is(crate::Opcode::MoveTo)),
            "both teams must receive continuous full-map MoveTo frames"
        );
        assert_eq!(
            team0_gameplay, team1_gameplay,
            "Team 0 and Team 1 seats must receive byte-identical full-map Blitz gameplay streams"
        );
    }

    #[tokio::test]
    async fn hero_visibility_composes_independent_bits_and_emits_all_eight_viewers_in_order() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let hero_idx = 0;
        let enemy_idx = 5;
        let hero_id = room.world.entities[hero_idx].id;
        let open = Position { x: 0.0, y: 0.0 };
        assert!(!room.world.in_brush(open));
        room.world.entities.set_position(hero_idx, open);
        room.world
            .entities
            .set_position(enemy_idx, Position { x: 4.0, y: 0.0 });
        assert!(room.world.visible_index(1, hero_idx));

        // Open-ground true sight (turret / scout cam) without brush or attack reveal must set
        // `MASK_NORMAL_STEALTH` (0x05 = 1|4), NOT `MASK_TRUE_SIGHT` (0x07 = 1|2|4).
        let mut vis = room.world.entities.view(hero_idx).visibility_state();
        vis.true_sight_mask = 1 << 1;
        vis.attack_revealed_mask = 0;
        vis.stealthed = false;
        room.world.entities.set_visibility_state(hero_idx, vis);
        let (owner_row, enemy_row) = actor_visibility_rows(
            &room.world,
            hero_idx,
            room.world.entities.view(hero_idx),
            0,
            true,
        );
        assert_eq!(owner_row.state, VISIBILITY_BIT_NORMAL);
        assert_eq!(owner_row.mask, MASK_FULL);
        assert_eq!(
            enemy_row.map(|row| (row.state, row.mask)),
            Some((VISIBILITY_BIT_NORMAL, halcyon_protocol::MASK_NORMAL_STEALTH))
        );

        // Adding attack reveal raises VISIBILITY_BIT_BRUSH (0x02) -> MASK_TRUE_SIGHT (0x07)
        // for the seeing enemy team and VISIBILITY_BIT_BRUSH (0x02) for non-team viewers.
        vis.attack_revealed_mask = 1 << 1;
        room.world.entities.set_visibility_state(hero_idx, vis);
        let (_, revealed_enemy) = actor_visibility_rows(
            &room.world,
            hero_idx,
            room.world.entities.view(hero_idx),
            0,
            true,
        );
        assert_eq!(
            revealed_enemy.map(|row| row.mask),
            Some(halcyon_protocol::MASK_TRUE_SIGHT)
        );
        let aux = hero_aux_visibility_row(
            &room.world,
            &room.ability_wire,
            room.world.entities.view(hero_idx),
        );
        assert_eq!(aux.state, VISIBILITY_BIT_NORMAL);
        assert_eq!(aux.mask, VISIBILITY_BIT_BRUSH);

        // Recording a `GloballyVisible` attack reveal raises non-team viewers to `MASK_BRUSH` (0x03).
        let tick = room.world.tick;
        room.ability_wire
            .record_global_reveal(hero_id, tick + halcyon_sim::ATTACK_REVEAL_TICKS);
        let global_aux = hero_aux_visibility_row(
            &room.world,
            &room.ability_wire,
            room.world.entities.view(hero_idx),
        );
        assert_eq!(global_aux.state, VISIBILITY_BIT_NORMAL);
        assert_eq!(global_aux.mask, halcyon_protocol::MASK_BRUSH);

        // Recording a `GloballyVisibleTrueSight` reveal raises non-team viewers to `MASK_TRUE_SIGHT` (0x07).
        room.ability_wire
            .record_global_true_sight(hero_id, tick + 20);
        let true_sight_aux = hero_aux_visibility_row(
            &room.world,
            &room.ability_wire,
            room.world.entities.view(hero_idx),
        );
        assert_eq!(true_sight_aux.mask, halcyon_protocol::MASK_TRUE_SIGHT);
        room.ability_wire.clear_global_reveals(hero_id);

        // Hidden enemy hero under Solo Rise attack reveal keeps VISIBILITY_BIT_BRUSH (0x02)
        // without VISIBILITY_BIT_NORMAL (0x01), matching c65272bb `[3, 2, 15, 2, 2, 2, 2, 2]`.
        let mut enemy_vis = room.world.entities.view(enemy_idx).visibility_state();
        enemy_vis.attack_revealed_mask = 1 << 0;
        room.world
            .entities
            .set_visibility_state(enemy_idx, enemy_vis);
        let (hidden_row, _) = actor_visibility_rows(
            &room.world,
            enemy_idx,
            room.world.entities.view(enemy_idx),
            0,
            false,
        );
        assert_eq!(hidden_row.mask, VISIBILITY_BIT_BRUSH);
        assert!(!VisibilityBody::is_visible_to(
            hidden_row.state,
            hidden_row.mask
        ));

        // Ascending 8-viewer emission order (`0, 1, 2, 3, 4, 5, 6, 7`) for both viewer teams.
        for viewer_team in [0u8, 1u8] {
            let mut out = Vec::new();
            let team_rows = Some((
                VisibilityRow {
                    state: halcyon_protocol::MASK_BRUSH,
                    mask: MASK_FULL,
                    aux: MASK_HIDDEN,
                },
                Some(VisibilityRow {
                    state: halcyon_protocol::MASK_BRUSH,
                    mask: MASK_HIDDEN,
                    aux: MASK_HIDDEN,
                }),
            ));
            let aux_row = Some(VisibilityRow {
                state: halcyon_protocol::MASK_BRUSH,
                mask: MASK_HIDDEN,
                aux: MASK_HIDDEN,
            });
            append_hero_visibility_rows(&mut out, hero_id, viewer_team, team_rows, aux_row);
            let parsed: Vec<_> = out
                .iter()
                .map(|m| halcyon_protocol::ModifyVisibilityBody::read_body(&m.body).unwrap())
                .collect();
            let indices: Vec<u8> = parsed.iter().map(|row| row.index).collect();
            assert_eq!(indices, [0, 1, 2, 3, 4, 5, 6, 7]);
            assert!(
                parsed
                    .iter()
                    .all(|row| row.state == halcyon_protocol::MASK_BRUSH)
            );
            assert_eq!(parsed[usize::from(viewer_team + 1)].masks, [MASK_FULL, 0]);
        }
    }

    #[tokio::test]
    async fn solo_rise_hero_brush_and_reveal_sync_all_eight_viewers() {
        let (_rooms, _, shared, mut rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.tick();
        while rx.try_recv().is_ok() {}

        let hero_id = room.world.entities[0].id;
        let hero_wire = u32::from(wire_id(hero_id));
        let brush = (-60..=60)
            .flat_map(|x| {
                (-60..=60).map(move |y| Position {
                    x: x as f32,
                    y: y as f32,
                })
            })
            .find(|&point| room.world.in_brush(point))
            .expect("Solo Rise map exposes brush polygons");
        assert!(
            room.world.in_brush(brush),
            "brush center must lie inside a Solo Rise brush polygon"
        );
        room.world.entities.set_position(0, brush);
        room.tick();
        let entered: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .filter(|m| m.is(crate::Opcode::ModifyVisibility))
            .map(|m| halcyon_protocol::ModifyVisibilityBody::read_body(&m.body).unwrap())
            .filter(|row| row.actor == hero_wire)
            .collect();
        let entered_indices: Vec<u8> = entered.iter().map(|row| row.index).collect();
        assert_eq!(
            entered_indices,
            [0, 1, 2, 3, 4, 5, 6, 7],
            "entering brush must emit 0x042B for all 8 viewers in ascending order"
        );
        assert!(
            entered
                .iter()
                .all(|row| row.state == halcyon_protocol::MASK_BRUSH)
        );
        let mirrored_hero = room.scene_views[0]
            .mirror
            .get(hero_id)
            .and_then(|actor| actor.hero.as_ref())
            .expect("mirrored hero");
        assert_eq!(mirrored_hero.required, [halcyon_protocol::MASK_BRUSH; 8]);

        // Returning to open ground clears all 8 viewers back to state=1.
        room.world
            .entities
            .set_position(0, Position { x: 0.0, y: 0.0 });
        room.tick();
        let exited: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .filter(|m| m.is(crate::Opcode::ModifyVisibility))
            .map(|m| halcyon_protocol::ModifyVisibilityBody::read_body(&m.body).unwrap())
            .filter(|row| row.actor == hero_wire)
            .collect();
        let exited_indices: Vec<u8> = exited.iter().map(|row| row.index).collect();
        assert_eq!(exited_indices, [0, 1, 2, 3, 4, 5, 6, 7]);
        assert!(exited.iter().all(|row| row.state == VISIBILITY_BIT_NORMAL));
    }

    #[test]
    fn aral_scout_cam_visibility_emits_dual_layer_aux_and_independent_unit_sight_masks() {
        use halcyon_sim::{AralStarter, Command};

        let mut world = World::new(19, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world
            .install_native_navigation(halcyon_data::GameData::builtin().native_maps().unwrap())
            .unwrap();
        let world = &mut world;

        let open_pos = Position { x: 0.0, y: 5.0 };
        assert!(!world.in_brush(open_pos));
        let brush_pos = (-25..=25)
            .flat_map(|x| {
                (0..=20).map(move |y| Position {
                    x: x as f32,
                    y: y as f32,
                })
            })
            .find(|&p| world.in_brush(p) && !world.any_ally_within_sight(0, p))
            .expect("ARAL lane has brush outside team-0 turret sight");

        // Park all team-0 heroes far away after deploying ScoutCams at `open_pos` and `brush_pos`.
        let team0_seats: Vec<usize> = (0..6).filter(|&i| world.entities[i].team == 0).collect();
        let enemy_idx = (0..6).find(|&i| world.entities[i].team == 1).unwrap();
        let far_team0 = Position { x: -45.0, y: 0.0 };
        world.entities.set_position(team0_seats[0], open_pos);
        world
            .command(
                world.entities[team0_seats[0]].id,
                Command::DeployVisionTotem {
                    point: open_pos,
                    instance: AralStarter::VisionTotem.grant().instance,
                },
            )
            .unwrap();
        world.entities.set_position(team0_seats[1], brush_pos);
        world
            .command(
                world.entities[team0_seats[1]].id,
                Command::DeployVisionTotem {
                    point: brush_pos,
                    instance: AralStarter::VisionTotem.grant().instance,
                },
            )
            .unwrap();
        // Move all team-0 heroes out of unit sight range of both positions.
        for &seat in &team0_seats {
            world.entities.set_position(seat, far_team0);
        }
        assert!(world.has_scout_cam_sight(0, brush_pos));

        // Enemy hero (team 1) inside open-ground ScoutCam, outside unit sight.
        world.entities.set_position(enemy_idx, open_pos);
        assert!(world.has_scout_cam_sight(0, open_pos));
        assert!(!world.any_ally_within_sight(0, open_pos));

        let (cam_only, _) =
            actor_visibility_rows(world, enemy_idx, world.entities.view(enemy_idx), 0, true);
        assert_eq!((cam_only.state, cam_only.mask, cam_only.aux), (1, 4, 1));
        assert!(VisibilityBody::is_visible_with_masks(
            cam_only.state,
            [cam_only.mask, cam_only.aux]
        ));

        // Add attack reveal without unit sight -> (1, 6, 1).
        let mut enemy_vis = world.entities.view(enemy_idx).visibility_state();
        enemy_vis.attack_revealed_mask = 1 << 0;
        world.entities.set_visibility_state(enemy_idx, enemy_vis);
        let (cam_attack, _) =
            actor_visibility_rows(world, enemy_idx, world.entities.view(enemy_idx), 0, true);
        assert_eq!(
            (cam_attack.state, cam_attack.mask, cam_attack.aux),
            (1, 6, 1)
        );

        // Move a team-0 hero into unit sight range -> (1, 7, 1) with attack reveal, (1, 5, 1) without.
        world.entities.set_position(0, Position { x: 2.0, y: 5.0 });
        let (cam_unit_attack, _) =
            actor_visibility_rows(world, enemy_idx, world.entities.view(enemy_idx), 0, true);
        assert_eq!(
            (
                cam_unit_attack.state,
                cam_unit_attack.mask,
                cam_unit_attack.aux
            ),
            (1, 7, 1)
        );
        enemy_vis.attack_revealed_mask = 0;
        world.entities.set_visibility_state(enemy_idx, enemy_vis);
        let (cam_unit, _) =
            actor_visibility_rows(world, enemy_idx, world.entities.view(enemy_idx), 0, true);
        assert_eq!((cam_unit.state, cam_unit.mask, cam_unit.aux), (1, 5, 1));

        // Enemy hero in brush covered by team-0 ScoutCam, no team-0 unit within sight -> (3, 0, 7).
        world.entities.set_position(0, far_team0);
        world.entities.set_position(enemy_idx, brush_pos);
        assert!(!world.any_ally_within_sight(0, brush_pos));
        let (brush_cam_only, _) =
            actor_visibility_rows(world, enemy_idx, world.entities.view(enemy_idx), 0, true);
        assert_eq!(
            (
                brush_cam_only.state,
                brush_cam_only.mask,
                brush_cam_only.aux
            ),
            (3, 0, 7)
        );
        assert!(VisibilityBody::is_visible_with_masks(
            brush_cam_only.state,
            [brush_cam_only.mask, brush_cam_only.aux]
        ));

        // Team-0 hero standing within normal sight OUTSIDE the brush -> (3, 1, 7) with ScoutCam.
        let outside_near_brush = (-10..=10)
            .flat_map(|dx| {
                (-10..=10).map(move |dy| Position {
                    x: brush_pos.x + dx as f32,
                    y: brush_pos.y + dy as f32,
                })
            })
            .find(|&p| !world.in_brush(p) && (p.x - brush_pos.x).hypot(p.y - brush_pos.y) <= 8.0)
            .expect("open ground point within normal sight of brush_pos");
        world.entities.set_position(0, outside_near_brush);
        let (brush_cam_outside_unit, _) =
            actor_visibility_rows(world, enemy_idx, world.entities.view(enemy_idx), 0, true);
        assert_eq!(
            (
                brush_cam_outside_unit.state,
                brush_cam_outside_unit.mask,
                brush_cam_outside_unit.aux
            ),
            (3, 1, 7)
        );

        // Own-team hero in brush covered by own ScoutCam -> (3, 15, 7); on open ground -> (1, 15, 0).
        world.entities.set_position(0, brush_pos);
        let (own_brush, _) = actor_visibility_rows(world, 0, world.entities.view(0), 0, true);
        assert_eq!(
            (own_brush.state, own_brush.mask, own_brush.aux),
            (3, MASK_FULL, 7)
        );
        let (brush_cam_and_unit, _) =
            actor_visibility_rows(world, enemy_idx, world.entities.view(enemy_idx), 0, true);
        assert_eq!(
            (
                brush_cam_and_unit.state,
                brush_cam_and_unit.mask,
                brush_cam_and_unit.aux
            ),
            (3, 3, 7)
        );
        world.entities.set_position(0, open_pos);
        let (own_open, _) = actor_visibility_rows(world, 0, world.entities.view(0), 0, true);
        assert_eq!(
            (own_open.state, own_open.mask, own_open.aux),
            (1, MASK_FULL, 0)
        );
    }

    #[tokio::test]
    async fn hero_global_attack_reveal_sets_aux_viewers_to_mask_brush_in_open_and_brush() {
        use halcyon_sim::{Command, TICK_HZ};

        let shared = aral_tests::room_with_six_seats();
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        room.world
            .install_native_navigation(halcyon_data::GameData::builtin().native_maps().unwrap())
            .unwrap();
        room.world.tick = 400;

        let hero_idx = 0;
        let hero_id = room.world.entities[hero_idx].id;
        let enemy_idx = 3;
        let enemy_hero_id = room.world.entities[enemy_idx].id;
        let brush_pos = (-25..=25)
            .flat_map(|x| {
                (0..=20).map(move |y| Position {
                    x: x as f32,
                    y: y as f32,
                })
            })
            .find(|&p| {
                if !room.world.in_brush(p) || room.world.ground_height(p).is_none() {
                    return false;
                }
                room.world.entities.set_position(hero_idx, p);
                room.world.sees_position(0, p)
            })
            .expect("ARAL lane has walkable visible brush");
        room.world.entities.set_position(hero_idx, brush_pos);

        // Step until an enemy team-1 lane minion exists so attacking it sets
        // `attack_revealed_mask` for team 1 without triggering `GloballyVisible`.
        let mut minion_idx = None;
        for _ in 0..30 * TICK_HZ {
            let _ = room.world.step();
            if let Some(idx) = room
                .world
                .entities
                .iter()
                .position(|e| e.kind == halcyon_sim::Kind::Minion && e.team == 1)
            {
                minion_idx = Some(idx);
                break;
            }
        }
        let minion_idx = minion_idx.expect("ARAL spawns enemy lane minions");
        let minion_id = room.world.entities[minion_idx].id;

        room.world.entities.set_position(hero_idx, brush_pos);
        room.world.entities.set_position(minion_idx, brush_pos);
        // Hero-vs-minion attack emits only `Revealed` (not `GloballyVisible`) -> aux stays 0x02.
        room.world
            .command(hero_id, Command::Attack(minion_id))
            .unwrap();
        let mut minion_events = Vec::new();
        for _ in 0..2 * TICK_HZ {
            let events = room.world.step();
            if events.iter().any(|ev| {
                matches!(
                    ev,
                    halcyon_sim::Event::Combat(halcyon_sim::CombatEvent::Attack {
                        source,
                        target,
                        ..
                    }) if *source == hero_id && *target == minion_id
                )
            }) {
                minion_events = events;
                break;
            }
        }
        assert!(!minion_events.is_empty(), "hero must attack enemy minion");
        let _ = room.next_attack_reveals(&minion_events);
        room.world.entities.set_position(hero_idx, brush_pos);
        let minion_aux = hero_aux_visibility_row(
            &room.world,
            &room.ability_wire,
            room.world.entities.view(hero_idx),
        );
        assert_eq!(minion_aux.state, halcyon_protocol::MASK_BRUSH);
        assert_eq!(minion_aux.mask, VISIBILITY_BIT_BRUSH);

        // Hero-vs-hero attack emits `GloballyVisible` -> aux viewers rise to `MASK_BRUSH` (0x03)
        // in both brush (`0/3/3/0`) and open ground (`0/1/3/0`).
        room.world.entities.set_position(hero_idx, brush_pos);
        room.world.entities.set_position(enemy_idx, brush_pos);
        room.world
            .command(hero_id, Command::Attack(enemy_hero_id))
            .unwrap();
        let mut hero_events = Vec::new();
        for _ in 0..2 * TICK_HZ {
            let events = room.world.step();
            if events.iter().any(|ev| {
                matches!(
                    ev,
                    halcyon_sim::Event::Combat(halcyon_sim::CombatEvent::Attack {
                        source,
                        target,
                        ..
                    }) if *source == hero_id && *target == enemy_hero_id
                )
            }) {
                hero_events = events;
                break;
            }
        }
        assert!(!hero_events.is_empty(), "hero must attack enemy hero");
        let _ = room.next_attack_reveals(&hero_events);
        room.world.entities.set_position(hero_idx, brush_pos);
        let brush_aux = hero_aux_visibility_row(
            &room.world,
            &room.ability_wire,
            room.world.entities.view(hero_idx),
        );
        assert_eq!(brush_aux.state, halcyon_protocol::MASK_BRUSH);
        assert_eq!(brush_aux.mask, halcyon_protocol::MASK_BRUSH);
        assert_eq!(brush_aux.aux, MASK_HIDDEN);
    }

    #[tokio::test]
    async fn enemy_hero_brush_entry_and_death_cleanup_sync_all_eight_viewers() {
        let (_rooms, _, shared, mut rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.tick();
        while rx.try_recv().is_ok() {}

        let enemy_idx = (0..room.world.entities.len())
            .find(|&i| {
                room.world.entities[i].kind == Kind::Hero && room.world.entities[i].team == 1
            })
            .expect("Solo Rise has enemy team-1 heroes");
        let enemy_id = room.world.entities[enemy_idx].id;
        let enemy_wire = u32::from(wire_id(enemy_id));
        let brush = (-60..=60)
            .flat_map(|x| {
                (-60..=60).map(move |y| Position {
                    x: x as f32,
                    y: y as f32,
                })
            })
            .find(|&point| room.world.in_brush(point))
            .expect("Solo Rise map exposes brush polygons");

        // Enemy hero enters brush: all 8 viewers (including own team 2 with mask=15) receive state=3.
        room.world.entities.set_position(enemy_idx, brush);
        room.tick();
        let entered: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .filter(|m| m.is(crate::Opcode::ModifyVisibility))
            .map(|m| halcyon_protocol::ModifyVisibilityBody::read_body(&m.body).unwrap())
            .filter(|row| row.actor == enemy_wire)
            .collect();
        assert_eq!(
            entered.iter().map(|r| r.index).collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 4, 5, 6, 7]
        );
        assert!(
            entered
                .iter()
                .all(|r| r.state == halcyon_protocol::MASK_BRUSH)
        );
        assert_eq!(entered[2].masks, [MASK_FULL, 0]);
        let hero_mirror = room.scene_views[0]
            .mirror
            .get(enemy_id)
            .and_then(|a| a.hero.as_ref())
            .expect("enemy hero mirror exists");
        assert_eq!(hero_mirror.required, [halcyon_protocol::MASK_BRUSH; 8]);

        // Enemy hero dies in brush while attack-revealed: death clears state=3 & reveal bits across
        // all non-default viewers so subsequent checkpoints never carry stuck state=3 or mask=2/3.
        let mut vis = room.world.entities.view(enemy_idx).visibility_state();
        vis.attack_revealed_mask = 1 << 0;
        room.world.entities.set_visibility_state(enemy_idx, vis);
        room.tick();
        while rx.try_recv().is_ok() {}

        let killer_id = room.world.entities[0].id;
        room.world.entities.set_hp(enemy_idx, 0.0);
        room.replicate(&[Event::Lifecycle(LifecycleEvent::Death {
            id: enemy_id,
            killer: killer_id,
        })]);
        let death_rows: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .filter(|m| m.is(crate::Opcode::ModifyVisibility))
            .map(|m| halcyon_protocol::ModifyVisibilityBody::read_body(&m.body).unwrap())
            .filter(|row| row.actor == enemy_wire)
            .collect();
        assert!(
            death_rows.iter().all(|r| r.state == VISIBILITY_BIT_NORMAL),
            "death cleanup must reset visibility state back to 1: {death_rows:?}"
        );
        let hero_mirror = room.scene_views[0]
            .mirror
            .get(enemy_id)
            .and_then(|a| a.hero.as_ref())
            .expect("enemy hero mirror exists after death");
        assert_eq!(hero_mirror.required, [VISIBILITY_BIT_NORMAL; 8]);
        assert_eq!(hero_mirror.mask[0], MASK_HIDDEN);
        assert_eq!(hero_mirror.mask[2], MASK_FULL);
        assert!(hero_mirror.mask[3..].iter().all(|&m| m == MASK_HIDDEN));
    }

    #[tokio::test]
    async fn solo_rise_neutral_viewer_tracks_jungle_monster_sight_independently() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.tick = halcyon_sim::map_5v5::CAMP_SPAWN_TICK - 1;
        room.tick();

        let neutral_pos = room
            .world
            .entities
            .iter_views()
            .find(|e| e.kind == Kind::Neutral && e.hp() > 0.0)
            .expect("Solo Rise spawns living neutral jungle monsters")
            .position();
        let hero_idx = 0;
        room.world.entities.set_position(hero_idx, neutral_pos);
        let (neutral_row, spectator_row) = hero_aux_visibility_rows(
            &room.world,
            &room.ability_wire,
            room.world.entities.view(hero_idx),
        );
        assert_eq!(neutral_row.mask, MASK_NORMAL);
        assert_eq!(spectator_row.mask, MASK_HIDDEN);

        // Adding attack reveal yields neutral=3 (1|2) and spectators=2, matching c65272bb
        // `[3, 15, 2, 2, 2, 2, 2, 2]`.
        let mut vis = room.world.entities.view(hero_idx).visibility_state();
        vis.attack_revealed_mask = 1 << 1;
        room.world.entities.set_visibility_state(hero_idx, vis);
        let (neutral_rev, spectator_rev) = hero_aux_visibility_rows(
            &room.world,
            &room.ability_wire,
            room.world.entities.view(hero_idx),
        );
        assert_eq!(neutral_rev.mask, halcyon_protocol::MASK_BRUSH);
        assert_eq!(spectator_rev.mask, VISIBILITY_BIT_BRUSH);
    }

    #[tokio::test]
    async fn aral_outside_brush_fog_attack_scout_trap_and_turret_visibility_match_retail() {
        use halcyon_sim::{BasicItem, Command};

        let shared = aral_tests::room_with_six_seats();
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        room.world
            .install_native_navigation(halcyon_data::GameData::builtin().native_maps().unwrap())
            .unwrap();
        room.world.tick = 400;

        let blue_id = room.world.entities[0].id;
        room.world.entities.set_gold(0, 50_000);
        let trap = room
            .world
            .purchase(blue_id, BasicItem::ScoutTrap)
            .unwrap()
            .granted;

        let enemy_idx = (0..6)
            .find(|&i| room.world.entities[i].team == 1)
            .expect("ARAL has enemy team-1 hero");
        let brush_pos = (-25..=25)
            .flat_map(|x| {
                (0..=20).map(move |y| Position {
                    x: x as f32,
                    y: y as f32,
                })
            })
            .find(|&p| room.world.in_brush(p) && !room.world.any_ally_within_sight(0, p))
            .expect("ARAL brush outside team-0 turret sight");
        let outside_near = (-10..=10)
            .flat_map(|dx| {
                (-10..=10).map(move |dy| Position {
                    x: brush_pos.x + dx as f32,
                    y: brush_pos.y + dy as f32,
                })
            })
            .find(|&p| {
                !room.world.in_brush(p) && (p.x - brush_pos.x).hypot(p.y - brush_pos.y) <= 8.0
            })
            .expect("open ground near brush");

        // 1. Enemy in brush, team-0 ally within normal sight OUTSIDE brush -> (3, 1, 0) (hidden).
        room.world.entities.set_position(0, outside_near);
        room.world.entities.set_position(enemy_idx, brush_pos);
        let (outside_brush_row, owner_row) = actor_visibility_rows(
            &room.world,
            enemy_idx,
            room.world.entities.view(enemy_idx),
            0,
            false,
        );
        assert_eq!(
            (
                outside_brush_row.state,
                outside_brush_row.mask,
                outside_brush_row.aux
            ),
            (3, 1, 0)
        );
        assert!(!VisibilityBody::is_visible_with_masks(
            outside_brush_row.state,
            [outside_brush_row.mask, outside_brush_row.aux]
        ));
        assert_eq!(
            owner_row.map(|r| (r.state, r.mask, r.aux)),
            Some((3, MASK_FULL, 0))
        );

        // 2. Enemy on open ground in fog with attack_revealed (no GloballyVisible, no ally near)
        //    -> (1, 2, 0) instead of (1, 3, 0).
        let far_team0 = Position { x: -45.0, y: 0.0 };
        for i in 0..6 {
            if room.world.entities[i].team == 0 {
                room.world.entities.set_position(i, far_team0);
            }
        }
        let open_pos = Position { x: 0.0, y: 5.0 };
        room.world.entities.set_position(enemy_idx, open_pos);
        let mut vis = room.world.entities.view(enemy_idx).visibility_state();
        vis.attack_revealed_mask = 1 << 0;
        room.world.entities.set_visibility_state(enemy_idx, vis);
        let (fog_attack_row, _) = actor_visibility_rows(
            &room.world,
            enemy_idx,
            room.world.entities.view(enemy_idx),
            0,
            false,
        );
        assert_eq!(
            (
                fog_attack_row.state,
                fog_attack_row.mask,
                fog_attack_row.aux
            ),
            (1, 2, 0)
        );

        // 3. ScoutTrap on open ground sets masks[1] = 1 WITHOUT bit 0x04 -> (1, 2, 1) when
        //    attack-revealed and (1, 0, 1) when unrevealed (matching 8033dd36 2/1/0/1 & 2/1/2/1).
        room.world.entities.set_position(0, open_pos);
        room.world
            .command(
                blue_id,
                Command::DeployScoutTrap {
                    instance: trap.instance,
                },
            )
            .unwrap();
        let _ = room.world.step();
        room.world.entities.set_position(0, far_team0);
        vis.attack_revealed_mask = 1 << 0;
        room.world.entities.set_visibility_state(enemy_idx, vis);
        let (trap_attack, _) = actor_visibility_rows(
            &room.world,
            enemy_idx,
            room.world.entities.view(enemy_idx),
            0,
            true,
        );
        assert_eq!(
            (trap_attack.state, trap_attack.mask, trap_attack.aux),
            (1, 2, 1)
        );
        vis.attack_revealed_mask = 0;
        room.world.entities.set_visibility_state(enemy_idx, vis);
        let (trap_plain, _) = actor_visibility_rows(
            &room.world,
            enemy_idx,
            room.world.entities.view(enemy_idx),
            0,
            true,
        );
        assert_eq!(
            (trap_plain.state, trap_plain.mask, trap_plain.aux),
            (1, 0, 1)
        );
    }

    #[tokio::test]
    async fn aral_brush_hero_with_cam_and_flare_emits_true_sight_and_separates_disjoint_brushes() {
        use halcyon_sim::{AralStarter, BasicItem, Command, ItemTarget};

        let shared = aral_tests::room_with_six_seats();
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        room.world
            .install_native_navigation(halcyon_data::GameData::builtin().native_maps().unwrap())
            .unwrap();
        room.world.tick = 400;

        let blue_id = room.world.entities[0].id;
        room.world.entities.set_gold(0, 50_000);
        let flaregun = room
            .world
            .purchase(blue_id, BasicItem::Flaregun)
            .unwrap()
            .granted;
        let enemy_idx = (0..6)
            .find(|&i| room.world.entities[i].team == 1)
            .expect("ARAL has enemy team-1 hero");
        let left_brush = Position { x: -7.5, y: 10.5 };
        let right_brush = Position { x: 7.5, y: 10.5 };
        let outside_near_left = Position { x: -7.5, y: 5.0 };
        assert!(room.world.in_brush(left_brush));
        assert!(room.world.in_brush(right_brush));
        assert!(!room.world.in_brush(outside_near_left));

        let far_blue = Position { x: -45.0, y: 0.0 };
        for i in 0..6 {
            if room.world.entities[i].team == 0 {
                room.world.entities.set_position(i, far_blue);
            }
        }
        // Deploy team-0 VisionTotem in the left upper brush.
        room.world.entities.set_position(0, left_brush);
        room.world
            .command(
                blue_id,
                Command::DeployVisionTotem {
                    point: left_brush,
                    instance: AralStarter::VisionTotem.grant().instance,
                },
            )
            .unwrap();

        // Enemy hero in left brush, team-0 hero in disjoint right brush: must NOT set brush bit
        // `0x02` across the open-ground gap between brushes -> `(3, 0, 7)` (or `(3, 1, 7)` if in
        // normal sight range).
        room.world.entities.set_position(enemy_idx, left_brush);
        room.world.entities.set_position(0, right_brush);
        let (across_gap, _) = actor_visibility_rows(
            &room.world,
            enemy_idx,
            room.world.entities.view(enemy_idx),
            0,
            true,
        );
        assert_eq!(across_gap.state, halcyon_protocol::MASK_BRUSH);
        assert_eq!(across_gap.mask & VISIBILITY_BIT_BRUSH, 0);
        assert_eq!(across_gap.aux, halcyon_protocol::MASK_TRUE_SIGHT);

        // Active Flare overlapping the ScoutCam in brush raises stealth bit `0x04` -> `(3, 5, 7)`
        // with an outside unit in normal sight (matching ff8a37e1 #81547 / 8033dd36 #13767).
        room.world.entities.set_position(0, outside_near_left);
        room.world
            .command(
                blue_id,
                Command::ActivateItem {
                    instance: flaregun.instance,
                    target: ItemTarget::Point(left_brush),
                },
            )
            .unwrap();
        for _ in 0..halcyon_sim::TICK_HZ {
            let _ = room.world.step();
            if room.world.sees_stealth(0, left_brush) {
                break;
            }
        }
        assert!(room.world.sees_stealth(0, left_brush));
        room.world.entities.set_position(0, outside_near_left);
        room.world.entities.set_position(enemy_idx, left_brush);
        let (cam_and_flare, _) = actor_visibility_rows(
            &room.world,
            enemy_idx,
            room.world.entities.view(enemy_idx),
            0,
            true,
        );
        assert_eq!(
            (cam_and_flare.state, cam_and_flare.mask, cam_and_flare.aux),
            (
                halcyon_protocol::MASK_BRUSH,
                halcyon_protocol::MASK_NORMAL_STEALTH,
                halcyon_protocol::MASK_TRUE_SIGHT,
            )
        );
    }

    #[tokio::test]
    async fn aral_turret_true_sight_cross_brush_cam_and_global_true_sight_match_retail() {
        use halcyon_protocol::{BuffDefinition, MASK_BRUSH, MASK_NORMAL_STEALTH, MASK_TRUE_SIGHT};
        use halcyon_sim::{AralStarter, Command};

        let shared = aral_tests::room_with_six_seats();
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        room.world
            .install_native_navigation(halcyon_data::GameData::builtin().native_maps().unwrap())
            .unwrap();
        room.world.tick = 400;

        let blue_id = room.world.entities[0].id;
        let enemy_idx = (0..6)
            .find(|&i| room.world.entities[i].team == 1)
            .expect("ARAL has enemy team-1 hero");
        let enemy_id = room.world.entities[enemy_idx].id;

        // 1. Turret true sight: open-ground enemy hero inside team-0 turret sight emits `ma = 5`
        // (and `ma = 7` when attack-revealed), matching retail `ff8a37e1` #32094/#32429.
        let tower_pos = (0..room.world.entities.len())
            .find_map(|i| {
                (room.world.entities[i].kind == Kind::Tower && room.world.entities[i].team == 0)
                    .then(|| room.world.entities.position(i))
            })
            .expect("ARAL has team-0 tower");
        let under_tower = Position {
            x: tower_pos.x + 5.0,
            y: tower_pos.y,
        };
        assert!(!room.world.in_brush(under_tower));
        room.world.entities.set_position(enemy_idx, under_tower);
        let (under_turret, _) = actor_visibility_rows(
            &room.world,
            enemy_idx,
            room.world.entities.view(enemy_idx),
            0,
            true,
        );
        assert_eq!(
            (under_turret.state, under_turret.mask, under_turret.aux),
            (VISIBILITY_BIT_NORMAL, MASK_NORMAL_STEALTH, MASK_HIDDEN)
        );
        let mut vis = room.world.entities.view(enemy_idx).visibility_state();
        vis.attack_revealed_mask = 1 << 0;
        room.world.entities.set_visibility_state(enemy_idx, vis);
        let (under_turret_rev, _) = actor_visibility_rows(
            &room.world,
            enemy_idx,
            room.world.entities.view(enemy_idx),
            0,
            true,
        );
        assert_eq!(
            (
                under_turret_rev.state,
                under_turret_rev.mask,
                under_turret_rev.aux
            ),
            (VISIBILITY_BIT_NORMAL, MASK_TRUE_SIGHT, MASK_HIDDEN)
        );
        vis.attack_revealed_mask = 0;
        room.world.entities.set_visibility_state(enemy_idx, vis);

        // 2. Cross-brush ScoutCam (`VisionTotem 392`) within 10u across brush boundary sets
        // `masks = [4/5/6/7, 1]` without granting brush bit `0x02` (`ff8a37e1` #50931/#51436).
        let left_inner = Position { x: -4.8, y: 10.3 };
        let right_inner = Position { x: 4.1, y: 10.3 };
        assert!(room.world.in_brush(left_inner));
        assert!(room.world.in_brush(right_inner));
        assert!((right_inner.x - left_inner.x).hypot(right_inner.y - left_inner.y) <= 10.0);
        let far_blue = Position { x: -45.0, y: 0.0 };
        for i in 0..6 {
            if room.world.entities[i].team == 0 {
                room.world.entities.set_position(i, far_blue);
            }
        }
        room.world.entities.set_position(0, left_inner);
        room.world
            .command(
                blue_id,
                Command::DeployVisionTotem {
                    point: left_inner,
                    instance: AralStarter::VisionTotem.grant().instance,
                },
            )
            .unwrap();
        room.world.entities.set_position(0, far_blue);
        room.world.entities.set_position(enemy_idx, right_inner);
        assert!(!room.world.has_scout_cam_sight(0, right_inner));
        let (cross_hidden, _) = actor_visibility_rows(
            &room.world,
            enemy_idx,
            room.world.entities.view(enemy_idx),
            0,
            false,
        );
        assert_eq!(
            (cross_hidden.state, cross_hidden.mask, cross_hidden.aux),
            (
                MASK_BRUSH,
                halcyon_protocol::VISIBILITY_BIT_STEALTH,
                MASK_NORMAL
            )
        );
        assert!(!VisibilityBody::is_visible_with_masks(
            cross_hidden.state,
            [cross_hidden.mask, cross_hidden.aux]
        ));
        room.world
            .entities
            .set_position(0, Position { x: 4.1, y: 5.0 });
        let (cross_near, _) = actor_visibility_rows(
            &room.world,
            enemy_idx,
            room.world.entities.view(enemy_idx),
            0,
            false,
        );
        assert_eq!(
            (cross_near.state, cross_near.mask, cross_near.aux),
            (MASK_BRUSH, MASK_NORMAL_STEALTH, MASK_NORMAL)
        );
        vis.attack_revealed_mask = 1 << 0;
        room.world.entities.set_visibility_state(enemy_idx, vis);
        let (cross_revealed, _) = actor_visibility_rows(
            &room.world,
            enemy_idx,
            room.world.entities.view(enemy_idx),
            0,
            true,
        );
        assert_eq!(
            (
                cross_revealed.state,
                cross_revealed.mask,
                cross_revealed.aux
            ),
            (MASK_BRUSH, MASK_TRUE_SIGHT, MASK_NORMAL)
        );
        assert!(VisibilityBody::is_visible_with_masks(
            cross_revealed.state,
            [cross_revealed.mask, cross_revealed.aux]
        ));

        // 3. `flush_seat_frames` captures emitted `BuffDefinition::GloballyVisibleTrueSight` (67)
        // so non-team viewers (`0, 3..=7`) emit `MASK_TRUE_SIGHT` (`0x07`), matching `8033dd36`
        // #4127..#4135 and `b98d3255` #27481..#27513.
        let mut seat_frames = vec![SeatTickFrame::default(); room.seats.len()];
        let grant =
            attack_reveal_buff_message(enemy_id, 9001, BuffDefinition::GloballyVisibleTrueSight)
                .unwrap();
        seat_frames[0].phase4_impacts_health.push(grant);
        room.flush_seat_frames(seat_frames);
        assert!(
            room.ability_wire
                .has_global_true_sight(enemy_id, room.world.tick)
        );
        let aux = hero_aux_visibility_row(
            &room.world,
            &room.ability_wire,
            room.world.entities.view(enemy_idx),
        );
        assert_eq!(aux.mask, MASK_TRUE_SIGHT);
    }

    #[test]
    fn gust_precedes_only_its_victims_contiguous_travel_debits() {
        use halcyon_protocol::{AttributeChange, BuffApplication, BuffDefinition, BuffPrefix};
        let slow = |target, instance| {
            BuffApplication {
                prefix: BuffPrefix {
                    target,
                    source: 1504,
                    duration_bits: BuffPrefix::truncated_duration_bits(2.25),
                    instance,
                    definition: BuffDefinition::KarasGustSlow.as_raw(),
                },
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap()
        };
        let speed = |actor, delta| AttributeChange::flat_move_speed(actor, delta).message();
        let mut frame = SeatTickFrame::default();
        frame.phase1_declare_aoi.push(speed(1501, -0.25));
        frame.phase4_impacts_health.extend([
            speed(1502, -0.5),
            speed(1501, -0.5),
            slow(1501, 1),
            speed(1500, -0.5),
            speed(1500, 0.5),
            slow(1500, 2),
            speed(1503, -0.33),
            speed(1503, -0.5),
            slow(1503, 3),
        ]);
        let expected = [
            speed(1501, -0.25),
            speed(1502, -0.5),
            slow(1501, 1),
            speed(1501, -0.5),
            speed(1500, -0.5),
            speed(1500, 0.5),
            slow(1500, 2),
            slow(1503, 3),
            speed(1503, -0.33),
            speed(1503, -0.5),
        ];
        assert_eq!(frame.into_combined_for_mode(true), expected);
    }

    #[test]
    fn seat_tick_frame_orders_reim_c_slow_before_same_tick_stun_while_preserving_celeste_core_hit()
    {
        use halcyon_protocol::{BuffApplication, BuffDefinition, BuffPrefix, CancelAbilityBody};

        let buff = |target: u32, source: u32, instance: u32, def: BuffDefinition| {
            BuffApplication {
                prefix: BuffPrefix {
                    target,
                    source,
                    duration_bits: BuffPrefix::truncated_duration_bits(1.5),
                    instance,
                    definition: def.as_raw(),
                },
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap()
        };
        let cancel = |actor: u32| {
            CancelAbilityBody {
                actor,
                reference: 0,
                cancel_shared: 0,
                is_item: 0,
            }
            .encode()
        };

        let mut frame = SeatTickFrame::default();
        // Reim (1505) -> Caine (1500): Impact -> Stunned (22) -> 0x042E -> Cancel -> ReimCSlow (658)
        frame.phase4_impacts_health.push(Message::health_impact(
            1500,
            1505,
            -259.0,
            impact::STANDARD_PRESENTATION,
            halcyon_protocol::HealthImpactType::Crystal.raw(),
            0,
        ));
        frame
            .phase4_impacts_health
            .push(buff(1500, 1505, 8380, BuffDefinition::Stunned));
        frame
            .phase4_impacts_health
            .push(Message::position(1500, 4.0, 0.0));
        frame.phase4_impacts_health.push(cancel(1500));
        frame
            .phase4_impacts_health
            .push(buff(1500, 1505, 8379, BuffDefinition::ReimCSlow));
        // Celeste (1502) -> minion (4312): Stunned (22) -> 0x042E -> Cancel -> CelesteCoreHit (535)
        frame
            .phase4_impacts_health
            .push(buff(4312, 1502, 4823, BuffDefinition::Stunned));
        frame
            .phase4_impacts_health
            .push(Message::position(4312, 1.0, 0.0));
        frame.phase4_impacts_health.push(cancel(4312));
        frame
            .phase4_impacts_health
            .push(buff(4312, 1502, 4824, BuffDefinition::CelesteCoreHit));

        let combined = frame.into_combined_for_mode(true);
        let reim_buffs: Vec<u16> = combined
            .iter()
            .filter_map(buff_grant_key)
            .filter(|&(t, s, _)| (t, s) == (1500, 1505))
            .map(|(_, _, d)| d)
            .collect();
        assert_eq!(
            reim_buffs,
            vec![
                BuffDefinition::ReimCSlow.as_raw(),
                BuffDefinition::Stunned.as_raw(),
            ],
            "ReimCSlow (658) must precede Stunned (22) on the same tick"
        );
        // Verify Stunned (22) remains directly followed by its 0x042E anchor and CancelAbility.
        let stun_pos = combined
            .iter()
            .position(|m| buff_grant_key(m) == Some((1500, 1505, BuffDefinition::Stunned.as_raw())))
            .unwrap();
        assert!(combined[stun_pos + 1].is(crate::Opcode::MoveToCorrection));
        assert!(combined[stun_pos + 2].is(crate::Opcode::CancelAbility));

        // Verify CelesteCoreHit (535) remains AFTER Stunned (22) -> CancelAbility.
        let celeste_buffs: Vec<u16> = combined
            .iter()
            .filter_map(buff_grant_key)
            .filter(|&(t, s, _)| (t, s) == (4312, 1502))
            .map(|(_, _, d)| d)
            .collect();
        assert_eq!(
            celeste_buffs,
            vec![
                BuffDefinition::Stunned.as_raw(),
                BuffDefinition::CelesteCoreHit.as_raw(),
            ],
            "CelesteCoreHit (535) must remain after Stunned (22)"
        );
    }
}
