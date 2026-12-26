//! Live effect identity, refresh and retirement. Most effects occupy
//! one semantic slot. Independent applications share their gameplay
//! lock but need separate identities in snapshots and on cancellation.
use crate::{ActiveSimBuff, CombatEvent, Event, LifecycleEvent, Room, SimBuffKind};
use halcyon_data::EntityTemplate;

/// Identity controls which grant a delta can address. A client can change
/// duration or stacks in place, but it cannot change the source of a slow.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Identity {
    Slot,
    OwnerBound,
    Instance,
}

/// Who announces a grant? Direct hits may occur several times in a tick.
/// The snapshot can recover a missing grant, never replay a hit.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Application {
    Diff,
    Regrant,
    Wound,
    PerHit,
}

#[derive(Clone, Copy)]
struct Policy {
    identity: Identity,
    application: Application,
}

impl Policy {
    fn for_kind(kind: SimBuffKind, aral: bool) -> Self {
        use Application::*;
        use Identity::*;
        use SimBuffKind as Kind;
        let (identity, application) = match kind {
            Kind::Stun if aral => (Instance, Diff),
            // Each Resonance contact reapplies the mark, as in native Vox.
            // The snapshot still owns just one mark per victim.
            Kind::VoxResonance => (Slot, Regrant),
            // #20418..21 and #20763..65 in ARAL 08 are less than two
            // seconds apart. Each direct application has a compact grant.
            Kind::SawSpinUp
            | Kind::GwenBuckshotSlow
            | Kind::InaraDanceSlow
            | Kind::InaraRallySpeed
                if aral =>
            {
                (Slot, Regrant)
            }
            Kind::MortalWound if aral => (Slot, Wound),
            // Individual 411s can coexist. The hit owns these grants.
            Kind::GlaiveBloodsongStack => (Slot, PerHit),
            // A teammate activating War Treads owns a new sprint. A
            // duration update would keep the first wearer's identity.
            Kind::WarTreadsSpeed
            | Kind::Barrier
            | Kind::Stun
            | Kind::Slow
            | Kind::SkyeBarrageSlow
            | Kind::BaronMortarSlow
            | Kind::LyraHeavySlow
            | Kind::KineticA2Slow
            | Kind::Root
            | Kind::Silence
            | Kind::MortalWound
            | Kind::ArdanVanguardSlow
            | Kind::RingoAchillesSlow
            | Kind::InaraDanceSlow
            | Kind::GwenBuckshotSlow => (OwnerBound, Diff),
            _ => (Slot, Diff),
        };
        Self {
            identity,
            application,
        }
    }

    fn key(self, buff: &ActiveSimBuff) -> Key {
        Key {
            target: buff.target,
            kind: buff.kind,
            instance: (self.identity == Identity::Instance).then_some(buff.instance),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    target: u32,
    kind: SimBuffKind,
    instance: Option<u32>,
}

impl Key {
    fn single(target: u32, kind: SimBuffKind) -> Self {
        Self {
            target,
            kind,
            instance: None,
        }
    }
}

/// Keep the scheduling deadline with the cached grant. Comparing two
/// countdowns loses a refresh when the duration is the same a tick later,
/// and cannot distinguish an early cleanse from a skipped snapshot.
#[derive(Clone, Copy, Debug)]
struct Live {
    buff: ActiveSimBuff,
    until: Option<u64>,
}

impl Live {
    fn at(buff: ActiveSimBuff, tick: u64) -> Self {
        let seconds = buff.remaining_seconds;
        let until = (seconds.is_finite() && seconds > 0.)
            .then(|| tick.saturating_add(crate::heroes::engine::seconds_to_ticks(seconds)));
        Self { buff, until }
    }

    fn refreshed_by(self, next: Self) -> bool {
        match (self.until, next.until) {
            (Some(old), Some(new)) => new > old,
            (None, Some(_)) => true,
            _ => false,
        }
    }
}

#[derive(Default)]
pub(crate) struct Ledger {
    entries: std::collections::BTreeMap<Key, Live>,
}

impl Ledger {
    pub(crate) fn single(&self, target: u32, kind: SimBuffKind) -> Option<ActiveSimBuff> {
        self.entries
            .get(&Key::single(target, kind))
            .map(|entry| entry.buff)
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &ActiveSimBuff> {
        self.entries.values().map(|entry| &entry.buff)
    }

    /// A direct ARAL event has announced its own grant. Reconciliation
    /// may still retire the instance, but must not emit it again.
    pub(crate) fn announced(&mut self, buff: ActiveSimBuff, tick: u64) {
        let key = Policy::for_kind(buff.kind, true).key(&buff);
        self.entries.insert(key, Live::at(buff, tick));
    }

    fn keys_for(&self, target: u32, kind: Option<SimBuffKind>) -> Vec<Key> {
        self.entries
            .keys()
            .copied()
            .filter(|key| key.target == target && kind.is_none_or(|k| k == key.kind))
            .collect()
    }
}

impl Room<'_> {
    pub(crate) fn retire_actor_buffs(&mut self, actor: u32, events: &mut Vec<Event>) {
        for key in self.state.active_buff_cache.keys_for(actor, None) {
            self.remove_buff(key, false, events);
        }
    }

    pub(crate) fn emit_sim_buff_applied(&mut self, buff: ActiveSimBuff, events: &mut Vec<Event>) {
        let policy = Policy::for_kind(buff.kind, self.is_aral_lane());
        if policy.application == Application::Regrant {
            let tick = self.state.tick;
            self.state.active_buff_cache.announced(buff, tick);
            events.push(
                CombatEvent::BuffApplied {
                    buff,
                    projectile: self.impact_projectile,
                }
                .into(),
            );
        } else {
            self.sync_sim_buff(buff, policy, events);
        }
    }

    /// A client cannot renew a grant that has already expired. Replacing
    /// it at that exact tick retires the previous identity first.
    fn sync_sim_buff(&mut self, buff: ActiveSimBuff, policy: Policy, events: &mut Vec<Event>) {
        let key = policy.key(&buff);
        let now = self.state.tick;
        if let Some(previous) = self.state.active_buff_cache.entries.get(&key) {
            let elapsed = previous.until.is_some_and(|end| end <= now);
            let replaced =
                policy.identity == Identity::OwnerBound && previous.buff.source != buff.source;
            if elapsed || replaced {
                // An ownership handoff always closes the previous mark,
                // even when the stronger penalty just reached its end.
                self.remove_buff(key, elapsed && !replaced, events);
            }
        }
        let next = Live::at(buff, now);
        match self.state.active_buff_cache.entries.insert(key, next) {
            Some(prev) => {
                let stacks_changed = prev.buff.stacks != buff.stacks;
                let refreshed = prev.refreshed_by(next);
                if stacks_changed || refreshed {
                    events.push(
                        CombatEvent::BuffUpdated {
                            target: buff.target,
                            instance: buff.instance,
                            remaining_seconds: refreshed.then_some(buff.remaining_seconds),
                            stacks: stacks_changed.then_some(buff.stacks),
                        }
                        .into(),
                    );
                }
            }
            None => {
                events.push(
                    CombatEvent::BuffApplied {
                        buff,
                        projectile: self.impact_projectile,
                    }
                    .into(),
                );
            }
        }
    }

    pub(crate) fn emit_sim_buff_removed(
        &mut self,
        target: u32,
        kind: crate::SimBuffKind,
        timed_out: bool,
        events: &mut Vec<Event>,
    ) {
        let policy = Policy::for_kind(kind, self.is_aral_lane());
        if policy.identity == Identity::Instance {
            for key in self.state.active_buff_cache.keys_for(target, Some(kind)) {
                self.remove_buff(key, timed_out, events);
            }
        } else {
            self.remove_buff(Key::single(target, kind), timed_out, events);
        }
    }

    fn remove_buff(&mut self, key: Key, timed_out: bool, events: &mut Vec<Event>) {
        if let Some(Live { buff: prev, .. }) = self.state.active_buff_cache.entries.remove(&key) {
            let Key { target, kind, .. } = key;
            if Policy::for_kind(kind, self.is_aral_lane()).application == Application::Wound {
                events.push(crate::ItemEvent::MortalWoundExpired { target }.into());
                return;
            }
            events.push(
                CombatEvent::BuffRemoved {
                    target: prev.target,
                    instance: prev.instance,
                    timed_out,
                }
                .into(),
            );
        }
    }

    /// Only the caster of the active pool determines its marker. A Phinn
    /// teammate need not have cast Polite Company.
    pub(super) fn live_hero_fortification(&self, idx: usize) -> Option<ActiveSimBuff> {
        use EntityTemplate as Hero;

        let kit = self.entities.hero_kit(idx)?;
        if kit.fortified_until <= self.tick || kit.fortified_health <= 0. {
            return None;
        }
        let target = self.entities[idx].id;
        let source = kit.fortified_by.unwrap_or(target);
        let caster = self.entities.gameplay_index(source)?;
        let kind = match Hero::from_raw(self.entities[caster].type_id)? {
            Hero::Phinn => SimBuffKind::PhinnPoliteCompanyFortify,
            _ if kit.fortified_by.is_none() => return None,
            // The live publisher resolves these by caster (e.g. Rose
            // Offensive in ARAL 04 #17562) and tracks the resulting grant.
            Hero::Blackfeather
            | Hero::Adagio
            | Hero::Fortress
            | Hero::Kensei
            | Hero::Ozo
            | Hero::Reza
            | Hero::Skaarf
            | Hero::Yates => SimBuffKind::FortifiedHealth,
            // Frostguard is a permanent scene controller (8033dd36 #631).
            // Its pool changes through resource 5, never a second timed 652.
            _ => return None,
        };
        Some(ActiveSimBuff {
            instance: super::world::sim_buff_instance(target, kind),
            target,
            source,
            kind,
            remaining_seconds: (kit.fortified_until - self.tick) as f32 / crate::TICK_HZ as f32,
            stacks: 1,
        })
    }

    pub(crate) fn reconcile_sim_buffs(&mut self, events: &mut Vec<Event>) {
        let dead_sources: std::collections::BTreeSet<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Lifecycle(LifecycleEvent::Death { id, .. }) => Some(*id),
                _ => None,
            })
            .collect();
        let mut current = std::collections::BTreeMap::new();
        let count = self.entities.len();
        for idx in 0..count {
            let actor_id = self.entities[idx].id;
            let tick = self.state.tick;
            if self.entities.status(idx).stun.has_expired_grant(tick) {
                self.entities.status_mut(idx).stun.expire(tick);
            }
            // Finish simultaneous on-hit effects before clearing marks after a death.
            let alive = self.entities.hp(idx) > 0.0;
            if !alive
                && self.entities[idx].type_id == EntityTemplate::Baptiste.as_raw()
                && let Some(kit) = self.entities.hero_kit_mut(idx)
            {
                crate::heroes::kits::baptiste::clear(kit, actor_id, self.state.tick, true, events);
            }
            if !alive
                && self.entities[idx].type_id == EntityTemplate::Saw.as_raw()
                && let Some(kit) = self.entities.hero_kit_mut(idx)
            {
                crate::heroes::engine::spin_up::clear(kit, actor_id, events);
            }
            if (!alive || !dead_sources.is_empty())
                && let Some(kit) = self.entities.hero_kit_mut(idx)
            {
                kit.retain_marks(|mark, state| {
                    crate::heroes::engine::mark_buff(mark).is_none()
                        || (alive && !dead_sources.contains(&state.source_id))
                });
            }
            for buff in self.active_actor_buffs(actor_id) {
                let policy = Policy::for_kind(buff.kind, self.is_aral_lane());
                if policy.application != Application::PerHit {
                    current.insert(policy.key(&buff), (buff, policy));
                }
            }
        }
        let stale: Vec<_> = self
            .state
            .active_buff_cache
            .entries
            .iter()
            .filter(|(k, _)| !current.contains_key(*k))
            .map(|(&k, &prev)| (k, prev))
            .collect();
        for (key, Live { buff: prev, until }) in stale {
            let alive = self
                .index(prev.target)
                .is_some_and(|i| self.entities.hp(i) > 0.);
            let elapsed = until.is_some_and(|end| self.state.tick >= end);
            self.remove_buff(
                key,
                alive && elapsed && !dead_sources.contains(&prev.source),
                events,
            );
        }
        for (buff, policy) in current.into_values() {
            // Direct grants own their presentation. A passive controller
            // change (e.g. Spin Up losing one stack every 0.2 s) updates
            // the snapshot without manufacturing another application.
            if matches!(
                policy.application,
                Application::Wound | Application::Regrant
            ) {
                let tick = self.state.tick;
                self.state.active_buff_cache.announced(buff, tick);
            } else {
                self.sync_sim_buff(buff, policy, events);
            }
        }
    }
}

#[test]
fn blitz_frostguard_keeps_the_pool_without_a_second_controller() {
    let mut world = crate::World::new(42, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.use_blitz().unwrap();
    world.enable_builtin_hero_kits();
    world
        .select_hero(0, "Reim", halcyon_data::GameData::builtin())
        .unwrap();
    let source = world.entities[0].id;
    for amount in [50., 100.] {
        let tick = world.tick;
        let kit = world.entities.hero_kit_or_insert(0);
        kit.fortified_by = Some(source);
        kit.fortified_health = amount;
        kit.fortified_until = tick + crate::TICK_HZ;
        world.entities.sync_shield_state(0, tick);
        assert!(world.live_hero_fortification(0).is_none());
        assert_eq!(world.entities.hero_kit(0).unwrap().fortified_health, amount);
    }
}
