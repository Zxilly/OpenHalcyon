//! Checkpoint the combat actors that were actually declared to this seat.

use super::{BTreeMap, BTreeSet, Batch, Message, Opcode};
use halcyon_data::{
    CombatChildTemplate, EntityTemplate, GameData, hero_ability_profile_by_template,
};
use halcyon_protocol::{
    BuffDefinition, BuffPrefix, EntitySpawnBody, EntityStatMask, TeleportToBody,
};

#[derive(Default)]
pub(super) struct CombatChildren(BTreeMap<u32, EntitySpawnBody>);

impl CombatChildren {
    // Only sanitized live messages reach this cache. Inara's observer is
    // outside CombatChildTemplate and has a separate checkpoint projection.
    pub(super) fn observe(&mut self, message: &Message) {
        if message.is(Opcode::TeleportTo) {
            if let Ok((body, _)) = TeleportToBody::read_with_padding(&message.body)
                && let Some(child) = self.0.get_mut(&body.actor)
            {
                child.position = body.position;
            }
            return;
        }
        let Ok((spawn, _)) = EntitySpawnBody::read_padded(&message.body) else {
            return;
        };
        self.0.retain(|_, previous| previous.slot != spawn.slot);
        let Some(template) = u16::try_from(spawn.template)
            .ok()
            .and_then(CombatChildTemplate::from_raw)
        else {
            return;
        };
        self.0.insert(spawn.actor, checkpoint_body(spawn, template));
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
        let child = self.0.get(&prefix.target)?;
        let spec = hero_ability_profile_by_template(EntityTemplate::Baron)?
            .a
            .child_entity?;
        (spec.template == CombatChildTemplate::BaronAWarning
            && child.template == u32::from(spec.template.as_raw())
            && child.owner_actor() == Some(prefix.source)
            && spec.primary_buff == Some(prefix.definition))
        .then(|| crate::abilities::hero_wire::seconds_to_ticks(spec.duration_seconds))
    }

    pub(super) fn append(&self, visible: &mut BTreeSet<u32>, out: &mut Batch, deltas: &[Message]) {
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
        for child in self.0.values() {
            if child
                .owner_actor()
                .is_some_and(|owner| visible.contains(&owner))
                && !pending.contains(&child.actor)
                && visible.insert(child.actor)
            {
                out.push(child.encode());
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
