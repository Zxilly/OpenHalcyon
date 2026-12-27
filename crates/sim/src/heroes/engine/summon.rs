//! Actor-backed summons. A cast chooses membership and initial placement.
//! The live actor owns position, health and identity. Its rule supplies
//! targeting, contact and expiry, never a second simulated position.
use super::{
    DamageKind, HeroKitContext, KitEffect, KitEffectKind, ValueSpec, clamp_map_pos, marks,
    seconds_to_ticks,
};
use crate::ecs::world::{Physiology, Stats};
use crate::heroes::talents::TalentSpecial;
use crate::{
    CastTarget, CombatEvent, Command, DamageSchool, Event, Kind, LifecycleEvent, Position, Room,
    TICK_HZ,
};
use halcyon_data::CombatChildTemplate;
use serde::Serialize;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum Species {
    Munion,
    Wolf,
    LivingBlade,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Formation {
    Point,
    Line,
    Ring,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Group {
    Add { count: u8, limit: u8 },
    Replace(u8),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Spec {
    pub species: Species,
    pub group: Group,
    pub formation: Formation,
    pub duration: ValueSpec,
    pub health: ValueSpec,
    pub damage: ValueSpec,
    pub school: DamageKind,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Active {
    pub actor_id: u32,
    pub end_tick: u64,
    species: Species,
    next_attack: u64,
    damage: f32,
    school: DamageSchool,
}

/// Optional on the spawned actor. Abilities use normal mitigated damage.
/// Only an independent attack spends one fraction of the target's maximum HP.
#[derive(Clone, Copy, Debug, Serialize, bevy_ecs::component::Component)]
#[component(storage = "SparseSet")]
pub(crate) struct AttackHealth {
    hits: f32,
    turret: f32,
}

impl AttackHealth {
    fn for_wolf(ctx: &HeroKitContext<'_, '_>, ability: &str, rank: u8, stats: &mut Stats) -> Self {
        let master = ctx.room.hero_stat_layers(ctx.caster);
        let share = ctx.var3(ability, rank, "Wolf Pct Masters Defense", [0.2; 3]);
        stats.armor += master.armor_bonus.max(0.) * share;
        stats.shield += master.shield_bonus.max(0.) * share;
        Self {
            hits: ctx.var3(ability, rank, "Wolf Tick Health", [3.; 3]).max(1.),
            turret: ctx.var3(
                ability,
                rank,
                "Wolf Percent Health Turret Damage",
                [0.75; 3],
            ),
        }
    }

    pub(crate) fn damage(
        self,
        room: &Room<'_>,
        contact: &crate::ecs::progression::Contact,
        source: Option<Kind>,
    ) -> f32 {
        use crate::DamageOrigin;
        match contact.origin {
            DamageOrigin::Ability | DamageOrigin::ItemProc => return contact.amount,
            // A paired shot has a single primary weapon contact. A standalone
            // secondary projectile can still strike a separate wolf.
            DamageOrigin::AttackBonus
                if matches!(contact.shot, Some(crate::combat::shot::Part::Bonus(_))) =>
            {
                return 0.;
            }
            DamageOrigin::BasicAttack | DamageOrigin::AttackBonus => {}
        }
        let vitals = room.entities.vitals(contact.target_idx);
        let amount = if source == Some(Kind::Tower) {
            vitals.max_hp * self.turret
        } else {
            vitals.max_hp / self.hits
        };
        // Repeated thirds can leave a fraction of one HP rounding unit.
        if (vitals.hp - amount).abs() <= vitals.max_hp * f32::EPSILON {
            vitals.hp
        } else {
            amount
        }
    }
}

const LEASH: f32 = 22.;
const ATTACK_INTERVAL: u64 = TICK_HZ / 2;
const BLADE_REACH: f32 = 2.2;

impl Species {
    fn template(self) -> CombatChildTemplate {
        match self {
            Self::Munion => CombatChildTemplate::PetalMinion,
            Self::Wolf => CombatChildTemplate::FortressMinion,
            Self::LivingBlade => CombatChildTemplate::IshtarMinion,
        }
    }

    // Unit defaults from units_full.json. Health and on-hit damage are
    // evaluated with the summoning ability's rank and offensive stats.
    fn stats(self, level: u8, hp: f32, damage: f32) -> Stats {
        let (hp, defense, range, speed, gold, xp) = match self {
            Self::Munion => (hp.max(150.), 0., 0.9, 6., 0., 2.),
            Self::Wolf => (
                hp.max(600. + 200. * f32::from(level.saturating_sub(1))),
                150.,
                1.5,
                6.5,
                10.,
                0.,
            ),
            Self::LivingBlade => (hp.max(600.), 0., BLADE_REACH, 0., 0., 0.),
        };
        Stats {
            id: self.template().as_raw(),
            hp,
            weapon: damage.max(0.),
            armor: defense,
            shield: defense,
            base_shield: defense,
            range,
            speed,
            growth: Default::default(),
            energy: 0.,
            physiology: Some(Physiology {
                hp_regen: 0.,
                hp_regen_growth: 0.,
                energy_regen: 0.,
                energy_regen_growth: 0.,
                attack_speed: 1.,
                attack_speed_growth: 0.,
                as_scale_weight: 1.,
                attack_delay: 0.3,
                collision_radius: 0.5,
                sight: 8.,
                gold_bounty: gold,
                xp_bounty: xp,
            }),
        }
    }

    fn living_actor(self, room: &Room<'_>, owner: u32, actor: u32) -> Option<usize> {
        room.index(actor).filter(|&i| {
            let e = &room.entities[i];
            e.kind == Kind::Minion
                && e.owner == Some(owner)
                && e.type_id == self.template().as_raw()
                && room.entities.hp(i) > 0.
        })
    }
}

impl Room<'_> {
    /// Cast order, including during a cast which adds or retires a member.
    pub(crate) fn living_summons(
        &self,
        owner: u32,
        species: Species,
    ) -> impl Iterator<Item = (u32, Position)> + '_ {
        self.entities
            .spells::<KitEffect>()
            .filter_map(move |effect| {
                let KitEffectKind::SummonPet(pet) = effect.kind else {
                    return None;
                };
                if effect.owner_id != owner || pet.species != species || self.tick >= pet.end_tick {
                    return None;
                }
                let i = species.living_actor(self, owner, pet.actor_id)?;
                Some((pet.actor_id, self.entities.position(i)))
            })
    }
}

impl HeroKitContext<'_, '_> {
    pub(crate) fn summons(&self, species: Species) -> impl Iterator<Item = (u32, Position)> + '_ {
        self.room.living_summons(self.caster_id(), species)
    }

    pub(crate) fn consume_summon(&mut self, species: Species) -> Option<Position> {
        let owner = self.caster_id();
        let (id, point) = self.summons(species).next()?;
        let effect = self.room.entities.remove_spell::<KitEffect>(|effect| {
            effect.owner_id == owner
                && matches!(effect.kind, KitEffectKind::SummonPet(pet) if pet.actor_id==id)
        })?;
        if let KitEffectKind::SummonPet(pet) = effect.kind {
            pet.retire(self.room, owner, owner, self.events);
        }
        Some(point)
    }
}

impl Spec {
    fn prepare_group(self, ctx: &mut HeroKitContext<'_, '_>) -> u8 {
        match self.group {
            Group::Add { count, limit } => {
                let present = ctx.summons(self.species).count();
                count.min(usize::from(limit).saturating_sub(present) as u8)
            }
            Group::Replace(count) => {
                let owner = ctx.caster_id();
                // Freeze only this group, in cast order, before allocating
                // any replacements. Never reap another summoner's actors.
                let prior: Vec<_> = ctx
                    .room
                    .entities
                    .spells_with_handles::<KitEffect>()
                    .filter_map(|(handle, e)| match e.kind {
                        KitEffectKind::SummonPet(pet)
                            if e.owner_id == owner && pet.species == self.species =>
                        {
                            Some((handle, pet))
                        }
                        _ => None,
                    })
                    .collect();
                for (handle, pet) in prior {
                    ctx.room.entities.remove_spell_handle::<KitEffect>(handle);
                    pet.retire(ctx.room, owner, owner, ctx.events);
                }
                count
            }
        }
    }

    pub(super) fn spawn(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        ability: &str,
        rank: u8,
        target: CastTarget,
    ) {
        let count = self.prepare_group(ctx);
        if count == 0 {
            return;
        }
        let owner = ctx.caster_id();
        let team = ctx.room.entities[ctx.caster].team;
        let level = ctx.room.entities.level(ctx.caster);
        let origin = ctx.caster_pos();
        let hp = ctx.eval_var(ability, rank, self.health);
        let damage = ctx.eval_var(ability, rank, self.damage);
        let mut stats = self.species.stats(level, hp, damage);
        let attack_health = (self.species == Species::Wolf)
            .then(|| AttackHealth::for_wolf(ctx, ability, rank, &mut stats));
        let end_tick =
            ctx.tick + seconds_to_ticks(ctx.effect_measure(ability, rank, self.duration, 1.));
        for n in 0..count {
            let position = match self.formation {
                Formation::Point => {
                    if let CastTarget::Point(point) = target {
                        point
                    } else {
                        origin
                    }
                }
                Formation::Line => Position {
                    x: origin.x + (f32::from(n) - 0.5 * f32::from(count - 1)) * 0.8,
                    y: origin.y + 0.5,
                },
                // Ascension establishes four nearby blades once. Shadow
                // Razor can then move all four independently of the caster.
                Formation::Ring => {
                    let angle = ctx.tick as f32 * 0.12
                        + f32::from(n) * std::f32::consts::TAU / f32::from(count);
                    let (sin, cos) = angle.sin_cos();
                    clamp_map_pos(Position {
                        x: origin.x + cos,
                        y: origin.y + sin,
                    })
                }
            };
            let actor_id = ctx
                .room
                .spawn_with_stats(team, Kind::Minion, stats, position, false);
            let i = ctx.room.index(actor_id).expect("newly spawned summon");
            ctx.room.entities[i].owner = Some(owner);
            if let Some(rule) = attack_health {
                ctx.room.entities.set_attack_health(i, rule);
            }
            ctx.events
                .push(LifecycleEvent::Spawn { id: actor_id }.into());
            let next_attack = ctx.tick
                + if self.species == Species::LivingBlade {
                    1
                } else {
                    ATTACK_INTERVAL
                };
            ctx.spawn_effect(
                KitEffectKind::SummonPet(Active {
                    species: self.species,
                    actor_id,
                    damage,
                    school: self.school.school(),
                    next_attack,
                    end_tick,
                }),
                position,
                position,
            );
        }
        if self.species == Species::LivingBlade
            && ctx.talent_special() == TalentSpecial::IshtarBladeAttackSpeedStacks
        {
            let max_stacks = ctx.talent_mod("MAX_STACKS").unwrap_or(20.).round().max(1.) as u8;
            ctx.add_mark(ctx.caster, marks::LIVING_BLADE_ASPD, count, max_stacks, 10.);
        }
    }
}

/// The sweep owns motion. A destroyed or replaced blade terminates the
/// sweep before it can deal damage, including when its slot is reused.
pub(super) fn move_blade(room: &mut Room<'_>, owner: u32, actor: u32, point: Position) -> bool {
    let Some(i) = Species::LivingBlade.living_actor(room, owner, actor) else {
        return false;
    };
    room.entities.set_position(i, point);
    true
}

fn can_target(room: &Room<'_>, team: u8, i: usize) -> bool {
    let actor = &room.entities[i];
    actor.team != team
        && room.entities.hp(i) > 0.
        && matches!(actor.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
        && room.visible_index(team, i)
        && !room.is_untargetable(i)
}

impl Active {
    fn retire(self, room: &mut Room<'_>, owner: u32, killer: u32, events: &mut Vec<Event>) {
        let Some(i) = self.species.living_actor(room, owner, self.actor_id) else {
            return;
        };
        room.entities.set_hp_accounted(
            i,
            0.,
            crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
        );
        room.entities.notify_actor_defeated(i);
        events.push(
            LifecycleEvent::Death {
                id: self.actor_id,
                killer,
            }
            .into(),
        );
    }

    fn signal(self, room: &Room<'_>, victim: usize, events: &mut Vec<Event>) {
        events.push(
            CombatEvent::Attack {
                projectile: None,
                source: self.actor_id,
                target: room.entities[victim].id,
            }
            .into(),
        );
    }

    // The owner's release is a one-shot opportunity. A blade outside
    // attack range cannot replay it later by moving next to the victim.
    fn assist(
        &mut self,
        room: &mut Room<'_>,
        owner: usize,
        position: Position,
        events: &mut Vec<Event>,
    ) {
        let Some(kit) = room
            .entities
            .hero_kit(owner)
            .filter(|k| k.last_attack_tick >= self.next_attack)
        else {
            return;
        };
        self.next_attack = kit.last_attack_tick + 1;
        let team = room.entities[owner].team;
        if let Some(target) = room.index(kit.lock_target_id)
            && can_target(room, team, target)
            && position.dist(room.entities.position(target)) <= BLADE_REACH
        {
            self.signal(room, target, events);
            HeroKitContext::new(room, events, owner).deal_damage(
                target,
                self.damage,
                self.school,
                0.,
                false,
            );
        }
    }

    fn chase(
        &mut self,
        room: &mut Room<'_>,
        owner: usize,
        pet: usize,
        position: Position,
        events: &mut Vec<Event>,
    ) {
        let team = room.entities[owner].team;
        let target = room
            .entities
            .attack_target(pet)
            .and_then(|id| room.index(id))
            .filter(|&i| can_target(room, team, i))
            .or_else(|| {
                // Actor orders survive while a spell is being advanced.
                // Read reservations only when a new target is needed.
                let mut taken = Vec::new();
                if self.species == Species::Wolf {
                    for (i, member) in room.entities.iter().enumerate() {
                        if member.owner == Some(room.entities[owner].id)
                            && member.type_id == self.species.template().as_raw()
                            && room.entities.hp(i) > 0.
                            && let Some(id) = room.entities.attack_target(i)
                        {
                            taken.push(id);
                        }
                    }
                }
                (0..room.entities.len())
                    .filter(|&i| {
                        self.species != Species::Wolf
                            || (room.entities[i].kind == Kind::Hero
                                && !taken.contains(&room.entities[i].id))
                    })
                    .filter(|&i| can_target(room, team, i))
                    .min_by(|&a, &b| {
                        let rank = |i: usize| room.entities[i].kind != Kind::Hero;
                        let distance = |i| room.entities.position(i).dist(position);
                        rank(a)
                            .cmp(&rank(b))
                            .then_with(|| distance(a).total_cmp(&distance(b)))
                    })
            });
        let goal = room.entities.position(target.unwrap_or(owner));
        let step = room.entities[pet].stats.speed / TICK_HZ as f32;
        let current = position.advance(goal, step);
        room.entities.set_position(pet, current);
        room.entities.set_order(
            pet,
            target.map_or(Command::MoveTo(goal), |i| {
                Command::Attack(room.entities[i].id)
            }),
        );
        let Some(target) = target else { return };
        if current.dist(goal) > room.entities[pet].stats.range || room.tick < self.next_attack {
            return;
        }
        self.next_attack = room.tick + ATTACK_INTERVAL;
        self.signal(room, target, events);
        let stats = room.entities[target].stats;
        let defense = match self.school {
            DamageSchool::Weapon => stats.armor,
            DamageSchool::Crystal => stats.shield,
            DamageSchool::True => 0.,
        };
        let amount = crate::items::shop::mitigated(self.damage, defense.max(0.), 0.);
        room.hurt(self.actor_id, team, target, amount, self.school, events);
        if self.species == Species::Wolf {
            crate::heroes::kits::fortress_apply_bleed_stack(
                &mut HeroKitContext::new(room, events, owner),
                target,
            );
        }
    }

    pub(super) fn advance(
        &mut self,
        room: &mut Room<'_>,
        events: &mut Vec<Event>,
        owner: usize,
    ) -> bool {
        let id = room.entities[owner].id;
        let Some(pet) = self.species.living_actor(room, id, self.actor_id) else {
            return false;
        };
        let pos = room.entities.position(pet);
        if room.entities.hp(owner) <= 0.
            || room.tick >= self.end_tick
            || (self.species != Species::Wolf && pos.dist(room.entities.position(owner)) > LEASH)
        {
            self.retire(room, id, self.actor_id, events);
            return false;
        }
        match self.species {
            Species::LivingBlade => self.assist(room, owner, pos, events),
            Species::Munion | Species::Wolf => self.chase(room, owner, pet, pos, events),
        }
        true
    }
}
