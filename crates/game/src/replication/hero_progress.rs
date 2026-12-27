use halcyon_protocol::{
    ActorResource, AttributeChange, BuffApplication, BuffDefinition, BuffExtras, BuffPrefix,
    HeroSpawnBody, Message, ResourceChange, ce::KnownQueue,
};
use halcyon_sim::{ActorView, AmbientPayout, Event, Kind, World};
use halcyon_sim::{ProgressionEvent, RewardSource};

use super::messages::{append_combat, wire_id};

mod alpha;
pub(crate) use alpha::ATTRIBUTE_MAX_ALT_HP;
#[cfg(test)]
mod aral_regen;
#[cfg(test)]
mod stamina_tests;

const ATTRIBUTE_XP_REQUIRED: u8 = 39;
/// Minimum incremental `0x041D` resource delta (`>= 0.2`) to allow valid Lv1 5v5 natural HP/Energy
/// regen (`~0.28..0.31/s`) while filtering per-tick `+0.006..+0.091` micro-spam (`#213`/`#219`).
pub(crate) const MIN_INCREMENTAL_RESOURCE_DELTA: f32 = 0.2;

/// Restore public values when a previously registered ARAL enemy returns to sight.
pub(super) fn append_revealed_bars(out: &mut Vec<Message>, hero: ActorView<'_>) {
    let set = |resource: ActorResource, value| {
        ResourceChange {
            actor: u32::from(wire_id(hero.id)),
            value,
            index: resource.raw(),
            set_mode: 1,
            flags: [1, 0],
        }
        .message()
    };
    out.push(set(ActorResource::Hp, hero.hp()));
    if hero.max_energy() > 0.0 {
        out.push(set(ActorResource::Energy, hero.energy()));
    }
}

/// Standard Blitz publishes natural regeneration once per second. Small heals
/// (e.g. Lifespring) suppressed by the combat encoder accumulate in the mirror
/// difference until they reach the normal wire threshold or that refresh.
pub(super) fn reconcile_hp(
    world: &World,
    mirror: &mut super::mirror::ClientActorMirror,
    out: &mut Vec<Message>,
) {
    let refresh = world.tick.is_multiple_of(halcyon_sim::TICK_HZ);
    for hero in world
        .entities
        .iter_views()
        .take_while(|e| e.kind == Kind::Hero)
    {
        let Some(actor) = mirror.get_mut(hero.id) else {
            continue;
        };
        let hp = hero.hp();
        if actor.dead || hp <= 0.0 || hp == actor.last_known_hp {
            continue;
        }
        let delta = hp - actor.last_known_hp;
        if !refresh && delta.abs() < super::messages::MIN_HP_RESOURCE_DELTA {
            continue;
        }
        // Respawn invalidates the old HP. A delta can also lose precision
        // across a large change. Only these cases require an absolute value.
        let absolute = actor.last_known_hp < 0.0 || actor.last_known_hp + delta != hp;
        out.push(
            ResourceChange {
                actor: u32::from(wire_id(hero.id)),
                value: if absolute { hp } else { delta },
                index: ActorResource::Hp.raw(),
                set_mode: u8::from(absolute),
                flags: [1, 0],
            }
            .message(),
        );
        actor.last_known_hp = hp;
    }
}

pub(crate) fn uses_secondary_deltas(world: &World, queue: Option<KnownQueue>, id: u32) -> bool {
    (queue == Some(KnownQueue::CasualAral)
        || (queue == Some(KnownQueue::SoloBots) && world.is_5v5_enabled()))
        && (world.actor_uses_stamina(id)
            || (queue == Some(KnownQueue::CasualAral)
                && world.entities.gameplay_index(id).is_some_and(|idx| {
                    world.entities[idx].type_id
                        == halcyon_data::EntityTemplate::Blackfeather.as_raw()
                })))
}

/// Bring a delta-mode bar up to its post-tick balance without replaying casts.
pub(super) fn reconcile_secondary(
    mirror: &super::mirror::ClientActorMirror,
    id: u32,
    current: f32,
) -> Option<Message> {
    let last = mirror.get(id)?.hero.as_ref()?.secondary;
    let delta = current - last;
    (delta != 0.).then(|| secondary_change(id, delta, false))
}

/// Live 041D only. Skip events already covered by a declaration or sight recovery.
pub(crate) fn secondary_update(
    world: &World,
    queue: Option<KnownQueue>,
    event: &Event,
) -> Option<(u32, Message)> {
    let (id, value, absolute) = match *event {
        Event::Progression(ProgressionEvent::Bloodrage { id, delta }) => (id, delta, false),
        Event::Progression(ProgressionEvent::SecondaryResource {
            id, current, delta, ..
        }) => {
            // ff8a37e1 (Idris, Lance), b98d3255 (Lance) and c65272bb
            // (Idris) use ADD for stamina. ARAL 04/08 do the same for Blackfeather's focus.
            let reboot_debit = delta < 0.
                && (queue == Some(KnownQueue::CasualAral)
                    || (queue == Some(KnownQueue::SoloBots) && world.is_5v5_enabled()))
                && world.entities.gameplay_index(id).is_some_and(|idx| {
                    world.entities[idx].type_id == halcyon_data::EntityTemplate::Alpha.as_raw()
                });
            if reboot_debit || uses_secondary_deltas(world, queue, id) {
                (id, delta, false)
            } else {
                (id, current, true)
            }
        }
        _ => return None,
    };
    Some((id, secondary_change(id, value, absolute)))
}

pub(super) fn secondary_change(id: u32, value: f32, absolute: bool) -> Message {
    ResourceChange {
        actor: u32::from(wire_id(id)),
        value,
        index: ActorResource::SecondaryResource.raw(),
        set_mode: u8::from(absolute),
        flags: [1, 0],
    }
    .message()
}

pub(crate) fn set_spawn(world: &World, body: &mut HeroSpawnBody, actor: ActorView<'_>) {
    if actor.kind != Kind::Hero {
        return;
    }
    if let Some(index) = world.entities.gameplay_index(actor.id) {
        let layers = world.hero_stat_layers(index);
        let shields = actor.shield_state();
        // 03F3 carries `resources[4]`, `stat[32]` and `resources[5]`. Official
        // rosters write live balances there, not in a trailing absolute 041D.
        body.barrier = shields.barrier;
        body.max_barrier = shields.barrier;
        body.fortified_health = shields.fortified_health;
        body.max_hp = layers.max_hp;
        body.max_hp_bonus = layers.max_hp_bonus;
        body.max_energy = layers.max_energy;
        body.max_energy_bonus = layers.max_energy_bonus;
        body.weapon_power = layers.wp;
        body.weapon_power_bonus = layers.wp_bonus;
        body.weapon_power_pct = layers.wp_pct;
        body.crystal_power_bonus = layers.cp_bonus;
        body.armor = layers.armor;
        body.armor_bonus = layers.armor_bonus;
        body.shield = layers.shield;
        body.shield_bonus = layers.shield_bonus;
        if actor.base_attack_speed(actor.level()).is_some() || body.attack_speed == 0.0 {
            body.attack_speed = layers.attack_speed;
        }
        body.attack_speed_bonus = layers.attack_speed_bonus;
        body.cooldown_speed_bonus = layers.cdr;
        body.crit_chance_bonus = layers.crit_chance;
        body.set_crit_damage_base(layers.crit_damage);
        body.crit_damage_bonus = layers.crit_damage_bonus;
        body.armor_pierce_bonus = layers.armor_pierce;
        body.shield_pierce_bonus = layers.shield_pierce;

        let wire_items = world.hero_item_wire_slots(index);
        let item_count = wire_items.len().min(body.item_ids.len());
        body.item_count = item_count as u32;
        body.item_ids = [0; 10];
        body.item_handles = [0; 10];
        body.item_stacks = [0; 10];
        body.item_cooldowns = [0.0; 10];
        body.item_charges = [0; 10];
        for (slot_idx, slot) in wire_items.into_iter().take(item_count).enumerate() {
            body.item_ids[slot_idx] = slot.item_id;
            body.item_handles[slot_idx] = slot.handle;
            // CE ActionSpawnHero (0xc03b80) requires item_stacks >= 1 for equipped items (#253).
            body.item_stacks[slot_idx] = u32::from(slot.stacks);
            // Stormguard is a passive. Its timer is entirely in 048A, even
            // mid-cooldown (c65272bb, hero 1517, 50.042 s).
            if !world.is_5v5_enabled() || !crate::abilities::cooldowns::is_stormguard(slot.item_id)
            {
                body.item_cooldowns[slot_idx] = slot.cooldown_remaining.max(0.0);
            }
            body.item_charges[slot_idx] = u32::from(slot.charges);
        }

        let snap = world.actor_move_speed_snapshot(index);
        if snap.effective > 0.0 {
            let base = if body.move_speed > 0.0 {
                body.move_speed
            } else {
                snap.base
            };
            // `snap.flat_bonus` already excludes client-local `ActionSpeedBoost` buffs
            // (`254/253/278..282`, see `#75`, and permanent boot `bucket 0` controllers
            // `274..277` when active), so 0x03F3 never double-counts them.
            // A keyframe can land between two speed updates. Rebuild the same layer that
            // the next incremental 0x041C delta will be relative to.
            let desired_flat = super::mirror::projected_flat_bonus(snap, world.tick)
                .unwrap_or(snap.flat_bonus)
                + (snap.base - base);
            body.move_speed_bonus = desired_flat;
            body.move_speed_pct = snap.pct_amp;
        }
    } else if world.uses_standard_blitz_basic_attack_phases() {
        body.move_speed_bonus = world.blitz_travel_speed(actor.id);
    }
    if world.tick == 0
        && world.is_aral_lane()
        && actor.type_id == halcyon_data::EntityTemplate::Saw.as_raw()
    {
        // The pristine 03F3 already contains one stack. 03EF clears it.
        body.attack_speed_bonus += halcyon_sim::SPIN_UP_ATTACK_SPEED;
        body.move_speed_bonus += halcyon_sim::SPIN_UP_MOVE_SPEED;
    }
    if let Some((current, maximum)) = world.actor_alt_hp(actor.id) {
        body.alt_hp = current;
        body.max_alt_hp = maximum;
    }
    if let Some((current, maximum)) = world.actor_secondary_resource(actor.id) {
        body.alt_energy = current;
        let equipment = world
            .item_stamina_change(actor.id, body.max_energy_bonus)
            .unwrap_or_default();
        body.max_alt_energy = maximum - equipment;
        body.max_alt_energy_bonus = equipment;
    }
    let Some(required) = world.native_xp_required(actor.level()) else {
        return;
    };
    let (pending_gold, pending_xp) = world.pending_passive_income(actor);
    if let Some(score) = world.player_score(actor.id) {
        let income = score.gold_income;
        let lane_half = world.ambient_gold(actor.id).is_some_and(|a| a.half_coin);
        let worth = income.cumulative_coins(lane_half);
        let fraction = income.wallet_fraction(lane_half);
        body.set_gold(
            actor.gold() as f32 + fraction + pending_gold,
            worth as f32 + fraction + pending_gold,
        )
        .expect("native full hero baseline");
    }
    body.level = f32::from(actor.level());
    body.skill_points = f32::from(actor.skill_points());
    body.xp = actor.xp() + pending_xp;
    body.xp_required = required;
    body.alt_stat_mask = 0;
    body.active_flag = HeroSpawnBody::ACTIVE_FLAG;
}

/// Deliver an award after the caller has checked each recipient's existing
/// declaration. Ordinary gold is normally handled by the team's sight gate.
pub(super) fn append_declared_award(world: &World, out: &mut Vec<Message>, event: &Event) {
    if !append(world, out, event, |_| true) {
        match *event {
            Event::Progression(ProgressionEvent::GoldAward { id, amount, reward }) => {
                out.push(reward_change(
                    id,
                    amount as f32,
                    ActorResource::SpendableGold,
                    reward,
                ));
            }
            Event::Progression(ProgressionEvent::Level { .. }) => {
                append_combat(out, world, event, |_| true);
            }
            _ => {}
        }
    }
}

/// Newly declared heroes already have their post-tick XP and level in 0x03F3.
pub(crate) fn append(
    world: &World,
    out: &mut Vec<Message>,
    event: &Event,
    previously_declared: impl Fn(u32) -> bool,
) -> bool {
    match *event {
        Event::Progression(ProgressionEvent::RespawnTimer { id, seconds }) => {
            if previously_declared(id) {
                out.push(Message::actor_respawn_timer(
                    u32::from(wire_id(id)),
                    seconds,
                ));
            }
        }
        Event::HeroAbility(halcyon_sim::HeroAbilityEvent::VaryaChainSpent { source, amount }) => {
            if previously_declared(source) {
                out.push(
                    ResourceChange {
                        actor: u32::from(wire_id(source)),
                        value: -amount,
                        index: ActorResource::Energy.raw(),
                        set_mode: 0,
                        flags: [1, 0],
                    }
                    .message(),
                );
            }
        }
        Event::HeroAbility(halcyon_sim::HeroAbilityEvent::VaryaArcHit {
            source, energy, ..
        }) if !world.is_aral_lane() && !world.is_5v5_enabled() && energy > 0.0 => {
            if previously_declared(source) {
                out.push(
                    ResourceChange {
                        actor: u32::from(wire_id(source)),
                        value: energy,
                        index: ActorResource::Energy.raw(),
                        set_mode: 0,
                        flags: [1, 0],
                    }
                    .message(),
                );
            }
        }
        Event::HeroAbility(ref ability) => {
            use halcyon_protocol::CooldownMode;
            use halcyon_sim::HeroAbilityEvent;
            let (source, key, seconds, mode) = match *ability {
                HeroAbilityEvent::AlphaCoreRecovery { source, seconds } => (
                    source,
                    crate::abilities::cooldowns::SHARED_ATTACK_KEY,
                    seconds,
                    CooldownMode::Set,
                ),
                HeroAbilityEvent::AbilityCooldownReduction {
                    source,
                    slot,
                    seconds,
                } => {
                    let Some(key) =
                        crate::abilities::hero_wire::slot_cooldown_key(world, source, slot)
                    else {
                        return true;
                    };
                    (source, key, -seconds, CooldownMode::Adjust)
                }
                HeroAbilityEvent::AlphaCoreChargeReduction { source, seconds } => (
                    source,
                    halcyon_data::fnv1a_32_const("Ability__Alpha__B"),
                    -seconds,
                    CooldownMode::Adjust,
                ),
                HeroAbilityEvent::BloodForBloodReduction { source, seconds }
                | HeroAbilityEvent::VanguardHit {
                    source, seconds, ..
                } => (
                    source,
                    halcyon_data::fnv1a_32_const("Ability__Ardan__B"),
                    -seconds,
                    CooldownMode::Adjust,
                ),
                _ => return false,
            };
            if previously_declared(source) {
                out.push(
                    halcyon_protocol::ModifyCooldownBody::from_mode(
                        u32::from(wire_id(source)),
                        key,
                        seconds,
                        mode,
                    )
                    .encode_padded(),
                );
                if let HeroAbilityEvent::VanguardHit { instance, .. } = *ability {
                    // Each component has its own one-second indicator. There
                    // is no stack write or timeout cancel in the 78 pairs.
                    out.extend(crate::abilities::hero_wire::ardan_vanguard::indicator(
                        source, instance, 1.,
                    ));
                }
            }
        }
        Event::Progression(ProgressionEvent::TravelSpeedChanged { id, delta }) => {
            if previously_declared(id) {
                out.push(AttributeChange::flat_move_speed(u32::from(wire_id(id)), delta).message());
            }
        }
        Event::Progression(ProgressionEvent::HealthRegenerated { id, delta }) => {
            // Rise accumulates this credit too, so a partial second is still owed.
            if previously_declared(id)
                && (delta.abs() >= MIN_INCREMENTAL_RESOURCE_DELTA
                    || (world.is_5v5_enabled() && delta > 0.))
            {
                out.push(
                    ResourceChange {
                        actor: u32::from(wire_id(id)),
                        value: delta,
                        index: ActorResource::Hp.raw(),
                        set_mode: 0,
                        flags: [1, 0],
                    }
                    .message(),
                );
            }
        }
        Event::Progression(ProgressionEvent::EnergyRestored { id, amount, .. }) => {
            // Rise batches passive gains once a second. Even a single tick
            // of credit is needed to reconstruct the bar from deltas.
            if previously_declared(id)
                && (amount >= MIN_INCREMENTAL_RESOURCE_DELTA
                    || (world.is_5v5_enabled() && amount > 0.))
            {
                out.push(
                    ResourceChange {
                        actor: u32::from(wire_id(id)),
                        value: amount,
                        index: ActorResource::Energy.raw(),
                        set_mode: 0,
                        flags: [1, 0],
                    }
                    .message(),
                );
            }
        }
        Event::Progression(ProgressionEvent::PassiveIncomePulse { id, gold, xp }) => {
            if previously_declared(id) {
                // Both observed modes send gold before XP, with the first
                // auxiliary flag set only on the XP row.
                if gold > 0. {
                    out.push(reward_change(
                        id,
                        gold,
                        ActorResource::SpendableGold,
                        RewardSource::PeriodicIncome,
                    ));
                }
                out.push(reward_change(
                    id,
                    xp,
                    ActorResource::Experience,
                    RewardSource::PeriodicIncome,
                ));
            }
        }
        Event::Progression(ProgressionEvent::AmbientGold { id, payout }) => {
            if previously_declared(id) {
                let nominal = world
                    .ambient_gold(id)
                    .and_then(|a| a.nominal(payout))
                    .unwrap_or(payout);
                append_ambient(out, id, nominal, payout.gold());
            }
        }
        Event::Progression(ProgressionEvent::XpGain { id, amount, reward }) => {
            if previously_declared(id) {
                out.push(reward_change(id, amount, ActorResource::Experience, reward));
            }
        }
        Event::Progression(ProgressionEvent::GoldAward {
            id,
            amount,
            reward:
                reward @ RewardSource::HeroKill {
                    victim,
                    extra_quarters,
                },
        }) => {
            if previously_declared(id) {
                // All 36 credited deaths in c65272bb and the three ARAL
                // streams place the killer's payment immediately before 41.
                out.push(reward_change(
                    id,
                    amount as f32 + f32::from(extra_quarters) / 4.,
                    ActorResource::SpendableGold,
                    reward,
                ));
                out.push(super::messages::hero_kill_count(id));
                out.push(counter_change(id, ActorResource::KillStreak, 1.));
                if world
                    .player_score(victim)
                    .is_some_and(|s| s.cleared_streaks.deaths)
                {
                    out.push(counter_change(id, ActorResource::DeathStreak, 0.));
                }
            }
        }
        Event::Progression(ProgressionEvent::Assist { id, share, gold }) => {
            if previously_declared(id) {
                if world.uses_incremental_counters() {
                    if let Some(amount) = gold
                        && amount > 0.
                    {
                        out.push(reward_change(
                            id,
                            amount,
                            ActorResource::SpendableGold,
                            RewardSource::Bounty,
                        ));
                    }
                    out.push(counter_change(id, ActorResource::Assists, 1.));
                    out.push(counter_change(
                        id,
                        ActorResource::AssistStreak,
                        share.weight(),
                    ));
                } else {
                    append_counters(
                        out,
                        world,
                        id,
                        &[ActorResource::Assists, ActorResource::AssistStreak],
                    );
                }
            }
        }
        Event::Progression(ProgressionEvent::CreepScore { id, ambient }) => {
            if previously_declared(id) {
                let resources: &[_] = if ambient {
                    &[ActorResource::AmbientMinionKills]
                } else {
                    &[ActorResource::CreepScore, ActorResource::CreepScoreStreak]
                };
                if world.uses_incremental_counters() {
                    out.extend(resources.iter().map(|&r| counter_change(id, r, 1.)));
                } else {
                    append_counters(out, world, id, resources);
                }
            }
        }
        Event::Progression(ProgressionEvent::Level { id, level }) => {
            let Some(required) = world.native_xp_required(level) else {
                return false;
            };
            if previously_declared(id) {
                append_combat(out, world, event, |_| true);
                alpha::append_level(out, world, id, level);
                out.push(
                    AttributeChange {
                        actor: u32::from(wire_id(id)),
                        source: u32::MAX,
                        value: required,
                        index: ATTRIBUTE_XP_REQUIRED,
                        layer: 0,
                        set_mode: 1,
                    }
                    .message(),
                );
            }
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod counter_tests;

const COUNTER_RESOURCES: [ActorResource; 7] = [
    ActorResource::KillStreak,
    ActorResource::DeathStreak,
    ActorResource::Assists,
    ActorResource::AssistStreak,
    ActorResource::AmbientMinionKills,
    ActorResource::CreepScore,
    ActorResource::CreepScoreStreak,
];

/// c65272bb and the three ARAL streams use deltas for positive counts.
/// Zero is an absolute streak reset. Both forms carry the same two flags.
pub(super) fn counter_change(id: u32, resource: ActorResource, value: f32) -> Message {
    ResourceChange {
        actor: u32::from(wire_id(id)),
        value,
        index: resource.raw(),
        set_mode: u8::from(value == 0.),
        flags: [1, 0],
    }
    .message()
}

fn absolute_counter(
    id: u32,
    scores: halcyon_sim::CombatCounters,
    resource: ActorResource,
) -> ResourceChange {
    let value = match resource {
        ActorResource::KillStreak => scores.kill_streak,
        ActorResource::DeathStreak => scores.death_streak,
        ActorResource::Assists => scores.assists,
        ActorResource::AssistStreak => scores.assist_streak,
        ActorResource::AmbientMinionKills => scores.ambient_minion_kills,
        ActorResource::CreepScore => scores.creep_score,
        ActorResource::CreepScoreStreak => scores.creep_score_streak,
        _ => unreachable!("combat counter resource"),
    };
    ResourceChange {
        actor: u32::from(wire_id(id)),
        value: if resource == ActorResource::AssistStreak {
            scores.assist_streak_value()
        } else {
            value as f32
        },
        index: resource.raw(),
        set_mode: 1,
        flags: [0, 0],
    }
}

pub(super) fn append_counters(
    out: &mut Vec<Message>,
    world: &World,
    id: u32,
    resources: &[ActorResource],
) {
    if let Some(score) = world.player_score(id) {
        out.extend(
            resources
                .iter()
                .map(|&resource| absolute_counter(id, score.combat_counters, resource).message()),
        );
    }
}

fn append_ambient(out: &mut Vec<Message>, id: u32, grant: AmbientPayout, credit: f32) {
    out.push(ambient_payout(id, grant, AmbientPayout::DURATION_TICKS));
    out.push(reward_change(
        id,
        credit,
        ActorResource::SpendableGold,
        RewardSource::Bounty,
    ));
    out.push(ambient_stacks(id, grant.stack_instance, grant.stacks()));
}

fn ambient_payout(id: u32, payout: AmbientPayout, ticks: u64) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(
            u32::from(wire_id(id)),
            u32::from(wire_id(0)) + payout.instance,
            BuffDefinition::AmbientGoldPayout,
            ticks as f32 / halcyon_sim::TICK_HZ as f32,
        ),
        extras: Some(BuffExtras {
            stacks: 1,
            words: [payout.gold().to_bits(), 0, 0, 0],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("lane ambient payout")
}

fn ambient_stacks(id: u32, instance: u32, stacks: u16) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(
            u32::from(wire_id(id)),
            u32::from(wire_id(0)) + instance,
            BuffDefinition::AmbientGoldStacks,
            -1.,
        ),
        extras: Some(BuffExtras {
            stacks,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("lane ambient stacks")
}

pub(super) fn append_counter_snapshot(out: &mut Vec<Message>, world: &World, id: u32) {
    // c65272bb: every new 45 contributes to a single persistent instance, including
    // across Alpha's deaths at 56.501s and 99.435s. Never replay the gold delta.
    if let Some(ambient) = world.ambient_gold(id) {
        out.extend(
            ambient
                .active(world.tick)
                .map(|p| ambient_payout(id, p, p.expires - world.tick)),
        );
        out.push(ambient_stacks(id, ambient.first_instance, ambient.stacks));
    }
    // The observed checkpoints use the declaration's assist and creep
    // totals. Replaying the increments would count those kills twice.
    if !world.uses_incremental_counters()
        && let Some(score) = world.player_score(id)
        && score.combat_counters != halcyon_sim::CombatCounters::default()
    {
        out.extend(
            COUNTER_RESOURCES
                .map(|resource| absolute_counter(id, score.combat_counters, resource).message()),
        );
    }
}

/// 03F3 carries totals for assists and last hits. The native bounty
/// display also reads four independent streaks, absent from that body.
/// Restore the resource values once on a new connection, without
/// manufacturing extra kill, farm, or payment events in a VGR checkpoint.
pub(super) fn append_rejoin_streaks(out: &mut Vec<Message>, world: &World, id: u32) {
    if !world.uses_incremental_counters() {
        return;
    }
    let Some(score) = world.player_score(id) else {
        return;
    };
    for resource in [
        ActorResource::KillStreak,
        ActorResource::DeathStreak,
        ActorResource::AssistStreak,
        ActorResource::CreepScoreStreak,
    ] {
        let mut change = absolute_counter(id, score.combat_counters, resource);
        if change.value > 0. {
            change.flags = [1, 0];
            out.push(change.message());
        }
    }
}

pub(crate) fn reward_change(
    id: u32,
    value: f32,
    resource: ActorResource,
    reward: RewardSource,
) -> Message {
    let flagged = match reward {
        RewardSource::Bounty | RewardSource::HeroKill { .. } | RewardSource::TowerTeam => true,
        RewardSource::PeriodicIncome => resource == ActorResource::Experience,
        RewardSource::Passive
        | RewardSource::LaneLastHit
        | RewardSource::ScoutCam { .. }
        | RewardSource::CampLastHit { .. } => false,
    };
    ResourceChange {
        actor: u32::from(wire_id(id)),
        value,
        index: resource.raw(),
        set_mode: 0,
        flags: [u8::from(flagged), 0],
    }
    .message()
}

#[cfg(test)]
mod tests {
    use halcyon_sim::ProgressionEvent;

    use super::*;
    use crate::{Peer, host::manager::Rooms, transport::Delivery};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    #[test]
    fn varya_income_matches_rise_and_aral_live_pairs_and_redeclarations() {
        use halcyon_data::EntityTemplate;
        use halcyon_sim::TICK_HZ;

        // c65272bb and ff8a37e1, 041D bodies after the actor id, including
        // transport padding. Rise's XP delta is one ULP above 0.06f32.
        for (aral, start, gold, xp, regular_gold, regular_xp) in [
            (
                false,
                39,
                [0x3e, 0x99, 0x99, 0x9a, 6, 0, 0, 0, 0, 0],
                [0x3d, 0x75, 0xc2, 0x90, 8, 0, 1, 0, 0, 0],
                [0x40, 0x40, 0, 0, 6, 0, 0, 0, 0, 0],
                [0x3f, 0x19, 0x99, 0x9a, 8, 0, 1, 0, 0, 0],
            ),
            (
                true,
                30,
                [0x3f, 0xc0, 0, 0, 6, 0, 0, 0, 0, 0],
                [0x3e, 0x38, 0x51, 0xeb, 8, 0, 1, 0, 0, 0],
                [0x41, 0x70, 0, 0, 6, 0, 0, 0, 0, 0],
                [0x3f, 0xe6, 0x66, 0x66, 8, 0, 1, 0, 0, 0],
            ),
        ] {
            let mut world = World::new(11, if aral { 6 } else { 10 });
            if aral {
                world.use_six_human_roster().unwrap();
                world.assign_teams(&[]).unwrap();
                world.use_aral_lane().unwrap();
                // ARAL 00 loads for 34.103 seconds. The regular pair
                // arrives with Varya's ninth pulse, before her settlement.
                world.set_aral_income_phase(34 * TICK_HZ + TICK_HZ / 10);
            } else {
                world.use_sovereigns_rise_5v5(None).unwrap();
            }
            world.entities[0].type_id = EntityTemplate::Varya.as_raw();
            world.entities[1].type_id = EntityTemplate::Ringo.as_raw();
            let mut baseline = HeroSpawnBody::default();
            set_spawn(&world, &mut baseline, world.entities.view(0));
            world.tick = start * TICK_HZ;
            for tick in 1..=TICK_HZ {
                let mut sent = Vec::new();
                for event in world.step() {
                    if !matches!(
                        event,
                        Event::Progression(
                            ProgressionEvent::PassiveIncomePulse { id: 1, .. }
                                | ProgressionEvent::GoldAward { id: 1 | 2, .. }
                                | ProgressionEvent::XpGain { id: 1 | 2, .. }
                        )
                    ) {
                        continue;
                    }
                    let mut new_actor = Vec::new();
                    let handled = append(&world, &mut new_actor, &event, |_| false);
                    assert!(
                        handled
                            || matches!(
                                event,
                                Event::Progression(ProgressionEvent::GoldAward { .. })
                            )
                    );
                    assert!(new_actor.is_empty());
                    append_declared_award(&world, &mut sent, &event);
                }
                if !tick.is_multiple_of(2) {
                    assert!(sent.is_empty());
                    continue;
                }
                let regular_tick = if aral { 9 * TICK_HZ / 10 } else { TICK_HZ };
                let mut expected = Vec::new();
                if tick == regular_tick {
                    expected.extend([(1501, regular_gold), (1501, regular_xp)]);
                }
                expected.extend([(1500, gold), (1500, xp)]);
                assert_eq!(sent.len(), expected.len());
                for (message, (actor, sample)) in sent.iter_mut().zip(expected) {
                    assert!(message.is(crate::Opcode::ModifyActorResource));
                    assert!(crate::transport::recording::is_recordable_message(
                        message.clone()
                    ));
                    message.pad_transport_body();
                    assert_eq!(word(&message.body, 0), actor);
                    assert_eq!(message.body[4..], sample);
                }
                let mut snapshot = HeroSpawnBody::default();
                set_spawn(&world, &mut snapshot, world.entities.view(0));
                let parts = (tick / 2) as f32;
                let coins = parts * f32::from_bits(word(&gold, 0));
                assert_eq!(snapshot.gold, baseline.gold + coins);
                assert_eq!(snapshot.cumulative_gold, baseline.cumulative_gold + coins);
                assert!(
                    (snapshot.xp - baseline.xp - parts * f32::from_bits(word(&xp, 0))).abs() < 1e-6
                );
            }
        }
    }

    #[test]
    fn unsampled_passive_xp_keeps_the_existing_wire_flags() {
        let mut world = World::new(11, 1);
        world.use_solo_mid_lane().unwrap();
        world.entities[0].type_id = halcyon_data::EntityTemplate::Varya.as_raw();
        world.tick = 40 * halcyon_sim::TICK_HZ - 1;
        let mut out = Vec::new();
        for event in world.step() {
            if matches!(
                event,
                Event::Progression(ProgressionEvent::XpGain { id: 1, .. })
            ) {
                append(&world, &mut out, &event, |_| true);
            }
        }
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].body[4..12], [0x3f, 0x19, 0x99, 0x9a, 8, 0, 0, 0]);
    }

    #[test]
    fn overlapping_aral_grants_keep_their_nominal_words_and_stack_delta() {
        // 8033dd36 #37973..75 and ff8a37e1 #86505..07, including padding.
        for (id, instance, half_coins, credit, expected) in [
            (
                1502,
                0x2315,
                240,
                52.5,
                [
                    "000005de000005de340000002315002c000142f0000000000000000000000000000000000000",
                    "000005de42520000060001000000",
                    "000005de000005debc0000002316002d00780000000000000000000000000000000000000000",
                ],
            ),
            (
                1505,
                0x3930,
                105,
                120.,
                [
                    "000005e1000005e1340000003930002c00014252000000000000000000000000000000000000",
                    "000005e142f00000060001000000",
                    "000005e1000005e1bc0000003931002d00350000000000000000000000000000000000000000",
                ],
            ),
        ] {
            let grant = AmbientPayout {
                instance: instance - 1499,
                stack_instance: instance + 1 - 1499,
                half_coins,
                expires: AmbientPayout::DURATION_TICKS,
            };
            let mut out = Vec::new();
            append_ambient(&mut out, id - 1499, grant, credit);
            assert_eq!(out.len(), expected.len());
            for ((mut msg, hex), op) in out.into_iter().zip(expected).zip([0x43f, 0x41d, 0x43f]) {
                msg.pad_transport_body();
                assert_eq!(msg.opcode, op);
                let body: Vec<_> = (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                    .collect();
                assert_eq!(msg.body, body);
            }
        }
    }

    #[test]
    fn c65272bb_ambient_gold_live_and_checkpoint_wire() {
        // 46.867s (melee) and 52.810s (ranged) followed by the 60.015s checkpoint.
        // Live records retain their full transport padding. Checkpoints use native lengths.
        let mut world = World::new(42, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        let mut out = Vec::new();
        for (instance, half_coins) in [(9393, 35), (9877, 25)] {
            let event = Event::Progression(ProgressionEvent::AmbientGold {
                id: 1519 - 1499,
                payout: AmbientPayout {
                    instance: instance - 1499,
                    stack_instance: instance + 1 - 1499,
                    half_coins,
                    expires: world.tick + 5,
                },
            });
            let before = out.len();
            assert!(append(&world, &mut out, &event, |_| false));
            assert_eq!(out.len(), before);
            assert!(append(&world, &mut out, &event, |_| true));
        }
        for message in &mut out {
            assert!(crate::transport::recording::is_recordable_message(
                message.clone()
            ));
            message.pad_transport_body();
        }
        out.push(ambient_stacks(1519 - 1499, 9394 - 1499, 31));
        let fixture = [
            (
                0x43f,
                "000005ef000005ef3400000024b1002c0001418c000000000000000000000000000000000000",
            ),
            (0x41d, "000005ef418c0000060001000000"),
            (
                0x43f,
                "000005ef000005efbc00000024b2002d00120000000000000000000000000000000000000000",
            ),
            (
                0x43f,
                "000005ef000005ef340000002695002c00014148000000000000000000000000000000000000",
            ),
            (0x41d, "000005ef41480000060001000000"),
            (
                0x43f,
                "000005ef000005efbc0000002696002d000d0000000000000000000000000000000000000000",
            ),
            (
                0x43f,
                "000005ef000005efbc00000024b2002d001f00000000000000000000000000000000",
            ),
        ];
        assert_eq!(out.len(), fixture.len());
        for (message, (opcode, hex)) in out.iter().zip(fixture) {
            let body: Vec<_> = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            assert_eq!(message.opcode, opcode);
            assert_eq!(message.body, body);
        }
    }

    #[test]
    fn rise_alpha_recovery_sets_the_shared_timer_on_the_declared_caster() {
        let mut world = World::new(3, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        let mut out = Vec::new();
        let event = Event::HeroAbility(halcyon_sim::HeroAbilityEvent::AlphaCoreRecovery {
            source: 21,
            seconds: 0.35,
        });
        assert!(append(&world, &mut out, &event, |_| false));
        assert!(out.is_empty());
        assert!(append(&world, &mut out, &event, |actor| actor == 21));
        assert_eq!(out.len(), 1);
        assert!(out[0].is(halcyon_protocol::Opcode::ModifyCooldown));
        assert_eq!(
            &out[0].body[..],
            &[
                0, 0, 5, 0xf0, 0xd6, 0x0c, 0x58, 0x0b, 0x3e, 0xb3, 0x33, 0x33, 1, 0
            ]
        );
    }

    #[test]
    fn alpha_default_attack_adjusts_declared_core_charge_by_one_second() {
        let world = World::new(3, 6);
        let mut out = Vec::new();
        let event = Event::HeroAbility(halcyon_sim::HeroAbilityEvent::AlphaCoreChargeReduction {
            source: 21,
            seconds: 1.,
        });
        assert!(append(&world, &mut out, &event, |_| false));
        assert!(out.is_empty());
        assert!(append(&world, &mut out, &event, |actor| actor == 21));
        assert_eq!(out.len(), 1);
        assert!(out[0].is(halcyon_protocol::Opcode::ModifyCooldown));
        assert_eq!(
            out[0].body.as_slice(),
            [0, 0, 5, 240, 180, 220, 41, 87, 191, 128, 0, 0, 0, 0],
        );
    }

    #[test]
    fn blitz_hp_carries_small_heals_until_threshold_or_regeneration_refresh() {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.use_blitz().unwrap();
        let mut mirror = super::super::mirror::ClientActorMirror::default();
        let mut spawn = HeroSpawnBody::new(243, 0, 1500, 1, 17);
        spawn.hp = 800.0;
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let mut out = Vec::new();
        world.tick = 1;
        world.entities.set_hp(0, 800.25);
        reconcile_hp(&world, &mut mirror, &mut out);
        assert!(out.is_empty());

        world.tick = 2;
        world.entities.set_hp(0, 800.5);
        reconcile_hp(&world, &mut mirror, &mut out);
        let update = ResourceChange::read(&out[0]).unwrap();
        assert_eq!(
            (update.actor, update.value, update.set_mode),
            (1500, 0.5, 0)
        );
        assert_eq!(update.resource(), ActorResource::Hp);
        world.tick = halcyon_sim::TICK_HZ;
        world.entities.set_hp(0, 800.75);
        reconcile_hp(&world, &mut mirror, &mut out);
        assert_eq!(ResourceChange::read(&out[1]).unwrap().value, 0.25);
        reconcile_hp(&world, &mut mirror, &mut out);
        assert_eq!(out.len(), 2, "the mirror already includes both updates");
    }

    #[test]
    fn standard_blitz_spawn_rebuilds_the_current_travel_speed_layer() {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        let mut spawn = HeroSpawnBody::new(0, 0, 1500, 1, 0);
        for expected in [1. / 6., 0.5] {
            for _ in 0..2 {
                set_spawn(&world, &mut spawn, world.entities.view(0));
                assert_eq!(spawn.move_speed_bonus, expected);
            }
            for _ in 0..2 * halcyon_sim::TICK_HZ {
                world.step();
            }
        }
    }

    #[test]
    fn modern_hero_spawn_bakes_full_move_speed_snapshot_without_inventory_double_add() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        world.entities.set_gold(0, 10_000);
        world
            .try_purchase(1, halcyon_sim::BasicItem::JourneyBoots)
            .unwrap()
            .expect("Journey Boots purchase succeeds");
        for _ in 0..16 * halcyon_sim::TICK_HZ {
            world.step();
        }
        let snap = world.actor_move_speed_snapshot(0);
        assert!(
            (snap.flat_bonus - 0.5).abs() < 1e-4,
            "expected Blitz travel flat_bonus == 0.5 (matching official Blitz max_L1 and excluding client-local ActionSpeedBoost 254), got {snap:?}"
        );
        let mut spawn = HeroSpawnBody::new(0, 0, 1500, 1, 0);
        spawn.move_speed = snap.base;
        set_spawn(&world, &mut spawn, world.entities.view(0));
        assert!((spawn.move_speed_bonus - snap.flat_bonus).abs() < 1e-4);
        assert!((spawn.move_speed_pct - snap.pct_amp).abs() < 1e-4);
        let stat18_effective =
            (spawn.move_speed + spawn.move_speed_bonus) * (1.0 + spawn.move_speed_pct);
        assert!(
            snap.effective > stat18_effective + 2.0,
            "at t=16s Blitz def=254 ActionSpeedBoost should contribute to effective ({}) without inflating 0x03F3 ({stat18_effective})",
            snap.effective
        );
        let mut restored = Vec::new();
        super::super::messages::append_inventory(&mut restored, &world, world.entities.view(0));
        assert!(
            restored.iter().all(|m| {
                AttributeChange::read(m).is_none_or(|c| {
                    c.index != halcyon_sim::NativeItemStat::MoveSpeedFlat.wire_index()
                })
            }),
            "modern append_inventory must not double-add MoveSpeedFlat on top of 0x03F3"
        );
    }

    #[test]
    fn rise_sprint_boots_keep_stat18_zero_across_purchase_reconcile_and_spawn() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(41, 10, data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        world.select_hero(0, "Ardan", data).unwrap();
        world.entities.set_gold(0, 10_000);
        let shop_pos = world.entities.position(0);
        let mid_pos = halcyon_sim::Position { x: 0.0, y: 0.0 };
        world.tick = halcyon_sim::map_5v5::HOMEGUARD_MATCH_START_TICKS + 40;
        world.entities.set_position(0, mid_pos);

        let mut mirror = super::super::mirror::ClientActorMirror::default();
        let mut initial_spawn = HeroSpawnBody::new(257, 0, 1500, 1, 14);
        initial_spawn.move_speed = world.actor_move_speed_snapshot(0).base;
        set_spawn(&world, &mut initial_spawn, world.entities.view(0));
        assert_eq!(initial_spawn.move_speed_bonus, 0.0);
        mirror.observe_declaration(&initial_spawn.encode(), world.tick, true);

        world.entities.set_position(0, shop_pos);
        let receipt = world
            .purchase(1, halcyon_sim::BasicItem::SprintBoots)
            .unwrap();
        world.entities.set_position(0, mid_pos);
        let mut purchase_out = Vec::new();
        super::super::messages::append_purchase_for(
            &mut purchase_out,
            &world,
            &receipt,
            true,
            Some(&mirror),
        );
        mirror.observe_batch_with_world(&purchase_out, world.tick, &world);
        let mut reconcile_out = Vec::new();
        mirror.reconcile_move_speed(&world, 0, false, &mut reconcile_out);

        let ms18_idx = halcyon_sim::NativeItemStat::MoveSpeedFlat.wire_index();
        assert!(
            purchase_out
                .iter()
                .chain(&reconcile_out)
                .filter_map(AttributeChange::read)
                .all(|c| c.index != ms18_idx),
            "Rise SprintBoots (BUFF 274) must emit 0 0x041C[18] on purchase or reconcile: purchase={purchase_out:?} reconcile={reconcile_out:?}"
        );
        assert!(
            world
                .active_actor_buffs(1)
                .iter()
                .any(|b| b.kind == halcyon_sim::SimBuffKind::SprintBootsEquipped),
            "Rise SprintBoots must expose BUFF 274 controller"
        );

        let mut keyframe = HeroSpawnBody::new(257, 0, 1500, 1, 14);
        keyframe.move_speed = initial_spawn.move_speed;
        set_spawn(&world, &mut keyframe, world.entities.view(0));
        assert_eq!(
            keyframe.move_speed_bonus, 0.0,
            "Rise SprintBoots keyframe 0x03F3 must keep move_speed_bonus == 0.0"
        );
        let snap = world.actor_move_speed_snapshot(0);
        assert!((snap.effective - (snap.base + 0.3)).abs() < 1e-5);

        // Upgrading SprintBoots -> TravelBoots cancels 274 and emits +0.3 boot + +0.5 OOC travel cleanly.
        world.entities.set_position(0, shop_pos);
        let travel_receipt = world
            .purchase(1, halcyon_sim::BasicItem::TravelBoots)
            .unwrap();
        world.entities.set_position(0, mid_pos);
        let mut upgrade_out = Vec::new();
        super::super::messages::append_purchase_for(
            &mut upgrade_out,
            &world,
            &travel_receipt,
            true,
            Some(&mirror),
        );
        mirror.observe_batch_with_world(&upgrade_out, world.tick, &world);
        let mut upgrade_reconcile = Vec::new();
        mirror.reconcile_move_speed(&world, 0, false, &mut upgrade_reconcile);
        let deltas: Vec<f32> = upgrade_out
            .iter()
            .chain(&upgrade_reconcile)
            .filter_map(AttributeChange::read)
            .filter(|c| c.index == ms18_idx)
            .map(|c| c.value)
            .collect();
        assert_eq!(deltas, vec![0.3, 0.5]);
    }

    #[test]
    fn fold_and_standard_blitz_boots_match_wire_without_double_counting() {
        let data = halcyon_data::GameData::builtin();
        let ms18_idx = halcyon_sim::NativeItemStat::MoveSpeedFlat.wire_index();

        // Halcyon Fold emits no 274..277 controllers and replicates boot speed via 0x041C[18] + 0x03F3.
        let mut fold = World::from_data(42, 6, data).unwrap();
        fold.use_six_human_roster().unwrap();
        fold.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        fold.select_hero(0, "Ardan", data).unwrap();
        fold.use_halcyon_fold().unwrap();
        fold.entities.set_gold(0, 10_000);
        let mut fold_mirror = super::super::mirror::ClientActorMirror::default();
        let mut fold_spawn = HeroSpawnBody::new(257, 0, 1500, 1, 14);
        fold_spawn.move_speed = fold.actor_move_speed_snapshot(0).base;
        set_spawn(&fold, &mut fold_spawn, fold.entities.view(0));
        fold_mirror.observe_declaration(&fold_spawn.encode(), fold.tick, true);

        let fold_receipt = fold
            .purchase(1, halcyon_sim::BasicItem::SprintBoots)
            .unwrap();
        let mut fold_purchase = Vec::new();
        super::super::messages::append_purchase_for(
            &mut fold_purchase,
            &fold,
            &fold_receipt,
            true,
            Some(&fold_mirror),
        );
        fold_mirror.observe_batch_with_world(&fold_purchase, fold.tick, &fold);
        let mut fold_reconcile = Vec::new();
        fold_mirror.reconcile_move_speed(&fold, 0, false, &mut fold_reconcile);
        let fold_deltas: Vec<f32> = fold_purchase
            .iter()
            .chain(&fold_reconcile)
            .filter_map(AttributeChange::read)
            .filter(|c| c.index == ms18_idx)
            .map(|c| c.value)
            .collect();
        assert_eq!(fold_deltas, vec![0.3]);
        assert!(
            !fold
                .active_actor_buffs(1)
                .iter()
                .any(|b| b.kind == halcyon_sim::SimBuffKind::SprintBootsEquipped)
        );

        // Standard Blitz emits 0 boot 0x041C[18] and 0 274..277 controllers; StatBlock[18] tracks blitz_travel.
        let mut blitz = World::from_data(43, 6, data).unwrap();
        blitz.use_six_human_roster().unwrap();
        blitz.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        blitz.select_hero(0, "Ardan", data).unwrap();
        blitz.use_blitz().unwrap();
        blitz.entities.set_gold(0, 10_000);
        let mut blitz_mirror = super::super::mirror::ClientActorMirror::default();
        let mut blitz_spawn = HeroSpawnBody::new(257, 0, 1500, 1, 14);
        blitz_spawn.move_speed = blitz.actor_move_speed_snapshot(0).base;
        set_spawn(&blitz, &mut blitz_spawn, blitz.entities.view(0));
        blitz_mirror.observe_declaration(&blitz_spawn.encode(), blitz.tick, true);

        for item in [
            halcyon_sim::BasicItem::SprintBoots,
            halcyon_sim::BasicItem::TravelBoots,
            halcyon_sim::BasicItem::JourneyBoots,
        ] {
            let receipt = blitz.purchase(1, item).unwrap();
            let mut out = Vec::new();
            super::super::messages::append_purchase_for(
                &mut out,
                &blitz,
                &receipt,
                true,
                Some(&blitz_mirror),
            );
            blitz_mirror.observe_batch_with_world(&out, blitz.tick, &blitz);
            let mut rec = Vec::new();
            blitz_mirror.reconcile_move_speed(&blitz, 0, false, &mut rec);
            assert!(
                out.iter()
                    .chain(&rec)
                    .filter_map(AttributeChange::read)
                    .all(|c| c.index != ms18_idx),
                "Standard Blitz {item:?} must emit 0 boot 0x041C[18]"
            );
        }
    }

    #[test]
    fn lance_spawn_and_secondary_resource_event_sync_full_stamina_bar() {
        let mut world = World::from_data(7, 6, halcyon_data::GameData::builtin()).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        world
            .select_hero(0, "Lance", halcyon_data::GameData::builtin())
            .unwrap();
        world.enable_builtin_hero_kits();
        let mut spawn = HeroSpawnBody::new(0, 0, 1500, 1, 0);
        set_spawn(&world, &mut spawn, world.entities.view(0));
        assert_eq!(spawn.alt_energy, 100.0);
        assert_eq!(spawn.max_alt_energy, 100.0);

        let event = ProgressionEvent::SecondaryResource {
            origin: halcyon_sim::SecondaryOrigin::Effect,
            id: 1,
            current: 70.0,
            max: 100.0,
            delta: -30.0,
        }
        .into();
        let (id, message) =
            secondary_update(&world, Some(KnownQueue::BlitzBotsSolo), &event).unwrap();
        assert_eq!(id, 1);
        let rc = ResourceChange::read(&message).expect("0x041D SecondaryResource");
        assert_eq!(rc.actor, 1500);
        assert_eq!(rc.index, ActorResource::SecondaryResource.raw());
        assert_eq!(rc.set_mode, 1);
        assert_eq!(rc.value, 70.0);
    }

    #[test]
    fn passive_health_gain_is_one_hp_delta_for_a_previously_declared_hero() {
        let world = World::new(3, 10);
        let event = ProgressionEvent::HealthRegenerated {
            id: 1,
            delta: 27.31,
        }
        .into();
        let mut messages = Vec::new();
        assert!(append(&world, &mut messages, &event, |_| false));
        assert!(messages.is_empty());

        assert!(append(&world, &mut messages, &event, |id| id == 1));
        assert_eq!(messages.len(), 1);
        let update = ResourceChange::read(&messages[0]).unwrap();
        assert_eq!(update.actor, u32::from(wire_id(1)));
        assert_eq!(update.value, 27.31);
        assert_eq!(update.index, ActorResource::Hp.raw());
        assert_eq!(update.set_mode, 0);
        assert_eq!(update.flags, [1, 0]);

        // Sub-0.2 HP micro-deltas (e.g. +0.006 near-full regen ticks) are suppressed,
        // while official Lv1 5v5 passive regen (+0.281) passes cleanly.
        messages.clear();
        let micro = ProgressionEvent::HealthRegenerated {
            id: 1,
            delta: 0.006,
        }
        .into();
        assert!(append(&world, &mut messages, &micro, |id| id == 1));
        assert!(messages.is_empty());

        let lv1_regen = ProgressionEvent::HealthRegenerated {
            id: 1,
            delta: 0.281,
        }
        .into();
        assert!(append(&world, &mut messages, &lv1_regen, |id| id == 1));
        assert_eq!(messages.len(), 1);
    }

    #[test]
    fn fountain_energy_restored_emits_incremental_energy_resource_change() {
        let world = World::new(3, 10);
        let event = ProgressionEvent::EnergyRestored {
            id: 1,
            amount: 42.5,
            energy: 242.5,
        }
        .into();
        let mut messages = Vec::new();
        assert!(append(&world, &mut messages, &event, |_| false));
        assert!(messages.is_empty());

        assert!(append(&world, &mut messages, &event, |id| id == 1));
        assert_eq!(messages.len(), 1);
        let update = ResourceChange::read(&messages[0]).unwrap();
        assert_eq!(update.actor, u32::from(wire_id(1)));
        assert_eq!(update.value, 42.5);
        assert_eq!(update.index, ActorResource::Energy.raw());
        assert_eq!(update.set_mode, 0);
        assert_eq!(update.flags, [1, 0]);
    }

    #[test]
    fn combat_counter_baseline_matches_the_live_death_resource_updates() {
        let mut world = World::new(3, 10);
        world.use_solo_mid_lane().unwrap();
        world
            .entities
            .set_position(0, halcyon_sim::Position { x: 0., y: 0. });
        world
            .entities
            .set_position(1, halcyon_sim::Position { x: 1., y: 0. });
        world.entities.set_hp(1, 0.1);
        world.command(1, halcyon_sim::Command::Attack(2)).unwrap();

        let death = (0..8)
            .find_map(|_| {
                world.step().into_iter().find(|event| {
                    matches!(
                        event,
                        Event::Lifecycle(halcyon_sim::LifecycleEvent::Death { id: 2, killer: 1 })
                    )
                })
            })
            .expect("authoritative hero kill");
        let mut live = Vec::new();
        append_combat(&mut live, &world, &death, |_| true);
        let mut baseline = Vec::new();
        super::super::messages::append_hero_snapshot(&mut baseline, &world, world.entities.view(0));
        let state: Vec<_> = baseline.iter().filter_map(ResourceChange::read).collect();

        for update in live
            .iter()
            .filter_map(ResourceChange::read)
            .filter(|packet| packet.actor == 1500)
        {
            assert!(state.contains(&update), "{update:?}");
        }
        assert_eq!(state.len(), 7);
        assert!(state.iter().all(|packet| packet.set_mode == 1));
        assert_eq!(state[0].resource(), ActorResource::KillStreak);
        assert_eq!(state[0].value, 1.);
    }

    const SPAWN_LEVEL_OFFSET: usize = 294;
    const SPAWN_SKILL_POINTS_OFFSET: usize = 314;
    const SPAWN_XP_OFFSET: usize = 318;
    const SPAWN_XP_REQUIRED_OFFSET: usize = 322;
    const SPAWN_STAT_MASK_OFFSET: usize = 326;

    fn word(body: &[u8], offset: usize) -> u32 {
        u32::from_be_bytes(body[offset..offset + 4].try_into().unwrap())
    }

    #[test]
    fn native_snapshot_progress_uses_present_authority() {
        for aral in [false, true] {
            let mut world = World::new(7, if aral { 6 } else { 1 });
            if aral {
                world.use_six_human_roster().unwrap();
                world.use_aral_lane().unwrap();
            } else {
                world.use_solo_mid_lane().unwrap();
            }
            let hero = world.entities.view(0);
            let mut spawn = HeroSpawnBody::default();
            set_spawn(&world, &mut spawn, hero);
            let message = spawn.encode();
            for (offset, value) in [
                (294, if aral { 4.0_f32 } else { 1.0 }),
                (314, if aral { 4.0 } else { 1.0 }),
                (318, 0.0),
                (322, if aral { 90.0 } else { 68.0 }),
            ] {
                assert_eq!(word(&message.body, offset), value.to_bits());
            }
            assert_eq!(word(&message.body, 326), 0);
            assert_eq!(word(&message.body, 705), 1);

            world.entities.set_skill_points(0, 0);
            let spent = world.entities.view(0);
            let mut spent_spawn = HeroSpawnBody::default();
            set_spawn(&world, &mut spent_spawn, spent);
            let spent_message = spent_spawn.encode();
            assert_eq!(
                word(&spent_message.body, SPAWN_SKILL_POINTS_OFFSET),
                0.0_f32.to_bits()
            );
            assert_eq!(word(&spent_message.body, SPAWN_STAT_MASK_OFFSET), 0);
        }
    }

    #[test]
    fn level_one_learn_and_level_up_sync_spawn_skill_points() {
        let mut world = World::new(11, 1);
        world.use_solo_mid_lane().unwrap();
        let hero_id = world.entities[0].id;
        assert_eq!(world.entities.level(0), 1);
        assert_eq!(world.entities.skill_points(0), 1);

        let mut spawn_body = HeroSpawnBody::default();
        set_spawn(&world, &mut spawn_body, world.entities.view(0));
        let spawn = spawn_body.encode();
        assert_eq!(
            word(&spawn.body, SPAWN_SKILL_POINTS_OFFSET),
            1.0_f32.to_bits()
        );
        assert_eq!(word(&spawn.body, SPAWN_STAT_MASK_OFFSET), 0);

        world
            .command(
                hero_id,
                halcyon_sim::Command::Learn(halcyon_sim::AbilitySlot::A),
            )
            .unwrap();
        let _ = world.step();
        assert_eq!(world.entities.skill_points(0), 0);

        let mut after_body = HeroSpawnBody::default();
        set_spawn(&world, &mut after_body, world.entities.view(0));
        let after_learn = after_body.encode();
        assert_eq!(
            word(&after_learn.body, SPAWN_SKILL_POINTS_OFFSET),
            0.0_f32.to_bits()
        );
        assert_eq!(word(&after_learn.body, SPAWN_STAT_MASK_OFFSET), 0);
    }

    #[tokio::test]
    async fn xp_deltas_follow_baselines_without_double_leveling() {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: vec![Uuid::new_v4()],
                teams: vec![0],
                mode: "5v5_bots_solo".into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world.use_solo_mid_lane().unwrap();
        room.world.entities.set_level(0, 2);
        room.world.entities.set_xp(0, 0.18);
        room.seats[0].control_world = true;
        let (tx, mut rx) = mpsc::channel(8);
        room.seats[0].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
        let target = |m: &Message| word(&m.body, 0) == 1500;
        let first = [
            Event::Progression(ProgressionEvent::XpGain {
                id: 1,
                amount: 1.8,
                reward: halcyon_sim::RewardSource::Bounty,
            }),
            Event::Progression(ProgressionEvent::Level { id: 1, level: 2 }),
        ];
        room.replicate(&first);
        let Delivery::Private(out) = rx.try_recv().unwrap() else {
            panic!()
        };
        let declared = out
            .iter()
            .find(|m| m.is(crate::Opcode::HeroSpawn) && word(&m.body, 8) == 1500)
            .unwrap();
        assert_eq!(word(&declared.body, SPAWN_LEVEL_OFFSET), 2f32.to_bits());
        assert_eq!(
            word(&declared.body, SPAWN_SKILL_POINTS_OFFSET),
            1f32.to_bits()
        );
        assert_eq!(word(&declared.body, SPAWN_XP_OFFSET), 0.18f32.to_bits());
        assert_eq!(
            word(&declared.body, SPAWN_XP_REQUIRED_OFFSET),
            84f32.to_bits()
        );
        assert_eq!(word(&declared.body, SPAWN_STAT_MASK_OFFSET), 0);
        assert!(!out.iter().any(|m| matches!(
            m.opcode,
            crate::wire_opcode::ModifyActorResource
                | crate::wire_opcode::LevelUp
                | crate::wire_opcode::ModifyActorAttribute
        ) && target(m)));

        room.world.entities.set_level(0, 3);
        room.replicate(&[
            Event::Progression(ProgressionEvent::XpGain {
                id: 1,
                amount: 90.,
                reward: halcyon_sim::RewardSource::Bounty,
            }),
            Event::Progression(ProgressionEvent::Level { id: 1, level: 3 }),
        ]);
        let Delivery::Private(out) = rx.try_recv().unwrap() else {
            panic!()
        };
        let relevant: Vec<_> = out
            .into_iter()
            .filter(|m| {
                matches!(
                    m.opcode,
                    crate::wire_opcode::ModifyActorResource
                        | crate::wire_opcode::LevelUp
                        | crate::wire_opcode::ModifyActorAttribute
                ) && target(m)
            })
            .collect();
        assert_eq!(
            relevant.iter().map(|m| m.opcode).collect::<Vec<_>>(),
            [
                crate::wire_opcode::ModifyActorResource,
                crate::wire_opcode::LevelUp,
                crate::wire_opcode::ModifyActorAttribute
            ]
        );
        assert_eq!(word(&relevant[0].body, 4), 90f32.to_bits());
        assert_eq!(relevant[0].body[8], 8);
        assert_eq!(word(&relevant[1].body, 4), 1);
        assert_eq!(word(&relevant[2].body, 4), u32::MAX);
        assert_eq!(word(&relevant[2].body, 8), 100f32.to_bits());
        assert_eq!(relevant[2].body[12..], [39, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn slumbering_husk_follow_up_impact_keeps_wire_client_hp_and_fortified_synced() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(47, 10, data).unwrap();
        world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Sanfeng", data).unwrap();
        world.select_hero(5, "Ringo", data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        world.tick = halcyon_sim::SOVEREIGNS_5V5_PREP_TICKS;
        for seat in 0..10 {
            world.entities[seat].bot = false;
        }
        world.entities.set_gold(0, 20_000);
        world.entities.set_gold(5, 20_000);
        world
            .purchase(world.entities[0].id, halcyon_sim::BasicItem::SlumberingHusk)
            .unwrap();
        for _ in 0..3 {
            world
                .purchase(world.entities[5].id, halcyon_sim::BasicItem::Sorrowblade)
                .unwrap();
        }
        world.entities.set_max_hp(0, 500.0);
        world.entities.set_hp(0, 500.0);
        world
            .entities
            .set_position(0, halcyon_sim::Position { x: 0.0, y: 0.0 });
        world
            .entities
            .set_position(5, halcyon_sim::Position { x: 2.0, y: 0.0 });
        world.step();

        let sf_id = world.entities[0].id;
        let enemy_id = world.entities[5].id;
        world
            .command(enemy_id, halcyon_sim::Command::Attack(sf_id))
            .unwrap();
        for _ in 0..20 {
            world.step();
            if world.entities.shield_state(0).fortified_health > 50.0 {
                break;
            }
        }
        let _ = world.command(enemy_id, halcyon_sim::Command::Stop);
        let hp_before = world.entities.hp(0);
        let fort_before = world.entities.shield_state(0).fortified_health;
        assert!(fort_before > 100.0);

        // Seed a wire client mirror from the authoritative 0x03F3 snapshot.
        let mut spawn = HeroSpawnBody::new(446, 0, u32::from(wire_id(sf_id)), 1, 17);
        spawn.hp = hp_before;
        set_spawn(&world, &mut spawn, world.entities.view(0));
        let mut mirror = super::super::mirror::ClientActorMirror::default();
        mirror.observe_declaration(&spawn.encode(), world.tick, true);

        // Apply 200 true damage and stream the exact shield-prepare + 0x041E messages.
        let mut shields_map =
            std::collections::HashMap::from([(sf_id, world.entities.shield_state(0))]);
        let events = world.apply_true_damage(sf_id, 200.0);
        let mut out = Vec::new();
        for ev in &events {
            super::super::messages::prepare_shield_impact(&mut out, &mut shields_map, ev, |_| true);
            append_combat(&mut out, &world, ev, |_| true);
        }
        mirror.observe_batch_with_world(&out, world.tick, &world);

        let client = mirror.get(sf_id).expect("mirror tracks Sanfeng");
        assert!(
            (client.last_known_hp - world.entities.hp(0)).abs() < 1e-3,
            "client HP {} drifted from server HP {} after Slumbering Husk 0x041E",
            client.last_known_hp,
            world.entities.hp(0)
        );
        assert!(
            (shields_map[&sf_id].fortified_health
                - world.entities.shield_state(0).fortified_health)
                .abs()
                < 1e-3,
            "replicated fortified {} drifted from server fortified {} after Slumbering Husk 0x041E",
            shields_map[&sf_id].fortified_health,
            world.entities.shield_state(0).fortified_health
        );
        // A second 200-damage hit exercises the client's post-hit fortified
        // balance directly: any drift in hp_shields shows up immediately in HP.
        let events_2 = world.apply_true_damage(sf_id, 200.0);
        let mut out_2 = Vec::new();
        for ev in &events_2 {
            super::super::messages::prepare_shield_impact(&mut out_2, &mut shields_map, ev, |_| {
                true
            });
            append_combat(&mut out_2, &world, ev, |_| true);
        }
        mirror.observe_batch_with_world(&out_2, world.tick, &world);
        let client = mirror.get(sf_id).expect("mirror tracks Sanfeng");
        assert!(
            (client.last_known_hp - world.entities.hp(0)).abs() < 1e-3,
            "client HP {} drifted from server HP {} after second Slumbering Husk 0x041E",
            client.last_known_hp,
            world.entities.hp(0)
        );
        assert!(
            (shields_map[&sf_id].fortified_health
                - world.entities.shield_state(0).fortified_health)
                .abs()
                < 1e-3,
            "replicated fortified {} drifted from server fortified {} after second hit",
            shields_map[&sf_id].fortified_health,
            world.entities.shield_state(0).fortified_health
        );
    }
}

#[cfg(test)]
mod dead_bloodrage_tests {
    use super::*;

    #[tokio::test]
    async fn dead_rona_bloodrage_goes_once_to_registered_allies_only() {
        use crate::{Peer, RoomPhase, Rooms};
        use halcyon_types::{MatchHost, Reservation};
        use tokio::sync::{mpsc, watch};
        use uuid::Uuid;

        let data = halcyon_data::GameData::builtin();
        let rooms = Rooms::new(
            "127.0.0.1".parse().unwrap(),
            "127.0.0.1".into(),
            1,
            Some(std::sync::Arc::clone(data)),
        );
        let match_id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id,
                players: (0..6).map(|_| Uuid::new_v4()).collect(),
                teams: vec![0, 1, 0, 1, 0, 1],
                talent_levels: vec![],
                mode: "blitz_3v3".into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(match_id).unwrap();
        let mut room = shared.lock().unwrap();
        room.phase(RoomPhase::Running);
        room.world.select_hero(0, "Hero016", data).unwrap();
        let source = room.world.entities[0].id;
        let wire_source = u32::from(wire_id(source));
        let declaration =
            super::super::messages::spawn(room.world.entities.view(0), &room.picks, Some(data));
        let mut body = HeroSpawnBody::read_unpadded_or_padded(&declaration.body).unwrap();
        body.slot = 16;
        let declaration = body.encode();
        let mut receivers = Vec::new();
        for (seat, registered, should_receive) in [
            (0, true, true),
            (2, true, true),
            (1, true, true),
            (4, false, false),
        ] {
            let (tx, rx) = mpsc::channel(128);
            room.seats[seat].peers[1] = Some(Peer {
                wire_buffs: room.wire_buff_instances.clone(),
                generation: 1,
                tx,
                stalled: watch::channel(false).0,
            });
            if registered {
                room.scene_views[seat].declarations(std::slice::from_ref(&declaration));
                assert!(room.scene_views[seat].knows(source));
            }
            assert_eq!(
                room.world.entities[seat].team == room.world.entities[0].team,
                seat != 1
            );
            receivers.push((seat, should_receive, rx));
        }

        let death = room.world.apply_true_damage(source, f32::MAX);
        room.replicate(&death);
        assert_eq!(room.world.entities.hp(0), 0.0);
        for (_, _, rx) in &mut receivers {
            while rx.try_recv().is_ok() {}
        }
        room.replicate(&[ProgressionEvent::Bloodrage {
            id: source,
            delta: -1.2,
        }
        .into()]);
        for (seat, should_receive, mut rx) in receivers {
            let updates: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(|delivery| delivery.into_records())
                .filter_map(|message| ResourceChange::read(&message))
                .filter(|resource| {
                    resource.actor == wire_source
                        && resource.resource() == ActorResource::SecondaryResource
                })
                .collect();
            assert_eq!(updates.len(), usize::from(should_receive), "seat {seat}");
            if let Some(change) = updates.first() {
                assert_eq!(
                    (change.value, change.set_mode, change.flags),
                    (-1.2, 0, [1, 0])
                );
            }
        }
    }

    #[test]
    fn varya_arc_hit_emits_energy_delta_in_blitz_only() {
        let event = Event::HeroAbility(halcyon_sim::HeroAbilityEvent::VaryaArcHit {
            source: 1,
            target: 2,
            energy: 165.0,
            barrier: 0.0,
            charges: 0,
        });

        let mut blitz = World::new(7, 6);
        blitz.use_six_human_roster().unwrap();
        blitz.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        blitz.use_blitz().unwrap();
        let mut out = Vec::new();
        assert!(append(&blitz, &mut out, &event, |_| false));
        assert!(out.is_empty());
        assert!(append(&blitz, &mut out, &event, |id| id == 1));
        assert_eq!(out.len(), 1);
        let change = ResourceChange::read(&out[0]).unwrap();
        assert_eq!(change.actor, u32::from(wire_id(1)));
        assert_eq!(change.resource(), ActorResource::Energy);
        assert_eq!(change.value, 165.0);
        assert_eq!(change.set_mode, 0);
        assert_eq!(change.flags, [1, 0]);

        let mut aral = World::new(7, 6);
        aral.use_six_human_roster().unwrap();
        aral.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        aral.use_aral_lane().unwrap();
        let mut aral_out = Vec::new();
        assert!(!append(&aral, &mut aral_out, &event, |_| true));
        assert!(aral_out.is_empty());

        let mut rise = World::new(7, 10);
        rise.use_sovereigns_rise_5v5(None).unwrap();
        let mut rise_out = Vec::new();
        assert!(!append(&rise, &mut rise_out, &event, |_| true));
        assert!(rise_out.is_empty());
    }
}
