//! Sovereign's Rise, c65272bb: one persistent observer per Inara and live Treant.
//! The short simulation mark gates the jump locally. It is not a second 1159.

use super::{
    AbilityTickFrames, AbilityWireState, BTreeSet, BuffDefinition, EntityTemplate, Kind, Message,
    Position, SimBuffKind, TICK_HZ, TargetedDelivery, View, World, field, packets,
    unit_dir_or_default, wire_id,
};
use halcyon_protocol::{
    BuffApplication, BuffExtras, BuffPrefix, DestroyEntityBody, EntitySpawnBody, EntityStatMask,
    Fields, Opcode, OrbitAction, OrbitPosition,
};

// *Inara_TreantObserver* has its own skin, distinct from Inara_DefaultSkin.
const OBSERVER_TEMPLATE: u32 = 442;
const OBSERVER_SKIN: u32 = 0xbc89_7dce;
const OBSERVER_HP: f32 = 5000.;
const BIRTH_VISIBILITY: [u8; 8] = [0x69, 0x3d, 0xe1, 0xff, 0x75, 0x3d, 0xe1, 0xff];
const REVEAL_DURATION: u16 = 0x4066;
const DEATH_DELAY_TICKS: u64 = TICK_HZ / 5;
const GROUND: u32 = EntitySpawnBody::GROUND_HEIGHT_BITS;

pub(crate) fn local_jump_check(world: &World, kind: SimBuffKind) -> bool {
    kind == SimBuffKind::InaraTreantMarked && world.is_5v5_enabled()
}

fn is_treant(template: u16) -> bool {
    matches!(
        EntityTemplate::from_raw(template),
        Some(
            EntityTemplate::HealingTreant
                | EntityTemplate::GoldTreant
                | EntityTemplate::WeaponTreant
                | EntityTemplate::CrystalTreant
        )
    )
}

pub(crate) struct Observer {
    owner: u32,
    treant: u32,
    team: u8,
    actor: u32,
    pub(super) slot: u8,
    mark: u32,
    link: u32,
    anchor: Position,
    facing: (f32, f32),
    seats: u16,
    life: Life,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Life {
    Active,
    Dying { death_at: u64 },
    Dead { destroy_at: u64 },
}

fn birth_body(
    actor: u32,
    slot: u8,
    team_index: u8,
    owner: u32,
    position: Position,
    facing: (f32, f32),
) -> EntitySpawnBody {
    let mut body = EntitySpawnBody::new(OBSERVER_TEMPLATE, OBSERVER_SKIN, actor, slot, team_index);
    body.position = [position.x, f32::from_bits(GROUND), position.y];
    body.forward = [facing.0, -0., facing.1];
    body.set_owner_actor(Some(owner));
    body.set_stat_mask(EntityStatMask::Pristine);
    body.visibility_required = BIRTH_VISIBILITY;
    body.visibility_mask[usize::from(team_index)] = EntitySpawnBody::VISIBILITY_PRISTINE_MASK;
    body
}

impl Observer {
    fn owner_wire(&self) -> u32 {
        u32::from(wire_id(self.owner))
    }

    fn center(&self) -> u32 {
        u32::from(wire_id(self.treant))
    }

    fn orbit_position(&self) -> OrbitPosition {
        OrbitPosition {
            x_bits: self.anchor.x.to_bits(),
            y_bits: GROUND,
            z_bits: self.anchor.y.to_bits(),
        }
    }

    fn body(&self, position: Position) -> EntitySpawnBody {
        birth_body(
            self.actor,
            self.slot,
            self.team + 1,
            self.owner_wire(),
            position,
            self.facing,
        )
    }

    fn snapshot(&self) -> Message {
        let mut body = self.body(self.anchor);
        body.set_stat_mask(EntityStatMask::Full);
        body.hp = OBSERVER_HP;
        body.max_hp = OBSERVER_HP;
        body.word84 = 1.;
        body.set_team_visibility(0, EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
        body.visibility_mask[0] = EntitySpawnBody::VISIBILITY_PRISTINE_MASK;
        body.encode()
    }

    fn mark(&self, snapshot: bool) -> Message {
        BuffApplication {
            prefix: BuffPrefix {
                target: self.center(),
                source: self.owner_wire(),
                duration_bits: BuffApplication::INFINITE_DURATION_BITS,
                instance: self.mark,
                definition: BuffDefinition::InaraPMarkedTreant.as_raw(),
            },
            extras: snapshot.then_some(BuffExtras {
                stacks: 1,
                words: [0; 4],
            }),
            suffix: &[],
        }
        .to_message()
        .expect("Inara Treant mark")
    }

    fn link(&self) -> Message {
        BuffApplication {
            prefix: BuffPrefix {
                target: self.actor,
                source: self.owner_wire(),
                duration_bits: BuffApplication::INFINITE_DURATION_BITS,
                instance: self.link,
                definition: BuffDefinition::InaraPTreantObserver.as_raw(),
            },
            extras: Some(BuffExtras {
                stacks: 1,
                words: [0, 0, self.center(), 0],
            }),
            suffix: &[],
        }
        .to_message()
        .expect("Inara TreantObserver link")
    }

    fn launch(&self, origin: Position) -> Vec<Message> {
        vec![
            self.mark(false),
            self.body(origin).encode(),
            self.link(),
            OrbitAction::Start {
                actor: self.actor,
                unknown: [0, 0],
                center: self.center(),
                parameter: 0,
                position: self.orbit_position(),
                padding: None,
            }
            .to_message(),
        ]
    }

    fn delayed_kill(&self, instance: u32) -> Message {
        let mut prefix = BuffPrefix::timed_self(
            self.actor,
            instance,
            BuffDefinition::DelayedKill,
            DEATH_DELAY_TICKS as f32 / TICK_HZ as f32,
        );
        prefix.source = self.owner_wire();
        BuffApplication {
            prefix,
            extras: None,
            suffix: &[],
        }
        .to_message()
        .expect("TreantObserver delayed death")
    }

    fn death(&self, instance: u32) -> Vec<Message> {
        vec![
            // The native observer sets its own HP before ActorDeath. This is
            // a presentation entity and its health never belongs to the camp.
            halcyon_protocol::ResourceChange {
                actor: self.actor,
                value: -10_000.,
                index: halcyon_protocol::ActorResource::Hp.raw(),
                set_mode: 1,
                flags: [1, 0],
            }
            .encode_padded(),
            Message::actor_death(self.actor, u32::MAX),
            OrbitAction::Cancel {
                actor: self.actor,
                position: self.orbit_position(),
                padding: None,
            }
            .to_message(),
            BuffApplication {
                prefix: BuffPrefix {
                    target: self.actor,
                    source: self.actor,
                    duration_bits: REVEAL_DURATION,
                    instance,
                    definition: BuffDefinition::Revealed.as_raw(),
                },
                extras: None,
                suffix: &[],
            }
            .to_message()
            .expect("TreantObserver reveal"),
        ]
    }

    fn destroy(&self) -> Message {
        DestroyEntityBody { actor: self.actor }.encode_padded()
    }

    fn observers(&self) -> TargetedDelivery {
        TargetedDelivery::Observers {
            source: self.owner,
            target: Some(self.treant),
        }
    }

    fn declared(&self, view: &View) -> bool {
        view.knows(self.owner) && view.knows(self.treant)
    }

    fn visible(&self, world: &World, team: u8) -> bool {
        self.team == team
            && self.life == Life::Active
            && world
                .entities
                .gameplay_index(self.treant)
                .is_some_and(|i| world.visible_index(team, i))
    }

    fn update_seats(
        &mut self,
        world: &World,
        views: &[View],
        origin: Position,
        frames: &mut AbilityTickFrames,
    ) {
        let visible = self.visible(world, self.team);
        for (i, view) in views.iter().take(u16::BITS as usize).enumerate() {
            let bit = 1 << i;
            let allowed = visible
                && world.entities.get(i).is_some_and(|v| v.team == self.team)
                && self.declared(view);
            if allowed && self.seats & bit == 0 {
                // A seat joining mid-camp may already have received the full reconnect declaration.
                if !view
                    .mirror
                    .get(self.treant)
                    .is_some_and(|e| e.active_buffs.contains_key(&self.mark))
                {
                    frames
                        .cast_and_launch
                        .push((TargetedDelivery::PrivateSeat(i), self.launch(origin)));
                }
                self.seats |= bit;
            } else if !allowed && self.seats & bit != 0 {
                self.hide(i, view, frames);
            }
        }
    }

    fn hide(&mut self, i: usize, view: &View, frames: &mut AbilityTickFrames) {
        // Losing sight is not a kill. Do not reveal the hidden camp's position or fate.
        self.seats &= !(1 << i);
        if self.declared_actor(view).is_none() {
            return;
        }
        let mut batch = vec![self.destroy()];
        if view.knows(self.treant) {
            batch.extend(packets::end_buff(self.center(), self.mark, false));
        }
        frames
            .impact_and_cleanup
            .push((TargetedDelivery::PrivateSeat(i), batch));
    }

    pub(crate) fn declared_actor(&self, view: &View) -> Option<u32> {
        view.mirror
            .knows_child(self.slot, self.actor)
            .then_some(self.actor)
    }

    fn finish(&self, views: &[View], frames: &mut AbilityTickFrames, batch: Vec<Message>) {
        for (i, view) in views.iter().take(u16::BITS as usize).enumerate() {
            if self.seats & (1 << i) != 0 && self.declared_actor(view).is_some() {
                frames
                    .impact_and_cleanup
                    .push((TargetedDelivery::PrivateSeat(i), batch.clone()));
            }
        }
        frames.impact_and_cleanup.push((self.observers(), batch));
    }
}

impl AbilityWireState {
    // c65272bb #24790..24842, #29813..29850 and #36278..36318:
    // the paired bodies disappear together, 3.8s after the child's death.
    pub(crate) fn treant_cleanup_delay(&self, id: u32) -> Option<u64> {
        self.inara_observers
            .values()
            .any(|o| o.treant == id && o.life == Life::Active)
            .then_some(DEATH_DELAY_TICKS + field::CORPSE_TICKS)
    }

    pub(crate) fn retire_treant_observers(&mut self, id: u32, now: u64) -> Vec<Observer> {
        self.inara_observers
            .extract_if(.., |_, o| {
                o.treant == id && matches!(o.life, Life::Dead { destroy_at } if now >= destroy_at)
            })
            .map(|(_, o)| o)
            .collect()
    }

    pub(crate) fn append_inara_keyframe(
        &self,
        world: &World,
        team: u8,
        actors: &mut Vec<Message>,
        visible: &mut BTreeSet<u32>,
    ) {
        for o in self.inara_observers.values() {
            if o.visible(world, team)
                && visible.contains(&o.owner_wire())
                && visible.contains(&o.center())
            {
                actors.push(o.snapshot());
                visible.insert(o.actor);
            }
        }
    }

    pub(super) fn append_inara_reconnect(
        &self,
        world: &World,
        view: &View,
        team: u8,
        out: &mut Vec<Message>,
    ) {
        for o in self.inara_observers.values() {
            if o.visible(world, team) && o.declared(view) {
                out.extend([o.snapshot(), o.mark(true), o.link()]);
            }
        }
    }

    /// Full-map spectator scenes declare both actors before their linked child.
    pub(crate) fn append_inara_spectator(&self, view: &View, out: &mut Vec<Message>) {
        for o in self.inara_observers.values() {
            if o.life == Life::Active && o.declared(view) {
                out.extend([o.snapshot(), o.mark(true), o.link()]);
            }
        }
    }
}

pub(super) fn collect(
    world: &World,
    state: &mut AbilityWireState,
    views: &[View],
    deliveries: &[crate::replication::SeatTickFrame],
    frames: &mut AbilityTickFrames,
) {
    if !world.is_5v5_enabled() {
        return;
    }
    // Keep the slot reserved until the corpse disappears. Camp respawns get a new actor ID.
    let mut dying = Vec::new();
    let mut deaths = Vec::new();
    state.inara_observers.retain(|&key, o| {
        match o.life {
            Life::Dead { destroy_at } if world.tick >= destroy_at => {
                // A witnessed camp death normally collected both bodies already.
                // A center removed without a queued death can only retire its child.
                let mut batch = Vec::new();
                field::remove(o.actor, &mut batch);
                o.finish(views, frames, batch);
                return false;
            }
            Life::Dying { death_at } if world.tick >= death_at => {
                o.life = Life::Dead {
                    destroy_at: death_at + field::CORPSE_TICKS,
                };
                deaths.push(key);
            }
            Life::Dead { .. } | Life::Dying { .. } => {}
            Life::Active => {
                let center = world.entities.gameplay_index(o.treant);
                if center.is_some_and(|i| world.entities.hp(i) > 0.) {
                    return true;
                }
                // A death can coincide with loss of vision. Never send its reveal to a stale seat.
                let visible =
                    center.is_some_and(|i| world.sees_position(o.team, world.entities.position(i)));
                for (i, view) in views.iter().take(u16::BITS as usize).enumerate() {
                    if o.seats & (1 << i) == 0 {
                        continue;
                    }
                    // Death can retire the camp from the view before this
                    // phase. The seat's own queued death is conclusive even
                    // when the live entity is already gone.
                    let witnessed = deliveries.get(i).is_some_and(|frame| {
                        frame.phase4_impacts_health.iter().any(|m| {
                            m.is(Opcode::ActorDeath)
                                && matches!(m.fields(),
                                Ok(Fields::ActorDeath {victim, ..}) if victim == o.center())
                        })
                    });
                    if !witnessed && (!visible || !o.declared(view)) {
                        o.hide(i, view, frames);
                    }
                }
                o.life = Life::Dying {
                    death_at: world.tick + DEATH_DELAY_TICKS,
                };
                dying.push(key);
            }
        }
        true
    });
    for key in dying {
        let instance = state.alloc_buff();
        let o = &state.inara_observers[&key];
        o.finish(views, frames, vec![o.delayed_kill(instance)]);
    }
    for key in deaths {
        let instance = state.alloc_buff();
        let o = &state.inara_observers[&key];
        o.finish(views, frames, o.death(instance));
    }
    for hero in world
        .entities
        .iter_views()
        .filter(|e| e.kind == Kind::Hero && e.type_id == EntityTemplate::Inara.as_raw())
    {
        for tree in world
            .entities
            .iter_views()
            .filter(|t| t.kind == Kind::Neutral && t.hp() > 0. && is_treant(t.type_id))
        {
            let key = (hero.id, tree.id);
            if let Some(observer) = state.inara_observers.get_mut(&key) {
                observer.update_seats(world, views, hero.position(), frames);
                continue;
            }
            let Some(slot) = state.alloc_child_slot() else {
                continue;
            };
            let mut observer = Observer {
                owner: hero.id,
                treant: tree.id,
                team: hero.team,
                actor: state.alloc_child_actor(),
                slot,
                mark: state.alloc_buff(),
                link: state.alloc_buff(),
                anchor: tree.position(),
                facing: unit_dir_or_default(
                    hero.position(),
                    hero.position(),
                    hero.team,
                    state,
                    hero.id,
                ),
                seats: 0,
                life: Life::Active,
            };
            frames
                .cast_and_launch
                .push((observer.observers(), observer.launch(hero.position())));
            observer.update_seats(world, views, hero.position(), frames);
            state.inara_observers.insert(key, observer);
        }
    }
}

/// Accept only the known live child shape and stationary orbit in the local child ID pool.
pub(crate) fn recordable(m: &Message) -> bool {
    let hero = |id: u32| (1500..=1509).contains(&id);
    let child = |id: u32| (40_000..u32::from(u16::MAX)).contains(&id);
    let tree = |id: u32| (1510..40_000).contains(&id);
    let in_bounds = halcyon_sim::map_5v5::in_5v5_bounds;
    let anchor = |p: OrbitPosition| {
        p.y_bits == GROUND
            && in_bounds(Position {
                x: f32::from_bits(p.x_bits),
                y: f32::from_bits(p.z_bits),
            })
    };
    match m.known_opcode() {
        Some(Opcode::EntitySpawn) => {
            let Ok(b) = EntitySpawnBody::read_body(&m.body) else {
                return false;
            };
            let pos = Position {
                x: b.position[0],
                y: b.position[2],
            };
            let facing = (b.forward[0], b.forward[2]);
            child(b.actor)
                && hero(b.word112)
                && crate::replication::slots::actor_slots::CHILD_SLOT_RANGE.contains(&b.slot)
                && matches!(b.team_index, 1 | 2)
                && in_bounds(pos)
                && (facing.0.hypot(facing.1) - 1.).abs() < 1e-3
                && b.bit_eq(&birth_body(
                    b.actor,
                    b.slot,
                    b.team_index,
                    b.word112,
                    pos,
                    facing,
                ))
        }
        Some(Opcode::AutoOrbit | Opcode::CancelAutoOrbit) => match m.orbit_action() {
            Some(OrbitAction::Start {
                actor,
                unknown: [0, 0],
                center,
                parameter: 0,
                position,
                padding: None,
            }) => child(actor) && tree(center) && anchor(position),
            Some(OrbitAction::Cancel {
                actor,
                position,
                padding: None,
            }) => child(actor) && anchor(position),
            _ => false,
        },
        Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
            let Ok(Fields::BuffApplication(buff)) = m.fields() else {
                return false;
            };
            let p = buff.prefix;
            if !buff.suffix.is_empty() || p.instance < 30_000 {
                return false;
            }
            match (
                BuffDefinition::from_raw(p.definition),
                p.duration_bits,
                buff.extras,
            ) {
                (
                    Some(BuffDefinition::InaraPMarkedTreant),
                    BuffApplication::INFINITE_DURATION_BITS,
                    None,
                ) => tree(p.target) && hero(p.source),
                (
                    Some(BuffDefinition::InaraPTreantObserver),
                    BuffApplication::INFINITE_DURATION_BITS,
                    Some(BuffExtras {
                        stacks: 1,
                        words: [0, 0, center, 0],
                    }),
                ) => child(p.target) && hero(p.source) && tree(center),
                (Some(BuffDefinition::Revealed), REVEAL_DURATION, None) => {
                    child(p.target) && p.source == p.target
                }
                _ => false,
            }
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::recording::is_recordable_message;

    fn assert_body(m: &Message, op: u16, hex: &str) {
        let expected: Vec<_> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        assert_eq!(m.opcode, op);
        assert_eq!(m.body.as_slice(), expected.as_slice());
    }

    fn recorded_observer() -> Observer {
        Observer {
            owner: 1515 - 1499,
            treant: 9205 - 1499,
            team: 0,
            actor: 9244,
            slot: 103,
            mark: 9243,
            link: 9245,
            anchor: Position {
                x: f32::from_bits(0xc18f47ae),
                y: f32::from_bits(0xc1b7eb86),
            },
            facing: (f32::from_bits(0x3f7ed0f8), f32::from_bits(0x3dc4b80a)),
            seats: 0,
            life: Life::Active,
        }
    }

    #[test]
    fn children_use_and_reuse_only_slots_150_through_199() {
        use crate::replication::slots::actor_slots::CHILD_SLOT_RANGE;
        let mut state = AbilityWireState::default();
        let passes: Vec<_> = (0..100).filter_map(|_| state.alloc_child_slot()).collect();
        let expected: Vec<_> = CHILD_SLOT_RANGE.chain(CHILD_SLOT_RANGE).collect();
        assert_eq!(passes, expected);

        for treant in 0..50 {
            let mut child = recorded_observer();
            child.slot = state.alloc_child_slot().unwrap();
            state.inara_observers.insert((child.owner, treant), child);
        }
        assert_eq!(state.alloc_child_slot(), None);
        let freed = state
            .inara_observers
            .remove(&(recorded_observer().owner, 7))
            .unwrap();
        assert_eq!(state.alloc_child_slot(), Some(freed.slot));
    }

    #[test]
    fn child_slots_are_recordable_and_tracked_apart_from_actors() {
        for (slot, is_child) in [(149, false), (150, true), (199, true), (200, false)] {
            let mut child = recorded_observer();
            child.owner = 1;
            child.actor = 40_000;
            child.slot = slot;
            let birth = child.body(child.anchor).encode();
            assert_eq!(recordable(&birth), is_child, "slot {slot}");
            let mut mirror = crate::replication::mirror::ClientActorMirror::default();
            mirror.observe_child_lifecycle(std::slice::from_ref(&birth));
            assert_eq!(mirror.knows_child(slot, child.actor), is_child);
            let mut mirror = crate::replication::mirror::ClientActorMirror::default();
            mirror.observe_declaration(&birth, 0, true);
            assert_eq!(mirror.knows_child(slot, child.actor), is_child);
        }
    }

    #[test]
    fn c65272bb_treant_9205_birth_checkpoint_and_death() {
        // Independent c65272bb bodies at 44.402s / 81.368s, without transport alignment.
        let observer = recorded_observer();
        let birth = observer.launch(Position {
            x: f32::from_bits(0xc006ce4f),
            y: f32::from_bits(0x42631123),
        });
        assert_body(&birth[0], 0x043e, "000023f5000005ebbc000000241b0487");
        assert_body(
            &birth[1],
            0x03f2,
            concat!(
                "000001babc897dce0000241cc006ce4f3d75be29426311233f7ed0f8800000003dc4b80a",
                "0000000000000000000000000000000000000000000000000000000000000000",
                "0000000000000000000000000000000000000000",
                "693de1ff753de1ff00010000000000000000000000000000000005eb67010001ff01"
            ),
        );
        assert_body(
            &birth[2],
            0x043f,
            "0000241c000005ebbc000000241d048500010000000000000000000023f500000000",
        );
        assert_body(
            &birth[3],
            0x0406,
            "0000241c0000000000000000000023f500000000c18f47ae3d75be29c1b7eb86",
        );

        let snapshot = EntitySpawnBody::read_body(&observer.snapshot().body).unwrap();
        assert_eq!(
            snapshot.position.map(f32::to_bits),
            [0xc18f47ae, 0x3d75be29, 0xc1b7eb86]
        );
        assert_eq!(snapshot.visibility_mask, [1, 15, 0, 0, 0, 0, 0, 0]);
        assert_eq!(
            (snapshot.hp, snapshot.max_hp, snapshot.word84),
            (5000., 5000., 1.)
        );
        assert_eq!(snapshot.stat_mask(), EntityStatMask::Full);
        assert_body(
            &observer.mark(true),
            0x043f,
            "000023f5000005ebbc000000241b0487000100000000000000000000000000000000",
        );
        assert_body(
            &observer.delayed_kill(0x2f9f),
            0x043e,
            "0000241c000005eb326600002f9f0026",
        );
        let death = observer.death(0x2fac);
        assert_body(&death[0], 0x041d, "0000241cc61c4000000101000000");
        assert_body(&death[1], 0x0430, "0000241cffffffff000000000000");
        assert_body(&death[2], 0x0407, "0000241cc18f47ae3d75be29c1b7eb86");
        assert_body(&death[3], 0x043e, "0000241c0000241c406600002fac003d");
    }

    #[tokio::test]
    async fn c65272bb_finishes_the_observer_and_treant_together_only_on_the_original_connection() {
        use crate::{modes::aral::death, replication::SeatTickFrame};
        use halcyon_sim::{Event, LifecycleEvent};
        for (declared, replaced) in [(true, false), (false, false), (true, true)] {
            let (_rooms, _, shared, _rx, _) =
                crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
            let mut room = shared.lock().unwrap();
            let mut child = recorded_observer();
            // The local presentation slot pool starts at 150.
            child.slot = 153;
            let id = child.treant;
            let key = (child.owner, id);
            room.scene_views[0].declarations(&[EntitySpawnBody::new(
                326,
                0,
                child.center(),
                96,
                0,
            )
            .encode()]);
            if declared {
                room.scene_views[0]
                    .mirror
                    .observe_child_lifecycle(&[child.snapshot()]);
            }
            room.ability_wire.inara_observers.insert(key, child);
            let start = room.world.tick;
            death::schedule(
                &mut room,
                &[Event::Lifecycle(LifecycleEvent::Death { id, killer: 1 })],
            );
            if replaced {
                room.seats[0].peers[0].as_mut().unwrap().generation += 1;
            }
            room.ability_wire
                .inara_observers
                .get_mut(&key)
                .unwrap()
                .life = Life::Dead {
                destroy_at: start + 80,
            };
            let mut frames = [SeatTickFrame::default()];
            death::collect_flush_into_frames(&mut room, start + 79, &mut frames);
            assert!(frames[0].phase5_cleanup_clock.is_empty());
            assert!(room.ability_wire.inara_observers.contains_key(&key));
            death::collect_flush_into_frames(&mut room, start + 80, &mut frames);
            assert!(!room.ability_wire.inara_observers.contains_key(&key));
            let out = &frames[0].phase5_cleanup_clock;
            if replaced {
                assert!(out.is_empty());
            } else if declared {
                // c65272bb #24790, #24791, #24841, #24842 at 85.155s.
                assert_eq!(out.len(), 4);
                assert_body(&out[0], 0x0431, "0000241c0000");
                assert_body(&out[1], 0x0431, "000023f50000");
                assert_body(&out[2], 0x040b, "0000241c0000");
                assert_body(&out[3], 0x040b, "000023f50000");
            } else {
                assert_eq!(out.len(), 2);
                assert_body(&out[0], 0x0431, "000023f50000");
                assert_body(&out[1], 0x040b, "000023f50000");
            }
        }
    }

    fn rise() -> World {
        let mut world = World::new(42, 10);
        world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        world.use_sovereigns_rise_5v5(None).unwrap();
        world.tick = halcyon_sim::map_5v5::CAMP_SPAWN_TICK - 1;
        world.step();
        world.entities[0].type_id = EntityTemplate::Inara.as_raw();
        world
    }

    fn tick(world: &World, state: &mut AbilityWireState, views: &[View]) -> AbilityTickFrames {
        super::super::collect_tick_frames(world, state, &[], views, &[])
    }

    fn declared_views(world: &World, index: usize) -> Vec<View> {
        let mut views: Vec<_> = (0..10).map(|_| View::default()).collect();
        for seat in [0, 1, 5] {
            for (idx, slot) in [(0, 1), (index, 96)] {
                let e = &world.entities[idx];
                views[seat].declarations(&[EntitySpawnBody::new(
                    u32::from(e.type_id),
                    0,
                    u32::from(wire_id(e.id)),
                    slot,
                    1,
                )
                .encode()]);
            }
        }
        views
    }

    #[test]
    fn rise_marks_all_ten_treants_once_and_tracks_only_declared_visible_allies() {
        let mut world = rise();
        let idx = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Neutral && is_treant(e.type_id))
            .unwrap();
        let owner = world.entities[0].id;
        let treant = world.entities[idx].id;
        let anchor = world.entities.position(idx);
        world.entities.set_position(0, anchor);
        let mut views = declared_views(&world, idx);
        let mut state = AbilityWireState::default();
        let birth = tick(&world, &mut state, &views);
        assert_eq!(state.inara_observers.len(), 10);
        let o = &state.inara_observers[&(owner, treant)];
        let (child, slot, link) = (o.actor, o.slot, o.link);
        let seats: Vec<_> = birth
            .cast_and_launch
            .iter()
            .filter_map(|(d, batch)| {
                assert!(batch.iter().all(recordable));
                assert!(batch.iter().cloned().all(is_recordable_message));
                match d {
                    TargetedDelivery::PrivateSeat(i) => Some(*i),
                    _ => None,
                }
            })
            .collect();
        assert_eq!(seats, [0, 1]);
        assert_eq!(birth.cast_and_launch.len(), 12);
        assert!(tick(&world, &mut state, &views).cast_and_launch.is_empty());
        state.next_child_slot = slot;
        assert_ne!(state.alloc_child_slot(), Some(slot));
        let reconnect = state.reconnect_frames(&world, &views[0], 0);
        assert_eq!(
            reconnect.iter().map(|m| m.opcode).collect::<Vec<_>>(),
            [0x03f2, 0x043f, 0x043f]
        );
        assert!(
            matches!(reconnect[2].fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.instance == link && b.prefix.target == child)
        );
        assert!(state.reconnect_frames(&world, &views[5], 1).is_empty());
        assert!(state.reconnect_frames(&world, &views[2], 0).is_empty());
        let mut spectator = Vec::new();
        state.append_inara_spectator(&views[2], &mut spectator);
        assert!(spectator.is_empty());
        state.append_inara_spectator(&views[0], &mut spectator);
        assert_eq!(spectator, reconnect);
        state
            .inara_observers
            .get_mut(&(owner, treant))
            .unwrap()
            .seats &= !1;
        views[0].mirror.observe_batch(&reconnect, world.tick);
        assert!(tick(&world, &mut state, &views).cast_and_launch.is_empty());
        let mut visible = BTreeSet::from([u32::from(wire_id(owner))]);
        let mut actors = Vec::new();
        state.append_inara_keyframe(&world, 0, &mut actors, &mut visible);
        assert!(actors.is_empty());
        visible.insert(u32::from(wire_id(treant)));
        state.append_inara_keyframe(&world, 0, &mut actors, &mut visible);
        assert_eq!(actors, [reconnect[0].clone()]);
        assert!(visible.contains(&child));

        let mut malformed = birth.cast_and_launch[0].1.clone();
        let mut body = EntitySpawnBody::read_body(&malformed[1].body).unwrap();
        body.visibility_mask[2] = 1;
        assert!(!recordable(&body.encode()));
        malformed[3].body.push(1);
        assert!(!recordable(&malformed[3]));
        let mut bad_link = malformed[2].clone();
        bad_link.body.push(0);
        assert!(!recordable(&bad_link));

        world.entities.set_hp(idx, 0.);
        // Seat zero retired the tree in this tick, after queuing 0430.
        // Seat one still has the camp declared. Both witnessed the death.
        views[0].release_effect(treant);
        views[1].mirror.observe_child_lifecycle(&reconnect);
        assert_eq!(state.treant_cleanup_delay(treant), Some(80));
        assert_eq!(state.treant_cleanup_delay(owner), None);
        let mut delivery = crate::replication::SeatTickFrame::default();
        delivery.phase4_impacts_health.push(Message::actor_death(
            u32::from(wire_id(treant)),
            u32::from(wire_id(owner)),
        ));
        let delayed = super::super::collect_tick_frames_for_seats(
            &world,
            &mut state,
            &[],
            &views,
            &[],
            &[delivery],
        );
        assert_eq!(delayed.impact_and_cleanup.len(), 3);
        for (_, batch) in delayed.impact_and_cleanup {
            assert_eq!(batch.len(), 1);
            assert!(
                matches!(batch[0].fields(), Ok(Fields::BuffApplication(b)) if b.prefix.definition == 38 && b.prefix.target == child)
            );
            assert!(batch.into_iter().all(is_recordable_message));
        }
        world.tick += DEATH_DELAY_TICKS - 1;
        assert!(
            tick(&world, &mut state, &views)
                .impact_and_cleanup
                .is_empty()
        );
        // A replacement on the same seat has no declaration for the dying child.
        views[1] = View::default();
        world.tick += 1;
        let death = tick(&world, &mut state, &views);
        assert_eq!(death.impact_and_cleanup.len(), 2);
        for (recipient, batch) in death.impact_and_cleanup {
            assert_ne!(recipient, TargetedDelivery::PrivateSeat(1));
            assert_eq!(
                batch.iter().map(|m| m.opcode).collect::<Vec<_>>(),
                [0x041d, 0x0430, 0x0407, 0x043e]
            );
            assert!(batch.into_iter().all(is_recordable_message));
        }
        assert!(state.reconnect_frames(&world, &views[0], 0).is_empty());
        spectator.clear();
        state.append_inara_spectator(&views[0], &mut spectator);
        assert!(spectator.is_empty());
        world.tick += 75;
        assert!(
            tick(&world, &mut state, &views)
                .impact_and_cleanup
                .is_empty()
        );
        world.tick += 1;
        let cleanup = tick(&world, &mut state, &views);
        assert_eq!(cleanup.impact_and_cleanup.len(), 2);
        for (recipient, batch) in cleanup.impact_and_cleanup {
            assert_ne!(recipient, TargetedDelivery::PrivateSeat(1));
            assert_eq!(
                batch,
                [
                    halcyon_protocol::ActorDeadBody { actor: child }.encode_padded(),
                    DestroyEntityBody { actor: child }.encode_padded()
                ]
            );
            assert!(batch.into_iter().all(is_recordable_message));
        }
        assert!(!state.inara_observers.contains_key(&(owner, treant)));
    }

    #[test]
    fn losing_sight_does_not_disclose_a_hidden_death_or_change_other_maps() {
        let mut world = rise();
        let idx = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Neutral && is_treant(e.type_id))
            .unwrap();
        let mut views = declared_views(&world, idx);
        let mut state = AbilityWireState::default();
        let anchor = world.entities.position(idx);
        world.entities.set_position(0, anchor);
        for (delivery, batch) in tick(&world, &mut state, &views).cast_and_launch {
            if let TargetedDelivery::PrivateSeat(i) = delivery {
                views[i].mirror.observe_child_lifecycle(&batch);
            }
        }
        world
            .entities
            .set_position(idx, Position { x: 500., y: 500. });
        let hide = tick(&world, &mut state, &views);
        assert_eq!(hide.impact_and_cleanup.len(), 2);
        assert!(
            hide.impact_and_cleanup
                .iter()
                .flat_map(|(_, batch)| batch)
                .all(|m| m.is(Opcode::DestroyEntity) || m.is(Opcode::CancelBuff))
        );
        assert!(state.reconnect_frames(&world, &views[0], 0).is_empty());
        world.entities.set_hp(idx, 0.);
        let hidden = tick(&world, &mut state, &views);
        assert!(
            hidden
                .impact_and_cleanup
                .iter()
                .all(|(d, _)| matches!(d, TargetedDelivery::Observers { .. }))
        );
        assert!(local_jump_check(&world, SimBuffKind::InaraTreantMarked));
        let other = World::new(22, 6);
        assert!(!local_jump_check(&other, SimBuffKind::InaraTreantMarked));
        assert!(
            tick(&other, &mut AbilityWireState::default(), &[])
                .cast_and_launch
                .is_empty()
        );
    }
}
