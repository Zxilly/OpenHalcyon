//! Attribute changes owned by a visible timed grant. A receiver that
//! joins late sees the value in force. Removal undoes that exact value
//! even if the caster has upgraded the ability or changed equipment.
use super::{
    AbilityWireState, ActiveSimBuffWire, BuffDefinition, Message, NativeItemStat, SimBuffKind,
    World, packets, sim_buff_to_wire, wire_id,
};
use crate::abilities::cooldowns::SHARED_ATTACK_KEY;
use halcyon_sim::{ActiveSimBuff, Event, HeroAbilityEvent};

pub(super) fn strike_grant(buff: &ActiveSimBuff) -> bool {
    buff.source == buff.target
        && matches!(
            buff.kind,
            SimBuffKind::RonaSecondHitAvailable | SimBuffKind::RonaAttackFasterAfterSecondB
        )
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Attribute {
    source: u32,
    stat: NativeItemStat,
    per_stack: f32,
    stacks: u32,
}

impl Attribute {
    pub(super) fn attack_speed(amount: f32) -> Self {
        Self {
            source: u32::MAX,
            stat: NativeItemStat::AttackSpeed,
            per_stack: amount,
            stacks: 1,
        }
    }

    /// ARAL 04 #5371/6053: the attribute belongs to the buff instance,
    /// unlike the unbound changes from Twirling Silver and Crimson Fang.
    pub(super) fn granted_attack_speed(
        world: &World,
        actor: u32,
        kind: SimBuffKind,
    ) -> Option<Self> {
        let (buff, amount) = world.active_attack_speed_grant(actor, kind)?;
        Some(Self {
            source: buff.instance,
            ..Self::attack_speed(amount)
        })
    }

    pub(super) fn apply(self, actor: u32) -> Message {
        self.delta(actor, self.stacks as f32)
    }

    pub(super) fn remove(self, actor: u32) -> Message {
        self.delta(actor, -(self.stacks as f32))
    }

    fn delta(self, actor: u32, stacks: f32) -> Message {
        packets::attribute_delta(actor, self.source, self.stat, self.per_stack * stacks)
    }

    /// Incremental messages carry the contribution of the new stacks alone.
    /// Removal reverses the entire value owned by the first instance.
    pub(super) fn set_stacks(&mut self, actor: u32, next: u32) -> Option<Message> {
        let previous = std::mem::replace(&mut self.stacks, next);
        (previous != next).then(|| self.delta(actor, next as f32 - previous as f32))
    }
}

pub(super) fn recovery(actor: u32, seconds: f32) -> Message {
    packets::modify_cooldown(actor, SHARED_ATTACK_KEY, seconds, super::CooldownMode::Set)
}

impl ActiveSimBuffWire {
    /// All 16 instance-bound Foesplitter grants in ARAL 04 expire with
    /// the inverse 041C alone. An early removal still needs CancelBuff.
    pub(super) fn expires_with_attribute(&self) -> bool {
        self.attribute
            .is_some_and(|stat| stat.source == self.wire_instance)
    }

    pub(super) fn undo_attribute(&self, out: &mut Vec<Message>) {
        if let Some(change) = self.attribute {
            out.push(change.remove(self.target_wire));
        }
    }

    /// In ARAL 02 #22773..74, death clears the icon and the server
    /// reverses the delta. There is no explicit cancellation for 381.
    fn ends_on_death(&self) -> bool {
        self.attribute.is_some()
            && matches!(
                self.definition,
                BuffDefinition::RingoTwirlingSilver | BuffDefinition::AlphaCoreOverloadStacksBuff
            )
    }
}

impl super::EmpoweredAaOverride {
    pub(super) fn for_buff(actor: u32, def: BuffDefinition) -> Option<Self> {
        let pairs = super::empowered_aa_override(def)?;
        let mut overlay = Self::mapped(u32::from(wire_id(actor)), pairs);
        overlay.afterburn = def == BuffDefinition::GlaiveAfterburnKnockbackWindUp;
        overlay.clear_on_end = !matches!(
            def,
            BuffDefinition::RonaSecondHitAvailable
                | BuffDefinition::LanceEmpoweredAutoattackAvailable
        );
        if matches!(
            def,
            BuffDefinition::TonyAChargedAttack1
                | BuffDefinition::TonyAChargedAttack2
                | BuffDefinition::TonyAChargedAttack3
        ) {
            overlay.punch_keys = &[1, 2, 3];
        }
        Some(overlay)
    }
}

impl AbilityWireState {
    /// #5018..22 and #5370..72. Each declaration, its overrides or
    /// attribute, and the timer precede the victim's possible death.
    /// The recovery sample immediately precedes its own grant. Do not
    /// attach a timer left over from an earlier contact in this tick.
    pub(super) fn strike_contact(
        &mut self,
        world: &World,
        buff: ActiveSimBuff,
        previous: Option<&Event>,
        at: &mut super::contacts::At<'_, '_>,
    ) {
        if !strike_grant(&buff) {
            return;
        }
        let actor = buff.target;
        let mut batch = Vec::new();
        let speed = Attribute::granted_attack_speed(world, actor, buff.kind);
        self.apply_self_buff(world, buff, buff.instance, speed, &mut batch);
        if batch.is_empty() {
            return;
        }
        if let Some(Event::HeroAbility(HeroAbilityEvent::AttackRecoveryOnGrant {
            source,
            grant,
            seconds,
        })) = previous
            && (*source, *grant) == (actor, buff.kind)
        {
            batch.push(recovery(u32::from(wire_id(actor)), *seconds));
        }
        at.status(actor, actor, batch);
    }

    pub(super) fn grant_attack_override(
        &mut self,
        actor: u32,
        instance: u32,
        def: BuffDefinition,
        out: &mut Vec<Message>,
    ) {
        let Some(overlay) = super::EmpoweredAaOverride::for_buff(actor, def) else {
            return;
        };
        overlay.emit_apply(out);
        self.aa_overrides.insert((actor, instance), overlay);
    }

    /// ARAL 04 #5365..69 and #45373..77. A consumed 578 ends after
    /// Mortal Wound and before SET 0. One cancellation closes its three
    /// basic replacements. A natural timeout remains local to the client.
    pub(super) fn take_consumed_override(&mut self, target: u32, instance: u32) -> Option<Message> {
        let key = (target, instance);
        let active = self.sim_buffs.get(&key)?;
        if active.definition != BuffDefinition::RonaSecondHitAvailable {
            return None;
        }
        let message = packets::end_buff(active.target_wire, active.wire_instance, false)?;
        self.aa_overrides.remove(&(target, active.wire_instance));
        self.sim_buffs.remove(&key);
        Some(message)
    }
    /// The death presentation owns these removals on every stream. Detach
    /// once, before the generic BuffRemoved and Death handlers can cancel
    /// the same grant. No live attribute is carried across a respawn.
    pub(crate) fn take_death_attributes(&mut self, actor: u32, out: &mut Vec<Message>) {
        self.sim_buffs.retain(|&(owner, _), active| {
            if owner == actor && active.ends_on_death() {
                active.undo_attribute(out);
                return false;
            }
            true
        });
    }

    /// Some instant abilities require the grant and stat change in the
    /// same batch as the play. Later status events still drive cleanup.
    pub(in crate::abilities) fn cast_attack_speed(
        &mut self,
        world: &World,
        actor: u32,
        kind: SimBuffKind,
        out: &mut Vec<Message>,
    ) {
        let Some((buff, amount)) = world.active_attack_speed_grant(actor, kind) else {
            return;
        };
        self.apply_self_buff(
            world,
            buff,
            buff.instance,
            Some(Attribute::attack_speed(amount)),
            out,
        );
    }

    pub(super) fn apply_self_buff(
        &mut self,
        world: &World,
        buff: halcyon_sim::ActiveSimBuff,
        wire_instance: u32,
        attribute: Option<Attribute>,
        out: &mut Vec<Message>,
    ) {
        let Some(definition) = sim_buff_to_wire(buff.kind) else {
            return;
        };
        let actor = buff.target;
        let target_wire = u32::from(wire_id(actor));
        let seconds = buff.remaining_seconds;
        let prefix =
            packets::buff_prefix(target_wire, target_wire, wire_instance, definition, seconds);
        let Some(grant) = packets::compact_grant(prefix) else {
            return;
        };
        let entry = ActiveSimBuffWire {
            attribute,
            target_wire,
            source_wire: target_wire,
            wire_instance,
            definition,
            baron_slow_amount: None,
            initial_seconds: seconds,
            timer: super::buff_clock::Timer::new(world.tick, seconds, prefix.duration()),
            last_sent_stacks: buff.stacks,
        };
        if let Some(previous) = self.sim_buffs.insert((actor, buff.instance), entry) {
            previous.undo_attribute(out);
        }
        out.push(grant);
        self.grant_attack_override(actor, wire_instance, definition, out);
        out.extend(attribute.map(|change| change.apply(target_wire)));
    }
}
