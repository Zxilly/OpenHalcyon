//! Peacemaker is a shared ammunition pool for attacks, Triple Tap and Last Rites.
//! The original receivers keep the first grant's instance until the last shot.
use crate::heroes::engine::HeroKitContext;
use crate::heroes::talents::TalentSpecial;
use crate::{CombatEvent, Room, TICK_HZ};
use serde::{Deserialize, Serialize};

pub const CAINE_RELOAD_TICKS: u64 = 2 * TICK_HZ;
pub const CAINE_FAST_CAST_TICKS: u64 = TICK_HZ;
/// Basic-attack delay after the last Triple Tap bullet, before attack speed.
const TRIPLE_TAP_ATTACK_RECOVERY_SECONDS: f32 = 0.14;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum CainePerk {
    Standard,
    DoubleBullets,
}

impl CainePerk {
    pub const fn capacity(self) -> u8 {
        match self {
            Self::Standard => 6,
            Self::DoubleBullets => 12,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CaineTimer {
    pub instance: u32,
    pub until: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CaineMagazine {
    pub controller: u32,
    opening: bool,
    pub perk: CainePerk,
    pub instance: u32,
    pub remaining: u8,
    pub control: Option<CaineTimer>,
    pub empty: Option<CaineTimer>,
    pub speed: Option<CaineTimer>,
    pub fast_cast: Option<CaineTimer>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum CaineAmmo {
    Controller {
        instance: u32,
    },
    BeginReload {
        opening: bool,
        replaced: Option<u32>,
        control: u32,
        empty: u32,
        speed: u32,
    },
    Load {
        perk: CainePerk,
        instance: u32,
        opening: bool,
        clear_empty: bool,
    },
    Fire {
        instance: u32,
        remaining: u8,
        control: u32,
        empty: Option<(u32, u32)>,
    },
    OnceMore {
        perk: CainePerk,
        instance: u32,
        rounds: u8,
        clear_empty: Option<u32>,
        fast_cast: u32,
        reset_c: bool,
    },
    /// The last bullet of a volley ends Once More's fast cast early and
    /// holds the shared basic-attack timer.
    TripleTapFinished {
        cancel_fast_cast: Option<u32>,
        attack_recovery: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum CaineImpact {
    OnceMoreReduction {
        seconds: f32,
    },
    Slow {
        instance: u32,
        movement_instance: u32,
        ticks: u64,
    },
    Passthrough {
        instance: u32,
    },
    Explosion {
        instance: u32,
    },
}

/// Triple Tap and Last Rites share the magazine. Once More is always
/// available during a reload and can refill it.
pub(super) fn check_ammo(
    room: &Room<'_>,
    caster: usize,
    _target: crate::CastTarget,
) -> Result<(), &'static str> {
    let magazine = room.entities.hero_kit(caster).and_then(|kit| kit.caine);
    if magazine.is_some_and(|clip| {
        clip.remaining == 0
            && clip
                .control
                .is_some_and(|control| room.tick < control.until)
    }) {
        return Err("no ammunition");
    }
    Ok(())
}

fn impact(ctx: &mut HeroKitContext<'_, '_>, victim: usize, effect: CaineImpact) {
    ctx.events.push(
        CombatEvent::CaineImpact {
            source: ctx.caster_id(),
            target: ctx.room.entities[victim].id,
            effect,
        }
        .into(),
    );
}

/// Every bullet that connects reduces Once More. The Last Rites blast is
/// separate from the bullet and does not grant another reduction.
pub(super) fn hit(ctx: &mut HeroKitContext<'_, '_>, victim: usize) {
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[crate::AbilitySlot::B.idx()].max(1);
    let seconds = ctx
        .vars("Ability__Caine__B", rank)
        .var("ATTACK_COOLDOWN_REDUCTION", [1.0; 5]);
    ctx.reduce_slot_cd_for_event(crate::AbilitySlot::B, seconds);
    impact(ctx, victim, CaineImpact::OnceMoreReduction { seconds });
}

pub(crate) fn projectile_hit(
    ctx: &mut HeroKitContext<'_, '_>,
    victim: usize,
    slot: crate::AbilitySlot,
    slow: f32,
    ticks: u64,
) {
    if slot == crate::AbilitySlot::C {
        let instance = next_instance(ctx);
        impact(ctx, victim, CaineImpact::Passthrough { instance });
    } else if ctx.room.entities.hp(victim) > 0. && ctx.try_slow_ticks(victim, slow, ticks) {
        let instance = next_instance(ctx);
        let movement_instance = crate::ecs::world::sim_buff_instance(
            ctx.room.entities[victim].id,
            crate::SimBuffKind::Slow,
        );
        impact(
            ctx,
            victim,
            CaineImpact::Slow {
                instance,
                movement_instance,
                ticks,
            },
        );
    }
    hit(ctx, victim);
}

pub(super) fn explosion(ctx: &mut HeroKitContext<'_, '_>, victim: usize) {
    let instance = next_instance(ctx);
    impact(ctx, victim, CaineImpact::Explosion { instance });
}

/// Each enemy retains a single Last Rites marker until the end of the match.
/// Crossing the execution threshold starts a separate, cancellable effect.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CaineMarker {
    pub source: u32,
    pub target: u32,
    pub instance: u32,
    pub indicator: Option<u32>,
}

pub(super) fn execute_threshold(ctx: &HeroKitContext<'_, '_>, rank: u8) -> f32 {
    ctx.vars("Ability__Caine__C", rank)
        .var3("EXECUTE_THRESHOLD", [0.15, 0.175, 0.20])
        + ctx.talent_mod("EXECUTE_MODIFIER").unwrap_or(0.0)
}

pub(super) fn update_markers(ctx: &mut HeroKitContext<'_, '_>) {
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[crate::AbilitySlot::C.idx()];
    if rank == 0 {
        return;
    }
    let source = ctx.caster_id();
    let threshold = execute_threshold(ctx, rank);
    if ctx.kit().is_none_or(|kit| kit.caine_markers.is_empty()) {
        let team = ctx.caster_team();
        let heroes = ctx
            .room
            .entities
            .iter()
            .take_while(|e| e.kind == crate::Kind::Hero)
            .count();
        // 01 at 156.486, directly after learning C. Enemy slots descend.
        for j in (0..heroes).rev() {
            let enemy = &ctx.room.entities[j];
            if enemy.team != team {
                let target = enemy.id;
                let instance = next_instance(ctx);
                ctx.kit_or_insert().caine_markers.push(CaineMarker {
                    source,
                    target,
                    instance,
                    indicator: None,
                });
            }
        }
    }
    let mut markers = std::mem::take(&mut ctx.kit_or_insert().caine_markers);
    for marker in &mut markers {
        let Some(index) = ctx.room.entities.gameplay_index(marker.target) else {
            continue;
        };
        let vitals = ctx.room.entities.vitals(index);
        // The captured 0445 follows healing or respawn, never a death alone.
        if vitals.hp > 0. && vitals.max_hp > 0. {
            if vitals.hp / vitals.max_hp > threshold {
                marker.indicator = None;
            } else if marker.indicator.is_none() {
                marker.indicator = Some(next_instance(ctx));
            }
        }
    }
    ctx.kit_or_insert().caine_markers = markers;
}

impl Room<'_> {
    pub fn caine_markers(&self, actor: u32) -> &[CaineMarker] {
        self.entities
            .gameplay_index(actor)
            .and_then(|i| self.entities.hero_kit(i))
            .map_or(&[], |kit| kit.caine_markers.as_slice())
    }

    /// The ARAL start marker arms the first reload before the world advances.
    /// A subsequent scene request only reads this state.
    pub fn start_aral_caine(&mut self, actor: u32) -> Option<CaineAmmo> {
        let i = self.entities.gameplay_index(actor)?;
        if !self.is_aral_lane()
            || self.tick != 0
            || !self.hero_kit_enabled()
            || self.entities[i].type_id != halcyon_data::EntityTemplate::Caine.as_raw()
            || self.caine_magazine(actor).is_some()
        {
            return None;
        }
        let mut events = Vec::new();
        update(&mut HeroKitContext::new(self, &mut events, i));
        events.into_iter().find_map(|event| match event {
            crate::Event::Combat(CombatEvent::CaineAmmo {
                change: change @ CaineAmmo::BeginReload { .. },
                ..
            }) => Some(change),
            _ => None,
        })
    }

    pub fn caine_magazine(&self, actor: u32) -> Option<CaineMagazine> {
        let i = self.entities.gameplay_index(actor)?;
        self.entities.hero_kit(i)?.caine
    }
}

fn next_instance(ctx: &mut HeroKitContext<'_, '_>) -> u32 {
    let id = ctx.room.state.next_id;
    ctx.room.state.next_id += 1;
    id
}

fn publish(ctx: &mut HeroKitContext<'_, '_>, state: CaineMagazine, change: CaineAmmo) {
    ctx.kit_or_insert().caine = Some(state);
    ctx.events.push(
        CombatEvent::CaineAmmo {
            actor: ctx.caster_id(),
            change,
        }
        .into(),
    );
}

pub(super) fn update(ctx: &mut HeroKitContext<'_, '_>) -> CaineMagazine {
    let perk = if ctx.talent_special() == TalentSpecial::CaineDoubleBullets {
        CainePerk::DoubleBullets
    } else {
        CainePerk::Standard
    };
    let previous = ctx.kit().and_then(|k| k.caine);
    if let Some(state) = previous
        && state.perk == perk
        && state.control.is_none_or(|control| ctx.tick < control.until)
    {
        return state;
    }
    let controller = previous.map_or_else(
        || {
            let instance = next_instance(ctx);
            ctx.events.push(
                CombatEvent::CaineAmmo {
                    actor: ctx.caster_id(),
                    change: CaineAmmo::Controller { instance },
                }
                .into(),
            );
            instance
        },
        |clip| clip.controller,
    );
    let prior = previous.filter(|s| s.remaining > 0);
    let opening = previous.is_none()
        && ctx.tick <= 1
        && matches!(ctx.room.layout, crate::ecs::rules::Layout::Aral { .. });
    if opening || previous.is_some_and(|s| s.perk != perk) {
        let control = next_instance(ctx);
        let until = ctx.tick + CAINE_RELOAD_TICKS;
        let (empty, speed) = empty_clip(ctx, until);
        let state = CaineMagazine {
            controller,
            opening,
            perk,
            instance: 0,
            remaining: 0,
            control: Some(CaineTimer {
                instance: control,
                until,
            }),
            empty: Some(empty),
            speed: Some(speed),
            fast_cast: None,
        };
        publish(
            ctx,
            state,
            CaineAmmo::BeginReload {
                opening,
                replaced: prior.map(|s| s.instance),
                control,
                empty: empty.instance,
                speed: speed.instance,
            },
        );
        return state;
    }
    let instance = next_instance(ctx);
    let state = CaineMagazine {
        controller,
        opening: false,
        perk,
        instance: prior.map_or(instance, |s| s.instance),
        remaining: perk.capacity(),
        control: None,
        empty: None,
        speed: None,
        fast_cast: previous
            .and_then(|s| s.fast_cast)
            .filter(|f| f.until > ctx.tick),
    };
    let clear_empty = previous.is_some_and(|s| s.remaining == 0);
    publish(
        ctx,
        state,
        CaineAmmo::Load {
            perk,
            instance,
            opening: previous.is_some_and(|clip| clip.opening),
            clear_empty,
        },
    );
    state
}

fn empty_clip(ctx: &mut HeroKitContext<'_, '_>, until: u64) -> (CaineTimer, CaineTimer) {
    let empty = CaineTimer {
        instance: next_instance(ctx),
        until,
    };
    let speed = CaineTimer {
        instance: next_instance(ctx),
        until,
    };
    ctx.add_action_speed_boost(ctx.caster, 0.5, CAINE_RELOAD_TICKS as f32 / TICK_HZ as f32);
    (empty, speed)
}

/// Call only once the last bullet of a volley has been released. A volley
/// cut short by death or an empty clip never reaches this point.
pub(crate) fn finish_triple_tap(ctx: &mut HeroKitContext<'_, '_>) {
    let mut state = update(ctx);
    let tick = ctx.tick;
    let cancel_fast_cast = state
        .fast_cast
        .take()
        .filter(|timer| timer.until > tick)
        .map(|timer| timer.instance);
    let attack_recovery = ctx.strike_recovery(TRIPLE_TAP_ATTACK_RECOVERY_SECONDS);
    publish(
        ctx,
        state,
        CaineAmmo::TripleTapFinished {
            cancel_fast_cast,
            attack_recovery,
        },
    );
}

pub(crate) fn has_ammo(ctx: &mut HeroKitContext<'_, '_>) -> bool {
    update(ctx).remaining > 0
}

pub(crate) fn fire(ctx: &mut HeroKitContext<'_, '_>) -> bool {
    let mut state = update(ctx);
    if state.remaining == 0 {
        return false;
    }
    state.remaining -= 1;
    let until = ctx.tick + CAINE_RELOAD_TICKS;
    let control = next_instance(ctx);
    state.control = Some(CaineTimer {
        instance: control,
        until,
    });
    let empty = (state.remaining == 0).then(|| {
        let (empty, speed) = empty_clip(ctx, until);
        state.empty = Some(empty);
        state.speed = Some(speed);
        (empty.instance, speed.instance)
    });
    publish(
        ctx,
        state,
        CaineAmmo::Fire {
            instance: state.instance,
            remaining: state.remaining,
            control,
            empty,
        },
    );
    true
}

pub(super) fn once_more(ctx: &mut HeroKitContext<'_, '_>, rounds: u8) {
    let mut state = update(ctx);
    let instance = next_instance(ctx);
    let fast_cast = next_instance(ctx);
    state.opening = false;
    let clear_empty = state.empty.take().map(|empty| empty.instance);
    if state.remaining == 0 {
        state.instance = instance;
    }
    state.remaining = (state.remaining + rounds).min(state.perk.capacity());
    // B grants the rank's increment even when already full. The previous
    // 1205 still expires two seconds after the last shot.
    state.fast_cast = Some(CaineTimer {
        instance: fast_cast,
        until: ctx.tick + CAINE_FAST_CAST_TICKS,
    });
    ctx.reset_slot_cd_for_event(crate::AbilitySlot::A);
    let reset_c = ctx.talent_special() != TalentSpecial::CaineHigherExecuteNoRefresh;
    if reset_c {
        ctx.reset_slot_cd_for_event(crate::AbilitySlot::C);
    }
    publish(
        ctx,
        state,
        CaineAmmo::OnceMore {
            perk: state.perk,
            instance,
            rounds,
            clear_empty,
            fast_cast,
            reset_c,
        },
    );
}
