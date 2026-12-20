//! Super Punch and Lawn Mower use tracked projectiles attached to the
//! caster. The backstep deals no damage and has no projectile.

use super::{S, T, clamp_pos, lerp_pos, slot, sub, unit_dir, variant};
use crate::combat::{AbilitySlot, CastTarget};
use crate::ecs::score::DamageSchool;
use crate::heroes::engine::{
    AbilityVariantSpec, BuffStatKind, CastTargeting, FixedDashKind, HeroKitContext, HeroKitSpec,
    HeroSlot, HeroicPerkSpec, ValueSpec, marks, seconds_to_ticks,
};
use crate::heroes::talents::TalentSpecial;
use crate::{DashProjectile, Kind, Position, TICK_HZ};
use halcyon_data::ability_profiles::{AMAEL_POWER_POSE_SECONDS, AMAEL_POWER_POSE_WEAPON};

fn credit(ctx: &mut HeroKitContext<'_, '_>, empowered: bool, victim: Option<u32>) {
    ctx.events.push(
        crate::HeroAbilityEvent::AmaelMeter {
            source: ctx.caster_id(),
            victim,
        }
        .into(),
    );
    // The ARAL controller resets after consuming Power Ready, including
    // on an empty dash (#33716). Do not bank the empowered hit twice.
    let st = ctx.kit_or_insert();
    if empowered {
        st.counters[0] = 0;
        return;
    }
    st.counters[0] += 1;
    if st.counters[0] >= halcyon_data::ability_profiles::AMAEL_PUMP_HITS {
        st.counters[0] = 0;
        // Pose expires on its own. Power Ready can survive much longer
        // (8033dd36 #4366..6366, with the weapon refund at #5314).
        ctx.add_mark(
            ctx.caster,
            marks::AMAEL_POWER_POSE,
            1,
            1,
            AMAEL_POWER_POSE_SECONDS,
        );
        ctx.bind_mark_stats(
            marks::AMAEL_POWER_POSE,
            &[(BuffStatKind::WeaponPowerFlat, AMAEL_POWER_POSE_WEAPON)],
        );
        ctx.add_mark_with_duration(
            ctx.caster,
            marks::PUMP_IT_UP,
            1,
            1,
            u64::MAX - ctx.tick,
            -1.,
        );
    }
}

pub(crate) fn kick_hit(ctx: &mut HeroKitContext<'_, '_>, targets: &[usize], kind: crate::KickKind) {
    let empowered = ctx.mark_stacks(ctx.caster, marks::PUMP_IT_UP) > 0;
    amael_consume_pump_stun(ctx, targets);
    if targets
        .iter()
        .any(|&i| ctx.room.entities[i].kind == Kind::Hero)
    {
        let victim = match (kind, targets) {
            (crate::KickKind::SuperKick, &[j]) => Some(ctx.room.entities[j].id),
            _ => None,
        };
        credit(ctx, empowered && ctx.room.is_aral_lane(), victim);
    }
}

fn amael_consume_pump_stun(ctx: &mut HeroKitContext<'_, '_>, targets: &[usize]) {
    if ctx.consume_mark(ctx.caster, marks::PUMP_IT_UP) > 0 {
        ctx.consume_mark(ctx.caster, marks::AMAEL_POWER_POSE);
        for &j in targets {
            if ctx.room.entities[j].kind == Kind::Hero {
                ctx.apply_stun(j, 1.5);
            }
        }
    }
}

fn amael_a_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let chg_mult = ctx.talent_mod("CHARGE_TIME").unwrap_or(1.0);
    let (chg, dur) = {
        let v = ctx.vars("Ability__Amael__A", rank);
        (
            v.var("Chargetime", [1.4; 5]) * chg_mult,
            v.var("Duration", [5.0; 5]),
        )
    };
    let ticks = seconds_to_ticks(chg).max(1);
    let start = ctx.tick;
    let kit = ctx.kit_or_insert();
    kit.timers[0] = start + ticks;
    kit.timers[2] = start;
    ctx.add_mark(ctx.caster, marks::AMAEL_CHARGE_CONTROL, 1, 1, dur);
    ctx.add_mark_with_duration(ctx.caster, marks::AMAEL_CHARGING, 1, 1, ticks, chg);
    ctx.open_recast(AbilitySlot::A, 1, 0, dur);
    Ok(true)
}

fn amael_a_release(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let duration = ctx
        .vars("Ability__Amael__A", rank)
        .var("Chargetime", [1.4; 5])
        * ctx.talent_mod("CHARGE_TIME").unwrap_or(1.);
    let charge = ctx.kit().map_or(1., |k| {
        if ctx.tick >= k.timers[0] {
            1.
        } else {
            let elapsed = ctx.tick.saturating_sub(k.timers[2]) as f32 / TICK_HZ as f32;
            (elapsed / duration).min(1.)
        }
    });
    ctx.end_primary_charge();
    let (max_range, dash_time, punch) = {
        let v = ctx.vars("Ability__Amael__A", rank);
        (
            v.var("FORWARD_DASH_DISTANCE", [10.0, 10.0, 10.0, 10.0, 11.0]),
            v.var("FORWARD_DASH_TIME", [0.3; 5]),
            Punch {
                distance: v.var("KNOCKAWAY_DISTANCE", [8.; 5]),
                speed: v.var("KNOCKAWAY_SPEED", [24.; 5]),
            },
        )
    };
    // 8033dd36 #6813 travels 9.14 of 10 units just before full charge.
    let dash_dist = max_range * charge;
    let aim = ctx.resolve_target_pos(target, max_range);
    let end = if ctx.room.is_aral_lane() {
        ctx.room.dash_goal(
            ctx.caster_pos(),
            aim,
            dash_dist,
            DashProjectile::AmaelClothesline,
        )
    } else {
        ctx.resolve_target_pos(target, dash_dist)
    };
    launch(ctx, end, dash_time, Dash::SuperPunch { rank, punch });
    Ok(true)
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
struct Punch {
    distance: f32,
    speed: f32,
}

enum Dash {
    Backstep,
    SuperPunch { rank: u8, punch: Punch },
    LawnMower { rank: u8 },
}

impl Dash {
    fn begin(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        start: Position,
        end: Position,
    ) -> FixedDashKind {
        let (rank, projectile, punch, consume_after) = match self {
            Dash::SuperPunch { rank, punch } => {
                (rank, DashProjectile::AmaelClothesline, Some(punch), 0.1)
            }
            Dash::LawnMower { rank } => (rank, DashProjectile::AmaelForward, None, 0.3),
            Dash::Backstep => return FixedDashKind::Backstep,
        };
        ctx.attach_dash_projectile(projectile, start);
        let empowered = ctx.mark_stacks(ctx.caster, marks::PUMP_IT_UP) > 0;
        // ARAL 01/02: all 18 credits immediately follow the dash
        // anchor, including those before delayed or blocked impacts.
        if ctx.room.is_aral_lane() {
            launch_contacts(ctx, start, end, empowered);
        }
        if empowered {
            // #33716 and #27365 reset even on a missed launch.
            ctx.kit_or_insert().timers[CONSUME_PUMP_TICK] =
                ctx.tick + seconds_to_ticks(consume_after);
        }
        FixedDashKind::Amael(Box::new(Sweep {
            rank,
            punch,
            empowered,
            credited: false,
            hit: Vec::new(),
            walk_at_launch: match ctx.room.entities.order(ctx.caster) {
                crate::Command::MoveTo(goal) => Some(goal),
                _ => None,
            },
        }))
    }
}

// 8033dd36 #31356 and #35105: both enemies start 1.8 units
// off the ray and get hit during travel without a meter grant.
// #8936 is at 1.45. The exact radius between 1.45 and 1.8 is an estimate.
const METER_RADIUS: f32 = 1.5;
const CONSUME_PUMP_TICK: usize = 3;

fn launch_contacts(
    ctx: &mut HeroKitContext<'_, '_>,
    start: Position,
    end: Position,
    empowered: bool,
) {
    let mut candidates = ctx.enemies_in_radius(start, start.dist(end) + METER_RADIUS, !empowered);
    candidates.retain(|&j| {
        !ctx.room.is_untargetable(j)
            && crate::combat::line_distance(ctx.room.entities.position(j), start, end)
                <= METER_RADIUS
    });
    if candidates
        .iter()
        .any(|&j| ctx.room.entities[j].kind == Kind::Hero)
    {
        credit(ctx, empowered, None);
    }
    // All twelve 22s follow the launch anchor and meter, before
    // the damage pass. #19609/#19616 and #8936 are minions
    // stunned at launch with no subsequent dash damage.
    if empowered {
        for j in candidates {
            ctx.apply_stun(j, 1.5);
        }
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct Sweep {
    rank: u8,
    punch: Option<Punch>,
    empowered: bool,
    credited: bool,
    hit: Vec<u32>,
    walk_at_launch: Option<Position>,
}

impl Sweep {
    // 8033dd36: ten Super Punch casts have movement orders at
    // 0.1..0.2 s and a correction 2/3 of the way along the slide.
    // None without a walk order ends at that point.
    pub(crate) fn redirected(&self, elapsed: u64, order: crate::Command) -> bool {
        self.punch.is_some()
            && elapsed > TICK_HZ / 5
            && matches!(order, crate::Command::MoveTo(goal) if self.walk_at_launch != Some(goal))
    }

    pub(crate) fn advance(
        &mut self,
        ctx: &mut HeroKitContext<'_, '_>,
        start: Position,
        goal: Position,
        elapsed: u64,
        span: u64,
    ) {
        let aral = ctx.room.is_aral_lane();
        let step = (TICK_HZ / 10).max(1);
        if !elapsed.is_multiple_of(step) && elapsed < span {
            return;
        }
        // b98d3255 #6557: the first contact is in the launch frame,
        // then +100 and +200 ms. The punch is one sample ahead of the
        // slide. Lawn Mower instead begins at the end of the backstep.
        let lead = if aral && self.punch.is_some() {
            step
        } else {
            0
        };
        if (elapsed == 0 && !aral)
            || elapsed.saturating_sub(1) / step * step + lead >= span && elapsed > 0
        {
            return;
        }
        let sample = |t: u64| lerp_pos(start, goal, (t + lead).min(span) as f32 / span as f32);
        let previous = sample(elapsed.saturating_sub(1) / step * step);
        let at = sample(elapsed);
        let radius = if !aral && self.punch.is_none() {
            3.2
        } else {
            2.0
        };
        let mut hits = ctx.enemies_in_radius(at, previous.dist(at) + radius, false);
        hits.retain(|&j| {
            let unit = &ctx.room.entities[j];
            // Minions at 1.26 off-axis were hit (#9550); 1.45 (#8936)
            // was stunned by the wider activation and never took damage.
            let reach = if aral && unit.kind == Kind::Minion {
                1.3
            } else {
                radius
            };
            !self.hit.contains(&unit.id)
                && crate::combat::line_distance(ctx.room.entities.position(j), previous, at)
                    <= reach
        });
        hits.sort_by(|&a, &b| {
            previous
                .dist(ctx.room.entities.position(a))
                .total_cmp(&previous.dist(ctx.room.entities.position(b)))
        });
        for j in hits {
            if ctx.room.is_untargetable(j) {
                continue;
            }
            let hero = ctx.room.entities[j].kind == Kind::Hero;
            if hero && !self.credited && !ctx.room.is_aral_lane() {
                self.credited = true;
                credit(ctx, false, None);
            }
            self.hit.push(ctx.room.entities[j].id);
            self.hit_target(ctx, j, hero);
            if self.empowered && hero && !ctx.room.is_aral_lane() {
                ctx.apply_stun(j, 1.5);
            }
            if let Some(punch) = self.punch {
                punch.knock_away(ctx, j, at, unit_dir(start, goal));
            }
        }
    }

    fn hit_target(&self, ctx: &mut HeroKitContext<'_, '_>, j: usize, hero: bool) {
        // The base and crystal scaling are always a crystal impact. Only
        // bonus weapon power contributes to the optional FIRST component.
        // b98d3255 #6964: against minions 45 bonus WP gives 36 + 125.
        let (slot, id, value) = if self.punch.is_some() {
            (
                AbilitySlot::A,
                "Ability__Amael__A",
                ValueSpec::dmg(0, [100., 170., 240., 310., 450.], 1., 0., 1.5),
            )
        } else {
            (
                AbilitySlot::B,
                "Ability__Amael__B",
                ValueSpec::dmg(0, [125., 160., 195., 230., 300.], 0.6, 0., 0.8),
            )
        };
        let scale = ctx.talent_dmg_mult(slot);
        let mut inputs = ctx.eval_inputs();
        let total = ctx.eval_with_inputs(id, self.rank, value, inputs);
        inputs.wp = 0.;
        inputs.bonus_wp = 0.;
        let crystal = ctx.eval_with_inputs(id, self.rank, value, inputs);
        let weapon = (total - crystal).max(0.);
        let mut reveal = Some(ctx.room.state.next_id);
        ctx.room.state.next_id += 2;
        if hero {
            ctx.room
                .apply_true_sight_reveal(j, ctx.tick + 3 * TICK_HZ / 2);
        }
        for (amount, school) in [
            (weapon, DamageSchool::Weapon),
            (crystal, DamageSchool::Crystal),
        ] {
            if amount > 0. && ctx.room.entities.hp(j) > 0. {
                ctx.deal_damage_with_effect(
                    j,
                    amount * scale,
                    school,
                    0.,
                    false,
                    crate::ImpactEffect::AmaelDash {
                        reveal: reveal.take(),
                    },
                );
            }
        }
    }
}

impl Punch {
    fn knock_away(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        j: usize,
        at: Position,
        forward: (f32, f32),
    ) {
        use crate::heroes::engine::context::{Knockback, Reach, Wall};
        let pos = ctx.room.entities.position(j);
        let (dx, dy) = forward;
        let vx = pos.x - at.x;
        let vy = pos.y - at.y;
        // The knockaway cone reaches at most four units either side
        // of the dash at radius eight (b98d3255 #6574, 6602, 6623).
        let half_angle = 30_f32.to_radians();
        let theta = (dx * vy - dy * vx)
            .atan2(dx * vx + dy * vy)
            .clamp(-half_angle, half_angle);
        let (sin, cos) = theta.sin_cos();
        let end = clamp_pos(Position {
            x: at.x + (dx * cos - dy * sin) * self.distance,
            y: at.y + (dy * cos + dx * sin) * self.distance,
        });
        Knockback::locked(Reach::Point(end), self.speed, 10., Wall::Ignore).apply(ctx, j, at);
    }
}

fn launch(ctx: &mut HeroKitContext<'_, '_>, goal: Position, duration: f32, dash: Dash) {
    let start = ctx.caster_pos();
    let end = if ctx.room.is_aral_lane() {
        if !matches!(dash, Dash::Backstep) {
            goal
        } else {
            // 8033dd36 #6256 snaps a point 0.16 beyond the lane to its
            // nearest edge and #6303 aims from that shifted endpoint.
            ctx.room
                .project_lane_endpoint(goal, 0.25)
                .unwrap_or_else(|| ctx.clip_motion(start, goal))
        }
    } else {
        ctx.clip_motion(start, goal)
    };
    if start == end || ctx.room.bulwark_blocks_leap(ctx.caster, end) {
        return;
    }
    let height = if ctx.room.is_aral_lane() {
        ctx.room.dash_height(end).unwrap_or_default()
    } else {
        0.
    };
    super::Travel::timed(start, end, duration, height)
        .launch_with(ctx, |ctx| dash.begin(ctx, start, end));
}

const AMAEL_B_FORWARD_TICK: usize = 1;

fn amael_b_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let extra_dist = if ctx.talent_special() == TalentSpecial::None {
        ctx.talent_mod("DISTANCE").unwrap_or(0.0)
    } else {
        0.0
    };
    let (back, back_time, forward, forward_time) = {
        let v = ctx.vars("Ability__Amael__B", rank);
        (
            v.var("BACKWARDS_DASH_DISTANCE", [-2.; 5]),
            v.var("BACKWARDS_DASH_TIME", [0.1; 5]),
            v.var("FORWARD_DASH_DISTANCE", [9.0; 5]) + extra_dist,
            v.var("FORWARD_DASH_TIME", [0.2; 5]),
        )
    };
    // The aim gives direction only. In all 13 observed casts, the second
    // dash starts from the endpoint of the backstep without a second cast.
    let origin = ctx.caster_pos();
    let aim = ctx.resolve_target_pos(target, forward);
    let (dx, dy) = unit_dir(origin, aim);
    let retreat = clamp_pos(Position {
        x: origin.x + dx * back,
        y: origin.y + dy * back,
    });
    launch(ctx, retreat, back_time, Dash::Backstep);
    // 11 of 13 casts launch 213 about 0.3s after 0416. Do not walk
    // between the end of the 0.1s backstep and the forward release.
    let release_at = ctx.tick + seconds_to_ticks(back_time + 0.2);
    ctx.kit_or_insert().forced_move_lock_until = release_at;
    let kit = ctx.kit_or_insert();
    kit.timers[AMAEL_B_FORWARD_TICK] = release_at;
    kit.counters[1] = u32::from(rank);
    kit.values = [aim.x, aim.y, forward_time, forward];
    Ok(true)
}

fn amael_tick(ctx: &mut HeroKitContext<'_, '_>) {
    if let Some(until) = ctx
        .kit()
        .and_then(|k| k.marks.get(&marks::AMAEL_CHARGE_CONTROL))
        .map(|m| m.until)
        && ctx.tick < until
        && ctx.mark_stacks(ctx.caster, marks::AMAEL_CHARGING) == 0
        && ctx.mark_stacks(ctx.caster, marks::AMAEL_CHARGED) == 0
    {
        ctx.add_mark_ticks(ctx.caster, marks::AMAEL_CHARGED, 1, 1, until - ctx.tick);
    }
    if ctx.kit().is_some_and(|kit| {
        kit.timers[CONSUME_PUMP_TICK] != 0 && ctx.tick >= kit.timers[CONSUME_PUMP_TICK]
    }) {
        ctx.kit_or_insert().timers[CONSUME_PUMP_TICK] = 0;
        ctx.consume_mark(ctx.caster, marks::AMAEL_POWER_POSE);
        ctx.consume_mark(ctx.caster, marks::PUMP_IT_UP);
    }
    amael_b_forward(ctx);
}

fn amael_b_forward(ctx: &mut HeroKitContext<'_, '_>) {
    let Some(kit) = ctx.kit().filter(|k| {
        k.timers[AMAEL_B_FORWARD_TICK] != 0 && k.timers[AMAEL_B_FORWARD_TICK] == ctx.tick
    }) else {
        return;
    };
    let [x, y, duration, forward] = kit.values;
    let rank = kit.counters[1] as u8;
    ctx.kit_or_insert().timers[AMAEL_B_FORWARD_TICK] = 0;
    let origin = ctx.caster_pos();
    let aim = Position { x, y };
    let end = if ctx.room.is_aral_lane() {
        ctx.room
            .dash_goal(origin, aim, forward, DashProjectile::AmaelForward)
    } else {
        let (dx, dy) = unit_dir(origin, aim);
        clamp_pos(Position {
            x: origin.x + dx * forward,
            y: origin.y + dy * forward,
        })
    };
    launch(ctx, end, duration, Dash::LawnMower { rank });
}

fn amael_c_cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let goal = ctx.resolve_target_pos(target, 7.0);
    ctx.move_self(goal);
    let tj = ctx.resolve_target_idx(target).or_else(|| {
        ctx.enemies_in_radius(ctx.caster_pos(), 3.0, true)
            .into_iter()
            .next()
    });
    let Some(j) = tj else {
        return Ok(true);
    };
    let rt = ctx.room.entities.status(j);
    let was_cc = rt.stun.active(ctx.tick) || rt.root.active(ctx.tick);
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::C);
    if was_cc {
        let aoe = ctx.dmg3(
            "Ability__Amael__C",
            rank,
            1,
            [400.0, 525.0, 650.0],
            (1.8, 1.5, 0.0),
        ) * d_mult;
        let hits = ctx.enemies_in_radius(ctx.caster_pos(), 4.5, false);
        for &k in &hits {
            ctx.deal_damage(k, aoe, DamageSchool::Weapon, 0.0, false);
            ctx.apply_stun(k, 0.8);
        }
        kick_hit(ctx, &hits, crate::KickKind::ElbowDrop);
    } else {
        let dmg = ctx.dmg3(
            "Ability__Amael__C",
            rank,
            0,
            [300.0, 400.0, 500.0],
            (1.8, 1.5, 0.0),
        ) * d_mult;
        ctx.deal_damage(j, dmg, DamageSchool::Weapon, 0.0, false);
        ctx.apply_stun(j, 0.8);
        kick_hit(ctx, &[j], crate::KickKind::SuperKick);
    }
    Ok(true)
}

static AMAEL_VARIANTS: &[AbilityVariantSpec] = &[variant(
    HeroSlot::A2,
    sub("Ability__Amael__A_Cancel", CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [10.0, 10.0, 10.0, 10.0, 11.0]))
        .with_cd(ValueSpec::var("Cooldown", [14.0, 13.0, 12.0, 11.0, 8.0]))
        .with_exec(amael_a_release),
)];

pub(super) static AMAEL: HeroKitSpec = HeroKitSpec::new(
    T::Amael,
    HeroicPerkSpec::new("Pump It Up").on_tick(amael_tick),
    slot(T::Amael, S::A, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var("Range", [10.0, 10.0, 10.0, 10.0, 11.0]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [40.0, 45.0, 50.0, 55.0, 60.0],
        ))
        .with_exec(amael_a_cast),
    slot(T::Amael, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("Range", [7.0; 5]))
        .with_cost(ValueSpec::var(
            "ENERGY COST",
            [50.0, 60.0, 70.0, 80.0, 90.0],
        ))
        .with_exec(amael_b_cast),
    slot(T::Amael, S::C, CastTargeting::Directional)
        .with_range(ValueSpec::var3("Range", [7.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [80.0, 95.0, 110.0]))
        .with_exec(amael_c_cast),
)
.with_variants(AMAEL_VARIANTS);
