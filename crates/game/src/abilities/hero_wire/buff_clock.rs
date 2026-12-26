//! Simulation expiry and the timer already advertised to clients can
//! diverge. A suppressed refresh still changes reconnect state. Once the
//! advertised timer elapses, no duration or stack delta can revive it.
use super::{
    AbilityWireState, ActiveSimBuffWire, BuffDefinition, Message, TICK_HZ, TargetedDelivery,
    is_vision_reveal_buff, packets, seconds_to_ticks, wire_id,
};
use halcyon_protocol::{BuffExtras, BuffPrefix};

/// What a second grant to the same target from the same source means.
/// The order of the grant within the tick is independent of its identity.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reapply {
    Independent,
    /// A checkpoint keeps the first visible grant and extends it.
    Refresh,
    /// One gameplay slot. Each pulse supersedes the last client instance.
    Replace,
}

impl Reapply {
    // f24, f2c and f2e describe retirement of one handle. They do not
    // encode whether two grants share a gameplay slot or a wire instance.
    pub(super) fn for_definition(def: BuffDefinition) -> Self {
        use BuffDefinition::*;
        match def {
            // 02 #17472..18701. All 95 Inara grants have different instances.
            // Tony can retrigger on the rounded simulation deadline while
            // the previous unquantized cooldown is still live on the client.
            // Malene can consume and replace her attack in fog while a
            // viewer still holds the previous grant for the same sim slot.
            // Fan the Flames sends a fresh burn ID without cancelling the old one.
            InaraCSpeedBoost
            | TonyPerkBarrierControl
            | MaleneLightEmpAttack
            | MaleneDarkEmpAttack
            | SkaarfBurn => Self::Replace,
            SpeedDecayingUsingBuffVar
            | AralOnSpawnPlatform
            | SpawnStageMidMatchSpeedBoost
            | SpawnStageMatchStartShoppingDelay
            | SpawnStageMatchStartSpeedBoost
            | RevealToBestowersTeam
            | RiverCombatLockout
            | RiverBonus
            | IdrisABarrierLockout
            | LanceCircleStrafing
            | SkyeLockedOnSkye
            | SkyeLockedOnTarget
            | SkyeCircleStrafing
            | SkyeJumpJetsPending => Self::Refresh,
            _ => Self::Independent,
        }
    }

    /// c65272bb: only compact 61/66 attack pulses share a timer.
    /// Longer reveals and permanent vision remain independent.
    pub(crate) fn observed(
        prefix: BuffPrefix,
        extras: Option<BuffExtras>,
        solo_rise: bool,
    ) -> Self {
        match BuffDefinition::from_raw(prefix.definition) {
            // Native Echo also emits a separate zero-stack visual.
            Some(BuffDefinition::VoxResonance) if extras.is_none() => Self::Replace,
            // Rise interrupts the latest pulse. ARAL contacts still cancel
            // the first grant of the respawn sequence.
            Some(BuffDefinition::SpawnStageMidMatchSpeedBoost) if solo_rise => Self::Replace,
            Some(BuffDefinition::Revealed | BuffDefinition::GloballyVisible)
                if extras.is_none()
                    && prefix.source == prefix.target
                    && prefix.duration_bits == halcyon_sim::ATTACK_REVEAL_DURATION_BITS =>
            {
                Self::Refresh
            }
            Some(def) => Self::for_definition(def),
            None => Self::Independent,
        }
    }
}

impl AbilityWireState {
    /// A fortified pool alone does not imply a Husk grant. Only restore
    /// the defense marker the live publisher registered for this caster.
    pub(crate) fn resume_fortification(
        &self,
        tick: u64,
        buff: &halcyon_sim::ActiveSimBuff,
    ) -> Option<Message> {
        let active = self.sim_buffs.get(&(buff.target, buff.instance))?;
        if active.source_wire != u32::from(wire_id(buff.source))
            || active.definition == BuffDefinition::ItemSlumberingHuskFortifiedHealth
        {
            return None;
        }
        packets::apply_buff(
            active.target_wire,
            active.source_wire,
            active.wire_instance,
            active.definition,
            active.timer.remaining(tick)?,
        )
    }

    /// The scene is built from simulation slots before native frames are
    /// appended. Both feeds must address the same live client grant.
    /// Compare the resolved definition: Inara's C is a generic speed boost
    /// on Rise and a dedicated rally pulse on ARAL.
    pub(crate) fn resume_instance(
        &self,
        tick: u64,
        buff: &mut halcyon_sim::ActiveSimBuff,
        definition: BuffDefinition,
    ) -> BuffDefinition {
        if let Some(active) = self.sim_buffs.get(&(buff.target, buff.instance))
            && active.wire_instance != buff.instance
            // The generic EmpowerAttacks snapshot lacks the original form.
            // A refresh can retain that attack even after Malene shifts.
            && (definition == active.definition
                || (buff.kind == halcyon_sim::SimBuffKind::EmpowerAttacks
                    && matches!(active.definition, BuffDefinition::MaleneLightEmpAttack | BuffDefinition::MaleneDarkEmpAttack)))
            && active.source_wire == u32::from(wire_id(buff.source))
            && !active.timer.elapsed(tick)
        {
            buff.instance = active.wire_instance;
            return active.definition;
        }
        definition
    }
}

const RENEW_WINDOW: f32 = 0.6;
const MIN_EXTENSION: f32 = 1.;
const MIN_RENEW_INTERVAL: u64 = 2 * TICK_HZ;
const FLUSH_WINDOW: f32 = 0.25;
const MIN_FLUSH_GAP: f32 = 0.25;
const MIN_FLUSH_INTERVAL: u64 = TICK_HZ;
const LARGE_CUT: f32 = 2.;

/// The same ledger owns expiry, refresh, removal and resume for all
/// paths. Only the position of the initial declaration differs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum GrantAt {
    Contact,
    Shield,
    Status,
    /// An area that samples positions after movement.
    Pulse,
}

impl GrantAt {
    pub(super) fn aral(buff: halcyon_sim::ActiveSimBuff) -> Self {
        use halcyon_sim::SimBuffKind;
        match buff.kind {
            // 00 #19620..24 and #30112..17. These marks precede
            // detonation damage and the last debit of the field.
            SimBuffKind::LyraSigilSpeedBoost if buff.instance != 0 => Self::Contact,
            // 02 #27484. The mark follows true sight and precedes the backstep.
            SimBuffKind::LanceGuard | SimBuffKind::InaraBanishMark => Self::Contact,
            // 02 #7810..16. All slows precede the talent's first heal.
            SimBuffKind::InaraDanceSlow => Self::Contact,
            // 02 #17618..20 follow the 0403 and its cast anchor.
            SimBuffKind::InaraRallySpeed => Self::Pulse,
            SimBuffKind::AmaelPowerPoseDamage | SimBuffKind::AmaelPowerReady => Self::Contact,
            kind if super::lance::guard_effect(kind) || super::ardan_vanguard::effect(kind) => {
                Self::Shield
            }
            _ => Self::Status,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Timer {
    expires: Option<u64>,
    advertised_at: u64,
    advertised_seconds: f32,
}

fn deadline(now: u64, seconds: f32) -> Option<u64> {
    (seconds.is_finite() && seconds > 0.).then(|| now.saturating_add(seconds_to_ticks(seconds)))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    Quiet,
    Duration(f32),
    Declare(f32),
    Ended,
}

impl Timer {
    pub(super) fn new(tick: u64, runtime: f32, advertised: f32) -> Self {
        Self {
            expires: deadline(tick, runtime),
            advertised_at: tick,
            advertised_seconds: advertised,
        }
    }

    pub(super) fn expires(self) -> Option<u64> {
        self.expires
    }

    pub(super) fn elapsed(self, tick: u64) -> bool {
        self.expires.is_some_and(|end| tick >= end)
    }

    pub(super) fn remaining(self, tick: u64) -> Option<f32> {
        match self.expires {
            Some(end) if tick >= end => None,
            Some(end) => Some((end - tick) as f32 / TICK_HZ as f32),
            None => Some(-1.),
        }
    }

    fn change(&mut self, tick: u64, duration: Option<f32>, stacks_changed: bool) -> Change {
        if let Some(seconds) = duration {
            self.expires = deadline(tick, seconds);
        }
        let Some(remaining) = self.remaining(tick) else {
            return Change::Ended;
        };
        let elapsed_ticks = tick.saturating_sub(self.advertised_at);
        let left = self.advertised_seconds - elapsed_ticks as f32 / TICK_HZ as f32;
        if self.advertised_seconds > 0. && left <= 0. && (duration.is_some() || stacks_changed) {
            return Change::Declare(duration.unwrap_or(remaining));
        }
        let Some(seconds) = duration else {
            return Change::Quiet;
        };
        // #266. A frequent top-up while the client has plenty of time
        // updates the simulation deadline only. Cuts are independent.
        let delta = seconds - left.max(0.);
        if (left <= RENEW_WINDOW && delta >= MIN_EXTENSION && elapsed_ticks >= MIN_RENEW_INTERVAL)
            || delta <= -LARGE_CUT
        {
            Change::Duration(seconds)
        } else {
            Change::Quiet
        }
    }
}

impl ActiveSimBuffWire {
    /// A suppressed top-up can leave the simulation running after the
    /// advertised duration. A later cleanse has no client handle to cancel.
    pub(super) fn ended_locally(&self, tick: u64) -> bool {
        let flags = self.definition.native_flags();
        // Skaarf's zero is an internal marker for a visual burn, not a
        // stack mutation sent to the client.
        if self.last_sent_stacks == 0
            && self.definition != BuffDefinition::SkaarfBurn
            && flags.ends_on_zero_stacks()
        {
            return true;
        }
        // Repeated sight pulses extend the first handle independently
        // of duration messages, just as in flush_due.
        !is_vision_reveal_buff(self.definition)
            && flags.client_expires_on_timeout()
            && !packets::requires_cancel_on_timeout(self.definition)
            && self.timer.advertised_seconds > 0.
            && tick.saturating_sub(self.timer.advertised_at) as f32 / TICK_HZ as f32
                >= self.timer.advertised_seconds
    }

    /// A quiet #266 top-up may be the last event before the client's timer ends.
    pub(super) fn flush_due(
        &mut self,
        target: u32,
        tick: u64,
    ) -> Option<(TargetedDelivery, Vec<Message>)> {
        if self.timer.expires.is_none()
            || self.timer.advertised_seconds <= 0.
            || is_vision_reveal_buff(self.definition)
            || super::alpha::is_overload(self.definition)
            || self.definition == BuffDefinition::SkaarfBurn
        {
            return None;
        }
        let elapsed = tick.saturating_sub(self.timer.advertised_at);
        let left = self.timer.advertised_seconds - elapsed as f32 / TICK_HZ as f32;
        let remaining = self.timer.remaining(tick)?;
        if elapsed >= MIN_FLUSH_INTERVAL
            && left > 0.
            && left <= FLUSH_WINDOW
            && remaining - left >= MIN_FLUSH_GAP
        {
            let message =
                packets::update_buff_duration(self.target_wire, self.wire_instance, remaining)?;
            self.timer = Timer::new(tick, remaining, remaining);
            return Some((
                TargetedDelivery::VisibleTo {
                    source: target,
                    target: None,
                },
                vec![message],
            ));
        }
        None
    }

    /// Renew just the effect. No new cost, ability override, speed
    /// adjustment or attack animation belongs to a replacement timer.
    pub(super) fn update(
        &mut self,
        target: u32,
        tick: u64,
        duration: Option<f32>,
        stacks: Option<u32>,
        aral: bool,
    ) -> Option<(TargetedDelivery, Vec<Message>)> {
        let changed = stacks.filter(|n| *n != self.last_sent_stacks);
        let change = self.timer.change(tick, duration, changed.is_some());
        // ARAL wolf bites renew BLEED_DURATION on the existing 557 handle.
        // Native 0443 (0xc048bc) carries only the count. Pair it with 0441
        // (0xc04628) even when this top-up falls outside the renewal window.
        let change = match (change, duration) {
            (Change::Quiet, Some(seconds))
                if aral
                    && self.definition == BuffDefinition::FortressBleeding
                    && changed.is_some_and(|n| n > self.last_sent_stacks) =>
            {
                Change::Duration(seconds)
            }
            _ => change,
        };
        let mut batch = Vec::new();
        let mut source = None;
        let mut count = changed;
        match change {
            Change::Ended => return None,
            Change::Quiet => {}
            _ if is_vision_reveal_buff(self.definition) && changed.is_none() => return None,
            Change::Duration(seconds) => {
                batch.push(packets::update_buff_duration(
                    self.target_wire,
                    self.wire_instance,
                    seconds,
                )?);
                self.timer = Timer::new(tick, seconds, seconds);
            }
            Change::Declare(seconds) => {
                let grant = packets::buff_prefix(
                    self.target_wire,
                    self.source_wire,
                    self.wire_instance,
                    self.definition,
                    seconds,
                );
                let (message, restore) =
                    packets::initial_grant(grant, changed.unwrap_or(self.last_sent_stacks), aral)?;
                batch.push(message);
                self.timer = Timer::new(tick, seconds, grant.duration());
                if self.source_wire != self.target_wire {
                    source = Some(self.source_wire.checked_sub(u32::from(wire_id(0)))?);
                }
                count = restore;
            }
        }
        if let Some(count) = count {
            batch.push(packets::update_buff_stack(
                self.target_wire,
                self.wire_instance,
                count,
            )?);
        }
        if let Some(n) = changed {
            self.last_sent_stacks = n;
        }
        (!batch.is_empty()).then_some((
            TargetedDelivery::VisibleTo {
                source: target,
                target: source,
            },
            batch,
        ))
    }
}
