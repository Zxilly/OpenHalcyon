//! Death From Above, ARAL 08 #18803, #23878, #29617, #39321.
//! Both clients animate the missiles on a stationary 03f2 child. The
//! active interval, corpse and final slot release have different lifetimes.
use super::field::{CORPSE_TICKS, REVEAL_SECONDS};
use super::packets::grant_effect as grant;
use super::*;
use halcyon_protocol::{BuffDefinition as Def, EntitySpawnBody, MASK_HIDDEN};
use halcyon_sim::SkyeVolleyShape;

const FX_LEAD: u64 = TICK_HZ / 5;
const DEATH_GRACE: u64 = TICK_HZ / 10;

#[derive(Clone, Debug)]
pub(super) struct Volley {
    source: u32,
    owner: packets::ChildOwner,
    team: u8,
    pub(super) slot: u8,
    actor: u32,
    center: Position,
    shape: SkyeVolleyShape,
    active: u64,
    death: u64,
    masks: [u8; 8],
    reveal: u32,
    shape_delay: u32,
    fx_delay: u32,
    missiles: u32,
    zone: u32,
}

impl Volley {
    fn definition(&self) -> (CombatChildTemplate, Def, Def) {
        match self.shape {
            SkyeVolleyShape::Cluster => (
                CombatChildTemplate::SkyeMissileVolley,
                Def::SkyeClusterDelay,
                Def::SkyeClusterVolley,
            ),
            SkyeVolleyShape::Line { .. } => (
                CombatChildTemplate::SkyeLineMissileVolley,
                Def::SkyeLineDelay,
                Def::SkyeLineVolley,
            ),
        }
    }

    fn visibility(&self, world: &World) -> [u8; 8] {
        field::visibility(world, self.team, self.center, world.tick <= self.death)
    }

    fn fx(&self, tick: u64) -> Option<Message> {
        let start = self.active.saturating_sub(FX_LEAD);
        let until = start + seconds_to_ticks(REVEAL_SECONDS);
        (start..until).contains(&tick).then(|| {
            grant(
                self.actor,
                self.owner.wire,
                self.missiles,
                Def::SkyeMissilePfx,
                (until - tick) as f32 / TICK_HZ as f32,
                None,
            )
        })
    }

    fn active_zone(&self, tick: u64) -> Option<Message> {
        let end = self.death - DEATH_GRACE;
        (self.active..end).contains(&tick).then(|| {
            grant(
                self.actor,
                self.owner.wire,
                self.zone,
                self.definition().2,
                (end - tick) as f32 / TICK_HZ as f32,
                None,
            )
        })
    }

    fn declare(&self, world: &World, out: &mut Vec<Message>) {
        let tick = world.tick;
        let height = if world.is_aral_lane() {
            EntitySpawnBody::ARAL_FIELD_HEIGHT_BITS
        } else {
            EntitySpawnBody::GROUND_HEIGHT_BITS
        };
        let (template, delay, _) = self.definition();
        out.push(packets::spawn_child_entity(
            template,
            self.actor,
            self.owner,
            self.slot,
            self.team,
            [self.center.x, f32::from_bits(height), self.center.y],
            self.shape.forward().into(),
        ));
        out.push(grant(
            self.actor,
            self.owner.wire,
            self.reveal,
            Def::Revealed,
            -1.,
            None,
        ));
        if tick < self.active {
            out.push(grant(
                self.actor,
                self.owner.wire,
                self.shape_delay,
                delay,
                -1.,
                None,
            ));
        }
        if tick + FX_LEAD < self.active {
            out.push(grant(
                self.actor,
                self.owner.wire,
                self.fx_delay,
                Def::SkyeMissilePfxDelay,
                -1.,
                None,
            ));
        }
        out.extend(self.fx(tick));
        out.extend(self.active_zone(tick));
        field::show(self.actor, self.masks, None, out);
    }

    fn advance(
        &mut self,
        world: &World,
        state: &mut AbilityWireState,
        frames: &mut AbilityTickFrames,
    ) -> bool {
        let tick = world.tick;
        let mut out = Vec::new();
        let remove = tick >= self.death + CORPSE_TICKS;
        if remove {
            field::remove(self.actor, &mut out);
        } else if tick == self.death {
            field::death(self.actor, state, &mut out);
        } else {
            if tick + FX_LEAD == self.active {
                out.extend(self.fx(tick));
            }
            if tick == self.active {
                out.extend(self.active_zone(tick));
            }
            let masks = self.visibility(world);
            field::show(self.actor, masks, Some(self.masks), &mut out);
            self.masks = masks;
        }
        if !out.is_empty() {
            let delivery = TargetedDelivery::DeclaredChild {
                slot: self.slot,
                actor: self.actor,
            };
            frames.cast_and_launch.push((delivery, out));
        }
        !remove
    }
}

pub(super) fn begin(
    world: &World,
    state: &mut AbilityWireState,
    views: &[View],
    frames: &mut AbilityTickFrames,
    event: &HeroAbilityEvent,
) {
    let HeroAbilityEvent::SkyeVolleyStarted {
        source,
        center,
        shape,
        active_tick,
        end_tick,
    } = *event
    else {
        return;
    };
    let Some(i) = world.entities.gameplay_index(source) else {
        return;
    };
    let Some(slot) = state.alloc_child_slot() else {
        return;
    };
    let owner = packets::ChildOwner::declared(views, source);
    let mut out = vec![grant(
        owner.wire,
        owner.wire,
        state.alloc_buff(),
        Def::Revealed,
        REVEAL_SECONDS,
        None,
    )];
    let mut field = Volley {
        source,
        owner,
        slot,
        team: world.entities[i].team,
        actor: state.alloc_child_actor(),
        center,
        shape,
        active: active_tick,
        death: end_tick + DEATH_GRACE,
        masks: [MASK_HIDDEN; 8],
        reveal: state.alloc_buff(),
        shape_delay: state.alloc_buff(),
        fx_delay: state.alloc_buff(),
        missiles: state.alloc_buff(),
        zone: state.alloc_buff(),
    };
    field.masks = field.visibility(world);
    field.declare(world, &mut out);
    frames
        .cast_and_launch
        .push((TargetedDelivery::AllDeclared { actor: source }, out));
    state.volleys.push(field);
}

pub(super) fn hit(
    state: &mut AbilityWireState,
    frames: &mut AbilityTickFrames,
    source: u32,
    target: u32,
) {
    let slow = grant(
        u32::from(wire_id(target)),
        u32::from(wire_id(source)),
        state.alloc_buff(),
        Def::SkyeVolleySlow,
        0.1,
        None,
    );
    frames.cast_and_launch.push((
        TargetedDelivery::VisibleTo {
            source,
            target: Some(target),
        },
        vec![slow],
    ));
}

pub(super) fn advance(world: &World, state: &mut AbilityWireState, frames: &mut AbilityTickFrames) {
    if state.volleys.is_empty() {
        return;
    }
    let mut fields = std::mem::take(&mut state.volleys);
    fields.retain_mut(|field| field.advance(world, state, frames));
    state.volleys = fields;
}

impl AbilityWireState {
    pub(crate) fn resume_volleys(&self, world: &World, view: &View, out: &mut Vec<Message>) {
        for field in &self.volleys {
            if world.tick < field.death && view.knows(field.source) {
                field.declare(world, out);
            }
        }
    }
}
