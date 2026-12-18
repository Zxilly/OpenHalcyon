//! Checkpoint the combat actors that were actually declared to this seat.

use super::{BTreeMap, BTreeSet, Batch, Message, Opcode};
use halcyon_data::{
    CombatChildTemplate, EntityTemplate, GameData, hero_ability_profile_by_template,
};
use halcyon_protocol::{
    BuffDefinition, BuffPrefix, EntitySpawnBody, EntityStatMask, ForcedMove, TeleportToBody,
    VisibilityBody,
};

struct Child {
    body: EntitySpawnBody,
    movement: Option<(u64, ForcedMove)>,
}
impl Child {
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
    }
}

#[derive(Default)]
pub(super) struct CombatChildren(BTreeMap<u32, Child>);

impl CombatChildren {
    // Only sanitized live messages reach this cache. Inara's observer is
    // outside CombatChildTemplate and has a separate checkpoint projection.
    pub(super) fn observe(&mut self, tick: u64, message: &Message) {
        if message.is(Opcode::AutoMoveTo) {
            if let Some(motion) = message.forced_move()
                && motion.speed > 0.
                && let Some(child) = self.0.get_mut(&motion.actor)
                && child.body.template == u32::from(CombatChildTemplate::BaptisteZombie.as_raw())
            {
                child.movement = Some((tick, motion));
            }
            return;
        }
        if message.is(Opcode::ModifyVisibility) {
            if let Ok(vis) = VisibilityBody::read_body(&message.body)
                && let Some(child) = self.0.get_mut(&vis.actor)
                && matches!(
                    CombatChildTemplate::from_raw(child.body.template as u16),
                    Some(
                        CombatChildTemplate::BaptisteZombie
                            | CombatChildTemplate::SkyeMissileVolley
                            | CombatChildTemplate::SkyeLineMissileVolley
                            | CombatChildTemplate::LorelaiFishFood
                            | CombatChildTemplate::LorelaiSplashdown
                    )
                )
                && let Some(mask) = child.body.visibility_mask.get_mut(usize::from(vis.index))
            {
                *mask = vis.masks[0];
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
        self.0
            .retain(|_, previous| previous.body.slot != spawn.slot);
        let Some(template) = u16::try_from(spawn.template)
            .ok()
            .and_then(CombatChildTemplate::from_raw)
        else {
            return;
        };
        self.0.insert(
            spawn.actor,
            Child {
                body: checkpoint_body(spawn, template),
                movement: None,
            },
        );
    }

    pub(super) fn remove(&mut self, actor: u32) {
        self.0.remove(&actor);
    }

    pub(super) fn contains(&self, actor: u32) -> bool {
        self.0.contains_key(&actor)
    }

    // c65272bb: 39.123s untimed 043E on child 262 becomes a timed 043F
    // at 40.032s. Recover the lifetime only for that declared owner pair.
    pub(super) fn warning_ticks(&self, prefix: BuffPrefix) -> Option<u64> {
        if prefix.definition != BuffDefinition::BaronAWarning.as_raw() {
            return None;
        }
        let child = &self.0.get(&prefix.target)?.body;
        let spec = hero_ability_profile_by_template(EntityTemplate::Baron)?
            .a
            .child_entity?;
        (spec.template == CombatChildTemplate::BaronAWarning
            && child.template == u32::from(spec.template.as_raw())
            && child.owner_actor() == Some(prefix.source)
            && spec.primary_buff == Some(prefix.definition))
        .then(|| crate::abilities::hero_wire::seconds_to_ticks(spec.duration_seconds))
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
        // A reconnect can carry the same birth in the first live batch.
        // New births are normally observed only after this checkpoint.
        let pending = deltas
            .iter()
            .filter(|m| m.is(Opcode::EntitySpawn))
            .filter_map(|m| EntitySpawnBody::read_padded(&m.body).ok())
            .map(|(body, _)| body.actor)
            .collect::<BTreeSet<_>>();
        for record in self.0.values() {
            let child = &record.body;
            if child
                .owner_actor()
                .is_some_and(|owner| visible.contains(&owner))
                && !pending.contains(&child.actor)
                && visible.insert(child.actor)
            {
                record.append(tick, out);
            }
        }
    }
}

// Baron A, c65272bb, 40.032 and 120.038 s. The compact checkpoint
// retains the actor, owner, slot, transform and skin, but fills the stats
// omitted by the pristine birth. Leave unindexed templates pristine.
fn checkpoint_body(mut child: EntitySpawnBody, template: CombatChildTemplate) -> EntitySpawnBody {
    if let Some(unit) = GameData::builtin()
        .combat_content()
        .units()
        .find(|unit| unit.entity_type_id == Some(template.as_raw()) && !unit.is_hero)
    {
        child.set_stat_mask(EntityStatMask::Full);
        child.hp = unit.hp;
        child.max_hp = unit.hp;
        child.set_move_speed(unit.move_speed);
        child.set_attack_speed(unit.attack_speed);
        child.set_stat_level(f32::from(child.level));
        child.set_team_visibility(0, EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
        child.visibility_mask[usize::from(3 - child.team_index)] =
            EntitySpawnBody::VISIBILITY_PRISTINE_MASK;
    }
    child
}

#[cfg(test)]
mod tests {
    use super::super::{Effects, RiseAbilityTimers, Snapshot};
    use super::*;
    use crate::transport::recording::is_recordable_message;
    use halcyon_protocol::{
        BuffApplication, BuffDefinition, BuffPrefix, DestroyEntityBody, Fields, HeroSpawnBody,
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
        let restored = checkpoint_body(body, CombatChildTemplate::BaronAWarning);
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

    fn birth(template: CombatChildTemplate, actor: u32) -> Message {
        let mut body = EntitySpawnBody::new(
            u32::from(template.as_raw()),
            template.default_skin_hash(),
            actor,
            205,
            2,
        );
        body.position = [7., f32::from_bits(EntitySpawnBody::GROUND_HEIGHT_BITS), 2.];
        body.forward = [1., 0., 0.];
        body.set_owner_actor(Some(1505));
        body.visibility_required = EntitySpawnBody::VISIBILITY_ALL_REQUIRED;
        body.visibility_mask[..3].fill(EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
        body.set_stat_mask(EntityStatMask::Pristine);
        let mut message = body.encode();
        message.pad_transport_body();
        assert!(is_recordable_message(message.clone()));
        message
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            tick: 10 * TICK_HZ,
            solo_rise: true,
            ability_timers: RiseAbilityTimers::default(),
            roster: vec![],
            settings: Message::known(Opcode::MatchSettings, []),
            scene: Message::known(Opcode::SceneSettings, []),
            actors: vec![HeroSpawnBody::new(261, 0, 1505, 21, 2).encode()],
            visible: BTreeSet::from([1505]),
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
            (40_005, 205, 0x5b65_dad4)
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
        let inara = EntitySpawnBody::new(442, 0xbc89_7dce, 40_007, 205, 2).encode();
        effects.observe(3, std::slice::from_ref(&inara));
        snapshot.actors.push(inara);
        snapshot.visible.insert(40_007);
        let [only] = declarations(&snapshot.render(&effects)).try_into().unwrap();
        assert_eq!(only.actor, 40_007);
    }
}
