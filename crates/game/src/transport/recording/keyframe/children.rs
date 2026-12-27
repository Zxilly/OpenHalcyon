//! Checkpoint the combat actors that were actually declared to this seat.

use super::super::gameplay::aral_mine;
use super::{BTreeMap, BTreeSet, Batch, Message, Opcode};
use crate::abilities::hero_wire::child::{Checkpoint, ChildPresentation};
use halcyon_data::CombatChildTemplate;
use halcyon_protocol::{
    ActorResource, AttributeChange, BuffDefinition, BuffPrefix, EntitySpawnBody, ForcedMove,
    HeroSpawnBody, ImpactBody, ResourceChange, TeleportToBody, VisibilityBody,
};
use halcyon_sim::NativeItemStat;

// ARAL 07/08: 041C declares a mine's lifetime as HP. Both its drains
// and attacks consume that same pool. Never infer an unobserved drain
// from the clock, or fill missing visibility rows from the owner's team.
#[derive(Default)]
struct Mine {
    health: Option<AttributeChange>,
    visibility: [Option<VisibilityBody>; 8],
}

impl Mine {
    fn append(&self, out: &mut Batch) {
        out.extend(self.health.map(AttributeChange::message));
        out.extend(
            self.visibility
                .iter()
                .flatten()
                .map(|row| Message::actor_visibility(row.actor, row.index, row.state, row.masks)),
        );
    }
}

struct Child {
    body: EntitySpawnBody,
    presentation: ChildPresentation,
    birth: u64,
    implicit_end: Option<u64>,
    movement: Option<(u64, ForcedMove)>,
    mine: Option<Box<Mine>>,
}
impl Child {
    // Both fields keep delivering changes to their witnesses until
    // explicit destruction, even when the caster leaves sight.
    fn witnessed_field(&self) -> Option<CombatChildTemplate> {
        CombatChildTemplate::from_raw(u16::try_from(self.body.template).ok()?).filter(|template| {
            matches!(
                template,
                CombatChildTemplate::KestrelTrap | CombatChildTemplate::LyraSigil
            )
        })
    }

    fn active(&self, tick: u64) -> bool {
        self.implicit_end.is_none_or(|end| tick < end)
    }

    fn append(&self, tick: u64, out: &mut Batch) {
        let mut body = self.body.clone();
        let mut resume = None;
        if let Some((start, motion)) = self.movement {
            let elapsed = tick.saturating_sub(start) as f32 / halcyon_sim::TICK_HZ as f32;
            let [x, _, z] = body.position;
            let [end_x, _, end_z] = motion.destination;
            let distance = (end_x - x).hypot(end_z - z);
            let traveled = motion.speed * elapsed;
            if traveled < distance {
                let fraction = traveled / distance;
                for (coord, goal) in body.position.iter_mut().zip(motion.destination) {
                    *coord += (goal - *coord) * fraction;
                }
                resume = Some(motion.message());
            } else {
                body.position = motion.destination;
            }
        }
        out.push(body.encode());
        out.extend(resume);
        if let Some(mine) = &self.mine {
            mine.append(out);
        }
    }
}

#[derive(Default)]
pub(super) struct CombatChildren(BTreeMap<u32, Child>);

impl CombatChildren {
    fn mine_mut(&mut self, actor: u32) -> Option<&mut Mine> {
        self.0.get_mut(&actor)?.mine.as_deref_mut()
    }

    pub(super) fn extended_grant(&self, actor: u32) -> bool {
        self.0.get(&actor).is_some_and(|child| child.mine.is_none())
    }

    pub(super) fn field_controller(&self, prefix: BuffPrefix) -> bool {
        use BuffDefinition::*;
        self.0.get(&prefix.target).is_some_and(|child| {
            if child.body.owner_actor() != Some(prefix.source) {
                return false;
            }
            let def = BuffDefinition::from_raw(prefix.definition);
            match child.witnessed_field() {
                Some(CombatChildTemplate::KestrelTrap) => {
                    matches!(def, Some(KestrelTrapPerkStealth | KestrelTrapPerkArming))
                }
                Some(CombatChildTemplate::LyraSigil) => {
                    matches!(def, Some(Revealed | LyraSpiritFlame))
                }
                _ => {
                    child.mine.is_some()
                        && matches!(
                            def,
                            Some(
                                YlvaTrap
                                    | YlvaTrapArming
                                    | YlvaTrapArmed
                                    | YlvaTrapAftermath
                                    | Untargetable
                            )
                        )
                }
            }
        })
    }

    pub(super) fn expire(&mut self, tick: u64, mut retire: impl FnMut(u32)) {
        self.0.retain(|&actor, child| {
            let active = child.active(tick);
            if !active {
                retire(actor);
            }
            active
        });
    }

    pub(super) fn reset_mines(&mut self, mut retire: impl FnMut(u32)) {
        self.0.retain(|&actor, child| {
            if child.presentation.is_mine() {
                retire(actor);
                return false;
            }
            true
        });
    }

    // Only sanitized live messages reach this cache. Inara's observer is
    // outside CombatChildTemplate and has a separate checkpoint projection.
    pub(super) fn observe(&mut self, tick: u64, message: &Message, mut retire: impl FnMut(u32)) {
        if self.0.is_empty() && !message.is(Opcode::EntitySpawn) {
            return;
        }
        if message.is(Opcode::ModifyActorAttribute) {
            if let Some(change) = AttributeChange::read(message)
                && change.index == NativeItemStat::Health.wire_index()
                && change.source == u32::MAX
                && change.layer == 0
                && change.set_mode == 1
                && let Some(mine) = self.mine_mut(change.actor)
            {
                mine.health = Some(change);
            }
            return;
        }
        if message.is(Opcode::ModifyActorResource) {
            if let Some(change) = ResourceChange::read(message)
                && change.resource() == ActorResource::Hp
                && let Some(health) = self
                    .mine_mut(change.actor)
                    .and_then(|mine| mine.health.as_mut())
            {
                health.value = if change.set_mode == 0 {
                    health.value + change.value
                } else {
                    change.value
                };
            }
            return;
        }
        if message.is(Opcode::HealthImpact) {
            if let Ok(hit) = ImpactBody::read_body(&message.body)
                && let Some(health) = self
                    .mine_mut(hit.target)
                    .and_then(|mine| mine.health.as_mut())
            {
                health.value += hit.operand;
            }
            return;
        }
        if message.is(Opcode::AutoMoveTo) {
            if let Some(motion) = message.forced_move()
                && motion.speed > 0.
                && let Some(child) = self.0.get_mut(&motion.actor)
                && child.presentation.checkpoint == Checkpoint::Flight
            {
                child.movement = Some((tick, motion));
            }
            return;
        }
        if message.is(Opcode::ModifyVisibility) {
            if let Ok(vis) = VisibilityBody::read_body(&message.body)
                && let Some(child) = self.0.get_mut(&vis.actor)
            {
                let index = usize::from(vis.index);
                if let Some(mine) = &mut child.mine {
                    if let Some(row) = mine.visibility.get_mut(index) {
                        *row = Some(vis);
                    }
                } else if matches!(
                    child.presentation.checkpoint,
                    Checkpoint::Flight | Checkpoint::Visibility
                ) && let Some(mask) = child.body.visibility_mask.get_mut(index)
                {
                    *mask = vis.masks[0];
                }
            }
            return;
        }
        if message.is(Opcode::TeleportTo) {
            if let Ok((body, _)) = TeleportToBody::read_with_padding(&message.body)
                && let Some(child) = self.0.get_mut(&body.actor)
            {
                child.body.position = body.position;
                child.movement = None;
            }
            return;
        }
        let Ok((spawn, _)) = EntitySpawnBody::read_padded(&message.body) else {
            return;
        };
        let mine = aral_mine(&spawn);
        // A rejoining seat repeats active declarations. The new transform
        // is authoritative, but replaying the birth must not renew a warning.
        let mut birth = tick;
        self.0.retain(|&actor, previous| {
            if actor == spawn.actor
                && previous.body.template == spawn.template
                && previous.body.owner_actor() == spawn.owner_actor()
            {
                birth = previous.birth;
                return false;
            }
            if actor == spawn.actor || previous.body.slot == spawn.slot {
                retire(actor);
                return false;
            }
            true
        });
        let Ok(template) = u16::try_from(spawn.template) else {
            return;
        };
        let Some(presentation) = ChildPresentation::for_spawn(template) else {
            return;
        };
        if presentation.is_mine() {
            // A fresh 03F2 carries its own complete controller list. Death
            // can leave a final 1054 even after the old actor is retired.
            retire(spawn.actor);
        }
        self.0.insert(
            spawn.actor,
            Child {
                body: if mine {
                    spawn
                } else {
                    presentation.snapshot(spawn)
                },
                presentation,
                birth,
                implicit_end: presentation.implicit_end(birth),
                movement: None,
                mine: mine.then(Box::default),
            },
        );
    }

    pub(super) fn remove(&mut self, actor: u32) {
        self.0.remove(&actor);
    }

    #[cfg(test)]
    pub(super) fn contains(&self, actor: u32) -> bool {
        self.0.contains_key(&actor)
    }

    pub(super) fn marker_end(&self, prefix: BuffPrefix) -> Option<u64> {
        let child = self.0.get(&prefix.target)?;
        if child.body.owner_actor() != Some(prefix.source) {
            return None;
        }
        child
            .presentation
            .marker_end(prefix.definition, child.birth)
    }

    pub(super) fn append(
        &self,
        tick: u64,
        visible: &mut BTreeSet<u32>,
        out: &mut Batch,
        deltas: &[Message],
    ) {
        if self.0.is_empty() {
            return;
        }
        // A reconnect can carry the same birth or replace its slot in
        // the first live batch. Emit only the incoming declaration.
        let fresh_scene = super::fresh_scene(deltas);
        let (pending_actors, pending_slots): (BTreeSet<_>, BTreeSet<_>) = deltas
            .iter()
            .filter(|m| m.is(Opcode::EntitySpawn))
            .filter_map(|m| EntitySpawnBody::read_padded(&m.body).ok())
            .map(|(body, _)| (body.actor, body.slot))
            .unzip();
        for record in self.0.values() {
            let child = &record.body;
            // render_before runs before the boundary tick's live observe,
            // including when the simulation emits no explicit removal.
            if record.active(tick)
                && !(fresh_scene && record.presentation.is_mine())
                && child.owner_actor().is_some_and(|owner| {
                    // A mine can remain visible while its registered owner
                    // is dead or hidden. Only a delivered 03F2 establishes it.
                    visible.contains(&owner)
                        || ((record.mine.is_some() || record.witnessed_field().is_some())
                            && out.iter().any(|m| {
                                m.is(Opcode::HeroSpawn)
                                    && HeroSpawnBody::read_summary_prefix(&m.body)
                                        .is_ok_and(|hero| hero.actor == owner)
                            }))
                })
                && !pending_actors.contains(&child.actor)
                && !pending_slots.contains(&child.slot)
                && visible.insert(child.actor)
            {
                record.append(tick, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Effects, RiseAbilityTimers, Snapshot, TickPhase};
    use super::*;
    use crate::transport::recording::is_recordable_message;
    use halcyon_protocol::{
        BuffApplication, BuffDefinition, BuffPrefix, DestroyEntityBody, EntityStatMask, Fields,
        HeroSpawnBody,
    };
    use halcyon_sim::TICK_HZ;

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn c65272bb_baron_warning_preserves_its_live_identity_across_chunks() {
        // Original 03F2 at 39.123s and the following checkpoint at 40.032s.
        // The local allocator uses a different slot and actor pool.
        let birth = bytes(concat!(
            "000001065b65dad4000022cfc01a69943d75be29c2633804bf7fe35c00000000",
            "3cf229c900000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000001941e1ff2541e1ff",
            "00000100000000000000000000000000000005f34e010001ff0200000000",
        ));
        let expected = bytes(concat!(
            "000001065b65dad4000022cfc01a69943d75be29c2633804bf7fe35c00000000",
            "3cf229c948127c0048127c000000000000000000000000000000000000000000",
            "00000000000000000000000000000000000000003f8000000101010101010101",
            "00010f00000000000000000000000000000005f34e000001ff02",
        ));
        let (body, _) = EntitySpawnBody::read_padded(&birth).unwrap();
        let restored =
            ChildPresentation::for_template(CombatChildTemplate::BaronAWarning).snapshot(body);
        assert_eq!(restored.encode().body, expected);

        let live = Message::known(
            Opcode::ApplyBuffCompact,
            bytes("000022cf000005f3bc00000022d0024b000000000000"),
        );
        let reference = Message::known(
            Opcode::ApplyBuffExtended,
            bytes("000022cf000005f334ac000022d0024b000100000000000000000000000000000000"),
        );
        let mut effects = Effects::default();
        let tick = 39 * TICK_HZ + 2;
        effects.observe(tick, &[Message::known(Opcode::EntitySpawn, birth), live]);
        let visible = BTreeSet::from([0x22cf, 0x05f3]);
        let mut out = Vec::new();
        effects.append_snapshot(tick + 18, &visible, &mut out, true);
        assert_eq!(out.len(), 1);
        let Ok(Fields::BuffApplication(mut expected)) = reference.fields() else {
            panic!("missing reference checkpoint")
        };
        // The simulation advances 18 ticks (0.9 s) between the snapshots.
        assert!((expected.prefix.duration() - 0.3).abs() < 1. / TICK_HZ as f32);
        expected.prefix.set_duration(0.3);
        assert_eq!(out[0], expected.to_message().unwrap());
        out.clear();
        effects.append_snapshot(tick + 24, &visible, &mut out, true);
        assert!(out.is_empty());
    }

    #[test]
    fn c65272bb_neutral_field_restores_visibility_and_the_original_marker_clock() {
        // #26256..26257, #26276..26277, #26308. The first visibility
        // update clears the observer row. The next tick promotes it.
        let birth = Message::known(
            Opcode::EntitySpawn,
            bytes(concat!(
                "000001334dd5b7d000003289c19c85803d75be29c2261e8dbeec96ea00000000",
                "3f63078700000000000000000000000000000000000000000000000000000000",
                "0000000000000000000000000000000000000000000000004941e1ff5541e1ff",
                "01000000000000000000000000000000000023f86f010001ff0000000000",
            )),
        );
        let marker = Message::known(
            Opcode::ApplyBuffCompact,
            bytes("00003289000023f8bc000000328c00df000000000000"),
        );
        let row = |hex| Message::known(Opcode::ModifyVisibility, bytes(hex));
        let mut effects = Effects::default();
        let tick = 1795;
        effects.observe(
            tick,
            &[
                birth,
                marker,
                row("0000328900010000000000000000"),
                row("0000328901010100000000000000"),
            ],
        );
        effects.observe(tick + 1, &[row("0000328900010f00000000000000")]);
        let snapshot = |effects: &Effects, offset| {
            let mut visible = BTreeSet::from([9208]);
            let mut out = Vec::new();
            effects
                .children
                .append(tick + offset, &mut visible, &mut out, &[]);
            effects.append_snapshot(tick + offset, &visible, &mut out, true);
            out
        };
        let restored = snapshot(&effects, 5);
        assert_eq!(restored.len(), 2);
        // #26594 and #26686. 1.529 s at the recorded time, 1.55 s
        // when sampling the nearest preceding 20 Hz simulation tick.
        assert_eq!(
            restored[0].body,
            bytes(concat!(
                "000001334dd5b7d000003289c19c85803d75be29c2261e8dbeec96ea00000000",
                "3f63078748127c0048127c000000000000000000000000000000000000000000",
                "00000000000000000000000000000000000000003f8000000101010101010101",
                "0f010000000000000000000000000000000023f86f000001ff00",
            ))
        );
        let expected = Message::known(
            Opcode::ApplyBuffExtended,
            bytes("00003289000023f83e1e0000328c00df000100000000000000000000000000000000"),
        );
        let Ok(Fields::BuffApplication(mut expected)) = expected.fields() else {
            panic!("missing 223")
        };
        assert!((expected.prefix.duration() - 1.55).abs() < 1. / TICK_HZ as f32);
        expected.prefix.set_duration(1.55);
        assert_eq!(restored[1], expected.to_message().unwrap());
        assert_eq!(snapshot(&effects, 35).len(), 2);
        assert!(snapshot(&effects, 36).is_empty());
        effects.observe(
            tick + 36,
            &[Message::known(
                Opcode::ActorDeath,
                bytes("00003289ffffffff000000000000"),
            )],
        );
        assert!(snapshot(&effects, 36).is_empty());
    }

    fn birth(template: CombatChildTemplate, actor: u32) -> Message {
        let mut body = EntitySpawnBody::new(
            u32::from(template.as_raw()),
            template.default_skin_hash(),
            actor,
            155,
            2,
        );
        body.position = [7., f32::from_bits(EntitySpawnBody::GROUND_HEIGHT_BITS), 2.];
        body.forward = [1., 0., 0.];
        body.set_owner_actor(Some(1505));
        body.visibility_required = EntitySpawnBody::VISIBILITY_ALL_REQUIRED;
        if template == CombatChildTemplate::LyraSigil {
            body.position[1] = f32::from_bits(EntitySpawnBody::ARAL_FIELD_HEIGHT_BITS);
            body.visibility_mask[usize::from(body.team_index)] =
                halcyon_protocol::VISIBILITY_BIT_NORMAL;
        } else {
            body.visibility_mask[..3].fill(EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
        }
        body.set_stat_mask(EntityStatMask::Pristine);
        let mut message = body.encode();
        message.pad_transport_body();
        assert!(is_recordable_message(message.clone()));
        message
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            buff_boundary: 0,
            skye_owners: Default::default(),
            tick: 10 * TICK_HZ,
            phase: TickPhase::Before,
            solo_rise: true,
            ability_timers: RiseAbilityTimers::default(),
            reboots: Vec::new(),
            roster: vec![],
            settings: Message::known(Opcode::MatchSettings, []),
            scene: Message::known(Opcode::SceneSettings, []),
            actors: vec![HeroSpawnBody::new(261, 0, 1505, 21, 2).encode()],
            visible: BTreeSet::from([1505]),
            masked_blitz: Vec::new(),
            masked_units: Default::default(),
        }
    }

    fn declarations(batch: &[Message]) -> Vec<EntitySpawnBody> {
        batch
            .iter()
            .filter(|m| m.is(Opcode::EntitySpawn))
            .map(|m| EntitySpawnBody::read_body(&m.body).unwrap())
            .collect()
    }

    #[test]
    fn lyra_sigil_remains_declared_while_the_owner_is_masked() {
        use crate::abilities::hero_wire::packets::apply_buff;
        let mut snap = snapshot();
        snap.visible.clear();
        let mut effects = Effects::default();
        let actor = 40_276;
        let rows = [
            birth(CombatChildTemplate::LyraSigil, actor),
            apply_buff(actor, 1505, 55645, BuffDefinition::Revealed, -1.).unwrap(),
            apply_buff(actor, 1505, 55646, BuffDefinition::LyraSpiritFlame, -1.).unwrap(),
        ];
        effects.observe(60, &rows);
        let frame = snap.render(&effects);
        assert_eq!(declarations(&frame).len(), 1);
        assert_eq!(
            frame
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(b)) if b.prefix.target == actor =>
                        Some((b.prefix.source, b.prefix.instance)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [(1505, 55645), (1505, 55646)]
        );
        snap.actors.clear();
        assert!(declarations(&snap.render(&effects)).is_empty());
    }

    #[test]
    fn witnessed_kestrel_trap_keeps_both_timers_without_revealing_its_owner() {
        use crate::abilities::hero_wire::packets::apply_buff;
        let mut snap = snapshot();
        snap.visible.clear();
        let mut effects = Effects::default();
        let actor = 40_028;
        let rows = [
            birth(CombatChildTemplate::KestrelTrap, actor),
            apply_buff(
                actor,
                1505,
                13720,
                BuffDefinition::KestrelTrapPerkStealth,
                12.,
            )
            .unwrap(),
            apply_buff(
                actor,
                1505,
                13721,
                BuffDefinition::KestrelTrapPerkArming,
                12.,
            )
            .unwrap(),
        ];
        effects.observe(7, &rows);
        let frame = snap.render(&effects);
        assert_eq!(declarations(&frame).len(), 1);
        assert_eq!(
            frame
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(b)) if b.prefix.target == actor =>
                        Some((b.prefix.source, b.prefix.instance, b.prefix.duration_bits)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [(1505, 13720, 0x40b3), (1505, 13721, 0x40b3)]
        );
        snap.actors.clear();
        assert!(declarations(&snap.render(&effects)).is_empty());
        snap.actors = snapshot().actors;
        effects.observe(247, &[DestroyEntityBody { actor }.encode_padded()]);
        snap.tick = 248;
        assert!(declarations(&snap.render(&effects)).is_empty());
    }

    #[test]
    fn gauntlet_warning_has_one_window_even_when_rejoined_at_a_chunk_boundary() {
        let rows = crate::modes::aral::fixtures::indexed(include_str!(
            "../../../modes/aral/fixtures/ardan_gauntlet.tsv"
        ))
        .map(|(_, ix, m)| (ix, m))
        .collect::<BTreeMap<_, _>>();
        let mut snap = snapshot();
        snap.actors = vec![HeroSpawnBody::new(257, 0, 1500, 0, 1).encode()];
        snap.visible = BTreeSet::from([1500]);
        for first in [22520, 43531, 65704, 83600, 97462] {
            let delta = [rows[&first].clone(), rows[&(first + 1)].clone()];
            let birth = EntitySpawnBody::read_padded(&delta[0].body).unwrap().0;
            let Fields::BuffApplication(marker) = delta[1].fields().unwrap() else {
                panic!("missing Gauntlet marker")
            };
            let key = (birth.actor, marker.prefix.instance);
            for solo in [false, true] {
                snap.solo_rise = solo;
                let mut effects = Effects::default();
                let start = 10 * TICK_HZ - 22;
                effects.observe(start, &delta);
                snap.tick = start + 21;
                let active = snap.render(&effects);
                assert_eq!(declarations(&active)[0].actor, birth.actor);
                assert!(active.iter().any(|m| matches!(m.fields(),
                    Ok(Fields::BuffApplication(b)) if b.prefix == marker.prefix)));
                let assert_absent = |out: &[Message]| {
                    assert!(declarations(out).is_empty());
                    assert!(!out.iter().any(|m| matches!(m.fields(),
                        Ok(Fields::BuffApplication(b)) if b.prefix.target == birth.actor)));
                };
                assert_absent(&snap.render_before(&effects, &delta));
                effects.observe(snap.tick, &delta);
                assert_eq!(declarations(&snap.render(&effects)).len(), 1);
                snap.tick = start + 22;
                // Checkpoint first, then the tick's sanitized gameplay.
                assert_absent(&snap.render(&effects));
                effects.observe(snap.tick, &[]);
                assert!(!effects.children.contains(birth.actor));
                assert!(!effects.buffs.contains_key(&key));
                snap.tick += 1;
                assert_absent(&snap.render(&effects));
            }
        }
    }

    #[test]
    fn inferred_marker_deadlines_require_the_original_owner_template_and_definition() {
        let mut effects = Effects::default();
        let actor = 40_005;
        let mut marker = BuffPrefix::timed_self(actor, 30_001, BuffDefinition::BaronAWarning, -1.);
        marker.source = 1505;
        let born = birth(CombatChildTemplate::BaronAWarning, actor);
        effects.observe(10, std::slice::from_ref(&born));
        assert_eq!(effects.children.marker_end(marker), Some(34));
        effects.observe(28, &[born]);
        assert_eq!(effects.children.marker_end(marker), Some(34));
        let mut other = marker;
        other.source = 1504;
        assert!(effects.children.marker_end(other).is_none());
        other = marker;
        other.definition = BuffDefinition::ArdanArenaWarning.as_raw();
        assert!(effects.children.marker_end(other).is_none());
        effects.observe(34, &[]);
        assert!(effects.children.contains(actor));
        effects.observe(35, &[birth(CombatChildTemplate::WarhawkCWarning, actor)]);
        assert!(effects.children.marker_end(marker).is_none());
    }

    #[test]
    fn replacing_a_slot_at_the_boundary_retires_the_previous_actors_markers() {
        let mut effects = Effects::default();
        let snapshot = snapshot();
        let actor = 40_005;
        let mut prefix = BuffPrefix::timed_self(actor, 30_001, BuffDefinition::BaronAWarning, -1.);
        prefix.source = 1505;
        let marker = BuffApplication {
            prefix,
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        let first = birth(CombatChildTemplate::BaronAWarning, actor);
        effects.observe(snapshot.tick - 1, &[first, marker]);
        assert!(effects.buffs.contains_key(&(actor, prefix.instance)));
        let replacement = [birth(CombatChildTemplate::WarhawkCWarning, 40_006)];
        let before = snapshot.render_before(&effects, &replacement);
        assert!(declarations(&before).is_empty());
        assert!(!before.iter().any(|m| m.is(Opcode::ApplyBuffExtended)));
        effects.observe(snapshot.tick, &replacement);
        assert!(!effects.buffs.contains_key(&(actor, prefix.instance)));
        let [current] = declarations(&snapshot.render(&effects)).try_into().unwrap();
        assert_eq!((current.actor, current.slot), (40_006, 155));
    }

    #[test]
    fn a_dead_child_stops_seeking_but_its_delayed_removal_still_reaches_the_witness() {
        use crate::replication::mirror::ClientActorMirror;
        let mut mirror = ClientActorMirror::default();
        let mut effects = Effects::default();
        let frame = snapshot();
        let actor = 40_005;
        let live = birth(CombatChildTemplate::SamuelDarkField, actor);
        let declaration = EntitySpawnBody::read_padded(&live.body).unwrap().0;
        let slot = declaration.slot;
        let batch = [declaration.encode()];
        assert!(mirror.child_declared(slot, actor, &batch));
        mirror.observe_child_lifecycle(&batch);
        effects.observe(1, &[live]);
        let death = [Message::actor_death(actor, u32::MAX)];
        mirror.observe_child_lifecycle(&death);
        effects.observe(2, &death);
        assert!(mirror.knows_child(slot, actor));
        assert!(declarations(&frame.render(&effects)).is_empty());
        let remove = [DestroyEntityBody { actor }.encode_padded()];
        mirror.observe_child_lifecycle(&remove);
        effects.observe(4, &remove);
        assert!(!mirror.knows_child(slot, actor));
        assert!(declarations(&frame.render(&effects)).is_empty());
    }

    #[test]
    fn seek_into_fearsome_shade_resumes_only_the_untraveled_segment() {
        let rows = crate::modes::aral::fixtures::indexed(include_str!(
            "../../../modes/aral/fixtures/fearsome_shade.tsv"
        ))
        .map(|(_, ix, m)| (ix, m))
        .collect::<BTreeMap<_, _>>();
        let birth = EntitySpawnBody::read_padded(&rows[&19716].body).unwrap().0;
        let flight = rows[&19720].forced_move().unwrap();
        let mut effects = Effects::default();
        let mut frame = snapshot();
        let start = frame.tick;
        frame.solo_rise = false;
        frame.actors = vec![HeroSpawnBody::new(399, birth.skin, 1500, 0, 16).encode()];
        frame.visible = BTreeSet::from([1500]);
        let child = (19716..=19722)
            .map(|k| rows[&k].clone())
            .collect::<Vec<_>>();
        effects.observe(start, &child);
        effects.observe(start + 2, std::slice::from_ref(&rows[&19795]));
        frame.tick = start + TICK_HZ;
        let out = frame.render(&effects);
        let [now] = declarations(&out).try_into().unwrap();
        assert_eq!(now.actor, birth.actor);
        assert_eq!(now.skin, birth.skin);
        assert_eq!(now.visibility_mask[1], halcyon_protocol::MASK_FULL);
        assert!(
            ((now.position[0] - birth.position[0]).hypot(now.position[2] - birth.position[2])
                - flight.speed)
                .abs()
                < 0.0001
        );
        assert_eq!(now.position[1], birth.position[1]);
        assert_eq!(
            out.iter()
                .filter_map(|m| m.forced_move())
                .collect::<Vec<_>>(),
            [flight]
        );
        let marker = out
            .iter()
            .find_map(|m| match m.fields().ok()? {
                Fields::BuffApplication(b)
                    if b.prefix.definition == BuffDefinition::DisplacementLock.as_raw() =>
                {
                    Some(b)
                }
                _ => None,
            })
            .unwrap();
        assert!((marker.prefix.duration() - (22. / 9. - 1.)).abs() < 0.01);
        let duplicate = frame.render_before(&effects, &child);
        assert!(declarations(&duplicate).is_empty());
        assert!(!duplicate.iter().any(|m| m.forced_move().is_some()));
        frame.tick = start + 50;
        let arrived = frame.render(&effects);
        assert_eq!(declarations(&arrived)[0].position, flight.destination);
        assert!(!arrived.iter().any(|m| m.forced_move().is_some()));
        frame.tick += 1;
        effects.observe(frame.tick, std::slice::from_ref(&rows[&20193]));
        assert!(declarations(&frame.render(&effects)).is_empty());
    }

    #[test]
    fn fold_mine_reappears_only_after_a_fresh_declaration() {
        let mut frame = snapshot();
        frame.solo_rise = false;
        frame.actors = vec![
            HeroSpawnBody::new(
                u32::from(halcyon_data::EntityTemplate::Ylva.as_raw()),
                0,
                1503,
                20,
                2,
            )
            .encode(),
        ];
        frame.visible = BTreeSet::from([1503]);
        let mut effects = Effects::default();
        // Fold R9 #122030..122032, #122184. The visual mine has a
        // team mask, no ARAL health clock, and two untimed controllers.
        let live = [
            Message::known(
                Opcode::EntitySpawn,
                bytes(concat!(
                    "000001b5b8a0c3f400009cadc20cc28f3d75be29421022d13f80000000000000",
                    "0000000000000000000000000000000000000000000000000000000000000000",
                    "0000000000000000000000000000000000000000000000000101010101010101",
                    "00000100000000000000000000000000000005df9f010001ff02",
                )),
            ),
            Message::known(
                Opcode::ApplyBuffCompact,
                bytes("00009cad000005dfbc0000006109041b"),
            ),
            Message::known(
                Opcode::ApplyBuffCompact,
                bytes("00009cad000005df40000000610a041c"),
            ),
            Message::known(
                Opcode::ApplyBuffCompact,
                bytes("00009cad000005dfbc0000006128041d"),
            ),
        ];
        assert!(live.iter().cloned().all(is_recordable_message));
        effects.observe(1, &live[..3]);
        effects.observe(1 + 2 * TICK_HZ, &live[3..]);
        let markers = |effects: &Effects| {
            frame
                .render(effects)
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(app)) if app.prefix.target == 40_109 => {
                        Some((app.prefix.definition, app.prefix.instance))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let armed = [(1051, 0x6109), (1053, 0x6128)];
        assert_eq!(markers(&effects), armed);
        effects.observe(
            frame.tick,
            &[DestroyEntityBody { actor: 40_109 }.encode_padded()],
        );
        assert!(markers(&effects).is_empty());
        assert!(declarations(&frame.render(&effects)).is_empty());
        let reveal = [live[0].clone(), live[1].clone(), live[3].clone()];
        effects.observe(frame.tick, &reveal);
        assert_eq!(markers(&effects), armed);
        // A complete reconnect replaces the seat's list of witnessed
        // mines, including visual children without ARAL health.
        let scene = [frame.scene.clone(), frame.actors[0].clone()];
        assert!(declarations(&frame.render_before(&effects, &scene)).is_empty());
        effects.reset_mines();
        assert!(markers(&effects).is_empty());
        assert!(declarations(&frame.render(&effects)).is_empty());
    }

    #[test]
    fn seek_restores_a_child_before_its_remaining_effect_and_never_after_destruction() {
        let mut effects = Effects::default();
        let mut snapshot = snapshot();
        let spawn = birth(CombatChildTemplate::BaronAWarning, 40_005);
        let mut prefix = BuffPrefix::timed_self(40_005, 30_001, BuffDefinition::BaronAWarning, 1.5);
        prefix.source = 1505;
        let buff = BuffApplication {
            prefix,
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        let delta = [spawn, buff];
        assert!(declarations(&snapshot.render_before(&effects, &delta)).is_empty());
        effects.observe(snapshot.tick - TICK_HZ, &delta);
        let output = snapshot.render(&effects);
        let [body] = declarations(&output).try_into().unwrap();
        assert_eq!(
            (body.actor, body.slot, body.skin),
            (40_005, 155, 0x5b65_dad4)
        );
        let spawn_index = output
            .iter()
            .position(|m| m.is(Opcode::EntitySpawn))
            .unwrap();
        let buff_index = output
            .iter()
            .position(|m| m.is(Opcode::ApplyBuffExtended))
            .unwrap();
        assert!(spawn_index < buff_index);
        let Fields::BuffApplication(app) = output[buff_index].fields().unwrap() else {
            panic!()
        };
        assert_eq!(
            (
                app.prefix.target,
                app.prefix.instance,
                app.prefix.duration()
            ),
            (40_005, 30_001, 0.5)
        );
        let no_child = |messages: &[Message]| {
            assert!(declarations(messages).is_empty());
            assert!(!messages.iter().any(|m| m.is(Opcode::ApplyBuffExtended)));
        };
        no_child(&snapshot.render_before(&effects, &delta));
        snapshot.visible.remove(&1505);
        no_child(&snapshot.render(&effects));
        snapshot.visible.insert(1505);
        effects.observe(
            snapshot.tick,
            &[DestroyEntityBody { actor: 40_005 }.encode_padded()],
        );
        no_child(&snapshot.render(&effects));
    }

    #[test]
    fn seek_tracks_moving_children_and_slot_reuse_without_duplicating_inara() {
        let mut effects = Effects::default();
        let mut snapshot = snapshot();
        snapshot.solo_rise = false;
        let position = [9., f32::from_bits(EntitySpawnBody::GROUND_HEIGHT_BITS), -3.];
        effects.observe(
            1,
            &[
                birth(CombatChildTemplate::SamuelDarkField, 40_005),
                TeleportToBody {
                    actor: 40_005,
                    position,
                    flag: 1,
                }
                .encode_padded(),
            ],
        );
        let [moving] = declarations(&snapshot.render(&effects)).try_into().unwrap();
        assert_eq!(moving.position, position);
        effects.observe(2, &[birth(CombatChildTemplate::WarhawkCWarning, 40_006)]);
        let [warning] = declarations(&snapshot.render(&effects)).try_into().unwrap();
        assert_eq!(
            (warning.actor, warning.template, warning.hp),
            (40_006, 918, 150_000.)
        );

        // The separate Inara projector owns this slot now.
        let inara = EntitySpawnBody::new(442, 0xbc89_7dce, 40_007, 155, 2).encode();
        effects.observe(3, std::slice::from_ref(&inara));
        snapshot.actors.push(inara);
        snapshot.visible.insert(40_007);
        let [only] = declarations(&snapshot.render(&effects)).try_into().unwrap();
        assert_eq!(only.actor, 40_007);
    }
}
