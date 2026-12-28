//! Visibility and call-for-help responses require a living source index
//! for lookup. A posthumous shot can still be scored without that index.
use super::{Contact, Receipt};
use crate::ecs::events::ImpactTrigger;
use crate::ecs::rules::Layout;
use crate::{ImpactSight, Kind, Room};
use halcyon_data::EntityTemplate;

impl Room<'_> {
    pub(super) fn grant_impact_sight(
        &mut self,
        src: usize,
        contact: &Contact,
        sight: ImpactSight,
        ticks: u64,
    ) -> Option<u8> {
        let i = contact.target_idx;
        if src == i || self.entities[i].kind != Kind::Hero {
            return None;
        }
        if matches!(sight, ImpactSight::Caster | ImpactSight::Mutual) {
            self.reveal_attacker_for(src, self.entities[i].team, ticks);
        }
        if matches!(sight, ImpactSight::Victim | ImpactSight::Mutual) && !self.is_stealthed(i) {
            self.reveal_attacker_for(i, contact.team, ticks);
            if contact.team < 2 && self.entities[i].team != contact.team && self.entities.hp(i) > 0.
            {
                return Some(contact.team);
            }
        }
        None
    }

    pub(super) fn respond_to_attack(&mut self, hit: &Receipt) {
        let i = hit.contact.target_idx;
        let src = hit.contact.src;
        let team = hit.contact.team;
        let effect = hit.contact.effect;
        let post_kind = hit.kind;
        let victim_team = hit.victim_team;
        let id = hit.target;
        let amount = hit.hp_loss;
        if let Some(src_idx) = self.index(src)
            && src_idx != i
        {
            match self.impact_trigger(effect) {
                ImpactTrigger::Contact(_) | ImpactTrigger::Marker { .. } => {}
                ImpactTrigger::Health(ImpactSight::Attack) => {
                    // Solo c65272bb: all 67 Inara self-reveals follow a
                    // play, never the delayed hit. Keep the release timer
                    // through the basic and its chain instead of starting
                    // another 61. An unwitnessed or late hit can still
                    // establish sight if that timer has already elapsed.
                    let rise_hit = post_kind == Kind::Hero
                        && self.is_solo_rise()
                        && (hit.contact.origin == crate::DamageOrigin::BasicAttack
                            || matches!(
                                effect,
                                crate::ImpactEffect::VaryaChainPrimary
                                    | crate::ImpactEffect::VaryaChainSecondary
                            )
                            || (effect == crate::ImpactEffect::Standard
                                && self.active_mark_stacks(
                                    i,
                                    crate::heroes::engine::marks::VARYA_CHAIN_PRIMARY,
                                    Some(src),
                                ) > 0));
                    // ARAL b98d3255 #24029, 36d93919 #12886 and Solo
                    // c65272bb #18079 grant sight on release only. Vox's
                    // perk travels with the weapon but uses the spell path.
                    // His separate Zoom and resonance bolts do not qualify.
                    let lane_hit = post_kind == Kind::Minion
                        && (self.is_aral_lane() || self.is_solo_rise())
                        && (matches!(
                            hit.contact.origin,
                            crate::DamageOrigin::BasicAttack | crate::DamageOrigin::AttackBonus
                        ) || effect == crate::ImpactEffect::VoxPerk);
                    // Only verified ARAL profiles share the release timer:
                    // 8033dd36 #5180, ff8a37e1 #10306, b98d3255 #6580/12400,
                    // 8454884c #3453/6261/6323/10262, 36d93919 #10260/10547,
                    // 2f7085e8 #8376 and 2becf48d #9994. Other kits can renew
                    // on contact (e.g. Reim's Frostguard and Krul's Weakness).
                    let hero_hit = post_kind == Kind::Hero
                        && self.is_aral_lane()
                        && !hit.contact.critical
                        && (hit.contact.origin == crate::DamageOrigin::BasicAttack
                            || effect == crate::ImpactEffect::VoxPerk)
                        && matches!(
                            EntityTemplate::from_raw(self.entities[src_idx].type_id),
                            Some(
                                EntityTemplate::Ylva
                                    | EntityTemplate::Lance
                                    | EntityTemplate::Amael
                                    | EntityTemplate::Ringo
                                    | EntityTemplate::Vox
                                    | EntityTemplate::Inara
                                    | EntityTemplate::Rona
                                    | EntityTemplate::Karas
                                    | EntityTemplate::Ardan
                                    | EntityTemplate::Magnus
                                    | EntityTemplate::Skaarf
                            )
                        );
                    // c65272bb #16999..17001: 61/66 on release, no
                    // second 61 at the tower's 041E (#17091).
                    let tower_hit = hit.outer_tower
                        && self.is_solo_rise()
                        && hit.contact.origin == crate::DamageOrigin::BasicAttack;
                    let released = (rise_hit || lane_hit || hero_hit || tower_hit)
                        && self.entities[src_idx].kind == Kind::Hero
                        && self
                            .entities
                            .status(src_idx)
                            .attack_reveal_until
                            .get(usize::from(victim_team))
                            .is_some_and(|&end| end > self.tick);
                    if released {
                        self.break_stealth(src_idx, false);
                    } else {
                        self.reveal_attacker_to_team(src_idx, victim_team);
                    }
                }
                ImpactTrigger::Health(sight) => {
                    self.grant_impact_sight(src_idx, &hit.contact, sight, ImpactSight::SHORT_TICKS);
                }
            }
            if team != victim_team
                && post_kind == Kind::Hero
                && self.entities[src_idx].kind == Kind::Hero
                && (matches!(self.layout, crate::ecs::rules::Layout::SoloMid { .. })
                    || self.blitz_state().is_some_and(|mode| {
                        mode.variant == crate::maps::blitz::BlitzVariant::Standard
                    }))
            {
                let tick = self.tick;
                // Keep the prior assistance lifetime of one attack cycle,
                // anchored on actual HP damage rather than projectile release.
                let until = tick
                    + crate::ecs::world::BASIC_ATTACK_WINDUP_TICKS
                    + self
                        .basic_attack_interval(src_idx, self.kit_bonus_stats(src_idx).attack_speed);
                let victim_pos = self.entities.position(i);
                let attacker_pos = self.entities.position(src_idx);
                let attacker_radius =
                    crate::ecs::world::basic_attack_collision_radius(&self.entities[src_idx]);
                let attacker_visible = self.visible_index(victim_team, src_idx);
                for minion in 0..self.entities.len() {
                    let actor = &self.entities[minion];
                    if actor.kind == Kind::Minion
                        && actor.team == victim_team
                        && actor.owner.is_none()
                        && self.entities.hp(minion) > 0.
                        && self.entities.position(minion).dist(victim_pos) <= actor.stats.sight()
                        && attacker_visible
                        && self.entities.position(minion).dist(attacker_pos)
                            <= actor.stats.sight() + attacker_radius
                    {
                        let clock = self.entities.combat_clock(minion);
                        if actor.type_id == halcyon_data::EntityTemplate::TankMinion.as_raw()
                            && clock.lane_assist.is_none_or(|aid| tick >= aid.until)
                        {
                            let peer = self.entities.view(minion).attack_target().filter(|id| {
                                tick <= clock.next_attack
                                    && clock.winding.is_none()
                                    && self.index(*id).is_some_and(|j| {
                                        self.entities[j].type_id == actor.type_id
                                            && self.entities.hp(j) > 0.
                                    })
                            });
                            self.entities.combat_clock_mut(minion).interrupted_contact =
                                peer.map(|peer| crate::ecs::components::InterruptedTankContact {
                                    peer,
                                    entered_reach: None,
                                });
                        }
                        self.entities.combat_clock_mut(minion).lane_assist =
                            Some(crate::ecs::components::LaneAssist {
                                requested: tick,
                                until,
                                attacker: src,
                                victim: id,
                            });
                        if self.choose_target(minion) == Some(src_idx) {
                            let _ = self.order(minion, crate::Command::Attack(src));
                        }
                    }
                }
            }
            // All-mode turret call-for-help aggro switching (Blitz / ARAL / 3v3 / 5v5):
            // when an enemy hero (or its summoned pet) damages an allied hero while the
            // enemy hero is inside an allied turret's attack range, that turret immediately
            // switches target priority onto the diving enemy hero until it dies, leaves
            // range, or becomes invisible/untargetable.
            if !matches!(self.layout, Layout::Validation)
                && team < 2
                && team != victim_team
                && post_kind == Kind::Hero
                && amount > 0.0
            {
                let aggro_hero_idx = if self.entities[src_idx].kind == Kind::Hero {
                    Some(src_idx)
                } else {
                    self.entities[src_idx]
                        .owner
                        .and_then(|owner_id| self.index(owner_id))
                        .filter(|&oi| {
                            self.entities[oi].kind == Kind::Hero && self.entities[oi].team == team
                        })
                };
                if let Some(hero_idx) = aggro_hero_idx
                    && self.entities.hp(hero_idx) > 0.0
                    && !self.is_untargetable(hero_idx)
                    && self.visible_index(victim_team, hero_idx)
                {
                    let attacker_id = self.entities[hero_idx].id;
                    let attacker_pos = self.entities.position(hero_idx);
                    let victim_pos = self.entities.position(i);
                    for tower in 0..self.entities.len() {
                        let actor = &self.entities[tower];
                        if actor.kind != Kind::Tower
                            || actor.team != victim_team
                            || self.entities.hp(tower) <= 0.0
                        {
                            continue;
                        }
                        let tower_pos = self.entities.position(tower);
                        let tower_range = actor.stats.range.min(actor.stats.sight());
                        if tower_pos.dist(attacker_pos) > tower_range
                            || tower_pos.dist(victim_pos) > tower_range + 4.0
                            || !self.layout.clear(tower_pos, attacker_pos)
                        {
                            continue;
                        }
                        // Retain an existing valid hero-aggro lock until that diver leaves or dies.
                        let existing_valid = self
                            .entities
                            .combat_clock(tower)
                            .turret_hero_aggro
                            .and_then(|cur_id| self.index(cur_id))
                            .is_some_and(|ci| {
                                self.entities[ci].kind == Kind::Hero
                                    && self.entities[ci].team != victim_team
                                    && self.entities.hp(ci) > 0.0
                                    && !self.is_untargetable(ci)
                                    && self.visible_index(victim_team, ci)
                                    && tower_pos.dist(self.entities.position(ci)) <= tower_range
                            });
                        if !existing_valid {
                            self.entities.combat_clock_mut(tower).turret_hero_aggro =
                                Some(attacker_id);
                            let _ = self.order(tower, crate::Command::Attack(attacker_id));
                        }
                    }
                }
            }
        }
    }
}
