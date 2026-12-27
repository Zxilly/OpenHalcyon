//! Synchronous damage pipeline. Each call resolves one contact, including
//! any child impacts, before proceeding to another actor or component.
use super::{AttackDamage, ImpactSpan, defeat::Lethal};
use crate::{
    Command, DamageOrigin, DamagePresentation, DamageSchool, Event, ImpactEffect, Kind, Room,
};
use halcyon_data::EntityTemplate;

/// An attack after the producer's scaled armor or shield calculation.
/// Keep the original operand for mechanics that sample before amplification.
#[derive(Clone, Copy)]
pub(crate) struct Contact {
    pub src: u32,
    pub team: u8,
    pub target_idx: usize,
    pub amount: f32,
    pub school: DamageSchool,
    pub effect: ImpactEffect,
    pub origin: DamageOrigin,
    pub(super) critical: bool,
    pub(super) npc_source_kind: Option<Kind>,
    pub(super) basic_projectile_release_tick: Option<u64>,
    pub(super) nominal: Option<f32>,
    pub shot: Option<crate::combat::shot::Part>,
    pub(super) on_contact: Option<super::OnContact>,
    pub tether_share: bool,
}

enum Gate {
    Ignore,
    StructureProtection,
    Admit,
}

/// The amounts remain distinct for shield-only hits and overkill. A rule
/// observes this snapshot even when an earlier responder healed the actor.
#[derive(Clone, Copy)]
pub(crate) struct Receipt {
    pub contact: Contact,
    pub projectile: Option<crate::ProjectileId>,
    pub target: u32,
    pub kind: Kind,
    pub victim_team: u8,
    pub presentation: DamagePresentation,
    pub hp_loss: f32,
    pub hp_after: f32,
    /// Flat weapon power before this contact can grant Breaking Point.
    pub(super) source_bonus_weapon: f32,
    pub(super) after_crystal: bool,
    pub(super) outer_tower: bool,
    pub(super) turret_shot: bool,
}

impl crate::combat::shot::Weapon {
    /// ARAL 02 #14542..49 and 04 #91474..89. The bonus consumed the
    /// last HP. Publish the paired weapon and its on-hit state before
    /// the one death, without starting a second lethal resolution.
    fn finish_lethal(self, room: &mut Room<'_>, bonus: &Receipt, events: &mut Vec<Event>) {
        let mut hit = *bonus;
        hit.contact.amount = self.damage;
        hit.contact.critical = self.critical;
        hit.contact.nominal = None;
        hit.contact.origin = if self.primary {
            DamageOrigin::BasicAttack
        } else {
            DamageOrigin::AttackBonus
        };
        hit.contact.effect = ImpactEffect::Standard;
        hit.contact.school = DamageSchool::Weapon;
        hit.contact.shot = Some(crate::combat::shot::Part::Weapon {
            opening_hp: bonus.hp_loss,
        });
        hit.publish_committed(room, events);
    }
}

enum Landed {
    /// A fully blocked component can activate an item without an impact.
    Silent,
    /// A native hero displays and scores a shielded hit, without HP loss.
    Shield,
    Health,
}

impl Contact {
    /// 04 #98956..64. The opening Foesplitter weapon still carries its
    /// attack item rules, but Shroud tests it as a spell before the crystal.
    pub(crate) fn is_spell_contact(&self, room: &Room<'_>) -> bool {
        self.origin == DamageOrigin::Ability
            || (self.origin == DamageOrigin::BasicAttack
                && self.effect == ImpactEffect::FoesplitterWeapon
                && room.is_aral_lane())
    }

    /// A queued projectile retains the kind of a removed shooter.
    pub(crate) fn source_index_and_kind(&self, room: &Room<'_>) -> (Option<usize>, Option<Kind>) {
        let index = room.index(self.src);
        let kind = self
            .npc_source_kind
            .or_else(|| index.map(|i| room.entities[i].kind));
        (index, kind)
    }

    pub(super) fn new(
        src: u32,
        team: u8,
        target_idx: usize,
        amount: f32,
        origin: DamageOrigin,
        attack: AttackDamage,
    ) -> Self {
        Self {
            src,
            team,
            target_idx,
            amount,
            origin,
            school: attack.school,
            effect: attack.effect,
            critical: attack.critical,
            npc_source_kind: attack.npc_source_kind,
            basic_projectile_release_tick: attack.basic_projectile_release_tick,
            nominal: attack.nominal,
            shot: attack.shot,
            on_contact: attack.on_contact,
            tether_share: false,
        }
    }

    fn gate(self, room: &Room<'_>) -> Gate {
        let i = self.target_idx;
        let target = &room.entities[i];
        let empty_contact = self.amount == 0.
            && self.origin == DamageOrigin::Ability
            && room.empty_spell_contact(self.effect, self.school);
        if room.entities.hp(i) <= 0.
            || (self.amount <= 0. && !empty_contact)
            || room.is_5v5_resetting(target.id)
        {
            return Gate::Ignore;
        }
        // Airborne and queued impacts can still reach an attached Idris.
        if target.kind == Kind::Hero
            && room
                .entities
                .hero_kit(i)
                .and_then(|kit| kit.shimmer_strike)
                .is_some_and(|state| state.attached())
        {
            return Gate::Ignore;
        }
        // A passed ballot or a shattered crystal already fixed the outcome.
        if target.kind == Kind::Crystal && room.pending_aral_winner().is_some() {
            return Gate::Ignore;
        }
        if room.structure_protected(target) {
            Gate::StructureProtection
        } else {
            Gate::Admit
        }
    }
}

impl Receipt {
    /// The other component exhausted the minion's HP. Keep the attack's
    /// projectile and remaining shield state. Never spend or score HP twice.
    pub(crate) fn finish_component(
        mut self,
        room: &mut Room<'_>,
        attack: AttackDamage,
        amount: f32,
        events: &mut Vec<Event>,
    ) {
        self.contact = Contact::new(
            self.contact.src,
            self.contact.team,
            self.contact.target_idx,
            amount,
            DamageOrigin::Ability,
            attack,
        );
        self.publish_committed(room, events);
    }

    fn publish_committed(mut self, room: &mut Room<'_>, events: &mut Vec<Event>) {
        self.hp_loss = 0.;
        let p = &mut self.presentation;
        p.unclamped_hp_damage = self.contact.amount;
        p.absorbed = 0.;
        p.shield_before = p.shield_after;
        p.critical = self.contact.critical;
        p.school = self.contact.school;
        p.origin = self.contact.origin;
        p.basic_projectile_release_tick = self.contact.basic_projectile_release_tick;
        let mut span = ImpactSpan::new(events);
        span.record(&self, None);
        // A committed crystal can leech at Glaive's new Bloodsong rate.
        // Zero HP loss excludes damage, aggro and death reactions.
        room.after_impact(&self, &mut span);
        crate::items::hits::finish_component(room, &self, &mut span);
    }

    /// Use the admitted operand on a fully shielded hit. Subtracting two
    /// large barrier balances can lose low bits on small components.
    pub(crate) fn damage_before_hp_cap(&self) -> f32 {
        let p = self.presentation;
        if p.absorbed > 0. && p.unclamped_hp_damage == 0. {
            self.contact.amount
        } else {
            p.absorbed + p.unclamped_hp_damage
        }
    }

    /// ARAL 00 #88295..88399 limits base vamp to Alpha's one opening
    /// HP under a barrier. In 04 #77580..83 both halves of the shot use
    /// the same opening HP, even when the bonus consumes the last point.
    pub(crate) fn vampirism_base(&self) -> f32 {
        let opening = match self.contact.shot {
            Some(crate::combat::shot::Part::Weapon { opening_hp }) => opening_hp,
            Some(crate::combat::shot::Part::Strike(contact)) => contact.opening_hp,
            _ => self.hp_after + self.hp_loss,
        };
        self.damage_before_hp_cap().min(opening)
    }

    fn landed(&self, room: &Room<'_>) -> Landed {
        if self.hp_loss > 0. {
            Landed::Health
        } else if self.presentation.absorbed > 0.
            && self.kind == Kind::Hero
            && (room.is_aral_lane() || room.is_5v5_enabled())
        {
            Landed::Shield
        } else {
            Landed::Silent
        }
    }

    pub(super) fn shared_lane(&self, room: &Room<'_>) -> bool {
        let target = &room.entities[self.contact.target_idx];
        self.kind == Kind::Minion
            && self.contact.team < 2
            && self.contact.team != self.victim_team
            && target.owner.is_none()
            && EntityTemplate::from_raw(target.type_id).is_some_and(|template| {
                (room.is_aral_lane() && template.is_aral_lane_minion())
                    || (room.is_5v5_enabled() && template.is_solo_lane_minion())
            })
    }
}

impl Room<'_> {
    /// Only hurt_* callers pass through Stormguard. Reflection and map
    /// damage call apply_damage directly and cannot recurse through it.
    pub(super) fn hurt_with_origin<'e>(
        &mut self,
        mut spec: Contact,
        events: &'e mut Vec<Event>,
    ) -> ImpactSpan<'e> {
        if matches!(spec.school, DamageSchool::Crystal)
            && spec.src != self.entities[spec.target_idx].id
        {
            let mult =
                self.hero_5v5_crystal_multiplier(spec.src, self.entities[spec.target_idx].kind);
            spec.amount *= mult;
        }
        let (applied, reflection) = self.stormguard_reflection(spec.target_idx, spec.amount);
        let idx = spec.target_idx;
        spec.amount = applied;
        let mut span = self.apply_damage_with_origin(spec, events);
        if let Some(reflected) = reflection {
            self.reflect_stormguard(idx, reflected, span.tail());
        }
        span
    }

    pub(super) fn apply_damage_with_origin<'e>(
        &mut self,
        mut contact: Contact,
        events: &'e mut Vec<Event>,
    ) -> ImpactSpan<'e> {
        let mut span = ImpactSpan::new(events);
        let mitigation = match contact.gate(self) {
            Gate::Ignore => return span,
            Gate::StructureProtection => {
                if self.is_aral_lane() {
                    // #76936..39. A contact can grant a burn and wound
                    // even when the tower refuses every point of damage.
                    crate::items::hits::protected_structure(self, &contact, &mut span);
                    self.feedback_effect(
                        contact.target_idx,
                        crate::FeedbackEffect::StructureProtection,
                        span.tail(),
                    );
                }
                None
            }
            Gate::Admit => {
                span.admitted = true;
                if contact.origin == DamageOrigin::BasicAttack
                    && contact.school == DamageSchool::Weapon
                    && self.entities[contact.target_idx].kind == Kind::Minion
                    && self.is_aral_lane()
                    && self.hero_kit_enabled()
                    && let Some(caster) = self.index(contact.src)
                    && self.entities[caster].type_id == EntityTemplate::Blackfeather.as_raw()
                {
                    let weapon = crate::combat::shot::Weapon {
                        damage: contact.amount,
                        critical: contact.critical,
                        primary: true,
                        released_at: contact.basic_projectile_release_tick,
                    };
                    let opening_hp = self.entities.hp(contact.target_idx);
                    span.begin_component();
                    if crate::heroes::kits::open_heartthrob(
                        &mut crate::heroes::engine::HeroKitContext::new(self, span.tail(), caster),
                        contact.target_idx,
                        weapon,
                    ) && contact.shot.is_none()
                    {
                        // #17728 uses 74.532852 HP before #17724, not
                        // the 59.987396 left when the weapon lands.
                        contact.shot = Some(crate::combat::shot::Part::Weapon { opening_hp });
                    }
                    // A lethal bonus already published its committed weapon.
                    if self.entities.hp(contact.target_idx) <= 0. {
                        return span;
                    }
                }
                self.before_protection(&contact, &mut span);
                self.mitigate(contact, &mut span)
            }
        };
        self.after_protection(&contact, &mut span);
        if let Some(mitigated) = mitigation {
            let hit = mitigated.receipt(self);
            self.resolve_landed(&hit, &mut span);
        } else {
            span.tail()
                .extend(self.interrupt_aral_respawn_speed(&contact, false));
            crate::items::hits::blocked(self, &contact, &mut span);
            self.after_equipment(&contact, None, &mut span);
        }
        span
    }

    fn resolve_landed(&mut self, hit: &Receipt, span: &mut ImpactSpan<'_>) {
        let Contact {
            src,
            target_idx: i,
            team,
            ..
        } = hit.contact;
        let landed = hit.landed(self);
        let order = self.entities.order(i);
        let displayed = !matches!(landed, Landed::Silent);
        let interruption = self.interrupt_aral_respawn_speed(&hit.contact, displayed);
        if displayed {
            let gift = self.before_impact(hit, span);
            hit.score(self);
            span.record(hit, interruption);
            if hit.kind == Kind::Hero
                && self.impact_damage(hit.presentation, hit.hp_loss) > 0.
                && let Some(lockout) = self.river_hit(hit.target)
            {
                span.before(lockout);
            }
            self.entities.set_hp_accounted(
                i,
                hit.hp_after,
                crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
            );
            self.restore_gift(hit, gift, span);
            self.after_impact(hit, span);
            // A confirmed hit advances the tower even if the barrier paid
            // the full operand. Silent and blocked contacts never get here.
            if hit.turret_shot && hit.kind == Kind::Hero && team != hit.victim_team {
                self.amplify_turret(src, span);
            }
        } else {
            span.tail().extend(interruption);
        }
        if matches!(landed, Landed::Health) {
            self.respond_to_attack(hit);
            if hit.kind == Kind::Armory {
                let delay = if hit.hp_after == 0. {
                    crate::ecs::rules::REBUILD
                } else {
                    crate::ecs::rules::REGENERATE
                };
                self.entities.set_respawn(i, self.state.tick + delay);
            }
            self.restore_arcane_renewal(i, hit.hp_loss, span.tail());
        }
        crate::items::hits::landed(self, hit, span);
        self.after_equipment(&hit.contact, Some(hit), span);
        if matches!(landed, Landed::Health) {
            self.on_5v5_damage(src, hit.target, span.tail());
        }
        if self.detonate_alpha(i, src, span.tail()) || !matches!(landed, Landed::Health) {
            return;
        }
        if self.entities.hp(i) > 0. {
            if hit.kind == Kind::Neutral && team < 2 && order == Command::Stop {
                self.entities.set_order(i, Command::Attack(src));
                if hit.contact.origin == DamageOrigin::BasicAttack {
                    self.try_treant_root(i, src);
                }
            }
            return;
        }
        // A child proc can kill a survivor of the parent contact. Only
        // the component that reduced HP to zero may settle this death.
        if hit.hp_after == 0. && span.strike.is_some() {
            debug_assert!(span.lethal.is_none());
            span.lethal = Some(Box::new(*hit));
            return;
        }
        self.settle_lethal(hit, span);
    }

    pub(super) fn settle_lethal(&mut self, hit: &Receipt, span: &mut ImpactSpan<'_>) {
        if let Some(lethal) = Lethal::from_hit(self, hit, span) {
            if hit.kind == Kind::Minion
                && let Some(crate::combat::shot::Part::Bonus(weapon)) = hit.contact.shot
            {
                weapon.finish_lethal(self, hit, span.tail());
            }
            let defeat = self.defeat(lethal, span);
            self.reward(defeat, span);
        }
    }
}
