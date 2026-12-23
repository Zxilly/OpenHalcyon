//! Health impacts, actor deaths, stat/resource mutations, gold baselines, target locks, and AFK/deserter flags.

use crate::codec::fixed_body::{self, fixed_packet, fixed_prefix};
use crate::codec::invalid;
use crate::{Message, Opcode};
use binrw::{BinRead, BinWrite};
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct DeathBody {
    pub victim: u32,
    pub source: u32,
}
fixed_prefix!(DeathBody, 8);

/// Closed lossless `0x041D` (`ModifyActorResource`) resource index (`StatBlock.resources[0..16]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorResource {
    /// Current HP (`0`, `+0x308`).
    Hp,
    /// Alternate / reboot HP (`1`, `+0x30c`).
    AlternateHp,
    /// Current energy (`2`, `+0x310`).
    Energy,
    /// Secondary hero resource bar (`3`, `+0x314`).
    SecondaryResource,
    /// Barrier shield (`4`, `+0x318`).
    Barrier,
    /// Fortified health (`5`, `+0x31c`).
    FortifiedHealth,
    /// Spendable gold (`6`, `+0x320`; positive deltas also increment [`Self::CumulativeGold`] on client).
    SpendableGold,
    /// Cumulative earned gold (`7`, `+0x324`).
    CumulativeGold,
    /// Experience (`8`, `+0x328`).
    Experience,
    /// Kill streak since last death (`9`, `+0x32c`).
    KillStreak,
    /// Death streak since last kill (`10`, `+0x330`).
    DeathStreak,
    /// Total assists (`11`, `+0x334`).
    Assists,
    /// Assist streak since last death (`12`, `+0x338`).
    AssistStreak,
    /// Ambient / shared minion kills (`13`, `+0x33c`).
    AmbientMinionKills,
    /// Total creep score (`14`, `+0x340`).
    CreepScore,
    /// Creep score streak since last death (`15`, `+0x344`).
    CreepScoreStreak,
    /// Unobserved resource index byte preserved losslessly.
    Unknown(u8),
}

impl ActorResource {
    #[must_use]
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::Hp,
            1 => Self::AlternateHp,
            2 => Self::Energy,
            3 => Self::SecondaryResource,
            4 => Self::Barrier,
            5 => Self::FortifiedHealth,
            6 => Self::SpendableGold,
            7 => Self::CumulativeGold,
            8 => Self::Experience,
            9 => Self::KillStreak,
            10 => Self::DeathStreak,
            11 => Self::Assists,
            12 => Self::AssistStreak,
            13 => Self::AmbientMinionKills,
            14 => Self::CreepScore,
            15 => Self::CreepScoreStreak,
            other => Self::Unknown(other),
        }
    }

    #[must_use]
    pub const fn from_wire(raw: u8) -> Self {
        Self::from_raw(raw)
    }

    #[must_use]
    pub const fn raw(self) -> u8 {
        match self {
            Self::Hp => 0,
            Self::AlternateHp => 1,
            Self::Energy => 2,
            Self::SecondaryResource => 3,
            Self::Barrier => 4,
            Self::FortifiedHealth => 5,
            Self::SpendableGold => 6,
            Self::CumulativeGold => 7,
            Self::Experience => 8,
            Self::KillStreak => 9,
            Self::DeathStreak => 10,
            Self::Assists => 11,
            Self::AssistStreak => 12,
            Self::AmbientMinionKills => 13,
            Self::CreepScore => 14,
            Self::CreepScoreStreak => 15,
            Self::Unknown(other) => other,
        }
    }
}

impl From<u8> for ActorResource {
    fn from(raw: u8) -> Self {
        Self::from_raw(raw)
    }
}

impl From<ActorResource> for u8 {
    fn from(resource: ActorResource) -> Self {
        resource.raw()
    }
}

/// Closed lossless `0x041E` (`HealthImpact`) damage-type selector (`body[14]`).
///
/// Official CE 4.13.4 wire mapping (`libGameKindred.so` `0xc01624..0xc01924` + `OFF_NEXT_1125` /
/// `OFF_PREV_1125`): `0` = Weapon / red damage (also used for positive heals), `1` = Crystal /
/// blue ability damage (`word = 0x000A`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthImpactType {
    /// Weapon / red damage (`0`; also used for positive heals).
    Weapon,
    /// Crystal / blue ability damage (`1`).
    Crystal,
    /// True / white damage (`2`).
    True,
    /// Turret / jungle NPC damage (`3`).
    StructureOrJungle,
    /// Lane minion damage (`4`).
    Minion,
    /// Unobserved damage-type byte preserved losslessly.
    Unknown(u8),
}

impl HealthImpactType {
    #[must_use]
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::Weapon,
            1 => Self::Crystal,
            2 => Self::True,
            3 => Self::StructureOrJungle,
            4 => Self::Minion,
            other => Self::Unknown(other),
        }
    }

    #[must_use]
    pub const fn from_wire(raw: u8) -> Self {
        Self::from_raw(raw)
    }

    #[must_use]
    pub const fn raw(self) -> u8 {
        match self {
            Self::Weapon => 0,
            Self::Crystal => 1,
            Self::True => 2,
            Self::StructureOrJungle => 3,
            Self::Minion => 4,
            Self::Unknown(other) => other,
        }
    }
}

impl From<u8> for HealthImpactType {
    fn from(raw: u8) -> Self {
        Self::from_raw(raw)
    }
}

impl From<HealthImpactType> for u8 {
    fn from(impact_type: HealthImpactType) -> Self {
        impact_type.raw()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct ImpactBody {
    pub target: u32,
    pub source: u32,
    pub operand: f32,
    pub word: u16,
    pub byte: u8,
    pub flag: u8,
}
fixed_prefix!(ImpactBody, 16);

impl ImpactBody {
    /// Returns the typed representation of the damage-type selector byte (`body[14]`).
    #[must_use]
    pub const fn impact_type(self) -> HealthImpactType {
        HealthImpactType::from_raw(self.byte)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct AttributeChange {
    pub actor: u32,
    pub source: u32,
    pub value: f32,
    pub index: u8,
    pub layer: u8,
    /// Zero adds and nonzero sets. Retain the original byte.
    pub set_mode: u8,
}
fixed_packet!(AttributeChange, Opcode::ModifyActorAttribute, 15);

/// Typed alias for [`AttributeChange`] (`0x041c ModifyActorAttribute`).
pub type ActorAttributeBody = AttributeChange;

impl AttributeChange {
    pub const HERO_KILLS_INDEX: u8 = 41;
    pub const HERO_DEATHS_INDEX: u8 = 42;
    pub const MAX_ALT_ENERGY_INDEX: u8 = 43;

    /// All 42 recorded ARAL players receive exactly one absolute base
    /// assignment at 03EF. Keep this separate from earned gold and streaks.
    pub const ARAL_START_INDEX: u8 = 21;
    pub fn aral_start(actor: u32) -> Self {
        Self {
            actor,
            source: u32::MAX,
            value: 400.,
            index: Self::ARAL_START_INDEX,
            layer: 0,
            set_mode: 1,
        }
    }

    /// Movement speed, and the layer that carries flat bonuses to it.
    pub const MOVE_SPEED_INDEX: u8 = 18;
    pub const FLAT_LAYER: u8 = 1;

    pub fn flat_move_speed(actor: u32, value: f32) -> Self {
        Self::buff_modifier(
            actor,
            u32::MAX,
            Self::MOVE_SPEED_INDEX,
            Self::FLAT_LAYER,
            value,
        )
    }

    /// Additive modifier owned by a buff. `buff_instance` is the instance of
    /// the `043E` that granted it, not an actor.
    pub fn buff_modifier(actor: u32, buff_instance: u32, index: u8, layer: u8, value: f32) -> Self {
        Self {
            actor,
            source: buff_instance,
            value,
            index,
            layer,
            set_mode: 0,
        }
    }

    /// `StatBlock.stat[38]` index carrying per-player Blitz points (`layer = 0`).
    pub const BLITZ_POINTS_INDEX: u8 = 38;
    /// Base layer (`0`) used for [`Self::BLITZ_POINTS_INDEX`] updates.
    pub const BLITZ_POINTS_LAYER: u8 = 0;

    /// Reads the 14-byte `Fields::StatModifier` prefix (`actor`, `source`, `value`, `index`, `layer`).
    pub fn read_stat_modifier(body: &[u8]) -> io::Result<StatModifierPrefix> {
        fixed_body::read(body)
    }

    pub fn read(msg: &Message) -> Option<Self> {
        msg.is(Opcode::ModifyActorAttribute)
            .then(|| Self::read_exact_or_padded(&msg.body).ok())
            .flatten()
    }

    pub fn message(self) -> Message {
        self.encode_padded()
    }
}

/// 14-byte prefix of `0x041C` (`Opcode::ModifyActorAttribute`) excluding `set_mode`.
#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct StatModifierPrefix {
    pub actor: u32,
    pub source: u32,
    pub value: f32,
    pub index: u8,
    pub layer: u8,
}

/// 9-byte prefix of `0x041D` (`Opcode::ModifyActorResource`) up through the resource `index`.
#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct EntityStatPrefix {
    pub actor: u32,
    pub value: f32,
    pub index: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct ResourceChange {
    pub actor: u32,
    pub value: f32,
    pub index: u8,
    /// Zero adds and nonzero sets. The other two flag bytes are independent.
    pub set_mode: u8,
    pub flags: [u8; 2],
}
fixed_packet!(ResourceChange, Opcode::ModifyActorResource, 12);

/// Typed alias for [`ResourceChange`] (`0x041d ModifyActorResource`).
pub type EntityStatBody = ResourceChange;

impl ResourceChange {
    /// Returns the typed representation of the resource `index` byte (`body[8]`).
    #[must_use]
    pub const fn resource(self) -> ActorResource {
        ActorResource::from_raw(self.index)
    }

    /// Reads the 9-byte `Fields::EntityStat` prefix (`actor`, `value`, `index`).
    pub fn read_entity_stat_prefix(body: &[u8]) -> io::Result<EntityStatPrefix> {
        fixed_body::read(body)
    }

    pub fn read(msg: &Message) -> Option<Self> {
        msg.is(Opcode::ModifyActorResource)
            .then(|| Self::read_exact_or_padded(&msg.body).ok())
            .flatten()
    }

    pub fn message(self) -> Message {
        self.encode_padded()
    }
}

/// `0x0425 ModifyBasicAttackTarget`: 4-byte basic-attack target lock packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct ModifyBasicAttackTargetBody {
    /// Locked wire actor target, or `None` (`0xffff_ffff`) to clear target lock.
    #[br(map = |raw: u32| (raw != u32::MAX).then_some(raw))]
    #[bw(map = |target: &Option<u32>| target.unwrap_or(u32::MAX))]
    pub target: Option<u32>,
}
fixed_packet!(
    ModifyBasicAttackTargetBody,
    Opcode::ModifyBasicAttackTarget,
    4
);

/// `0x0424 RequestModifyBasicAttackTarget`: 5-byte client basic-attack target request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct RequestModifyBasicAttackTargetBody {
    /// Target wire actor identifier (or `u32::MAX`).
    pub target: u32,
    /// Trailing request mode flag byte.
    pub flag: u8,
}
fixed_packet!(
    RequestModifyBasicAttackTargetBody,
    Opcode::RequestModifyBasicAttackTarget,
    5
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorFlagChange {
    Afk,
    Deserter,
    Reconnected,
}

impl ActorFlagChange {
    pub const fn opcode(self) -> Opcode {
        match self {
            Self::Afk => Opcode::PlayerAfk,
            Self::Deserter => Opcode::PlayerDeserter,
            Self::Reconnected => Opcode::PlayerReconnected,
        }
    }

    pub const fn from_opcode(opcode: Opcode) -> Option<Self> {
        match opcode {
            Opcode::PlayerAfk => Some(Self::Afk),
            Opcode::PlayerDeserter => Some(Self::Deserter),
            Opcode::PlayerReconnected => Some(Self::Reconnected),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
struct ActorFlagWire {
    actor: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActorFlags<'a> {
    pub actor: u32,
    pub change: ActorFlagChange,
    padding: &'a [u8],
}

impl ActorFlags<'_> {
    pub fn new(actor: u32, change: ActorFlagChange) -> Self {
        Self {
            actor,
            change,
            padding: &[],
        }
    }

    pub fn to_message(self) -> Message {
        fixed_body::message_with_padding(
            self.change.opcode(),
            &ActorFlagWire { actor: self.actor },
            4,
            self.padding,
        )
        .expect("actor flag padding validated at decode")
    }
}

const GOLD_OFFSET: usize = 286;
const RESOURCE_MASK_OFFSET: usize = 326;
const FULL_SPAWN_COMPACT_LEN: usize = 746;
const FULL_SPAWN_PADDED_LEN: usize = 750;

#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
struct SpawnGoldFields {
    gold: f32,
    cumulative: f32,
}

impl Message {
    pub fn entity_stat(entity: u16, value: f32, stat: u8) -> Self {
        ResourceChange {
            actor: u32::from(entity),
            value,
            index: stat,
            set_mode: 0,
            flags: [0, 0],
        }
        .message()
    }

    pub fn actor_death(victim: u32, source: u32) -> Self {
        DeathBody { victim, source }.message(Opcode::ActorDeath, 14)
    }

    pub fn health_impact(
        target: u32,
        source: u32,
        operand: f32,
        word: u16,
        byte: u8,
        flag: u8,
    ) -> Self {
        ImpactBody {
            target,
            source,
            operand,
            word,
            byte,
            flag,
        }
        .message(Opcode::HealthImpact, 22)
    }

    pub fn actor_flags(&self) -> Option<ActorFlags<'_>> {
        let change = ActorFlagChange::from_opcode(self.known_opcode()?)?;
        let (wire, padding): (ActorFlagWire, _) =
            fixed_body::read_with_padding(&self.body, 4).ok()?;
        Some(ActorFlags {
            actor: wire.actor,
            change,
            padding,
        })
    }

    fn has_spawn_resources(&self) -> bool {
        self.is(Opcode::HeroSpawn)
            && matches!(
                self.body.len(),
                FULL_SPAWN_COMPACT_LEN | FULL_SPAWN_PADDED_LEN
            )
            && self.body[RESOURCE_MASK_OFFSET..RESOURCE_MASK_OFFSET + 4] == [0; 4]
    }

    /// Resources 6 and 7 in a full actor declaration: spendable gold and cumulative gold.
    pub fn spawn_gold(&self) -> Option<(f32, f32)> {
        self.has_spawn_resources().then(|| {
            let fields: SpawnGoldFields =
                fixed_body::read(&self.body[GOLD_OFFSET..GOLD_OFFSET + 8])
                    .expect("verified spawn gold slice");
            (fields.gold, fields.cumulative)
        })
    }

    /// Patch just the two resource baselines. The alternate stat mask omits these fields.
    pub fn set_spawn_gold(&mut self, gold: f32, cumulative: f32) -> io::Result<()> {
        if !self.has_spawn_resources()
            || !gold.is_finite()
            || !cumulative.is_finite()
            || gold < 0.
            || cumulative < 0.
        {
            return Err(invalid("invalid spawn gold baseline"));
        }
        fixed_body::write(
            &SpawnGoldFields { gold, cumulative },
            &mut self.body[GOLD_OFFSET..GOLD_OFFSET + 8],
            8,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_mutations_keep_full_actor_and_distinct_modes_layers_and_flags() {
        let resource = ResourceChange {
            actor: 0x12345678,
            value: -150.,
            index: 6,
            set_mode: 0,
            flags: [1, 0x81],
        };
        let mut wire = resource.message();
        assert_eq!(&wire.body[8..], &[6, 0, 1, 0x81, 0, 0]);
        assert_eq!(ResourceChange::read(&wire), Some(resource));
        wire.body.truncate(12);
        assert_eq!(ResourceChange::read(&wire), Some(resource));
        wire.body.pop();
        assert_eq!(ResourceChange::read(&wire), None);
        let attribute = AttributeChange {
            actor: 1500,
            source: u32::MAX,
            value: 90.,
            index: 39,
            layer: 0,
            set_mode: 1,
        };
        let mut wire = attribute.message();
        assert_eq!(&wire.body[12..15], &[39, 0, 1]);
        assert_eq!(AttributeChange::read(&wire), Some(attribute));
        wire.body.truncate(15);
        assert_eq!(AttributeChange::read(&wire), Some(attribute));
        wire.body.pop();
        assert_eq!(AttributeChange::read(&wire), None);
    }

    #[test]
    fn resource_mask_and_bounds_preserve_the_other_fields() {
        for length in [746, 750] {
            let mut m = Message::known(Opcode::HeroSpawn, vec![0x31; length]);
            assert!(m.spawn_gold().is_none());
            assert!(m.set_spawn_gold(250., 2000.).is_err());
            m.body[326] = 0;
            assert!(m.spawn_gold().is_none());
            m.body[326..330].fill(0);
            let before = m.clone();
            m.set_spawn_gold(250., 2000.).unwrap();
            assert_eq!(m.spawn_gold(), Some((250., 2000.)));
            assert_eq!(m.body[..286], before.body[..286]);
            assert_eq!(m.body[294..], before.body[294..]);
        }
    }

    #[test]
    fn decodes_both_setters_and_the_shared_clear() {
        for (opcode, change) in [
            (crate::wire_opcode::PlayerAfk, ActorFlagChange::Afk),
            (
                crate::wire_opcode::PlayerDeserter,
                ActorFlagChange::Deserter,
            ),
            (
                crate::wire_opcode::PlayerReconnected,
                ActorFlagChange::Reconnected,
            ),
        ] {
            for padding in [&[][..], &[0x35, 0x78]] {
                let message = Message::new(opcode, [&1502u32.to_be_bytes()[..], padding].concat());
                let flags = message.actor_flags().unwrap();
                assert_eq!((flags.actor, flags.change), (1502, change));
                assert_eq!(flags.to_message(), message);
            }
        }
        assert!(
            Message::known(Opcode::PlayerReconnected, [0; 5])
                .actor_flags()
                .is_none()
        );
        assert!(
            Message::known(Opcode::PlayerLoadedScene, [0; 6])
                .actor_flags()
                .is_none()
        );
    }

    #[test]
    fn basic_attack_target_roundtrips() {
        let lock = ModifyBasicAttackTargetBody { target: Some(1502) };
        assert_eq!(lock.encode().body, 1502u32.to_be_bytes());
        assert_eq!(
            ModifyBasicAttackTargetBody::read_exact(&lock.encode().body).ok(),
            Some(lock)
        );
        let clear = ModifyBasicAttackTargetBody { target: None };
        assert_eq!(clear.encode().body, u32::MAX.to_be_bytes());
        assert_eq!(
            ModifyBasicAttackTargetBody::read_exact(&clear.encode().body).ok(),
            Some(clear)
        );

        let req_target = RequestModifyBasicAttackTargetBody {
            target: 1502,
            flag: 1,
        };
        assert_eq!(
            RequestModifyBasicAttackTargetBody::read_exact(&req_target.encode().body).ok(),
            Some(req_target)
        );
    }

    #[test]
    fn actor_resource_health_impact_type_and_blitz_points_index_roundtrip_losslessly() {
        assert_eq!(AttributeChange::BLITZ_POINTS_INDEX, 38);
        assert_eq!(AttributeChange::BLITZ_POINTS_LAYER, 0);

        let known_resources = [
            (0, ActorResource::Hp),
            (1, ActorResource::AlternateHp),
            (2, ActorResource::Energy),
            (3, ActorResource::SecondaryResource),
            (4, ActorResource::Barrier),
            (5, ActorResource::FortifiedHealth),
            (6, ActorResource::SpendableGold),
            (7, ActorResource::CumulativeGold),
            (8, ActorResource::Experience),
            (9, ActorResource::KillStreak),
            (10, ActorResource::DeathStreak),
            (11, ActorResource::Assists),
            (12, ActorResource::AssistStreak),
            (13, ActorResource::AmbientMinionKills),
            (14, ActorResource::CreepScore),
            (15, ActorResource::CreepScoreStreak),
        ];
        for (raw, expected) in known_resources {
            assert_eq!(ActorResource::from_raw(raw), expected);
            assert_eq!(ActorResource::from(raw), expected);
            assert_eq!(expected.raw(), raw);
            assert_eq!(u8::from(expected), raw);
        }
        for raw in 16u8..=u8::MAX {
            let unknown = ActorResource::from_raw(raw);
            assert_eq!(unknown, ActorResource::Unknown(raw));
            assert_eq!(unknown.raw(), raw);
        }

        let known_impacts = [
            (0, HealthImpactType::Weapon),
            (1, HealthImpactType::Crystal),
            (2, HealthImpactType::True),
            (3, HealthImpactType::StructureOrJungle),
            (4, HealthImpactType::Minion),
        ];
        for (raw, expected) in known_impacts {
            assert_eq!(HealthImpactType::from_raw(raw), expected);
            assert_eq!(HealthImpactType::from(raw), expected);
            assert_eq!(expected.raw(), raw);
            assert_eq!(u8::from(expected), raw);
        }
        for raw in 5u8..=u8::MAX {
            let unknown = HealthImpactType::from_raw(raw);
            assert_eq!(unknown, HealthImpactType::Unknown(raw));
            assert_eq!(unknown.raw(), raw);
        }
    }
}
