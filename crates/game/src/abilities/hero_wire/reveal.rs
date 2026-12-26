//! Solo Rise c65272bb. These short applications describe an observed hit.
//! They never authorize a declaration, change fog, or reveal a hidden source.

use super::{
    AbilityTickFrames, AbilityWireState, CombatEvent, EntityTemplate, Event, Kind, Message,
    TICK_HZ, TargetedDelivery, View, World, seconds_to_ticks, wire_id,
};
use crate::replication::SeatTickFrame;
use crate::replication::impact::Delivered;
use crate::replication::impact::{ImpactMode, ImpactStyle, SightCue};
use halcyon_protocol::{BuffApplication, BuffDefinition as Def, BuffExtras, BuffPrefix, Opcode};
use halcyon_sim::{DamageOrigin, ImpactSight};

const SHORT_SIGHT_SECONDS: f32 = ImpactSight::SHORT_TICKS as f32 / TICK_HZ as f32;

// A 61 from the status snapshot would duplicate the 66 at Solar
// Storm's launch or the contact-specific 62 and 67 at impact.
pub(super) fn native_sight(world: &World, events: &[Event], actor: u32) -> bool {
    events.iter().any(|event| match *event {
        Event::HeroAbility(
            halcyon_sim::HeroAbilityEvent::VaryaStrikeHit { target, .. }
            | halcyon_sim::HeroAbilityEvent::CelesteJuliasLightSight { target, .. },
        ) if world.is_aral_lane() => target == actor,
        Event::Combat(CombatEvent::ContactOpened { source, target, .. })
            if world.is_aral_lane() =>
        {
            source == actor || target == actor
        }
        Event::HeroAbility(halcyon_sim::HeroAbilityEvent::ChillWinds { source, .. })
            if world.is_aral_lane() =>
        {
            source == actor
        }
        Event::Combat(CombatEvent::Damage {
            source,
            target,
            effect,
            ..
        }) => (source == actor || target == actor) && world.impact_sight(effect).is_short(),
        Event::Combat(CombatEvent::CastStarted {
            source,
            slot: halcyon_sim::AbilitySlot::A,
            energy_spent: Some(_),
            ..
        }) if source == actor && world.is_aral_lane() => true,
        Event::Combat(CombatEvent::ProjectileSpawned {
            source,
            def_override: Some(halcyon_sim::ProjectileDefinition::RingoHellfire),
            ..
        }) if world.is_aral_lane() => source == actor,
        Event::Combat(CombatEvent::Cast {
            source,
            slot: halcyon_sim::AbilitySlot::C,
            ..
        }) if source == actor => world
            .entities
            .gameplay_index(actor)
            .is_some_and(|idx| world.entities[idx].type_id == EntityTemplate::Celeste.as_raw()),
        _ => false,
    })
}

/// The two players gain mutual vision. A structure gains only the
/// target-side application and lane minions gain neither (ARAL 06 #5481/7391/8842 and ARAL 01 #4160/11474/17510).
pub(crate) fn impact_sight(
    out: &mut Vec<Message>,
    source: u32,
    target: u32,
    reveal: u32,
    kind: Kind,
) {
    use super::packets::grant_effect as grant;
    let source = u32::from(wire_id(source));
    let target = u32::from(wire_id(target));
    let first = reveal + u32::from(wire_id(0));
    if kind == Kind::Hero {
        out.push(grant(
            source,
            target,
            first,
            Def::RevealToBestowersTeam,
            SHORT_SIGHT_SECONDS,
            None,
        ));
    }
    if matches!(
        kind,
        Kind::Hero | Kind::Tower | Kind::Crystal | Kind::Armory
    ) {
        out.push(grant(
            target,
            source,
            first + 1,
            Def::RevealToBestowersTeam,
            SHORT_SIGHT_SECONDS,
            None,
        ));
    }
}

#[derive(Clone, Copy)]
pub(super) struct Active {
    source: u32,
    target: u32,
    prefix: BuffPrefix,
    expires: u64,
    visible: [bool; 2],
}

fn seen(world: &World, team: u8, index: usize) -> bool {
    world.entities.hp(index) > 0. && !world.is_stealthed(index) && world.visible_index(team, index)
}

impl Active {
    fn snapshot(self, world: &World, view: &View, team: Option<u8>) -> Option<Message> {
        let visible = |side, id| {
            view.knows(id)
                && world
                    .entities
                    .gameplay_index(id)
                    .is_some_and(|i| seen(world, side, i))
        };
        let eligible = |side| {
            self.visible.get(usize::from(side)) == Some(&true)
                && visible(side, self.target)
                && (visible(side, self.source)
                    || super::declared_dead_hero(world, view, self.source))
        };
        // A spectator can witness either side's complete contact. Never
        // combine two partial views or depend on a rejected declaration.
        if self.expires <= world.tick
            || !team.map_or_else(|| [0, 1].into_iter().any(eligible), eligible)
        {
            return None;
        }
        let mut prefix = self.prefix;
        prefix.set_duration((self.expires - world.tick) as f32 / TICK_HZ as f32);
        BuffApplication {
            prefix,
            extras: Some(BuffExtras {
                stacks: 1,
                words: [0; 4],
            }),
            suffix: &[],
        }
        .to_message()
        .ok()
    }
}

impl AbilityWireState {
    pub(crate) fn resume_sight(
        &self,
        world: &World,
        view: &View,
        team: Option<u8>,
        out: &mut Vec<Message>,
    ) {
        out.extend(
            self.rise_reveals
                .iter()
                .filter_map(|r| r.snapshot(world, view, team)),
        );
    }
}

/// In 8033dd36, 042E #3446 and #3467 bracket the hidden hero's 1046
/// (#3463). ARAL withholds ordinary movement in fog, so sample both ends
/// of the latest walk step here. Its displacement gives the heading without
/// disclosing the 03F8 destination. The cue expires without a reconnect grant.
pub(super) fn detection(
    world: &World,
    state: &mut AbilityWireState,
    source: u32,
    target: u32,
    duration: f32,
) -> Vec<Message> {
    let Some(index) = world.entities.gameplay_index(target) else {
        return Vec::new();
    };
    let actor = world.entities.view(index);
    let wire = wire_id(target);
    let mut messages = Vec::with_capacity(3);
    // The perk can detect a step from just before this tick's movement pass.
    if let Some(origin) = actor
        .walk_origin(world.tick)
        .or_else(|| actor.walk_origin(world.tick.saturating_sub(1)))
    {
        messages.push(Message::position(wire, origin.x, origin.y));
    }
    messages.push(apply(
        state,
        None,
        source,
        target,
        Def::YlvaPerkDetected,
        duration,
        [true; 2],
    ));
    let current = actor.position();
    messages.push(Message::position(wire, current.x, current.y));
    messages
}

/// ARAL 08 #7978..79 has a separate global indicator on Buckshot. Capture
/// 8033dd36 #4127..28 has the same pair on Celeste's basic attacks.
/// ARAL 02 #27481..83 grants true sight alone on each displaced unit.
/// Both are independent of the short reciprocal grants at impact.
pub(super) fn true_sight(
    world: &World,
    state: &mut AbilityWireState,
    source: u32,
    target: u32,
    duration: f32,
    indicator: bool,
) -> Vec<Message> {
    // A later public death identifies the source, but cannot establish
    // that either team saw the original hit.
    let participants = [source, target].map(|id| world.entities.gameplay_index(id));
    let visible = [0, 1].map(|team| {
        participants
            .iter()
            .all(|index| index.is_some_and(|i| seen(world, team, i)))
    });
    let tick = visible.contains(&true).then_some(world.tick);
    let grants = if indicator {
        &[Def::GloballyVisibleTrueSight, Def::ShowGloballyVisible][..]
    } else {
        &[Def::GloballyVisibleTrueSight][..]
    };
    state.rise_reveals.retain(|a| {
        (a.source, a.target) != (source, target)
            || !grants.iter().any(|d| a.prefix.definition == d.as_raw())
    });
    grants
        .iter()
        .map(|&def| apply(state, tick, source, target, def, duration, visible))
        .collect()
}

fn apply(
    state: &mut AbilityWireState,
    tick: Option<u64>,
    source: u32,
    target: u32,
    def: Def,
    duration: f32,
    visible: [bool; 2],
) -> Message {
    let mut prefix = BuffPrefix::timed_self(
        u32::from(wire_id(target)),
        state.alloc_buff(),
        def,
        duration,
    );
    prefix.source = u32::from(wire_id(source));
    let live = BuffApplication {
        prefix,
        extras: None,
        suffix: &[0; 6],
    }
    .to_message()
    .expect("compact Rise reveal");
    let Some(tick) = tick else {
        return live;
    };
    let expires = tick + seconds_to_ticks(duration);
    // At 50.042s the 9203 camp still has 9490, refreshed by 9526
    // and 9559. Its remaining duration is relative to the last hit.
    if def == Def::RevealToBestowersTeam
        && let Some(active) = state.rise_reveals.iter_mut().find(|a| {
            a.source == source && a.target == target && a.prefix.definition == def.as_raw()
        })
    {
        active.expires = expires;
        active.visible = visible;
    } else {
        state.rise_reveals.push(Active {
            source,
            target,
            prefix,
            expires,
            visible,
        });
    }
    live
}

pub(super) fn witnessed_lethal_impact(
    frame: &SeatTickFrame,
    source: u32,
    target: u32,
    aral: bool,
) -> bool {
    // A retained slot is not proof of delivery. On Rise, a hold is
    // also insufficient without the pre-death visibility snapshot.
    (aral || frame.visible_deaths.contains(&target))
        && frame.delivered.iter().any(|hit| {
            (hit.source, hit.target) == (source, target)
                && frame
                    .phase4_impacts_health
                    .get(hit.offset)
                    .is_some_and(|m| m.is(Opcode::HealthImpact))
        })
}

/// Hold the actual marker and its visual together, independent of any
/// other instance of the same effect. The recipient list has already
/// checked the caster, victim and previous hop against each scene.
#[derive(Clone, Debug)]
pub(super) struct Pending {
    pub source: u32,
    pub target: u32,
    pub marker: Def,
    pub message: Message,
    pub trailing: Option<Message>,
    pub reward: Option<super::varya::arc::Reward>,
    pub seats: Vec<usize>,
}

impl Pending {
    fn owns(&self, hit: &Delivered) -> bool {
        if (hit.source, hit.target) != (self.source, self.target) {
            return false;
        }
        use halcyon_sim::ImpactEffect as Effect;
        match self.marker {
            Def::VaryaChainBeamPrimary => hit.effect == Effect::VaryaChainPrimary,
            Def::VaryaChainBeamSecondary => hit.effect == Effect::VaryaChainSecondary,
            Def::VaryaSpearBeam => matches!(hit.effect, Effect::VaryaSpearHop { .. }),
            Def::VaryaBDamageBeam => hit.effect == Effect::VaryaArc,
            Def::VaryaSpearImpact => hit.effect == Effect::VaryaSpear,
            Def::VaryaStrikeHitA
            | Def::VaryaStrikeHitB
            | Def::VaryaStrikeHitC
            | Def::VaryaStrikeHitTalent => hit.effect == Effect::VaryaStrike,
            Def::VaryaBeamDamage => {
                hit.effect == Effect::Standard && hit.component == DamageOrigin::BasicAttack
            }
            _ => false,
        }
    }

    /// Claim in contact order, independently per viewer. An earlier
    /// spell or item on the same target cannot steal a basic attack.
    fn delivery(
        &self,
        frame: &SeatTickFrame,
        seat: usize,
        claimed: &[Hit],
    ) -> Option<(Delivered, usize)> {
        let mut hits = frame.delivered.iter().peekable();
        while let Some(hit) = hits.next() {
            if !self.owns(hit)
                || claimed
                    .iter()
                    .any(|h| h.seat == seat && h.offset == hit.offset && h.len > 0)
                || !frame
                    .phase4_impacts_health
                    .get(hit.offset)
                    .is_some_and(|m| m.is(Opcode::HealthImpact))
            {
                continue;
            }
            // 8410 at 51.667 s. Only the primary can have a companion
            // weapon point before 63. Equipment contacts are separate.
            let companion = self.marker == Def::VaryaChainBeamPrimary
                && hits.peek().is_some_and(|next| {
                    next.offset == hit.offset + 1
                        && (next.source, next.target) == (self.source, self.target)
                        && next.effect == halcyon_sim::ImpactEffect::Standard
                        && next.component == DamageOrigin::Ability
                        && frame
                            .phase4_impacts_health
                            .get(next.offset)
                            .is_some_and(|m| m.is(Opcode::HealthImpact))
                });
            return Some((*hit, 1 + usize::from(companion)));
        }
        None
    }

    fn route(
        &self,
        world: &World,
        views: &[View],
        deliveries: &[SeatTickFrame],
        cue: Option<&Envelope>,
        rewards: &[Message],
        frames: &mut AbilityTickFrames,
    ) {
        let aral = world.is_aral_lane();
        let arc_reward = aral && !rewards.is_empty();
        // Rise keeps an unwitnessed contact out of the impact stream, but the
        // caster still owns its energy.
        let refund = arc_reward || world.is_5v5_enabled() && !rewards.is_empty();
        let energy_only = || -> Vec<Message> {
            rewards
                .iter()
                .filter(|m| {
                    halcyon_protocol::ResourceChange::read(m)
                        .is_some_and(|c| c.resource() == halcyon_protocol::ActorResource::Energy)
                })
                .cloned()
                .collect()
        };
        for &seat in &self.seats {
            let delivery = TargetedDelivery::PrivateSeat(seat);
            let frame = deliveries.get(seat);
            let team = usize::from(world.entities[seat].team);
            let witnessed = cue.filter(|cue| cue.visible.get(team) == Some(&true));
            let contact = frame.and_then(|frame| self.delivery(frame, seat, &frames.rise_hits));
            let primary = self.marker == Def::VaryaChainBeamPrimary;
            let basic = self.marker == Def::VaryaBeamDamage;
            // Six Rise 963 pulses have no health change. Keep the pair in
            // the launch phase on Rise. ARAL #94716 and #98498 still have
            // item procs and subsequent hops in the impact stream.
            let no_damage = (primary || aral && basic)
                && (aral || !frame.is_some_and(|f| f.visible_deaths.contains(&self.target)));
            if let Some(cue) = witnessed
                && (contact.is_some() || aral && no_damage || arc_reward)
            {
                let (first, sight, offset, len) = contact.map_or((0, 0, 0, 0), |(hit, len)| {
                    (hit.first, hit.sight, hit.offset, len)
                });
                frames.rise_hits.push(Hit {
                    seat,
                    first,
                    sight,
                    offset,
                    len,
                    marker: Some(self.message.clone()),
                    before: if contact.is_some() {
                        cue.before.clone()
                    } else {
                        Vec::new()
                    },
                    after: cue.after.iter().chain(&self.trailing).cloned().collect(),
                    source: self.source,
                    rewards: rewards.to_vec(),
                    current: primary || basic,
                });
            } else {
                let mut launch = vec![self.message.clone()];
                if no_damage && let Some(cue) = witnessed {
                    launch.extend(cue.after.iter().cloned());
                }
                frames.cast_and_launch.push((delivery, launch));
                if let Some(beam) = &self.trailing {
                    frames
                        .impact_and_cleanup
                        .push((delivery, vec![beam.clone()]));
                }
                if refund {
                    let energy = energy_only();
                    if !energy.is_empty() {
                        frames.impact_and_cleanup.push((delivery, energy));
                    }
                }
            }
        }
        if refund {
            let source_index = world.entities.gameplay_index(self.source);
            let mut cached_energy: Option<Vec<Message>> = None;
            for (seat, view) in views.iter().enumerate() {
                if self.seats.contains(&seat) || !view.knows(self.source) {
                    continue;
                }
                let Some(viewer) = world.entities.get(seat) else {
                    continue;
                };
                let source_visible = source_index.is_some_and(|idx| seen(world, viewer.team, idx));
                if arc_reward && source_visible {
                    frames.rise_hits.push(Hit {
                        seat,
                        first: 0,
                        sight: 0,
                        offset: 0,
                        len: 0,
                        marker: None,
                        before: Vec::new(),
                        after: Vec::new(),
                        source: self.source,
                        rewards: rewards.to_vec(),
                        current: false,
                    });
                } else {
                    let energy = cached_energy.get_or_insert_with(energy_only);
                    if !energy.is_empty() {
                        frames
                            .impact_and_cleanup
                            .push((TargetedDelivery::PrivateSeat(seat), energy.clone()));
                    }
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Hit {
    pub(super) seat: usize,
    source: u32,
    first: usize,
    sight: usize,
    pub(super) offset: usize,
    pub(super) len: usize,
    marker: Option<Message>,
    before: Vec<Message>,
    after: Vec<Message>,
    rewards: Vec<Message>,
    pub(super) current: bool,
}

impl Hit {
    pub(super) fn place(&self, frame: &mut SeatTickFrame) {
        let impacts = &mut frame.phase4_impacts_health;
        let end = self.offset + self.len;
        let mut after = if self.rewards.is_empty() {
            Vec::new()
        } else {
            super::varya::arc::split_shield(
                impacts,
                &self.rewards,
                wire_id(self.source).into(),
                end,
            )
        };
        after.extend_from_slice(&self.after);
        impacts.splice(end..end, after);
        impacts.splice(self.sight..self.sight, self.before.iter().cloned());
        // ARAL 07 #52819..23 and #23931..35. The beam opens before Travel.
        // Both sight grants precede any 253 cancellation and the damage.
        if let Some(marker) = &self.marker {
            impacts.insert(self.first, marker.clone());
        }
    }
}

/// The two halves of a sight cue belong to one simulation event. A
/// shield-only hit still has an impact. The code that delivers that impact
/// checks declarations and pre-death sight independently for each viewer.
pub(super) struct Envelope {
    pub visible: [bool; 2],
    pub before: Vec<Message>,
    pub after: Option<Message>,
}

#[derive(Default)]
pub(super) struct Contacts {
    shared: std::collections::BTreeSet<(u32, u32)>,
}

impl Contacts {
    pub(super) fn damage(
        &mut self,
        world: &World,
        state: &mut AbilityWireState,
        event: &Event,
    ) -> Option<Envelope> {
        let Event::Combat(CombatEvent::Damage {
            source,
            target,
            amount,
            effect,
            presentation,
            ..
        }) = *event
        else {
            return None;
        };
        if presentation.is_some_and(|p| p.origin == DamageOrigin::ItemProc)
            || presentation.map_or(amount, |p| world.impact_damage(p, amount)) <= 0.
        {
            return None;
        }
        let mode = ImpactMode::from(world);
        let sight = ImpactStyle::resolve(mode, effect, presentation).sight;
        match sight {
            SightCue::None if mode != ImpactMode::Rise => return None,
            SightCue::HeroContact
                if !world
                    .entities
                    .gameplay_index(target)
                    .is_some_and(|index| world.entities[index].kind == Kind::Hero) =>
            {
                return None;
            }
            SightCue::OncePerPair if !self.shared.insert((source, target)) => return None,
            _ => {}
        }
        // ARAL 04 #5552 and #5618. Allocate each slow at its contact.
        // An immediately refreshed slow gets a new movement instance.
        let slow = match (sight, effect) {
            (
                SightCue::Gust(ticks),
                halcyon_sim::ImpactEffect::KarasWind {
                    movement_instance: Some(instance),
                    ..
                },
            ) => super::field::record_slow(
                state,
                world.tick,
                source,
                target,
                instance,
                ticks as f32 / TICK_HZ as f32,
                super::field::Slow::Gust,
            )
            .message(world.tick),
            _ => None,
        };
        Cue {
            source,
            target,
            beam: false,
            spell: sight != SightCue::None,
            true_sight: false,
        }
        .project(world, state, slow, Origin::Live, |_| true)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    Live,
    /// A declared field survived the caster. Its pulse is transient.
    DetachedField,
}

/// Build the two sides together so both use the same observed actors.
/// The contact plan schedules their delivery independently, including
/// shield-only hits and lethal contacts witnessed before the death.
pub(super) fn contact(
    world: &World,
    state: &mut AbilityWireState,
    source: u32,
    target: u32,
    effect: halcyon_sim::ImpactEffect,
    origin: Origin,
) -> Option<Envelope> {
    use halcyon_sim::ImpactEffect::{VaryaSpear, VaryaSpearHop};
    // 00 #6145..48 and #13171..73 have the same reciprocal sight with
    // and without HP loss. Only the spear adds true sight after contact.
    let spear = matches!(effect, VaryaSpear | VaryaSpearHop { .. });
    Cue {
        source,
        target,
        beam: spear,
        spell: world.impact_sight(effect).is_short(),
        true_sight: spear,
    }
    .project(world, state, None, origin, |_| true)
}

struct Cue {
    source: u32,
    target: u32,
    beam: bool,
    spell: bool,
    true_sight: bool,
}

impl Cue {
    fn project(
        self,
        world: &World,
        state: &mut AbilityWireState,
        slow: Option<Message>,
        origin: Origin,
        witnessed: impl Fn(u8) -> bool,
    ) -> Option<Envelope> {
        let Self {
            source,
            target,
            beam,
            spell,
            true_sight,
        } = self;
        let a = world.entities.gameplay_index(source)?;
        let attacker = &world.entities[a];
        let b = world.entities.gameplay_index(target);
        let victim = b.map(|index| &world.entities[index]);
        if source == target
            || victim.is_some_and(|v| attacker.team == v.team)
            || (victim.is_none() && !beam)
            || [source, target]
                .into_iter()
                .any(|id| wire_id(id) == u16::MAX)
            || (beam && attacker.type_id != EntityTemplate::Varya.as_raw())
        {
            return None;
        }
        let victim_kind = victim.map(|victim| victim.kind);
        let camp = match (attacker.kind, victim_kind, b) {
            (Kind::Hero, Some(Kind::Neutral), Some(b)) => Some((source, target, b)),
            (Kind::Neutral, Some(Kind::Hero), _) => Some((target, source, a)),
            _ => None,
        }
        .filter(|&(_, _, i)| {
            !beam
                && matches!(
                    EntityTemplate::from_raw(world.entities[i].type_id),
                    Some(
                        EntityTemplate::HealingTreant
                            | EntityTemplate::GoldTreant
                            | EntityTemplate::CrystalTreant
                            | EntityTemplate::BigBear
                            | EntityTemplate::SmallBear
                    )
                )
        });
        let skill_hit = spell
            && attacker.kind == Kind::Hero
            && matches!(
                victim_kind,
                Some(Kind::Hero | Kind::Tower | Kind::Crystal | Kind::Armory)
            );
        if !beam && !skill_hit && !true_sight && camp.is_none() {
            return None;
        }
        // At 45.403 s Varya's lethal 041E is still followed by 63 before
        // death. Only use that exception with a witnessed, delivered hit.
        let fallen = b.is_none_or(|index| world.entities.hp(index) <= 0.);
        let visible = [0, 1].map(|team| {
            if (origin == Origin::Live && !seen(world, team, a))
                || b.is_some_and(|index| world.is_stealthed(index))
            {
                return false;
            }
            if let Some(b) = b
                && !fallen
            {
                return world.visible_index(team, b);
            }
            // The 963 at 58.490 s still carries a 63 after the primary died.
            // No sight state from a fallen actor survives a reconnect.
            witnessed(team)
        });
        if !visible.contains(&true) {
            return None;
        }
        let tick = (!fallen && origin == Origin::Live).then_some(world.tick);
        let mut before = Vec::new();
        if let Some(slow) = slow {
            before.push(slow);
        }
        let mut reveal = |from, to, duration| {
            apply(
                state,
                tick,
                from,
                to,
                Def::RevealToBestowersTeam,
                duration,
                visible,
            )
        };
        if let Some((hero, neutral, _)) = camp {
            // 274 camp hits in either direction always use the hero as source.
            before.push(reveal(hero, neutral, 2.2));
        } else if skill_hit {
            // Eleven reciprocal pairs against heroes and four single tower hits.
            if victim_kind == Some(Kind::Hero) {
                before.push(reveal(target, source, SHORT_SIGHT_SECONDS));
            }
            before.push(reveal(source, target, SHORT_SIGHT_SECONDS));
        }
        let after = true_sight.then(|| {
            apply(
                state,
                tick,
                source,
                target,
                Def::RevealToBestowersTeamTrueSight,
                1.0,
                visible,
            )
        });
        Some(Envelope {
            visible,
            before,
            after,
        })
    }
}

pub(super) fn collect(
    world: &World,
    state: &mut AbilityWireState,
    views: &[View],
    deliveries: &[SeatTickFrame],
    frames: &mut AbilityTickFrames,
) {
    state.rise_reveals.retain(|active| {
        // A witnessed grant outlives its caster. Snapshot delivery still
        // requires both slots and a living, visible target.
        active.expires > world.tick
            && world
                .entities
                .gameplay_index(active.target)
                .is_some_and(|i| world.entities.hp(i) > 0. && !world.is_stealthed(i))
            && world
                .entities
                .gameplay_index(active.source)
                .is_some_and(|i| {
                    (world.entities.hp(i) > 0. && !world.is_stealthed(i))
                        || (world.entities[i].kind == Kind::Hero && world.entities.hp(i) <= 0.)
                })
    });
    // The 101 Rise true-sight applications and ARAL 00/07 agree on
    // basic hits and primary/secondary hops. Storm hits only get 62.
    for pending in std::mem::take(&mut frames.pending_beams) {
        let Pending {
            source,
            target,
            marker,
            ..
        } = pending;
        let spell = matches!(
            marker,
            Def::VaryaSpearImpact
                | Def::VaryaSpearBeam
                | Def::VaryaBDamageBeam
                | Def::VaryaStrikeHitA
                | Def::VaryaStrikeHitB
                | Def::VaryaStrikeHitC
                | Def::VaryaStrikeHitTalent
        );
        let true_sight = matches!(
            marker,
            Def::VaryaBeamDamage
                | Def::VaryaChainBeamPrimary
                | Def::VaryaChainBeamSecondary
                | Def::VaryaSpearImpact
                | Def::VaryaSpearBeam
        );
        let witnessed = |team| {
            views
                .iter()
                .zip(&world.entities)
                .enumerate()
                .any(|(seat, (view, viewer))| {
                    viewer.team == team
                        && (deliveries.get(seat).is_some_and(|frame| {
                            witnessed_lethal_impact(frame, source, target, world.is_aral_lane())
                        }) || ((marker == Def::VaryaChainBeamPrimary
                            || world.is_aral_lane() && marker == Def::VaryaBeamDamage)
                            && view.knows(target)
                            && view.mirror.can_emit_respawn(target)))
                })
        };
        let cue = Cue {
            source,
            target,
            beam: true,
            spell,
            true_sight,
        }
        .project(world, state, None, Origin::Live, witnessed);
        // The refund belongs to the caster: a contact whose target is already gone
        // has no cue, but its energy and barrier still have to reach observers.
        let caster_rewards = world.is_aral_lane() || world.is_5v5_enabled();
        let rewards = if cue.is_some() || caster_rewards {
            pending
                .reward
                .map(|r| r.apply(state, world.tick))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if let Some(cue) = &cue {
            frames.impact_and_cleanup.push((
                TargetedDelivery::Observers {
                    source,
                    target: Some(target),
                },
                cue.before
                    .iter()
                    .chain(&cue.after)
                    .chain(&rewards)
                    .cloned()
                    .collect(),
            ));
        } else if caster_rewards && !rewards.is_empty() {
            frames.impact_and_cleanup.push((
                TargetedDelivery::Observers {
                    source,
                    target: None,
                },
                rewards.clone(),
            ));
        }
        pending.route(world, views, deliveries, cue.as_ref(), &rewards, frames);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::aral::{attack_items, fixtures};

    #[test]
    fn varya_storm_and_basic_attack_on_the_same_hero_keep_their_own_reveals() {
        // ARAL 00, 471.1769 s. A weapon contact with Alternating Current
        // and vamp, followed by a spell on the same actor in the same batch.
        let recorded: std::collections::BTreeMap<_, _> = fixtures::indexed(include_str!(
            "../../modes/aral/fixtures/varya_concurrent.tsv"
        ))
        .map(|(_, index, m)| (index, m))
        .collect();
        let messages = |ids: &[usize]| ids.iter().map(|i| recorded[i].clone()).collect::<Vec<_>>();
        let basic = Hit {
            seat: 0,
            source: 5,
            first: 1,
            sight: 1,
            offset: 1,
            len: 1,
            marker: Some(recorded[&85394].clone()),
            before: Vec::new(),
            after: messages(&[85400, 85401]),
            current: true,
            rewards: Vec::new(),
        };
        let storm = Hit {
            first: 3,
            sight: 3,
            offset: 3,
            marker: Some(recorded[&85437].clone()),
            before: messages(&[85438, 85439]),
            after: Vec::new(),
            current: false,
            ..basic.clone()
        };
        for hits in [[&basic, &storm], [&storm, &basic]] {
            let mut frame = SeatTickFrame {
                phase4_impacts_health: messages(&[85395, 85396, 85398, 85440]),
                phase5_cleanup_clock: messages(&[85422]),
                ..Default::default()
            };
            let mut hits = hits;
            hits.sort_by_key(|h| h.offset);
            for hit in hits.into_iter().rev() {
                hit.place(&mut frame);
            }
            attack_items::place_current_markers(&mut frame.phase4_impacts_health);
            assert!(frame.phase3_cast_launch.is_empty());
            assert_eq!(
                frame.phase4_impacts_health,
                messages(&[
                    85394, 85395, 85396, 85398, 85400, 85401, 85437, 85438, 85439, 85440
                ])
            );
            assert_eq!(frame.phase5_cleanup_clock, messages(&[85422]));
        }
    }

    #[test]
    fn varya_arc_hits_without_health_impact_split_tail_barrier_and_keep_energy() {
        use halcyon_protocol::{ActorResource, ResourceChange};

        let actor = u32::from(wire_id(5));
        let delta = |resource: ActorResource, value: f32| {
            ResourceChange {
                actor,
                value,
                index: resource.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message()
        };
        let barrier_buff = |inst: u32| {
            super::super::packets::grant_effect(actor, actor, inst, Def::VaryaBBarrier, 2.0, None)
        };
        let damaged_hit = Hit {
            seat: 0,
            source: 5,
            first: 0,
            sight: 0,
            offset: 0,
            len: 1,
            marker: None,
            before: Vec::new(),
            after: Vec::new(),
            rewards: vec![
                delta(ActorResource::Energy, 170.0),
                barrier_buff(1),
                delta(ActorResource::Barrier, 64.0),
                delta(ActorResource::Barrier, 64.0),
                barrier_buff(2),
                delta(ActorResource::Barrier, 64.0),
            ],
            current: false,
        };
        let invulnerable_hit = Hit {
            first: 0,
            sight: 0,
            offset: 0,
            len: 0,
            rewards: vec![
                delta(ActorResource::Energy, 170.0),
                barrier_buff(3),
                delta(ActorResource::Barrier, 64.0),
                barrier_buff(4),
                delta(ActorResource::Barrier, 64.0),
            ],
            ..damaged_hit.clone()
        };
        let mut frame = SeatTickFrame {
            phase4_impacts_health: vec![
                Message::health_impact(u32::from(wire_id(1)), actor, -150.0, 74, 0, 0),
                delta(ActorResource::Barrier, 320.0),
            ],
            ..Default::default()
        };
        // Process in descending offset order just like AbilityTickFrames::place_contacts.
        damaged_hit.place(&mut frame);
        invulnerable_hit.place(&mut frame);

        let energy_sum: f32 = frame
            .phase4_impacts_health
            .iter()
            .filter_map(ResourceChange::read)
            .filter(|c| c.actor == actor && c.resource() == ActorResource::Energy)
            .map(|c| c.value)
            .sum();
        let barrier_sum: f32 = frame
            .phase4_impacts_health
            .iter()
            .filter_map(ResourceChange::read)
            .filter(|c| c.actor == actor && c.resource() == ActorResource::Barrier)
            .map(|c| c.value)
            .sum();
        assert!((energy_sum - 340.0).abs() < 0.001, "energy={energy_sum}");
        assert!((barrier_sum - 320.0).abs() < 0.001, "barrier={barrier_sum}");
    }
}
