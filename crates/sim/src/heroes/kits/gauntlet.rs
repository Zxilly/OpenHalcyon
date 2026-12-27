//! Ardan C. ARAL 04 #22517, #43528, #65701, #83597, #97459.
//! The one-second leap is followed by a full server sample before the ring
//! appears. In particular a maximum-range cast starts outside its own wall.
use crate::ecs::score::DamageSchool;
use crate::heroes::engine::{
    FixedDashKind, HeroKitContext, KitEffectKind, point_to_segment_dist, seconds_to_ticks,
};
use crate::{
    AbilitySlot, CastTarget, CombatEvent, Event, HeroAbilityEvent, Kind, Position, SimBuffKind,
    TICK_HZ,
};
use halcyon_data::CombatChildTemplate;
use serde::Serialize;
use std::collections::BTreeMap;

const ABILITY: &str = "Ability__Ardan__C";
const FORM_DELAY: u64 = TICK_HZ / 10;

pub(super) fn cast(ctx: &mut HeroKitContext<'_, '_>, rank: u8, target: CastTarget) {
    let v = ctx.vars(ABILITY, rank);
    let travel = v.var3("ArenaSpawnDelay", [1.; 3]);
    let aim = ctx.resolve_target_pos(target, v.var3("Range", [8.; 3]));
    super::fixed_dash(
        ctx,
        target,
        ctx.caster_pos().dist(aim),
        travel,
        FixedDashKind::Gauntlet { rank },
    );
}

#[derive(Clone, Debug, Serialize)]
struct Contact {
    last: Position,
    ready: u64,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Field {
    start: u64,
    pub(crate) end: u64,
    radius: f32,
    half_width: f32,
    damage: f32,
    stun: f32,
    strike_cooldown: u64,
    immunity: f32,
    contacts: BTreeMap<u32, Contact>,
}

pub(crate) fn land(ctx: &mut HeroKitContext<'_, '_>, origin: Position, rank: u8) {
    let center = ctx.caster_pos();
    let start = ctx.tick + FORM_DELAY;
    let v = ctx.vars(ABILITY, rank);
    let end = start + seconds_to_ticks(v.var3("ArenaDuration", [6.; 3]));
    let lock = ctx.tick + seconds_to_ticks(v.var3("PostTravelLock", [0.2; 3]));
    let field = Field {
        start,
        end,
        strike_cooldown: seconds_to_ticks(v.var3("BCooldownSetTo", [0.; 3])),
        radius: v.var3("ArenaRadius", [7.; 3]),
        half_width: 0.5 * v.var3("ArenaWallThickness", [1.; 3]),
        damage: v.dmg3_cp(0, [400., 500., 600.], 2.5) * ctx.talent_dmg_mult(AbilitySlot::C),
        stun: v.var3("StunDuration", [0.6, 0.9, 1.2]),
        immunity: v.var3("StunImmunityDuration", [2.2; 3]),
        contacts: BTreeMap::new(),
    };
    ctx.kit_or_insert().forced_move_lock_until = lock;
    ctx.spawn_child_effect(
        KitEffectKind::Gauntlet(field),
        center,
        origin,
        CombatChildTemplate::ArdanArena,
        start,
        end,
    );
}

impl Field {
    pub(crate) fn advance(&mut self, ctx: &mut HeroKitContext<'_, '_>, center: Position) -> bool {
        if ctx.tick < self.start {
            return true;
        }
        let outer = self.radius + self.half_width;
        if ctx.tick >= self.end || ctx.caster_pos().dist(center) > outer {
            return false;
        }
        let opening = ctx.tick == self.start;
        if opening {
            ctx.add_resource(ctx.resource_max());
            ctx.cap_slot_cd(AbilitySlot::B, self.strike_cooldown);
        }
        let team = ctx.caster_team();
        for j in 0..ctx.room.entities.len() {
            let e = &ctx.room.entities[j];
            if e.kind != Kind::Hero || e.team == team {
                continue;
            }
            let id = e.id;
            if ctx.room.entities.hp(j) <= 0. || ctx.room.is_untargetable(j) {
                self.contacts.remove(&id);
                continue;
            }
            let next = ctx.room.entities.position(j);
            let contact = self.contacts.entry(id).or_insert(Contact {
                last: next,
                ready: 0,
            });
            let last = std::mem::replace(&mut contact.last, next);
            // A dash can traverse the entire wall in one step.
            if ctx.tick < contact.ready
                || next.dist(center).max(last.dist(center)) < self.radius - self.half_width
                || point_to_segment_dist(center, last, next) > outer
            {
                continue;
            }
            // Opening contacts (#43703, #97755) precede the damage and
            // use the full 2.2 s immunity. On later crossings (#22838,
            // #43832, #83926) immunity lasts one second past the stun.
            if !opening {
                ctx.deal_damage(j, self.damage, DamageSchool::Crystal, 0., false);
            }
            let immunity = if opening {
                self.immunity
            } else {
                self.stun + 1.
            };
            contact.ready = ctx.tick + seconds_to_ticks(immunity);
            if ctx.room.entities.hp(j) > 0. {
                let before = ctx.events.len();
                ctx.apply_stun(j, self.stun);
                if ctx.events[before..].iter().any(|e| matches!(e,
                    Event::Combat(CombatEvent::BuffApplied{ buff, .. }) if buff.target==id && buff.kind==SimBuffKind::Stun)) {
                    ctx.events.push(HeroAbilityEvent::GauntletContact{
                        source:ctx.caster_id(),target:id,stun:self.stun,immunity
                    }.into());
                    ctx.add_resource(ctx.resource_max());
                }
            }
            if opening {
                ctx.deal_damage(j, self.damage, DamageSchool::Crystal, 0., false);
            }
        }
        true
    }
}
