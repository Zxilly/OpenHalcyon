//! Replays short cause-and-effect chains from official captures.
//!
//! `scripts/extract_micro_traces.py` decodes every expected sequence from the
//! capture rows named in its fixture. The runner performs the same action in a
//! real room and reads only the packets one client receives: the subject's own,
//! or that of the teammate or enemy who recorded the capture.
use super::Delivery;
use super::sync_equivalence_tests::{Client, aral_room_with_heroes};
use crate::protocol_invariants_tests::confirm_solo_roster;
use crate::replication::messages::wire_id;
use crate::{Message, Opcode};
use halcyon_data::{AbilityAction, AbilitySetEntry, EntityTemplate};
use halcyon_protocol::ce::KnownQueue;
use halcyon_protocol::{
    AttributeChange, BuyItemBody, ConfirmSceneOwnerBody, ItemAction, ItemGrantBody, LevelUpBody,
    NativeBuffFlags, OverrideAbilityBody, RequestPointAbilityBody, ResourceChange, VisibilityBody,
};
use halcyon_sim::{AbilitySlot, BasicItem, CastTarget, Command, Event, Kind, Position, TICK_HZ};
use serde::{Deserialize, Deserializer, de::Error as _};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use tokio::sync::{mpsc, watch};

const FLOAT_TOLERANCE: f32 = 1e-2;
const SUBJECT_SEAT: usize = 0;
const TARGET_SEAT: usize = 1;
/// ARAL seats alternate teams, so this one shares the subject's.
const TEAMMATE_SEAT: usize = 2;
const SECOND_TARGET_SEAT: usize = 3;
/// Shares the targets' team without being one of them.
const ENEMY_SEAT: usize = 5;
const DELIVERY_DEPTH: usize = 4096;
const ROOM_SEED: u64 = 0x4d54_0045;
const RESPAWN_LIMIT_TICKS: u64 = 90 * TICK_HZ;
const RECALL_LIMIT_TICKS: u64 = 10 * TICK_HZ;
const FIRST_WAVE_LIMIT_TICKS: u64 = 120 * TICK_HZ;
const ATTACK_LIMIT_TICKS: u64 = 10 * TICK_HZ;
/// Time given to one crossing of the edge of a team's sight.
const FOG_CROSSING_TICKS: u64 = TICK_HZ;
/// Distance of a victim placed well inside its attacker's range.
const CLOSE_RANGE: f32 = 2.;
/// Inventory handle of the flask every ARAL hero starts with.
const STARTER_FLASK_INSTANCE: u32 = 2000;
const HEALING_FLASK_BUFF: u16 = 259;
/// Body offsets shared by `0x043E` and `0x043F`.
const BUFF_INSTANCE_OFFSET: usize = 10;
const BUFF_DEFINITION_OFFSET: usize = 14;
/// Body offset of the instance named by `0x0445` and `0x0446`.
const CANCEL_INSTANCE_OFFSET: usize = 4;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MicroTraceFixture {
    id: String,
    source_capture: String,
    source_lines: [u32; 2],
    mode: MicroMode,
    subject_hero: String,
    viewer: Viewer,
    level: u8,
    pre_state: MicroPreState,
    action: MicroAction,
    step_ticks: u64,
    expected_sequence: Vec<ExpectedPacket>,
    forbidden_opcodes: Vec<ForbiddenPacket>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum MicroMode {
    Aral,
    #[serde(rename = "rise5v5_solo")]
    Rise5v5Solo,
}

/// Client whose packets the capture recorded.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Viewer {
    Subject,
    Teammate,
    Enemy,
}

/// Setup applied before the action. `None` keeps the value the room chose.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MicroPreState {
    hp: Option<f32>,
    energy: Option<f32>,
    gold: Option<f32>,
    position: Option<[f32; 2]>,
    items: Vec<u32>,
    active_buffs: Vec<u16>,
    target_hero: Option<String>,
    target_position: Option<[f32; 2]>,
    target_hp: Option<f32>,
    #[serde(default)]
    target2_hero: Option<String>,
    #[serde(default)]
    target2_position: Option<[f32; 2]>,
    /// The match's first hero kill, which pays extra, already happened.
    #[serde(default)]
    first_blood_taken: bool,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum MicroAction {
    BuyItem {
        item_id: u32,
    },
    SellItem {
        item_id: u32,
    },
    /// The starter flask is named by its inventory handle, any other item by
    /// its template.
    ActivateItem {
        item_id: u32,
    },
    CastPointAbility {
        slot: u8,
        x: f32,
        z: f32,
    },
    CastTargetAbility {
        slot: u8,
    },
    /// `None` learns the first rank only.
    CastSelfAbility {
        slot: u8,
        rank: Option<u8>,
    },
    BasicAttack,
    StartRecall,
    CompleteRecall,
    DealLethalDamage {
        damage: f32,
    },
    AdvanceToRespawn,
    GrantXp {
        amount: f32,
    },
    /// The outer turret on the subject hero's side shoots the target. The
    /// turret is the subject of the expected packets.
    TurretAttack,
    /// The target walks into the subject's sight and back out of it.
    CrossFog,
    /// The subject lands the last hit on a minion of the first enemy wave.
    KillLaneMinion,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ActorRole {
    Subject,
    Target,
    Target2,
    Any,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum PacketConstraint {
    Any,
    Resource {
        resource: u8,
        sign: i8,
        exact_delta: Option<f32>,
    },
    Attribute {
        attr: u8,
        layer: u8,
        exact_delta: Option<f32>,
    },
    Buff {
        definition: u16,
    },
    Item {
        item_id: u32,
    },
    LevelDelta {
        delta: u32,
    },
    Visibility {
        state: u8,
    },
    Override {
        selector: u32,
        ability: u32,
    },
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedPacket {
    #[serde(deserialize_with = "opcode_name")]
    opcode: Opcode,
    actor: ActorRole,
    matcher: PacketConstraint,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ForbiddenPacket {
    #[serde(deserialize_with = "opcode_name")]
    opcode: Opcode,
    /// Limits the rule to one buff definition.
    definition: Option<u16>,
}

fn opcode_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Opcode, D::Error> {
    let name = String::deserialize(deserializer)?;
    Opcode::from_name(&name).ok_or_else(|| D::Error::custom(format!("unknown opcode {name}")))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PacketDetail {
    Opaque,
    Resource {
        resource: u8,
        value: f32,
    },
    Attribute {
        attr: u8,
        layer: u8,
        value: f32,
    },
    /// `None` when a cancel names an instance the owner never received.
    Buff {
        definition: Option<u16>,
    },
    Item {
        item_id: u32,
    },
    Level {
        delta: u32,
    },
    Visibility {
        state: u8,
    },
    Override {
        selector: u32,
        ability: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ActualPacket {
    opcode: Opcode,
    actor: ActorRoleOnWire,
    detail: PacketDetail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActorRoleOnWire {
    Subject,
    Target,
    Target2,
    /// A projectile, which the packet names instead of its owner.
    Other,
}

fn word(body: &[u8], offset: usize) -> Option<u32> {
    let bytes = body.get(offset..offset + 4)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

fn half(body: &[u8], offset: usize) -> Option<u16> {
    let bytes = body.get(offset..offset + 2)?;
    Some(u16::from_be_bytes(bytes.try_into().ok()?))
}

impl PacketConstraint {
    fn accepts(self, detail: PacketDetail) -> bool {
        let close = |expected: Option<f32>, value: f32| {
            expected.is_none_or(|expected| (expected - value).abs() <= FLOAT_TOLERANCE)
        };
        match (self, detail) {
            (Self::Any, _) => true,
            (
                Self::Resource {
                    resource,
                    sign,
                    exact_delta,
                },
                PacketDetail::Resource {
                    resource: index,
                    value,
                },
            ) => resource == index && f32::from(sign) * value > 0. && close(exact_delta, value),
            (
                Self::Attribute {
                    attr,
                    layer,
                    exact_delta,
                },
                PacketDetail::Attribute {
                    attr: index,
                    layer: slot,
                    value,
                },
            ) => (attr, layer) == (index, slot) && close(exact_delta, value),
            (Self::Buff { definition }, PacketDetail::Buff { definition: actual }) => {
                actual == Some(definition)
            }
            (Self::Item { item_id }, PacketDetail::Item { item_id: actual }) => item_id == actual,
            (Self::LevelDelta { delta }, PacketDetail::Level { delta: actual }) => delta == actual,
            (Self::Visibility { state }, PacketDetail::Visibility { state: actual }) => {
                state == actual
            }
            (
                Self::Override { selector, ability },
                PacketDetail::Override {
                    selector: key,
                    ability: replacement,
                },
            ) => (selector, ability) == (key, replacement),
            _ => false,
        }
    }
}

impl ExpectedPacket {
    fn accepts(self, packet: ActualPacket) -> bool {
        let actor = match self.actor {
            ActorRole::Any => true,
            ActorRole::Subject => packet.actor == ActorRoleOnWire::Subject,
            ActorRole::Target => packet.actor == ActorRoleOnWire::Target,
            ActorRole::Target2 => packet.actor == ActorRoleOnWire::Target2,
        };
        actor && self.opcode == packet.opcode && self.matcher.accepts(packet.detail)
    }
}

impl ForbiddenPacket {
    fn matches(self, packet: ActualPacket) -> bool {
        self.opcode == packet.opcode
            && self.definition.is_none_or(|definition| {
                packet.detail
                    == PacketDetail::Buff {
                        definition: Some(definition),
                    }
            })
    }
}

/// Check the ordered chain and the forbidden packets, or describe both sides.
fn check(fixture: &MicroTraceFixture, actual: &[ActualPacket]) -> Result<(), String> {
    let mut matched = vec![None; actual.len()];
    let mut next = 0;
    for (index, packet) in actual.iter().enumerate() {
        if fixture
            .expected_sequence
            .get(next)
            .is_some_and(|expected| expected.accepts(*packet))
        {
            matched[index] = Some(next);
            next += 1;
        }
    }
    let forbidden: Vec<usize> = (0..actual.len())
        .filter(|&index| {
            fixture
                .forbidden_opcodes
                .iter()
                .any(|rule| rule.matches(actual[index]))
        })
        .collect();
    if next == fixture.expected_sequence.len() && forbidden.is_empty() {
        return Ok(());
    }
    let mut diff = format!(
        "{} ({} rows {:?})\n",
        fixture.id, fixture.source_capture, fixture.source_lines
    );
    if let Some(missing) = fixture.expected_sequence.get(next) {
        writeln!(diff, "step {next} not found in causal order: {missing:?}").unwrap();
    }
    for &index in &forbidden {
        writeln!(
            diff,
            "forbidden packet at actual {index}: {:?}",
            actual[index]
        )
        .unwrap();
    }
    writeln!(diff, "expected | actual").unwrap();
    for (index, packet) in actual.iter().enumerate() {
        let left = matched[index].map_or(String::from("-"), |step| {
            format!("{step} {}", fixture.expected_sequence[step].opcode.as_str())
        });
        let mark = if forbidden.contains(&index) {
            " FORBIDDEN"
        } else {
            ""
        };
        writeln!(
            diff,
            "{left} | {index} {} {:?} {:?}{mark}",
            packet.opcode.as_str(),
            packet.actor,
            packet.detail
        )
        .unwrap();
    }
    for (step, expected) in fixture.expected_sequence.iter().enumerate().skip(next) {
        writeln!(
            diff,
            "{step} {} {:?} | -",
            expected.opcode.as_str(),
            expected.matcher
        )
        .unwrap();
    }
    Err(diff)
}

/// A second client in the same room.
struct Observer {
    rx: mpsc::Receiver<Delivery>,
}

impl Observer {
    fn join(client: &Client, observer: usize) -> Self {
        let mut room = client.room.lock().unwrap();
        let (tx, rx) = mpsc::channel(DELIVERY_DEPTH);
        let player = room.players[observer];
        let (seat, channel, _, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
        assert_eq!((seat, channel), (observer, 0));
        let actor = wire_id(room.world.entities[observer].id).into();
        for frame in [
            Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            ConfirmSceneOwnerBody { actor, flag: 1 }.encode_padded(),
            Message::known(Opcode::SceneReadyConfirm, [0; 6]),
        ] {
            room.receive(seat, channel, frame).unwrap();
        }
        room.seats[seat].world_actor_written = true;
        room.world_connected(seat, channel);
        Self { rx }
    }

    fn drain(&mut self) -> Vec<Message> {
        let mut messages = Vec::new();
        while let Ok(delivery) = self.rx.try_recv() {
            messages.extend(delivery.messages().iter().cloned());
        }
        messages
    }
}

struct Replay {
    client: Client,
    /// Present when someone other than the subject recorded the capture.
    observer: Option<Observer>,
    subject: u32,
    target: u32,
    target2: u32,
    /// Definition of every buff instance the viewer has been told about.
    definitions: BTreeMap<u32, u16>,
}

impl Replay {
    fn open(fixture: &MicroTraceFixture) -> Self {
        let subject = fixture.subject_hero.as_str();
        let client = match fixture.mode {
            MicroMode::Aral => {
                let mut heroes = [subject, "Gwen", "Ardan", "Alpha", "Lyra", "Malene"];
                if let Some(target) = &fixture.pre_state.target_hero {
                    heroes[TARGET_SEAT] = target;
                }
                if let Some(target) = &fixture.pre_state.target2_hero {
                    heroes[SECOND_TARGET_SEAT] = target;
                }
                let (rooms, room) = aral_room_with_heroes(ROOM_SEED, heroes);
                Client::from_room(KnownQueue::CasualAral, rooms, room)
            }
            MicroMode::Rise5v5Solo => {
                let (rooms, _, room, _, _) = confirm_solo_roster(
                    KnownQueue::SoloBots.as_str(),
                    Some(&[subject]),
                    None,
                    None,
                );
                Client::from_room(KnownQueue::SoloBots, rooms, room)
            }
        };
        let (subject, target, target2) = {
            let room = client.room.lock().unwrap();
            let entities = &room.world.entities;
            let team = |seat: usize| entities[seat].team;
            if matches!(fixture.mode, MicroMode::Aral) {
                assert_eq!(team(TEAMMATE_SEAT), team(SUBJECT_SEAT));
                assert_ne!(team(TARGET_SEAT), team(SUBJECT_SEAT));
                assert_eq!(team(SECOND_TARGET_SEAT), team(TARGET_SEAT));
                assert_eq!(team(ENEMY_SEAT), team(TARGET_SEAT));
            }
            (
                entities[SUBJECT_SEAT].id,
                entities[TARGET_SEAT].id,
                entities[SECOND_TARGET_SEAT].id,
            )
        };
        let observer = match fixture.viewer {
            Viewer::Subject => None,
            Viewer::Teammate => Some(Observer::join(&client, TEAMMATE_SEAT)),
            Viewer::Enemy => Some(Observer::join(&client, ENEMY_SEAT)),
        };
        Self {
            client,
            observer,
            subject,
            target,
            target2,
            definitions: BTreeMap::new(),
        }
    }

    fn prepare(&mut self, fixture: &MicroTraceFixture) {
        let state = &fixture.pre_state;
        // Team sight is computed by the first tick. Item results are withheld
        // from every client until then.
        self.client.step(&[]);
        if state.first_blood_taken {
            self.spend_first_blood();
        }
        if fixture.level > 1 {
            let mut room = self.client.room.lock().unwrap();
            // ARAL heroes do not start at level one.
            let start = room.world.entities.level(SUBJECT_SEAT);
            if fixture.level > start {
                room.world
                    .practice_add_levels(self.subject, fixture.level - start)
                    .unwrap();
            }
            assert_eq!(room.world.entities.level(SUBJECT_SEAT), fixture.level);
        }
        for &item in &state.items {
            self.grant_gold(u32::MAX / 2);
            self.command(Command::Buy(BasicItem::from_template(item).unwrap()));
        }
        for &definition in &state.active_buffs {
            assert_eq!(
                definition, HEALING_FLASK_BUFF,
                "no setup action grants this buff"
            );
            self.command(Command::ActivateHealingFlask {
                instance: STARTER_FLASK_INSTANCE,
            });
        }
        let learned = match fixture.action {
            MicroAction::CastPointAbility { slot, .. }
            | MicroAction::CastTargetAbility { slot } => Some((slot, 1)),
            MicroAction::CastSelfAbility { slot, rank } => Some((slot, rank.unwrap_or(1))),
            _ => None,
        };
        if let Some((slot, ranks)) = learned {
            for _ in 0..ranks {
                self.command(Command::Learn(ability_slot(slot)));
            }
        }
        if let Some(gold) = state.gold {
            self.grant_gold(gold.trunc() as u32);
            self.grant_quarter_coins((gold.fract() * 4.) as u8);
        }
        {
            let mut room = self.client.room.lock().unwrap();
            let entities = &mut room.world.entities;
            if let Some(hp) = state.hp {
                entities.set_hp(SUBJECT_SEAT, hp);
            }
            if let Some(energy) = state.energy {
                entities.set_energy(SUBJECT_SEAT, energy);
            }
            if let Some(hp) = state.target_hp {
                entities.set_hp(TARGET_SEAT, hp);
            }
            for (seat, point) in [
                (SUBJECT_SEAT, state.position),
                (TARGET_SEAT, state.target_position),
                (SECOND_TARGET_SEAT, state.target2_position),
            ] {
                if let Some([x, y]) = point {
                    entities.set_position(seat, Position { x, y });
                }
            }
        }
        // Only a walking hero is stopped by a cast.
        if fixture
            .expected_sequence
            .iter()
            .any(|packet| packet.opcode == Opcode::StopActor)
        {
            let from = self.subject_position();
            self.command(Command::MoveTo(Position {
                x: from.x + 10.,
                y: from.y,
            }));
            assert_ne!(self.subject_position(), from, "the subject never walked");
        }
        if matches!(fixture.action, MicroAction::KillLaneMinion) {
            self.await_enemy_minion();
        }
        self.packets_since(0);
        for definition in &state.active_buffs {
            assert!(self.definitions.values().any(|active| active == definition));
        }
    }

    /// Keep both participants in the captured kill out of first blood. Alpha
    /// attacks here because a lethal hit on her would trigger a reboot.
    fn spend_first_blood(&mut self) {
        let (victim, home) = {
            let mut room = self.client.room.lock().unwrap();
            let entities = &mut room.world.entities;
            let victim = entities[TEAMMATE_SEAT].id;
            let home = entities.position(SECOND_TARGET_SEAT);
            entities.set_position(TEAMMATE_SEAT, Position { x: 0., y: 3. });
            entities.set_position(SECOND_TARGET_SEAT, Position { x: 1., y: 3. });
            entities.set_hp(TEAMMATE_SEAT, 1.);
            room.world
                .command(self.target2, Command::Attack(victim))
                .unwrap();
            (victim, home)
        };
        for _ in 0..ATTACK_LIMIT_TICKS {
            self.client.step(&[]);
            let mut room = self.client.room.lock().unwrap();
            if let Some(defeat) = room.world.player_score(victim).unwrap().defeat {
                assert_eq!(defeat.killer, self.target2);
                room.world.entities.set_position(SECOND_TARGET_SEAT, home);
                return;
            }
        }
        panic!("the first blood setup produced no credited hero kill");
    }

    fn subject_position(&self) -> Position {
        let room = self.client.room.lock().unwrap();
        room.world.entities.position(SUBJECT_SEAT)
    }

    /// Send the request a player's client sends. The room compares it with
    /// that player's current walk, which a direct command would skip.
    fn request_point_cast(&mut self, slot: AbilitySlot, point: Position) {
        let request = RequestPointAbilityBody {
            coordinates: [point.x, -0.0, point.y],
            selector: self.primary_selector(slot),
        }
        .encode_padded();
        let reply = {
            let mut room = self.client.room.lock().unwrap();
            room.receive(SUBJECT_SEAT, 0, request).unwrap()
        };
        assert!(!reply.is_empty(), "the room refused the cast request");
        self.client.step(&[]);
    }

    fn primary_selector(&self, slot: AbilitySlot) -> u8 {
        let hero = {
            let room = self.client.room.lock().unwrap();
            EntityTemplate::from_raw(room.world.entities[SUBJECT_SEAT].type_id).unwrap()
        };
        let slot = match slot {
            AbilitySlot::A => halcyon_data::AbilitySlot::A,
            AbilitySlot::B => halcyon_data::AbilitySlot::B,
            AbilitySlot::C => halcyon_data::AbilitySlot::C,
        };
        let slots = halcyon_data::lookup_hero_ability_slots(hero).unwrap();
        (0..=u8::MAX)
            .find(|&selector| {
                slots.entry(selector).and_then(AbilitySetEntry::action)
                    == Some(AbilityAction::Primary(slot))
            })
            .unwrap()
    }

    fn grant_gold(&self, gold: u32) {
        self.client
            .room
            .lock()
            .unwrap()
            .world
            .entities
            .set_gold(SUBJECT_SEAT, gold);
    }

    fn grant_quarter_coins(&self, quarters: u8) {
        let mut room = self.client.room.lock().unwrap();
        assert!(room.world.set_wallet_quarters(self.subject, quarters));
    }

    fn command(&mut self, command: Command) {
        let actor = self.subject;
        self.client.step(&[(actor, command)]);
    }

    fn buy(&mut self, item: u32) {
        let actor = u32::from(wire_id(self.subject));
        self.request_item(Message::known(
            Opcode::BuyItem,
            [actor.to_be_bytes(), item.to_be_bytes()].concat(),
        ));
    }

    fn sell(&mut self, item: u32) {
        let request = ItemAction::Sell {
            actor: wire_id(self.subject).into(),
            instance: self.held_instance(item),
            suffix: &[],
        };
        self.request_item(request.to_message().unwrap());
    }

    fn activate(&mut self, item: u32) {
        let request = ItemAction::Activate {
            instance: self.held_instance(item),
            suffix: &[],
        };
        self.request_item(request.to_message().unwrap());
    }

    /// Inventory handle the room gave the subject's copy of an item.
    fn held_instance(&self, item: u32) -> u32 {
        let kind = BasicItem::from_template(item).unwrap();
        let room = self.client.room.lock().unwrap();
        let inventory = &room.world.entities[SUBJECT_SEAT].inventory;
        let held = inventory.iter().find(|held| held.kind == kind);
        held.expect("the subject does not hold the item").instance
    }

    /// Item requests answer the sender directly, before the next tick.
    fn request_item(&mut self, request: Message) {
        let (tick, reply) = {
            let mut room = self.client.room.lock().unwrap();
            let reply = room.receive(SUBJECT_SEAT, 1, request).unwrap();
            (room.world.tick, reply)
        };
        self.client.history.push((tick, reply));
        self.client.step(&[]);
    }

    fn publish(&mut self, events: Vec<Event>) {
        let tick = {
            let mut room = self.client.room.lock().unwrap();
            room.tick_with_command_events(events);
            room.world.tick
        };
        self.client.drain(tick);
    }

    fn kill(&mut self, damage: f32) {
        let events = self
            .client
            .room
            .lock()
            .unwrap()
            .world
            .apply_true_damage(self.subject, damage);
        self.publish(events);
    }

    /// Take the first enemy minion to spawn as the target.
    fn await_enemy_minion(&mut self) {
        for _ in 0..FIRST_WAVE_LIMIT_TICKS {
            {
                let room = self.client.room.lock().unwrap();
                let entities = &room.world.entities;
                let team = entities[SUBJECT_SEAT].team;
                if let Some(minion) = (0..entities.len()).find(|&index| {
                    entities[index].kind == Kind::Minion
                        && entities[index].team != team
                        && entities.hp(index) > 0.
                }) {
                    self.target = entities[minion].id;
                    return;
                }
            }
            self.client.step(&[]);
        }
        panic!("no enemy minion spawned");
    }

    fn target_hp(&self) -> f32 {
        let room = self.client.room.lock().unwrap();
        let entities = &room.world.entities;
        (0..entities.len())
            .find(|&index| entities[index].id == self.target)
            .map_or(0., |index| entities.hp(index))
    }

    fn target_index(&self) -> usize {
        let room = self.client.room.lock().unwrap();
        let entities = &room.world.entities;
        (0..entities.len())
            .find(|&index| entities[index].id == self.target)
            .unwrap()
    }

    fn place_target(&self, position: Position) {
        let target = self.target_index();
        let mut room = self.client.room.lock().unwrap();
        room.world.entities.set_position(target, position);
    }

    fn turret_attack(&mut self) {
        let (turret, position) = {
            let room = self.client.room.lock().unwrap();
            let entities = &room.world.entities;
            let team = entities[SUBJECT_SEAT].team;
            let distance = |index| entities.position(index).x.abs();
            // The outer turret stands closest to the middle of the lane.
            let turret = (0..entities.len())
                .filter(|&index| {
                    entities[index].kind == Kind::Tower && entities[index].team == team
                })
                .min_by(|&a, &b| distance(a).total_cmp(&distance(b)))
                .unwrap();
            (entities[turret].id, entities.position(turret))
        };
        self.subject = turret;
        self.place_target(Position {
            x: position.x - CLOSE_RANGE * position.x.signum(),
            y: position.y,
        });
        self.step_until_hurt();
    }

    fn step_until_hurt(&mut self) {
        let hp = self.target_hp();
        for _ in 0..ATTACK_LIMIT_TICKS {
            self.client.step(&[]);
            if self.target_hp() < hp {
                return;
            }
        }
        panic!("the target was never hit");
    }

    fn cross_fog(&mut self) {
        let (team, hidden) = {
            let room = self.client.room.lock().unwrap();
            let entities = &room.world.entities;
            (entities[SUBJECT_SEAT].team, entities.position(TARGET_SEAT))
        };
        let seen = self.subject_position();
        for (position, visible) in [(seen, true), (hidden, false)] {
            self.place_target(position);
            for _ in 0..FOG_CROSSING_TICKS {
                self.client.step(&[]);
            }
            let room = self.client.room.lock().unwrap();
            assert_eq!(room.world.sees_position(team, position), visible);
        }
    }

    fn kill_lane_minion(&mut self) {
        // The rest of the wave is still at its base, so nobody else can
        // take the last hit in the middle of the lane.
        self.place_target(Position { x: 0., y: 0. });
        let target = self.target_index();
        {
            let mut room = self.client.room.lock().unwrap();
            let entities = &mut room.world.entities;
            entities.set_hp(target, 1.);
            let side = Position {
                x: CLOSE_RANGE,
                y: 0.,
            };
            entities.set_position(SUBJECT_SEAT, side);
        }
        self.client
            .step(&[(self.subject, Command::Attack(self.target))]);
        if self.target_hp() > 0. {
            self.step_until_hurt();
        }
    }

    /// Run the action and return the index of the first recorded tick it owns.
    fn act(&mut self, mode: MicroMode, action: MicroAction) -> usize {
        let mut start = self.client.history.len();
        match action {
            MicroAction::BuyItem { item_id } => {
                self.buy(item_id);
            }
            MicroAction::SellItem { item_id } => self.sell(item_id),
            MicroAction::ActivateItem {
                item_id: STARTER_FLASK_INSTANCE,
            } => self.command(Command::ActivateHealingFlask {
                instance: STARTER_FLASK_INSTANCE,
            }),
            MicroAction::ActivateItem { item_id } => self.activate(item_id),
            MicroAction::CastPointAbility { slot, x, z } => {
                let origin = self.subject_position();
                let point = Position {
                    x: origin.x + x,
                    y: origin.y + z,
                };
                let slot = ability_slot(slot);
                match mode {
                    MicroMode::Aral => self.request_point_cast(slot, point),
                    // The other heroes of a solo match are bots.
                    MicroMode::Rise5v5Solo => self.command(Command::Cast {
                        slot,
                        target: CastTarget::Point(point),
                    }),
                }
            }
            MicroAction::CastTargetAbility { slot } => {
                let target = CastTarget::Entity(self.target);
                self.command(Command::Cast {
                    slot: ability_slot(slot),
                    target,
                });
            }
            MicroAction::CastSelfAbility { slot, .. } => self.command(Command::Cast {
                slot: ability_slot(slot),
                target: CastTarget::SelfCast,
            }),
            MicroAction::BasicAttack => self.command(Command::Attack(self.target)),
            MicroAction::StartRecall => self.command(Command::Recall),
            MicroAction::CompleteRecall => return self.complete_recall(),
            MicroAction::DealLethalDamage { damage } => self.kill(damage),
            MicroAction::GrantXp { amount } => {
                let events = self
                    .client
                    .room
                    .lock()
                    .unwrap()
                    .world
                    .award_mode_pace(0, amount);
                self.publish(events);
            }
            MicroAction::TurretAttack => self.turret_attack(),
            MicroAction::CrossFog => self.cross_fog(),
            MicroAction::KillLaneMinion => self.kill_lane_minion(),
            MicroAction::AdvanceToRespawn => {
                self.kill(f32::MAX);
                for _ in 0..RESPAWN_LIMIT_TICKS {
                    start = self.client.history.len();
                    self.client.step(&[]);
                    if self
                        .client
                        .room
                        .lock()
                        .unwrap()
                        .world
                        .entities
                        .hp(SUBJECT_SEAT)
                        > 0.
                    {
                        return start;
                    }
                }
                panic!("the subject did not respawn");
            }
        }
        start
    }

    /// Channel a recall and return the index of the tick that lands it.
    fn complete_recall(&mut self) -> usize {
        self.command(Command::Recall);
        // The landing removes the channel buffs by instance only.
        self.packets_since(0);
        let actor = Some(u32::from(wire_id(self.subject)));
        for _ in 0..RECALL_LIMIT_TICKS {
            let start = self.client.history.len();
            self.client.step(&[]);
            let (_, landed) = &self.client.history[start];
            if landed
                .iter()
                .any(|message| message.is(Opcode::TeleportTo) && word(&message.body, 0) == actor)
            {
                return start;
            }
        }
        panic!("the subject did not finish the recall");
    }

    /// Decode what the viewer received. The subject's client is read from one
    /// recorded tick onwards, an observer's since the previous call.
    fn packets_since(&mut self, start: usize) -> Vec<ActualPacket> {
        let roles = [
            (u32::from(wire_id(self.subject)), ActorRoleOnWire::Subject),
            (u32::from(wire_id(self.target)), ActorRoleOnWire::Target),
            (u32::from(wire_id(self.target2)), ActorRoleOnWire::Target2),
        ];
        let received = match &mut self.observer {
            Some(observer) => observer.drain(),
            None => self.client.history[start..]
                .iter()
                .flat_map(|(_, batch)| batch.iter().cloned())
                .collect(),
        };
        let mut packets = Vec::new();
        for message in &received {
            let detail = decode(message, &mut self.definitions);
            let actor = word(&message.body, 0);
            let role = roles
                .iter()
                .find(|(id, _)| Some(*id) == actor)
                .map(|&(_, role)| role)
                .or_else(|| {
                    message
                        .is(Opcode::FireProjectile)
                        .then_some(ActorRoleOnWire::Other)
                });
            if let (Some(opcode), Some(actor)) = (message.known_opcode(), role) {
                packets.push(ActualPacket {
                    opcode,
                    actor,
                    detail,
                });
            }
        }
        packets
    }
}

fn ability_slot(slot: u8) -> AbilitySlot {
    match slot {
        0 => AbilitySlot::A,
        1 => AbilitySlot::B,
        2 => AbilitySlot::C,
        _ => panic!("no ability slot {slot}"),
    }
}

fn decode(message: &Message, definitions: &mut BTreeMap<u32, u16>) -> PacketDetail {
    let body = &message.body;
    let detail =
        match message.known_opcode() {
            Some(Opcode::ModifyActorResource) => {
                ResourceChange::read(message).map(|change| PacketDetail::Resource {
                    resource: change.index,
                    value: change.value,
                })
            }
            Some(Opcode::ModifyActorAttribute) => {
                AttributeChange::read(message).map(|change| PacketDetail::Attribute {
                    attr: change.index,
                    layer: change.layer,
                    value: change.value,
                })
            }
            Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
                let definition = half(body, BUFF_DEFINITION_OFFSET);
                if let (Some(instance), Some(definition)) =
                    (word(body, BUFF_INSTANCE_OFFSET), definition)
                {
                    definitions.insert(instance, definition);
                }
                Some(PacketDetail::Buff { definition })
            }
            Some(Opcode::CancelBuff | Opcode::TimeoutBuff) => Some(PacketDetail::Buff {
                definition: word(body, CANCEL_INSTANCE_OFFSET)
                    .and_then(|instance| definitions.get(&instance).copied()),
            }),
            Some(Opcode::BuyItem) => BuyItemBody::read_exact_or_padded(body)
                .ok()
                .map(|buy| PacketDetail::Item { item_id: buy.item }),
            Some(Opcode::ItemGrant) => {
                ItemGrantBody::read_exact_or_padded(body)
                    .ok()
                    .map(|grant| PacketDetail::Item {
                        item_id: grant.item,
                    })
            }
            Some(Opcode::LevelUp) => {
                LevelUpBody::read_exact_or_padded(body)
                    .ok()
                    .map(|level| PacketDetail::Level {
                        delta: level.operand,
                    })
            }
            Some(Opcode::ModifyVisibility) => {
                VisibilityBody::read_body(body)
                    .ok()
                    .map(|change| PacketDetail::Visibility {
                        state: change.masks[0],
                    })
            }
            Some(Opcode::OverrideAbility) => OverrideAbilityBody::read_exact_or_padded(body)
                .ok()
                .map(|change| PacketDetail::Override {
                    selector: change.key,
                    ability: change.replacement,
                }),
            _ => None,
        };
    detail.unwrap_or(PacketDetail::Opaque)
}

fn load(id: &str) -> MicroTraceFixture {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/micro_traces")
        .join(format!("{id}.json"));
    let source = std::fs::read_to_string(&path).unwrap();
    let fixture: MicroTraceFixture = serde_json::from_str(&source).unwrap();
    assert_eq!(fixture.id, id);
    fixture
}

fn replay(fixture: &MicroTraceFixture) -> Vec<ActualPacket> {
    let mut replay = Replay::open(fixture);
    replay.prepare(fixture);
    let start = replay.act(fixture.mode, fixture.action);
    for _ in 1..fixture.step_ticks {
        replay.client.step(&[]);
    }
    replay.packets_since(start)
}

fn assert_micro_trace(id: &str) {
    let fixture = load(id);
    if let Err(diff) = check(&fixture, &replay(&fixture)) {
        panic!("{diff}");
    }
}

#[tokio::test]
async fn micro_trace_aral_item_buy_weapon_blade() {
    assert_micro_trace("aral_item_buy_weapon_blade");
}

#[tokio::test]
async fn micro_trace_aral_item_buy_flat_hp() {
    assert_micro_trace("aral_item_buy_flat_hp");
}

#[tokio::test]
async fn micro_trace_aral_cast_point_ability() {
    let fixture = load("aral_cast_point_ability");
    let actual = replay(&fixture);
    if let Err(diff) = check(&fixture, &actual) {
        panic!("{diff}");
    }
    let debits = actual
        .iter()
        .filter(|packet| {
            matches!(packet.detail, PacketDetail::Resource { resource: 3, value } if value < 0.)
        })
        .count();
    assert_eq!(debits, 1, "one cast is paid for once");
}

#[tokio::test]
async fn micro_trace_aral_level_up() {
    assert_micro_trace("aral_level_up");
}

#[tokio::test]
async fn micro_trace_aral_hero_death_clear() {
    let fixture = load("aral_hero_death_clear");
    for rule in &fixture.forbidden_opcodes {
        let flags = rule.definition.and_then(NativeBuffFlags::from_raw).unwrap();
        assert!(flags.cleared_by_death());
    }
    assert_micro_trace("aral_hero_death_clear");
}

#[tokio::test]
async fn micro_trace_aral_hero_respawn() {
    assert_micro_trace("aral_hero_respawn");
}

#[tokio::test]
async fn micro_trace_aral_item_activate_flask() {
    assert_micro_trace("aral_item_activate_flask");
}

#[tokio::test]
async fn micro_trace_rise_solo_level_up_and_cast() {
    assert_micro_trace("rise_solo_level_up_and_cast");
}

#[tokio::test]
async fn micro_trace_aral_item_sell_hourglass() {
    assert_micro_trace("aral_item_sell_hourglass");
}

#[tokio::test]
async fn micro_trace_aral_item_activate_sprint_boots() {
    assert_micro_trace("aral_item_activate_sprint_boots");
}

#[tokio::test]
async fn micro_trace_aral_basic_attack_ringo() {
    assert_micro_trace("aral_basic_attack_ringo");
}

#[tokio::test]
async fn micro_trace_aral_cast_ringo_b_twirling_silver() {
    assert_micro_trace("aral_cast_ringo_b_twirling_silver");
}

#[tokio::test]
async fn micro_trace_aral_cast_lance_a_impale() {
    assert_micro_trace("aral_cast_lance_a_impale");
}

#[tokio::test]
async fn micro_trace_aral_cast_celeste_a_heliogenesis() {
    assert_micro_trace("aral_cast_celeste_a_heliogenesis");
}

#[tokio::test]
async fn micro_trace_rise_solo_recall_start() {
    assert_micro_trace("rise_solo_recall_start");
}

#[tokio::test]
async fn micro_trace_rise_solo_recall_complete() {
    assert_micro_trace("rise_solo_recall_complete");
}

/// Replay a fixture, check it and return the packets for further assertions.
fn checked_replay(id: &str) -> Vec<ActualPacket> {
    let fixture = load(id);
    let actual = replay(&fixture);
    if let Err(diff) = check(&fixture, &actual) {
        panic!("{diff}");
    }
    actual
}

#[tokio::test]
async fn micro_trace_aral_aoe_lance_b_gythian_wall_two_heroes() {
    let actual = checked_replay("aral_aoe_lance_b_gythian_wall_two_heroes");
    let count = |accepts: &dyn Fn(&ActualPacket) -> bool| {
        actual.iter().filter(|packet| accepts(packet)).count()
    };
    let debits = count(&|packet| {
        packet.actor == ActorRoleOnWire::Subject
            && matches!(packet.detail, PacketDetail::Resource { resource: 3, value } if value < 0.)
    });
    assert_eq!(debits, 1, "one cast is paid for once");
    for opcode in [Opcode::StopActor, Opcode::PlayPointAbility] {
        assert_eq!(
            count(&|packet| packet.actor == ActorRoleOnWire::Subject && packet.opcode == opcode),
            1,
            "{opcode:?} must occur once at cast start"
        );
    }
    for role in [ActorRoleOnWire::Target, ActorRoleOnWire::Target2] {
        let impacts =
            count(&|packet| packet.actor == role && packet.opcode == Opcode::HealthImpact);
        assert_eq!(impacts, 1, "{role:?} is hit once");
    }
}

#[tokio::test]
async fn micro_trace_aral_item_activate_reflex_block() {
    assert_micro_trace("aral_item_activate_reflex_block");
}

#[tokio::test]
async fn micro_trace_aral_item_activate_crystal_infusion() {
    assert_micro_trace("aral_item_activate_crystal_infusion");
}

#[tokio::test]
async fn micro_trace_aral_turret_shot_hero_ramp() {
    assert_micro_trace("aral_turret_shot_hero_ramp");
}

#[tokio::test]
async fn micro_trace_aral_fog_visibility_reveal_hide() {
    let actual = checked_replay("aral_fog_visibility_reveal_hide");
    let states: Vec<PacketDetail> = actual
        .iter()
        .filter(|packet| {
            packet.actor == ActorRoleOnWire::Target && packet.opcode == Opcode::ModifyVisibility
        })
        .map(|packet| packet.detail)
        .collect();
    let expected = [1, 0].map(|state| PacketDetail::Visibility { state });
    assert_eq!(states, expected, "each crossing is announced once");
}

#[tokio::test]
async fn micro_trace_aral_hero_kill_bounty_gold() {
    use halcyon_protocol::ActorResource;

    let actual = checked_replay("aral_hero_kill_bounty_gold");
    // The fixture checks causal order. Also reject duplicate payouts and
    // require a single point per streak, with no assist on this solo kill.
    let mut rewards = Vec::new();
    for packet in actual {
        if let PacketDetail::Resource { resource, value } = packet.detail {
            let kind = ActorResource::from_raw(resource);
            if matches!(
                kind,
                ActorResource::SpendableGold
                    | ActorResource::KillStreak
                    | ActorResource::DeathStreak
                    | ActorResource::Assists
            ) {
                rewards.push((packet.actor, kind, value));
            }
        }
    }
    assert_eq!(
        rewards,
        [
            (ActorRoleOnWire::Target, ActorResource::DeathStreak, 1.),
            (ActorRoleOnWire::Subject, ActorResource::SpendableGold, 250.),
            (ActorRoleOnWire::Subject, ActorResource::KillStreak, 1.),
        ]
    );
}

#[tokio::test]
async fn micro_trace_aral_minion_kill_gold() {
    assert_micro_trace("aral_minion_kill_gold");
}

#[tokio::test]
async fn micro_trace_rise_solo_tony_a_jawbreaker_override() {
    assert_micro_trace("rise_solo_tony_a_jawbreaker_override");
}

#[tokio::test]
async fn micro_trace_rejects_a_swapped_sequence() {
    let mut fixture = load("aral_item_buy_weapon_blade");
    let actual = replay(&fixture);
    check(&fixture, &actual).unwrap();
    fixture.expected_sequence.swap(1, 2);
    let diff = check(&fixture, &actual).unwrap_err();
    assert!(diff.contains("step 2 not found in causal order"), "{diff}");
    assert!(diff.contains("ActionModifyActorResource"), "{diff}");
}

#[tokio::test]
async fn micro_trace_rejects_a_forbidden_cancel() {
    let fixture = load("aral_hero_death_clear");
    let mut actual = replay(&fixture);
    check(&fixture, &actual).unwrap();
    actual.push(ActualPacket {
        opcode: Opcode::CancelBuff,
        actor: ActorRoleOnWire::Subject,
        detail: PacketDetail::Buff {
            definition: Some(HEALING_FLASK_BUFF),
        },
    });
    let diff = check(&fixture, &actual).unwrap_err();
    assert!(diff.contains("forbidden packet"), "{diff}");
    assert!(diff.contains("ActionCancelBuff"), "{diff}");
}
