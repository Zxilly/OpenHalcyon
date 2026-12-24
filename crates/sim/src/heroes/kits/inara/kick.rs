//! Banishing Kick and its marked-target follow-up.
use super::super::{FixedDashKind, Travel, clamp_pos};
use super::{T, lane_wave};
use crate::heroes::engine::{
    HeroKitContext,
    context::{Cone, Coverage, Knockback, Reach, Wall},
    marks,
};
use crate::heroes::talents::TalentSpecial;
use crate::{
    AbilitySlot, CastTarget, DamageSchool, HeroAbilityEvent, ImpactEffect, Kind, Position,
};

const ABILITY: &str = "Ability__Inara__B";
// Effect_Inara_B_Cone originates at the caster. In b98d3255 #27454
// the near ranged minion is ~35 degrees off-axis and 3.85 units from
// the aim point. The exact angle is unconfirmed. Keep the silhouette
// of a three-unit disc at maximum (five-unit) range.
const HALF_ANGLE_COS: f32 = 0.8;
const LAUNCH_SPEED: f32 = 30.;
const LIFT: f32 = 10.;
const EDGE_SNAP: f32 = 1.;

struct Kick {
    origin: Position,
    cone: Cone,
    damage: f32,
    reach: f32,
    stun: f32,
    mark: f32,
    backstep: f32,
    dash_time: f32,
}

impl Kick {
    fn sample(
        ctx: &HeroKitContext<'_, '_>,
        slot: AbilitySlot,
        rank: u8,
        target: CastTarget,
    ) -> Self {
        let vars = ctx.vars(ABILITY, rank);
        let range = vars.var("RANGE", [5.; 5]);
        let origin = ctx.caster_pos();
        let aim = ctx.resolve_target_pos(target, range);
        // BWR is interpreted as bonus weapon power. ARAL 02 #3741,
        // #3762 and #27457..61 give 60 + 1.25 * 30 with no extra WP.
        let scale = if ctx.room.is_aral_lane() {
            (1.25, 0., 1.)
        } else {
            (1.25, 1., 0.)
        };
        let raw = ctx.dmg(ABILITY, rank, 0, [60., 120., 180., 240., 360.], scale);
        Self {
            origin,
            cone: Cone::directional(origin, aim, range, HALF_ANGLE_COS),
            damage: raw * ctx.talent_dmg_mult(slot),
            reach: vars.var("KNOCKBACK_DISTANCE", [6.; 5])
                + ctx.talent_mod("BONUS_DISTANCE").unwrap_or(0.),
            stun: vars.var("STUN_DURATION", [0.5; 5]),
            mark: vars.var("ENEMY_MARK_DURATION", [3.; 5]),
            backstep: vars.var("DASH_DISTANCE", [-4.5; 5]),
            dash_time: vars.var("DASH_TIME", [0.2; 5]),
        }
    }

    fn mark(&self, ctx: &mut HeroKitContext<'_, '_>, i: usize) -> u32 {
        ctx.add_mark(i, marks::BANISHING_MARK, 1, 1, self.mark);
        ctx.room.entities[i].id
    }

    /// ARAL 02 #27457..86. Damage completes before the first launch.
    /// Both clear endpoints are six units from the caster. Only the
    /// ranged minion needs a projection (0.57 units) and effect 23.
    fn launch(&self, ctx: &mut HeroKitContext<'_, '_>, mut hits: Vec<usize>) -> Option<u32> {
        hits.retain(|&i| ctx.room.entities.hp(i) > 0.);
        for &i in &hits {
            let wall = match ctx.room.entities[i].kind {
                Kind::Minion => Wall::StunOnLanding(self.stun),
                _ => Wall::Stun(self.stun),
            };
            Knockback::locked(
                Reach::Radius {
                    range: self.reach,
                    edge_snap: EDGE_SNAP,
                },
                LAUNCH_SPEED,
                LIFT,
                wall,
            )
            .apply(ctx, i, self.origin);
        }
        // Immunity to displacement does not cancel the contact.
        for &i in &hits {
            ctx.apply_reveal(i, self.mark);
            ctx.events.push(
                HeroAbilityEvent::BanishingKickSight {
                    source: ctx.caster_id(),
                    target: ctx.room.entities[i].id,
                    duration: self.mark,
                }
                .into(),
            );
        }
        let mut first = None;
        for i in hits {
            if ctx.room.entities[i].kind == Kind::Hero {
                first.get_or_insert(self.mark(ctx, i));
            }
        }
        first
    }

    fn strike(&self, ctx: &mut HeroKitContext<'_, '_>) -> Option<u32> {
        let mut victims = self.cone.victims(ctx, Coverage::Units);
        let mut marked = None;
        let lane = ctx.room.is_aral_lane();
        // Keep the ordinary single-contact route for the jungle, summons
        // and other modes. Only heroes and lane minions use the ARAL sweep.
        victims.retain(|&i| {
            let actor = &ctx.room.entities[i];
            let kind = actor.kind;
            if lane
                && (kind == Kind::Hero
                    || kind == Kind::Minion
                        && T::from_raw(actor.type_id).is_some_and(T::is_aral_lane_minion))
            {
                return true;
            }
            let scale = if kind == Kind::Minion { 0.6 } else { 1. };
            let effect = if kind == Kind::Hero && ctx.room.is_5v5_enabled() {
                ImpactEffect::InaraBanishingKick
            } else {
                ImpactEffect::Standard
            };
            ctx.deal_damage_with_effect(
                i,
                self.damage * scale,
                DamageSchool::Crystal,
                0.,
                false,
                effect,
            );
            if ctx.room.entities.hp(i) > 0. {
                ctx.knockback(i, self.origin, self.reach, self.stun);
                if matches!(kind, Kind::Hero | Kind::Neutral) {
                    marked.get_or_insert(self.mark(ctx, i));
                }
            }
            false
        });
        if victims.is_empty() {
            return marked;
        }
        let first = lane_wave(
            ctx,
            victims,
            self.damage,
            ImpactEffect::InaraBanishingKick,
            |ctx, hits| self.launch(ctx, hits),
        );
        marked.or(first)
    }

    fn retreat(&self, ctx: &mut HeroKitContext<'_, '_>) {
        let (dx, dy) = self.cone.direction;
        let end = clamp_pos(Position {
            x: self.origin.x + dx * self.backstep,
            y: self.origin.y + dy * self.backstep,
        });
        if !ctx.room.is_aral_lane() {
            ctx.move_self_forced(
                end,
                crate::ForcedMoveKind::Bounce,
                self.backstep.abs() / self.dash_time,
                1.,
            );
            return;
        }
        // 02 #27485 travels the full vector in 0.2s. Keep the caster
        // at the origin through the release tick.
        if end != self.origin
            && ctx.room.spell_motion_clear(self.origin, end)
            && !ctx.room.bulwark_blocks_leap(ctx.caster, end)
        {
            let elevation = ctx.room.dash_height(end).unwrap_or_default();
            Travel::timed(self.origin, end, self.dash_time, elevation)
                .launch(ctx, FixedDashKind::Backstep);
        }
    }
}

pub(super) fn cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if ctx.talent_special() == TalentSpecial::InaraInvulnOnDash {
        ctx.set_untargetable(ctx.caster, ctx.talent_mod("INVULN_DURATION").unwrap_or(1.));
    }
    let kick = Kick::sample(ctx, slot, rank, target);
    let marked = kick.strike(ctx);
    kick.retreat(ctx);
    if let Some(id) = marked {
        ctx.open_recast(slot, 1, id, kick.mark);
    }
    Ok(true)
}

pub(super) fn leap(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    _rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let victim = ctx.resolve_target_idx(target).ok_or("no leap target")?;
    if ctx.consume_mark(victim, marks::BANISHING_MARK) == 0 {
        return Err("invalid marked target");
    }
    let dest = ctx.room.entities.position(victim);
    ctx.move_self_forced(dest, crate::ForcedMoveKind::Dash, 24.0, 0.5);
    ctx.clear_recast(slot);
    Ok(true)
}
