//! One read-only plan drives previews, command admission and release.
//! Only an accepted plan can modify an order, spend resources or arm items.
use super::{AbilitySlot, Cast, CastTarget, Rules, Skill, apply_linear_cdr, skill};
use crate::ecs::rules::Layout;
use crate::heroes::engine::{HeroKitContext, HeroSlot, ResourceKind, ValidatedKitCast};
use crate::items::passives::{CastTrigger, on_ability_cast};
use crate::{CombatEvent, Command, Event, HeroAbilityEvent, Room};
use halcyon_data::EntityTemplate as Hero;

mod aim;
mod cancel;
mod cooldown;
mod legacy;
#[cfg(test)]
mod tests;

use aim::AimPolicy;
pub use cancel::CancelledWindup;
use cancel::NativeCancel;
pub(crate) use cooldown::{CooldownClock, EffectCooldown};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DebitAt {
    Start,
    Release,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CooldownAt {
    Start,
    Release,
    ChargeEnd,
    /// The primary owns the timer. A successful follow-up, a timeout or
    /// death determines when the full cooldown begins.
    RecastEnd,
    /// A successful release locks the button until the effect ends.
    EffectEnd,
    ControllerEnd,
}

/// The cost is in the hero's resource units. The cooldown is the full
/// duration, even if its clock starts when a later controller finishes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CastPreview {
    pub slot: AbilitySlot,
    pub target: CastTarget,
    pub rank: u8,
    pub release_tick: u64,
    pub cost: f32,
    pub debit_at: DebitAt,
    pub cooldown_seconds: f32,
    pub cooldown_ticks: u64,
    pub cooldown_at: CooldownAt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Legacy(Skill),
    Kit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartCue {
    Standard,
    VaryaSpear,
    VaryaStorm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetLock {
    Recheck,
    TrackActor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Start,
    Release,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct KitCheck {
    phase: Phase,
    policy: CastPolicy,
}

impl KitCheck {
    pub(crate) fn windup(self, startup: impl FnOnce() -> f32) -> u64 {
        match self.phase {
            Phase::Start => self.policy.windup.ticks(startup),
            Phase::Release => 0,
        }
    }

    pub(crate) fn prepaid(self) -> bool {
        self.phase == Phase::Release && self.policy.debit == DebitAt::Start
    }

    pub(crate) fn cooldown(self) -> CooldownAt {
        self.policy.cooldown
    }

    pub(crate) fn clock(self) -> CooldownClock {
        self.policy.clock
    }

    pub(crate) fn aim_radius(self, room: &Room<'_>, i: usize) -> Option<f32> {
        self.policy.aim.radius(room, i)
    }

    fn tracks_actor(self) -> bool {
        self.phase == Phase::Release && self.policy.lock == TargetLock::TrackActor
    }

    fn range_leeway(self) -> f32 {
        match self.phase {
            Phase::Start => 0.,
            Phase::Release => 1.5,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Windup {
    Catalog,
    Fixed(f32),
    Ticks(u64),
    EarlyRelease(f32),
}

impl Windup {
    fn ticks(self, startup: impl FnOnce() -> f32) -> u64 {
        let seconds = match self {
            Self::Catalog => startup(),
            Self::Fixed(seconds) => seconds,
            Self::Ticks(ticks) => return ticks,
            Self::EarlyRelease(lead) => startup() - lead,
        };
        crate::heroes::engine::seconds_to_ticks(seconds)
    }
}

#[derive(Clone, Copy, Debug)]
struct CastPolicy {
    route: Route,
    windup: Windup,
    debit: DebitAt,
    cooldown: CooldownAt,
    clock: CooldownClock,
    start_cue: StartCue,
    lock: TargetLock,
    aim: AimPolicy,
    native_cancel: NativeCancel,
}

// Only variants add checkpoint data. Regular casts retain the original
// hero_kit_rank layout. A recast window expiring mid-windup must never
// turn a free recast into a new, paid cast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub(super) struct KitVariant {
    action: HeroSlot,
    recast_stage: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    marked_target: Option<u32>,
}

impl ValidatedKitCast {
    fn variant(&self, slot: AbilitySlot) -> Option<KitVariant> {
        (self.recast_stage.is_some() || self.action != HeroSlot::primary(slot)).then_some(
            KitVariant {
                action: self.action,
                recast_stage: self.recast_stage,
                marked_target: self.marked_target,
            },
        )
    }
}

enum Prepared {
    Legacy(Skill, usize, Rules),
    Kit(ValidatedKitCast),
}

// Merciless Pursuit and Stormguard apply to the moving caster. Only
// Blast Tremor has pre/post cast locks in Catherine's ability data.
fn mobile_self_buff(hero: u16, slot: AbilitySlot) -> bool {
    hero == Hero::Catherine.as_raw() && matches!(slot, AbilitySlot::A | AbilitySlot::B)
}

struct CastPlan {
    policy: CastPolicy,
    preview: CastPreview,
    prepared: Prepared,
}

impl Room<'_> {
    pub(super) fn modeled_skill(&self, hero: u16, slot: AbilitySlot) -> Option<Skill> {
        // Outside ARAL replay lock (5v5/Blitz/SoloSide or builtin-only HeroKit worlds),
        // every hero runs directly through unified HeroKit execution.
        let in_modern_mode = matches!(
            self.layout,
            Layout::Blitz { .. } | Layout::SoloMid { .. } | Layout::HalcyonFold { .. }
        );
        let builtin_kit_only = self.abilities.pursuit.is_none() && self.abilities.ringo_a.is_none();
        if self.hero_kit_enabled() && (in_modern_mode || builtin_kit_only) {
            return None;
        }
        skill(hero, slot).filter(|s| match s {
            // ARAL uses the catalog windups and tracked projectile controllers.
            Skill::Achilles | Skill::Twirl | Skill::Hellfire => {
                !self.is_aral_lane() || !self.hero_kit_enabled()
            }
            Skill::SuperKick => {
                matches!(self.layout, Layout::Aral { .. }) && self.abilities.super_kick.is_some()
            }
            Skill::Strike => !self.hero_kit_enabled(),
            Skill::Verse => self.abilities.verse.is_some(),
            Skill::Skedaddle => self.abilities.skedaddle.is_some(),
            Skill::WinterSpire => self.abilities.winter_spire.is_some(),
            Skill::Bulwark => self.abilities.bulwark.is_some(),
            Skill::Stormguard => self.abilities.stormguard.is_some(),
            Skill::BlastTremor => self.abilities.tremor.is_some(),
            Skill::WolfMaw => self.abilities.flail.is_some(),
            Skill::IronMandate => self.abilities.leap.is_some(),
            Skill::Pursuit => self.abilities.pursuit.is_some(),
            Skill::Overwhelm => self.abilities.overwhelm.is_some(),
            Skill::ChillWinds => self.abilities.chill_winds.is_some(),
            _ => true,
        })
    }

    fn cast_policy(&self, hero: u16, slot: AbilitySlot) -> CastPolicy {
        use AbilitySlot::{A, B, C};
        let aral = self.is_aral_lane();
        let template = Hero::from_raw(hero);
        let route = self
            .modeled_skill(hero, slot)
            .map_or(Route::Kit, Route::Legacy);
        let mut policy = CastPolicy {
            route,
            clock: CooldownClock::for_route(route, template, slot, aral),
            windup: Windup::Catalog,
            debit: DebitAt::Release,
            cooldown: CooldownAt::Release,
            start_cue: StartCue::Standard,
            lock: TargetLock::Recheck,
            aim: AimPolicy::for_slot(template, slot, aral),
            native_cancel: NativeCancel::for_slot(template, slot),
        };
        match policy.route {
            Route::Legacy(Skill::Verse) => {
                policy.debit = DebitAt::Start;
                policy.cooldown = CooldownAt::Start;
            }
            Route::Legacy(Skill::Sigil) if self.abilities.sigil.is_some() => {
                policy.cooldown = CooldownAt::ControllerEnd;
                if aral {
                    policy.debit = DebitAt::Start;
                }
            }
            Route::Legacy(_) => {}
            Route::Kit => match (template, slot) {
                // ARAL 00 #34267..34276 and #5282..5290 pay before the warnings or windup.
                (Some(Hero::Varya), C) => {
                    policy.debit = DebitAt::Start;
                    policy.cooldown = CooldownAt::EffectEnd;
                    policy.start_cue = StartCue::VaryaStorm;
                }
                (Some(Hero::Idris), A) => policy.cooldown = CooldownAt::EffectEnd,
                // ff8a37e1 #6132..6182: Gythian Wall pays and plays before
                // the windup. The guard and sweep still resolve on release.
                (Some(Hero::Lance), B) if aral => policy.debit = DebitAt::Start,
                (Some(Hero::Varya), A) if aral => {
                    policy.debit = DebitAt::Start;
                    policy.start_cue = StartCue::VaryaSpear;
                    // ARAL 00 #5282..5398 releases one 10 Hz frame before animation 965 finishes.
                    policy.windup = Windup::EarlyRelease(0.1);
                }
                // 08 #5927..31, #19253..58 and #21160..64 pay and play
                // together, before the cone resolves or the card launches.
                (Some(Hero::Gwen), A | C) if aral => {
                    policy.debit = DebitAt::Start;
                    if slot == C {
                        // The two card launches follow 0416 by 0.50/0.41 s.
                        policy.windup = Windup::EarlyRelease(0.1);
                    }
                }
                (Some(Hero::Ringo), A | B) if aral => {
                    policy.debit = DebitAt::Start;
                    // Most observed A launches are within 0..0.1 s. Use a
                    // single 20 Hz step. B has no separate launch phase.
                    policy.windup = Windup::Ticks(u64::from(slot == A));
                }
                // ARAL 04 #24524..27 and #95771..95999. A locked target
                // can be over 21 units away when the projectile launches.
                (Some(Hero::Ringo), C) if aral => {
                    policy.debit = DebitAt::Start;
                    policy.lock = TargetLock::TrackActor;
                    // Nine 0415 to 040D intervals across ARAL 02/04, 1.73..1.94 s.
                    policy.windup = Windup::Fixed(1.8);
                }
                // ARAL 06 #4571 and #5066, 00 #8393. The projectile or
                // dash owns the delay between the play and the hit.
                (Some(Hero::Magnus), _) | (Some(Hero::Alpha | Hero::Karas), B) if aral => {
                    policy.windup = Windup::Fixed(0.);
                }
                // ARAL 00/07: all fourteen final Arc Recursion landings
                // send the full B duration. 02 #17612 does so at C2 release.
                (Some(Hero::Varya), B) | (Some(Hero::Inara), C) => {
                    policy.cooldown = CooldownAt::RecastEnd;
                }
                // 8033dd36 emits 0428 on release, timeout or death.
                (Some(Hero::Ylva | Hero::Amael), A) => policy.cooldown = CooldownAt::ChargeEnd,
                // Shimmer Strike (ARAL 00 #25558) and Forward Barrage.
                (Some(Hero::Idris), C) | (Some(Hero::Skye), A) => {
                    policy.cooldown = CooldownAt::ControllerEnd;
                }
                // ARAL 00 #9953..9955: Imperial Sigil pays energy and plays
                // before the windup so a walking Lyra stops between 041D and 0416.
                (Some(Hero::Lyra), A) => {
                    policy.cooldown = CooldownAt::ControllerEnd;
                    if aral {
                        policy.debit = DebitAt::Start;
                    }
                }
                // ARAL 00 #38577..38584 (Lyra C) and ARAL 01 #33535..33588 (Reim C):
                // both pay, stop an active walk, and play immediately on cast start;
                // their kits own the post-play portal and warning spawn delays.
                (Some(Hero::Lyra | Hero::Reim), C) if aral => {
                    policy.debit = DebitAt::Start;
                    policy.windup = Windup::Fixed(0.);
                }
                _ => {}
            },
        }
        // c65272bb pays all 36 Inara, Tony and Baron casts right before their
        // play, which starts the windup. A later cancel keeps that debit, as it
        // does for the other prepaid casts.
        if self.is_5v5_enabled()
            && matches!(policy.route, Route::Kit)
            && crate::heroes::kits::kit_spec(hero)
                .is_some_and(|kit| kit.resource == ResourceKind::Energy)
            // These play on release, so they pay there too. Paying earlier lets
            // a client at full energy clamp the regeneration in between.
            && !matches!(
                (template, slot),
                (Some(Hero::Lorelai), _) | (Some(Hero::Lyra), A | C)
            )
        {
            policy.debit = DebitAt::Start;
        }
        policy
    }

    fn actor_cast_policy(&self, i: usize, slot: AbilitySlot) -> CastPolicy {
        let hero = self.entities[i].type_id;
        let mut policy = self.cast_policy(hero, slot);
        if hero == Hero::Idris.as_raw()
            && slot == AbilitySlot::A
            && self.idris_unlocked_paths_index(i).0
        {
            policy.cooldown = CooldownAt::Release;
        }
        policy
    }

    /// Whether the effect handles cooldown presentation without a release
    /// 0428. Tony's three punch overrides in Solo Rise (c65272bb #12465..74,
    /// #16967..76) still start the server timer on the initial cast.
    pub fn cooldown_follows_effect(&self, index: usize, slot: AbilitySlot) -> bool {
        self.actor_cast_policy(index, slot).cooldown == CooldownAt::EffectEnd
            || (slot == AbilitySlot::A
                && self.entities[index].type_id == Hero::Tony.as_raw()
                && self.is_solo_rise())
    }

    #[cfg(test)]
    pub(crate) fn kit_castable(
        &self,
        i: usize,
        slot: AbilitySlot,
        target: CastTarget,
    ) -> Result<ValidatedKitCast, &'static str> {
        let policy = self.actor_cast_policy(i, slot);
        self.validate_kit_cast(
            i,
            slot,
            target,
            KitCheck {
                phase: Phase::Start,
                policy,
            },
        )
    }

    pub fn effective_cast_range(&self, actor: u32, slot: AbilitySlot) -> Option<f32> {
        let i = self.index(actor)?;
        self.range_for_policy(i, slot, self.cast_policy(self.entities[i].type_id, slot))
    }

    fn range_for_policy(&self, i: usize, slot: AbilitySlot, policy: CastPolicy) -> Option<f32> {
        match policy.route {
            Route::Legacy(skill) => {
                let rank = usize::from(self.entities.ability_ranks(i)[slot.idx()].checked_sub(1)?);
                Some(self.legacy_rules(i, slot, skill, rank).range)
            }
            Route::Kit if self.hero_kit_enabled() => {
                self.kit_range_with_radius(i, slot, policy.aim.radius(self, i))
            }
            Route::Kit => None,
        }
    }

    /// Return the active button stage and remaining seconds from the
    /// controller that owns the window. A native sigil spends its charge
    /// faster on hero exposure and loses its button on the caster's death.
    pub fn actor_ability_recast_stage(&self, actor: u32, slot: AbilitySlot) -> Option<(u8, f32)> {
        let i = self.index(actor)?;
        let (stage, until) =
            if self.modeled_skill(self.entities[i].type_id, slot) == Some(Skill::Sigil) {
                let (_, _, until) = self.active_sigil_area(actor)?;
                (1, until)
            } else {
                let kit = self.entities.hero_kit(i)?;
                let idx = slot.idx();
                (kit.step_stage[idx], kit.recast_until[idx])
            };
        if stage == 0 || until <= self.tick {
            return None;
        }
        let remaining = if until == u64::MAX {
            -1.0
        } else {
            (until - self.tick) as f32 / crate::TICK_HZ as f32
        };
        Some((stage, remaining))
    }

    /// Evaluate the same actor, command, target and cost gates as a human command.
    /// No recall is interrupted and no start cue or item grant is queued.
    pub fn preview_cast(
        &self,
        actor: u32,
        slot: AbilitySlot,
        target: CastTarget,
    ) -> Result<CastPreview, &'static str> {
        let i = self.command_actor(actor)?;
        self.preview_cast_index(i, slot, target)
    }

    fn preview_cast_index(
        &self,
        i: usize,
        slot: AbilitySlot,
        target: CastTarget,
    ) -> Result<CastPreview, &'static str> {
        self.validate_order(i, Command::Cast { slot, target })?;
        self.plan_cast(i, slot, target, None)
            .map(|plan| plan.preview)
    }

    pub(crate) fn can_cast(&self, i: usize, slot: AbilitySlot, target: CastTarget) -> bool {
        self.preview_cast_index(i, slot, target).is_ok()
    }

    fn plan_cast(
        &self,
        i: usize,
        slot: AbilitySlot,
        target: CastTarget,
        pending: Option<Cast>,
    ) -> Result<CastPlan, &'static str> {
        if pending.is_none() && self.entities.cast(i).is_some() {
            return Err("cast in progress");
        }
        if matches!(target, CastTarget::Point(p) if !p.x.is_finite() || !p.y.is_finite()) {
            return Err("invalid cast target");
        }
        let policy = self.actor_cast_policy(i, slot);
        if pending.is_some_and(|cast| cast.hero_kit_rank.is_some() != (policy.route == Route::Kit))
        {
            return Err("cast route changed");
        }
        let (rank, cost, windup, cooldown_seconds, cooldown_ticks, prepared) = match policy.route {
            Route::Legacy(skill) => {
                let prepaid = pending.is_some() && policy.debit == DebitAt::Start;
                let (rank, rules) = self.legacy_castable(i, slot, target, skill, prepaid)?;
                let cooldown = self.legacy_cooldown_seconds(i, policy.cooldown, rules);
                (
                    (rank + 1) as u8,
                    rules.cost,
                    rules.windup,
                    cooldown,
                    policy.clock.ticks(cooldown),
                    Prepared::Legacy(skill, rank, rules),
                )
            }
            Route::Kit => {
                let phase = if pending.is_some() {
                    Phase::Release
                } else {
                    Phase::Start
                };
                let kit = self.validate_kit_cast(i, slot, target, KitCheck { phase, policy })?;
                if pending.is_some_and(|c| c.variant != kit.variant(slot)) {
                    return Err("cast variant changed");
                }
                (
                    kit.rank,
                    kit.cost,
                    kit.windup_ticks,
                    kit.cooldown_seconds,
                    kit.cooldown_ticks,
                    Prepared::Kit(kit),
                )
            }
        };
        let preview = CastPreview {
            slot,
            target,
            rank,
            release_tick: pending.map_or(self.tick + windup, |c| c.release),
            cost,
            debit_at: policy.debit,
            cooldown_seconds,
            cooldown_ticks,
            cooldown_at: policy.cooldown,
        };
        Ok(CastPlan {
            policy,
            preview,
            prepared,
        })
    }

    /// A movement order can trigger an already open move button. Keep its
    /// original event sequence and run the same gates and controller as a
    /// button press, including the interval between consecutive dashes.
    pub(crate) fn commit_move_recast(
        &mut self,
        i: usize,
        slot: AbilitySlot,
        target: CastTarget,
        events: &mut Vec<Event>,
    ) -> Result<(), &'static str> {
        self.validate_order(i, Command::Cast { slot, target })?;
        let plan = self.plan_cast(i, slot, target, None)?;
        let Prepared::Kit(cast) = plan.prepared else {
            return Err("no move recast");
        };
        if cast.recast_stage.is_none() || plan.preview.release_tick != self.tick {
            return Err("no ready move recast");
        }
        self.kit_commit_cast(cast, events)
    }

    pub(crate) fn begin_cast(
        &mut self,
        i: usize,
        slot: AbilitySlot,
        target: CastTarget,
        aim_height: Option<f32>,
    ) -> Result<(), &'static str> {
        let plan = self.plan_cast(i, slot, target, None)?;
        self.interrupt_recall_from_command(i);
        self.accept_cast(i, plan, aim_height);
        Ok(())
    }

    fn accept_cast(&mut self, i: usize, plan: CastPlan, aim_height: Option<f32>) {
        let CastPlan {
            policy,
            preview,
            prepared,
        } = plan;
        let slot = preview.slot;
        let source = self.entities[i].id;
        let hero = self.entities[i].type_id;
        let tick = self.tick;
        let CastPreview {
            target,
            release_tick,
            cost,
            ..
        } = preview;
        let windup = release_tick - tick;
        let kit = match &prepared {
            Prepared::Kit(kit) => Some(kit),
            Prepared::Legacy(..) => None,
        };
        let secondary_debit = if policy.debit == DebitAt::Start {
            let resource = kit.map_or(ResourceKind::Energy, |kit| kit.spec.resource);
            self.debit_cast_resource(i, resource, cost)
        } else {
            None
        };
        match policy.start_cue {
            StartCue::VaryaStorm => self
                .state
                .pending_item_events
                .push(HeroAbilityEvent::VaryaStormStarted { source, cost }.into()),
            StartCue::Standard | StartCue::VaryaSpear => {}
        }
        // Standard Blitz Ringo resumes an existing basic on Achilles Shot's target.
        let keep_attack = kit.is_some()
            && hero == Hero::Ringo.as_raw()
            && slot == AbilitySlot::A
            && matches!(
                (self.entities.order(i), target),
                (Command::Attack(ordered), CastTarget::Entity(aimed)) if ordered == aimed
            )
            && self
                .blitz_state()
                .is_some_and(|blitz| blitz.variant == crate::maps::blitz::BlitzVariant::Standard);
        let keep_walk = mobile_self_buff(hero, slot)
            && matches!(
                self.entities.order(i),
                Command::MoveTo(_) | Command::Attack(_)
            );
        if !keep_attack
            && !keep_walk
            && !kit.is_some_and(|kit| kit.ability.castable_during_movement)
        {
            self.entities.set_order(i, Command::Stop);
        }
        self.entities.combat_clock_mut(i).interrupt_attack();
        let status = self.entities.status_mut(i);
        status.channel = 0;
        status.channel_until = 0;
        if kit.is_none() {
            crate::items::actives::cancel_teleport_channel(&mut self.entities, i);
        }
        if policy.cooldown == CooldownAt::Start {
            self.entities.cooldown_mut(i)[slot.idx()] = tick + preview.cooldown_ticks;
            on_ability_cast(self, i, CastTrigger::Committed);
        }
        let verse = if let Prepared::Legacy(Skill::Verse, rank, _) = prepared {
            let fortified = self
                .abilities
                .verse
                .as_ref()
                .expect("validated Verse")
                .fortified[rank];
            Some(crate::heroes::native::verse::Channel {
                rank,
                fortified: fortified.min(self.entities.hp(i)),
            })
        } else {
            None
        };
        // The ten seconds include windup. Taking an interrupted cast drops
        // its deadline even when no cancellation event is produced.
        let storm_until = (policy.start_cue == StartCue::VaryaStorm)
            .then(|| self.state.pending_event_tick() + 10 * crate::TICK_HZ);
        *self.entities.cast_mut(i) = Some(Cast {
            slot,
            storm_until,
            target,
            release: release_tick,
            verse,
            hero_kit_rank: kit.map(|kit| kit.rank),
            startup_slow: kit.and_then(|kit| kit.startup_slow),
            variant: kit.and_then(|kit| kit.variant(slot)),
        });
        let selector_override = if slot == AbilitySlot::C && hero == Hero::Viola.as_raw() {
            self.viola_song_selector(source)
        } else {
            None
        };
        let energy_spent =
            if policy.debit == DebitAt::Start && policy.start_cue == StartCue::Standard {
                kit.and_then(|kit| kit.energy_spent).or_else(|| {
                    matches!(prepared, Prepared::Legacy(skill, ..) if skill != Skill::Chakram)
                        .then_some(cost)
                        .filter(|&amount| amount > 0.)
                })
            } else {
                None
            };
        self.state.pending_item_events.push(
            CombatEvent::CastStarted {
                source,
                slot,
                selector_override,
                target,
                windup_ticks: windup,
                aim_height,
                energy_spent,
            }
            .into(),
        );
        if let Some(change) = secondary_debit {
            self.state.pending_item_events.push(change.into());
        }
        on_ability_cast(self, i, CastTrigger::Accepted);
        if policy.start_cue == StartCue::VaryaSpear {
            self.state.pending_item_events.push(
                HeroAbilityEvent::VaryaSpearStarted {
                    source,
                    target,
                    cost,
                }
                .into(),
            );
        }
        if verse.is_some() {
            self.entities.sync_shield_state(i, tick);
        }
        if let Some(start) = kit.and_then(|kit| kit.ability.on_start) {
            let mut events = Vec::new();
            start(&mut HeroKitContext::new(self, &mut events, i), preview);
            self.state.pending_item_events.extend(events);
        }
    }

    /// Checkpoints may run after command acceptance but before the first
    /// tick delivers the start cue to the wire projector.
    pub fn pending_cast_energy(&self, actor: u32) -> f32 {
        self.state
            .pending_item_events
            .iter()
            .filter_map(|event| match *event {
                Event::Combat(CombatEvent::CastStarted {
                    source,
                    energy_spent: Some(cost),
                    ..
                })
                | Event::HeroAbility(
                    HeroAbilityEvent::VaryaStormStarted { source, cost }
                    | HeroAbilityEvent::VaryaSpearStarted { source, cost, .. },
                ) if source == actor => Some(cost),
                _ => None,
            })
            .sum()
    }

    pub(crate) fn advance_cast(&mut self, i: usize, events: &mut Vec<Event>) {
        let start = events.len();
        self.release_cast(i, events);
        let cast_events = &mut events[start..];
        self.track_cast_arc(i, cast_events);
        self.hold_aral_pushes(cast_events);
        if let Some(cast) = cast_events
            .iter()
            .position(|e| matches!(e, Event::Combat(CombatEvent::Cast { .. })))
        {
            let (cast, effects) = cast_events[cast..].split_first_mut().expect("cast event");
            if let Event::Combat(CombatEvent::Cast {
                source,
                slot,
                projectiles,
                ..
            }) = cast
            {
                projectiles.extend(effects.iter().filter_map(|event| match *event {
                    Event::Combat(CombatEvent::AbilityProjectile {
                        projectile,
                        source: owner,
                        slot: ability,
                        target,
                    }) if (owner, ability) == (*source, *slot) => Some(crate::CastProjectile {
                        id: projectile,
                        target,
                    }),
                    _ => None,
                }));
            }
        }
    }

    fn release_cast(&mut self, i: usize, events: &mut Vec<Event>) {
        let Some(c) = self.entities.cast(i).filter(|c| self.tick >= c.release) else {
            return;
        };
        self.entities.take_cast(i, self.state.tick);
        if self.try_release_cast(i, c, events).is_err() {
            events.push(self.cancellation(i, c.slot));
        } else if mobile_self_buff(self.entities[i].type_id, c.slot) {
            // The normal cast loop walks only while a windup remains. An
            // instant buff has already released, so take this tick's step here.
            match self.entities.order(i) {
                Command::MoveTo(goal) => self.walk(i, goal, events),
                Command::Attack(id) => {
                    // Pursuit itself changes melee reach. Recheck it before
                    // following a moving target, and never chase through fog.
                    if let Some(j) = self.index(id)
                        && self.entities.hp(j) > 0.
                        && self.visible_index(self.entities[i].team, j)
                        && !self.is_untargetable(j)
                        && self.attack_requires_chase(i, j)
                    {
                        self.walk(i, self.entities.position(j), events);
                    }
                }
                _ => {}
            }
        }
    }

    fn try_release_cast(
        &mut self,
        i: usize,
        c: Cast,
        events: &mut Vec<Event>,
    ) -> Result<(), &'static str> {
        self.validate_order(
            i,
            Command::Cast {
                slot: c.slot,
                target: c.target,
            },
        )?;
        let source = self.entities[i].id;
        let released = |energy_spent| {
            Event::Combat(CombatEvent::CastReleased {
                source,
                slot: c.slot,
                target: c.target,
                energy_spent,
            })
        };
        // The Verse channel owns both its original rank and its already-paid cooldown.
        if let Some(channel) = c.verse {
            events.push(released(None));
            self.release_verse(i, channel.rank, events);
            return Ok(());
        }
        let plan = self.plan_cast(i, c.slot, c.target, Some(c))?;
        let cast = Event::Combat(CombatEvent::Cast {
            projectiles: Vec::new(),
            source,
            slot: c.slot,
            target: c.target,
        });
        match plan.prepared {
            Prepared::Kit(validated) => {
                let energy = validated.energy_spent;
                // Publish success only after the bound callback succeeds. Keep
                // the historical event order for projectile and wire consumers.
                let start = events.len();
                self.kit_commit_cast(validated, events)?;
                if plan.policy.cooldown == CooldownAt::EffectEnd {
                    self.entities.hero_kit_or_insert(i).effect_cooldown =
                        Some(match c.storm_until {
                            Some(until) => EffectCooldown::Storm { until },
                            None => EffectCooldown::Shroudstep,
                        });
                }
                events.extend([released(energy), cast]);
                events[start..].rotate_right(2);
                on_ability_cast(self, i, CastTrigger::Committed);
            }
            Prepared::Legacy(Skill::Sigil, _, _) if c.target == CastTarget::SelfCast => {
                events.push(released(None));
                self.detonate_sigil(i, events);
            }
            Prepared::Legacy(skill, rank, rule) => {
                self.commit_legacy(i, c.slot, skill, plan.preview, events);
                on_ability_cast(self, i, CastTrigger::Committed);
                let energy = (plan.preview.debit_at != DebitAt::Start
                    && skill != Skill::Chakram
                    && rule.cost > 0.)
                    .then_some(rule.cost);
                events.extend([released(energy), cast]);
                self.execute_legacy(i, c, skill, rank, rule, events);
            }
        }
        Ok(())
    }
}
