//! Responses to an admitted hit. Take pre-impact samples once, publish
//! the impact, then let effects that depend on HP loss resolve in order.
use super::{Contact, ImpactSpan, Receipt, Rule};
use crate::ecs::events::ImpactTrigger;
use crate::heroes::engine::{HeroKitContext, marks};
use crate::{Kind, Room};
use halcyon_data::EntityTemplate;

const BEFORE_PROTECTION: &[Rule<Contact>] = &[Rule::AnyHero(crate::maps::travel::aral_hit)];
const BLOCKED_CONTACT: &[Rule<Contact>] = &[Rule::Hero(EntityTemplate::Idris, shroudstep_lockout)];
const HOSTILE_HIT: &[Rule<Receipt>] = &[Rule::Hero(EntityTemplate::Kestrel, trap_trigger)];
const DAMAGE_RECEIVED: &[Rule<Receipt>] = &[
    Rule::Hero(EntityTemplate::Rona, bloodrage),
    Rule::Hero(EntityTemplate::Gwen, skedaddle),
];
const BEFORE_VAMP: &[Rule<Receipt>] = &[Rule::Hero(EntityTemplate::Alpha, core_overload)];
const AFTER_SPELL_ITEMS: &[Rule<Receipt>] = &[Rule::Hero(
    EntityTemplate::Idris,
    crate::heroes::native::chakram::landed,
)];
const SPELL_CONTACT_END: &[Rule<Contact>] = &[
    Rule::Hero(
        EntityTemplate::Varya,
        crate::heroes::native::varya::finish_spear,
    ),
    Rule::Hero(
        EntityTemplate::Lyra,
        crate::heroes::native::sigil::finish_pulse,
    ),
];

fn core_overload(room: &mut Room<'_>, caster: usize, hit: &Receipt, output: &mut ImpactSpan<'_>) {
    if hit.contact.origin == crate::DamageOrigin::BasicAttack
        || hit.contact.effect == crate::ImpactEffect::AlphaCoreStrike
    {
        crate::heroes::kits::aral_alpha_overload(
            &mut HeroKitContext::new(room, output.tail(), caster),
            hit.contact.target_idx,
            hit.source_bonus_weapon,
        );
    }
}

fn trap_trigger(room: &mut Room<'_>, caster: usize, hit: &Receipt, output: &mut ImpactSpan<'_>) {
    HeroKitContext::new(room, output.tail(), caster).add_mark_ticks(
        hit.contact.target_idx,
        marks::KESTREL_TRAP_TRIGGER,
        1,
        1,
        2,
    );
}

fn bloodrage(room: &mut Room<'_>, index: usize, hit: &Receipt, output: &mut ImpactSpan<'_>) {
    // #60058, #60245 and #60534 all grant 3.87014 while tower damage ramps
    // from 220.1807 to 495.4065. Use the nominal operand at launch.
    if room.is_aral_lane() && room.hero_kit_enabled() && hit.target != hit.contact.src {
        crate::heroes::kits::aral_rona_damaged(
            &mut HeroKitContext::new(room, output.tail(), index),
            hit.contact.nominal.unwrap_or(hit.contact.amount),
        );
    }
}

fn skedaddle(room: &mut Room<'_>, index: usize, hit: &Receipt, output: &mut ImpactSpan<'_>) {
    // ARAL 08 #7436..44 and #23331..32. A tower only removes Item
    // Travel. A hero removes both, in order, before the health packet.
    if hit.presentation.source_kind == Some(Kind::Hero)
        && hit.contact.team != hit.victim_team
        && let Some(delta) = room.interrupt_gwen_travel(index)
    {
        output.before(delta);
    }
}

/// 00 #35213..15 (platform), #82103 (shroud), #87870 (last
/// sigil pulse). A fallen hero gets the marker for that pulse only.
fn shroudstep_lockout(
    room: &mut Room<'_>,
    index: usize,
    contact: &Contact,
    output: &mut ImpactSpan<'_>,
) {
    let target = room.entities[index].id;
    if !room.is_aral_lane()
        || contact.src == target
        || contact.src == 0
        || contact.team == room.entities[index].team
        || room.entities.ability_ranks(index)[0] == 0
    {
        return;
    }
    if room.entities.hp(index) > 0. {
        room.entities.hero_kit_or_insert(index).last_damaged_tick = room.state.tick;
    }
    output
        .tail()
        .push(crate::HeroAbilityEvent::IdrisContactLockout { target }.into());
}

impl Room<'_> {
    /// ARAL 00 #35921..24 and #100659..62. The victim loses Travel
    /// before the shield activates, even if it prevents the entire hit.
    /// The mode's controllers also run in rooms without native kits.
    pub(super) fn before_protection(&mut self, contact: &Contact, output: &mut ImpactSpan<'_>) {
        Rule::run(BEFORE_PROTECTION, self, contact.target_idx, contact, output);
    }

    /// ARAL 00 #35921..29, #44307..13. Protection can activate its
    /// cooldown and shield even when the contact never reaches HP.
    /// Resolve control once, while the guarded target is still alive.
    pub(super) fn after_protection(&mut self, contact: &Contact, output: &mut ImpactSpan<'_>) {
        if !contact.is_spell_contact(self) {
            return;
        }
        let trigger = self.impact_trigger(contact.effect);
        if matches!(trigger, ImpactTrigger::Health(_)) && contact.on_contact.is_none() {
            return;
        }
        let Some(caster) = self.index(contact.src) else {
            return;
        };
        match trigger {
            ImpactTrigger::Contact(sight) => {
                let revealed_to = self.grant_impact_sight(
                    caster,
                    contact,
                    sight,
                    crate::ImpactSight::SHORT_TICKS,
                );
                output.open(contact, self.entities[contact.target_idx].id, revealed_to);
            }
            ImpactTrigger::Marker { sight, ticks } => {
                self.grant_impact_sight(caster, contact, sight, ticks);
            }
            ImpactTrigger::Health(_) => {}
        }
        if let Some(control) = contact.on_contact
            && self.hero_kit_enabled()
        {
            let mut ctx = HeroKitContext::new(self, output.tail(), caster);
            match control {
                super::OnContact::Stun { seconds } => {
                    ctx.apply_precise_stun(contact.target_idx, seconds)
                }
            }
        }
    }

    /// Run inside the contact, after its item responses and before lethal
    /// settlement. A flight can outlive its caster. Only handlers accepting
    /// a Contact can close an interaction that produced no damage receipt.
    pub(super) fn after_equipment(
        &mut self,
        contact: &Contact,
        hit: Option<&Receipt>,
        output: &mut ImpactSpan<'_>,
    ) {
        if !output.has_impact() {
            Rule::run(BLOCKED_CONTACT, self, contact.target_idx, contact, output);
        }
        if contact.origin == crate::DamageOrigin::Ability
            && self.hero_kit_enabled()
            && let Some(caster) = self.index(contact.src)
        {
            if let Some(hit) = hit
                && output.has_impact()
            {
                Rule::run(AFTER_SPELL_ITEMS, self, caster, hit, output);
            }
            Rule::run(SPELL_CONTACT_END, self, caster, contact, output);
        }
        output.close(contact);
    }

    /// 00 #8999..9005 and #88165..75. The pool and offensive items have
    /// resolved, but their lifesteal follows the hero's own recovery.
    pub(crate) fn before_vamp(
        &mut self,
        caster: usize,
        hit: &Receipt,
        output: &mut ImpactSpan<'_>,
    ) {
        if self.is_aral_lane() && self.hero_kit_enabled() && self.entities.hp(caster) > 0. {
            Rule::run(BEFORE_VAMP, self, caster, hit, output);
        }
    }

    pub(super) fn before_impact(&mut self, hit: &Receipt, output: &mut ImpactSpan<'_>) -> f32 {
        let Contact {
            src,
            team,
            target_idx: i,
            effect,
            ..
        } = hit.contact;
        let mut gift = 0.;
        if self.is_aral_lane() && self.hero_kit_enabled() && hit.kind == Kind::Hero {
            self.vanguard_hit(i, effect, output.tail());
            if self.entities[i].type_id == EntityTemplate::Ardan.as_raw() {
                gift = self.julias_gift(
                    i,
                    hit.presentation.unclamped_hp_damage + hit.presentation.absorbed,
                    effect,
                );
            }
        }
        if hit.hp_loss <= 0. {
            return gift;
        }
        if hit.kind == Kind::Hero
            && team != hit.victim_team
            && let Some(src_idx) = self.index(src)
        {
            if self.uses_incremental_counters() && team < 2 {
                let source = &self.entities[src_idx];
                let owner = if source.kind == Kind::Hero {
                    Some(src)
                } else {
                    source.owner.filter(|&owner| {
                        self.index(owner).is_some_and(|j| {
                            self.entities[j].kind == Kind::Hero && self.entities[j].team == team
                        })
                    })
                };
                if let Some(hero) = owner {
                    let tick = self.state.tick;
                    self.state.scores[i].contributors.hit(hero, tick);
                }
            }
            if self.hero_kit_enabled() {
                Rule::run(HOSTILE_HIT, self, src_idx, hit, output);
            }
            let events = output.tail();
            if !self.is_aral_lane() {
                self.interrupt_travel(i, events);
            }
            self.interrupt_blitz_spawn_speed(i, events);
            self.interrupt_5v5_homeguard(i, events);
            if self.entities[src_idx].kind == Kind::Hero {
                self.interrupt_aral_regen(src_idx, i);
                self.interrupt_blitz_spawn_speed(src_idx, events);
                self.interrupt_5v5_homeguard(src_idx, events);
            }
        }
        self.break_stealth(i, true);
        if hit.hp_after == 0.
            && hit.kind == Kind::Minion
            && self.is_aral_lane()
            && team != hit.victim_team
            && let Some(attacker) = self.index(src)
            && self.entities[attacker].kind == Kind::Hero
        {
            self.heal_aral_book_last_hit(attacker, output.tail());
        }
        gift
    }

    pub(super) fn restore_gift(&mut self, hit: &Receipt, gift: f32, output: &mut ImpactSpan<'_>) {
        // #10865 and #11441 distinguish the rounding order. Compute
        // the amount before contact, subtract damage, then restore HP.
        if gift > 0. {
            for _ in 0..hit.gift_count() {
                self.heal_with_kind(
                    hit.target,
                    hit.contact.target_idx,
                    gift,
                    crate::HealKind::JuliasGift {
                        attacker: hit.contact.src,
                    },
                    output.tail(),
                );
            }
        }
    }

    pub(super) fn after_impact(&mut self, hit: &Receipt, output: &mut ImpactSpan<'_>) {
        let Contact {
            src,
            team,
            target_idx: i,
            ..
        } = hit.contact;
        // Native Skedaddle can be learned independently of the kit book.
        if hit.hp_loss > 0. {
            Rule::run(DAMAGE_RECEIVED, self, i, hit, output);
        }
        let source_kind = hit.presentation.source_kind;
        // 02 #28368..28438. Even a fully shielded attack grants 411
        // and leeches at the previous rate. Run once for both parties.
        if source_kind == Some(Kind::Hero)
            && (hit.hp_loss > 0. || self.is_aral_lane())
            && let Some(attacker) = self.index(src)
            && (self.entities[attacker].type_id == EntityTemplate::Glaive.as_raw()
                || self.entities[i].type_id == EntityTemplate::Glaive.as_raw())
        {
            crate::heroes::kits::glaive::on_impact(self, attacker, hit, output.tail());
        }
        let hero_hits_tower =
            team != hit.victim_team && hit.kind == Kind::Tower && source_kind == Some(Kind::Hero);
        if hit.hp_loss <= 0. {
            return;
        }
        if hit.shared_lane(self) && source_kind == Some(Kind::Hero) {
            self.record_lane_hit(i, src);
        }
        // Solo #16566..#31351: all 35 hero 041E contacts on a tower are followed
        // by buff 197, as in ARAL. Rise has no other tower contact effect.
        if hero_hits_tower && (self.is_aral_lane() || self.is_5v5_enabled()) {
            self.mark_turret_attacker(hit.target, src, output);
        }
        if self.is_aral_lane() && team != hit.victim_team && hit.kind == Kind::Hero && hit.aral_shot
        {
            self.amplify_aral_turret(src, output);
        }
    }
}
