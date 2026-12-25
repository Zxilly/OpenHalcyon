//! Actor lifecycle, respawn, level-up, visibility, and camp minimap packets.

use crate::codec::fixed_body::{fixed_packet, fixed_prefix};
use crate::{Message, Opcode};
use binrw::{BinRead, BinWrite};

/// Normal sight (fog-of-war) visibility requirement bit (`0x01`) for `0x042B ModifyVisibility`.
pub const VISIBILITY_BIT_NORMAL: u8 = 0x01;
/// Brush stealth visibility requirement bit (`0x02`) for `0x042B ModifyVisibility`.
pub const VISIBILITY_BIT_BRUSH: u8 = 0x02;
/// Ability stealth visibility requirement bit (`0x04`) for `0x042B ModifyVisibility`.
pub const VISIBILITY_BIT_STEALTH: u8 = 0x04;
/// Deep stealth visibility requirement bit (`0x08`) for `0x042B ModifyVisibility`.
pub const VISIBILITY_BIT_DEEP_STEALTH: u8 = 0x08;

/// Number of per-viewer visibility slots (`0..8`) carried by `0x042B`, `0x03F2`, and `0x03F3`.
pub const VISIBILITY_VIEWER_COUNT: usize = 8;
/// Non-player-team viewer slots (`0` neutral + `3..=7` observer/spectator slots) updated alongside
/// player teams (`1` Blue, `2` Red) whenever hero state or attack-reveal visibility changes.
pub const VISIBILITY_AUX_VIEWERS: [u8; 6] = [0, 3, 4, 5, 6, 7];

/// Hidden / no vision mask (`0`) for `0x042B ModifyVisibility`.
pub const MASK_HIDDEN: u8 = 0;
/// Normal fog-of-war sight mask (`0x01`) for `0x042B ModifyVisibility`.
pub const MASK_NORMAL: u8 = VISIBILITY_BIT_NORMAL;
/// Normal + brush sight mask (`0x03`) for `0x042B ModifyVisibility`.
pub const MASK_BRUSH: u8 = VISIBILITY_BIT_NORMAL | VISIBILITY_BIT_BRUSH;
/// Normal + stealth/true-sight mask without brush/attack reveal (`0x05`) for `0x042B`.
pub const MASK_NORMAL_STEALTH: u8 = VISIBILITY_BIT_NORMAL | VISIBILITY_BIT_STEALTH;
/// True sight mask (`0x07`, reveals normal + brush + ability stealth) for `0x042B ModifyVisibility`.
pub const MASK_TRUE_SIGHT: u8 =
    VISIBILITY_BIT_NORMAL | VISIBILITY_BIT_BRUSH | VISIBILITY_BIT_STEALTH;
/// Full / own-team / global reveal mask (`0x0F`) for `0x042B ModifyVisibility`.
pub const MASK_FULL: u8 = VISIBILITY_BIT_NORMAL
    | VISIBILITY_BIT_BRUSH
    | VISIBILITY_BIT_STEALTH
    | VISIBILITY_BIT_DEEP_STEALTH;

#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct VisibilityBody {
    pub actor: u32,
    pub index: u8,
    pub state: u8,
    pub masks: [u8; 2],
}
fixed_prefix!(VisibilityBody, 8);

/// Typed alias for [`VisibilityBody`] (`0x042B ModifyVisibility`).
pub type ModifyVisibilityBody = VisibilityBody;

impl VisibilityBody {
    /// Normal sight (fog-of-war) visibility requirement bit (`0x01`).
    pub const VISIBILITY_BIT_NORMAL: u8 = VISIBILITY_BIT_NORMAL;
    /// Brush stealth visibility requirement bit (`0x02`).
    pub const VISIBILITY_BIT_BRUSH: u8 = VISIBILITY_BIT_BRUSH;
    /// Ability stealth visibility requirement bit (`0x04`).
    pub const VISIBILITY_BIT_STEALTH: u8 = VISIBILITY_BIT_STEALTH;
    /// Deep stealth visibility requirement bit (`0x08`).
    pub const VISIBILITY_BIT_DEEP_STEALTH: u8 = VISIBILITY_BIT_DEEP_STEALTH;

    /// Hidden / no vision mask (`0`).
    pub const MASK_HIDDEN: u8 = MASK_HIDDEN;
    /// Normal fog-of-war sight mask (`0x01`).
    pub const MASK_NORMAL: u8 = MASK_NORMAL;
    /// Normal + brush sight mask (`0x03`).
    pub const MASK_BRUSH: u8 = MASK_BRUSH;
    /// Number of per-viewer visibility slots (`0..8`).
    pub const VIEWER_COUNT: usize = VISIBILITY_VIEWER_COUNT;
    /// Neutral-team viewer slot (`0`), which observes normal sight from living neutral units
    /// independently of spectator slots (`3..=7`).
    pub const NEUTRAL_VIEWER: u8 = 0;
    /// Spectator/observer viewer slots (`3..=7`) updated alongside player teams (`1`, `2`) and
    /// neutral viewer (`0`).
    pub const SPECTATOR_VIEWERS: [u8; 5] = [3, 4, 5, 6, 7];
    /// Non-player-team viewer slots (`0` neutral + `3..=7` observer/spectator slots).
    pub const AUX_VIEWERS: [u8; 6] = VISIBILITY_AUX_VIEWERS;
    /// Normal + stealth/true-sight mask without brush/attack reveal (`0x05`).
    pub const MASK_NORMAL_STEALTH: u8 = MASK_NORMAL_STEALTH;
    /// True sight mask (`0x07`, reveals normal + brush + ability stealth).
    pub const MASK_TRUE_SIGHT: u8 = MASK_TRUE_SIGHT;
    /// Full / own-team / global reveal mask (`0x0F`).
    pub const MASK_FULL: u8 = MASK_FULL;

    /// Builds the required visibility `state` bitmask for an actor's brush and stealth state.
    #[must_use]
    pub const fn state_from_flags(in_brush: bool, stealthed: bool) -> u8 {
        VISIBILITY_BIT_NORMAL
            | if in_brush { VISIBILITY_BIT_BRUSH } else { 0 }
            | if stealthed { VISIBILITY_BIT_STEALTH } else { 0 }
    }

    /// Composes an independent `0x042B` viewer visibility bitmask from normal sight (`0x01`),
    /// brush / attack-reveal sight (`0x02`), and true-sight / stealth detection (`0x04`).
    #[must_use]
    pub const fn mask_from_flags(normal: bool, brush: bool, stealth: bool) -> u8 {
        (if normal { VISIBILITY_BIT_NORMAL } else { 0 })
            | (if brush { VISIBILITY_BIT_BRUSH } else { 0 })
            | (if stealth { VISIBILITY_BIT_STEALTH } else { 0 })
    }

    /// Returns whether a viewer holding `mask` satisfies all visibility bits required by `state`.
    #[must_use]
    pub const fn is_visible_to(state: u8, mask: u8) -> bool {
        (mask & state) == state
    }

    /// Returns whether a viewer holding dual-layer `0x042B` `masks = [mask_a, mask_b]` satisfies
    /// all visibility bits required by `state`.
    ///
    /// Official ARAL captures (`ff8a37e1`, `8033dd36`, `b98d3255`) encode scout-camera vision in
    /// `masks[1]` (`0x01` open ground, `0x07` brush) while `masks[0]` independently carries unit
    /// sight (`0x01`), attack/brush reveal (`0x02`), and true-sight (`0x04`), so tuples such as
    /// `state = 1, masks = [4, 1]` and `state = 3, masks = [0, 7]` remain visible to that team.
    #[must_use]
    pub const fn is_visible_with_masks(state: u8, masks: [u8; 2]) -> bool {
        ((masks[0] | masks[1]) & state) == state
    }

    /// Composes the auxiliary `0x042B` vision-device mask byte (`masks[1]`) for a viewer team
    /// whose scout camera covers the actor: `MASK_TRUE_SIGHT` (`0x07`) in brush, `MASK_NORMAL`
    /// (`0x01`) on open ground, and `MASK_HIDDEN` (`0`) otherwise.
    #[must_use]
    pub const fn aux_mask_from_flags(has_scout_cam_sight: bool, in_brush: bool) -> u8 {
        if !has_scout_cam_sight {
            MASK_HIDDEN
        } else if in_brush {
            MASK_TRUE_SIGHT
        } else {
            MASK_NORMAL
        }
    }

    /// Composes the `0x042B` visibility mask for non-team viewer slots (`0, 3..=7`) from
    /// independent global visibility (`0x01`, `BuffDefinition::GloballyVisible`), attack reveal
    /// (`0x02`, `BuffDefinition::Revealed`), and global true-sight reveal (`0x07`,
    /// `BuffDefinition::GloballyVisibleTrueSight`).
    #[must_use]
    pub const fn aux_viewer_mask(
        globally_visible: bool,
        attack_revealed: bool,
        global_true_sight: bool,
    ) -> u8 {
        if global_true_sight {
            MASK_TRUE_SIGHT
        } else {
            Self::mask_from_flags(globally_visible, attack_revealed, false)
        }
    }

    /// Composes the `0x042B` visibility mask for the neutral-team viewer slot (`0`), combining
    /// neutral unit sight (`0x01`, e.g. Solo Rise jungle monsters seeing a nearby hero) with
    /// global visibility (`0x01`), attack reveal (`0x02`), and global true-sight reveal (`0x07`).
    #[must_use]
    pub const fn neutral_viewer_mask(
        neutral_sees: bool,
        globally_visible: bool,
        attack_revealed: bool,
        global_true_sight: bool,
    ) -> u8 {
        if global_true_sight {
            MASK_TRUE_SIGHT
        } else {
            Self::mask_from_flags(neutral_sees || globally_visible, attack_revealed, false)
        }
    }
}

/// Observed `0x042C` camp minimap state byte (`(populated << 1) | visible`).
///
/// Android 147219 (`0x82aee0`) extracts only the low 2 bits via
/// `bfxil w3, w21, #0, #2`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CampVisibilityState {
    /// Camp has no living monsters (countdown or cleared) and is hidden from this index (`0`).
    EmptyHidden,
    /// Camp has no living monsters (countdown or cleared) and is visible to this index (`1`).
    EmptyVisible,
    /// Camp has living monsters and is hidden in fog from this index (`2`).
    PopulatedHidden,
    /// Camp has living monsters and is visible to this index (`3`).
    PopulatedVisible,
    /// Unobserved state byte preserved losslessly.
    Unknown(u8),
}

impl CampVisibilityState {
    pub const fn from_wire(raw: u8) -> Self {
        match raw {
            0 => Self::EmptyHidden,
            1 => Self::EmptyVisible,
            2 => Self::PopulatedHidden,
            3 => Self::PopulatedVisible,
            other => Self::Unknown(other),
        }
    }

    pub const fn raw(self) -> u8 {
        match self {
            Self::EmptyHidden => 0,
            Self::EmptyVisible => 1,
            Self::PopulatedHidden => 2,
            Self::PopulatedVisible => 3,
            Self::Unknown(other) => other,
        }
    }
}

impl From<u8> for CampVisibilityState {
    fn from(raw: u8) -> Self {
        Self::from_wire(raw)
    }
}

impl From<CampVisibilityState> for u8 {
    fn from(state: CampVisibilityState) -> Self {
        state.raw()
    }
}

/// Six-byte body of `0x042C` (`Opcode::CampVisibility`).
///
/// Android 147219 (`vt[3]` at `0x8844dc`) filters strictly on
/// `index == GetLocalTeamId()` (`0xbedf10`, `[local_player + 0xc2] & 0xf`) before
/// storing `state` into `[minimap_entry + 0x6c]` via `0x820a7c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct CampVisibilityBody {
    pub actor: u32,
    pub index: u8,
    #[br(map = CampVisibilityState::from_wire)]
    #[bw(map = |state: &CampVisibilityState| state.raw())]
    pub state: CampVisibilityState,
}
fixed_prefix!(CampVisibilityBody, 6);

/// Closed lossless `0x0478` (`Opcode::SetMinimapSpawnPhase`) minimap spawn phase byte.
///
/// Android 147219 (`0x82cf5c` -> `0x82af68` -> `0x8a5de8`) masks this byte to its
/// low 2 bits (`bfxil w9, w8, #0, #2`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MinimapSpawnPhase {
    /// Reset / inactive minimap spawn state (`0`).
    Inactive,
    /// Dormant grey-tinted objective icon (`1`, tint `0xFF737373`).
    Dormant,
    /// Active countdown ring armed with `duration_seconds` (`2`).
    Countdown,
    /// Active objective icon (`3`, tint `0xFFCD659D`).
    Active,
    /// Unobserved phase byte preserved losslessly.
    Unknown(u8),
}

impl MinimapSpawnPhase {
    #[must_use]
    pub const fn from_wire(raw: u8) -> Self {
        match raw {
            0 => Self::Inactive,
            1 => Self::Dormant,
            2 => Self::Countdown,
            3 => Self::Active,
            other => Self::Unknown(other),
        }
    }

    #[must_use]
    pub const fn from_raw(raw: u8) -> Self {
        Self::from_wire(raw)
    }

    #[must_use]
    pub const fn raw(self) -> u8 {
        match self {
            Self::Inactive => 0,
            Self::Dormant => 1,
            Self::Countdown => 2,
            Self::Active => 3,
            Self::Unknown(other) => other,
        }
    }
}

impl From<u8> for MinimapSpawnPhase {
    fn from(raw: u8) -> Self {
        Self::from_wire(raw)
    }
}

impl From<MinimapSpawnPhase> for u8 {
    fn from(phase: MinimapSpawnPhase) -> Self {
        phase.raw()
    }
}

/// Nine-byte body of `0x0478` (`Opcode::SetMinimapSpawnPhase`), padded with 5 zero bytes
/// to 14 bytes on the Blowfish-aligned wire.
#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct SetMinimapSpawnPhaseBody {
    /// Wire actor identifier of the `MinimapIconActor_*` entry.
    pub actor: u32,
    /// Countdown duration in seconds (consumed when `phase == MinimapSpawnPhase::Countdown`).
    pub duration_seconds: f32,
    /// Minimap spawn phase selector byte (`0..=3` + lossless `Unknown(u8)`).
    #[br(map = MinimapSpawnPhase::from_wire)]
    #[bw(map = |phase: &MinimapSpawnPhase| phase.raw())]
    pub phase: MinimapSpawnPhase,
}
fixed_packet!(SetMinimapSpawnPhaseBody, Opcode::SetMinimapSpawnPhase, 9);

/// `0x040b DestroyEntity`: 4-byte entity removal packet (often padded to 6 bytes on the wire).
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct DestroyEntityBody {
    /// Wire actor identifier to destroy.
    pub actor: u32,
}
fixed_packet!(DestroyEntityBody, Opcode::DestroyEntity, 4);

/// `0x042f ActorUndead`: 4-byte actor undeath/survival transition packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct ActorUndeadBody {
    /// Wire actor identifier.
    pub actor: u32,
}
fixed_packet!(ActorUndeadBody, Opcode::ActorUndead, 4);

/// `0x0431 ActorDead`: 4-byte actor death notification (often padded to 6 bytes on the wire).
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct ActorDeadBody {
    /// Wire actor identifier that died.
    pub actor: u32,
}
fixed_packet!(ActorDeadBody, Opcode::ActorDead, 4);

/// `0x0432 ActorRespawn`: 16-byte actor respawn packet (often padded to 22 bytes on the wire).
#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct ActorRespawnBody {
    /// Wire actor identifier respawning.
    pub actor: u32,
    /// Respawn world coordinates `[x, y, z]`.
    pub position: [f32; 3],
}
fixed_packet!(ActorRespawnBody, Opcode::ActorRespawn, 16);

/// `0x0433 ActorRespawnTimer`: 8-byte actor respawn countdown packet.
#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct RespawnTimerBody {
    /// Wire actor identifier.
    pub actor: u32,
    /// Remaining respawn duration in seconds.
    pub seconds: f32,
}
fixed_packet!(RespawnTimerBody, Opcode::ActorRespawnTimer, 8);

/// `0x0434 LevelUp`: 8-byte actor level-up packet (often padded to 14 bytes on the wire).
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct LevelUpBody {
    /// Wire actor identifier.
    pub actor: u32,
    /// Level/points operand.
    pub operand: u32,
}
fixed_packet!(LevelUpBody, Opcode::LevelUp, 8);

impl Message {
    pub fn actor_visibility(actor: u32, index: u8, state: u8, masks: [u8; 2]) -> Self {
        VisibilityBody {
            actor,
            index,
            state,
            masks,
        }
        .message(Opcode::ModifyVisibility, 14)
    }

    pub fn camp_visibility(actor: u32, index: u8, state: CampVisibilityState) -> Self {
        CampVisibilityBody {
            actor,
            index,
            state,
        }
        .message(Opcode::CampVisibility, CampVisibilityBody::BODY_LEN)
    }

    pub fn minimap_spawn_phase(
        actor: u32,
        duration_seconds: f32,
        phase: MinimapSpawnPhase,
    ) -> Self {
        SetMinimapSpawnPhaseBody {
            actor,
            duration_seconds,
            phase,
        }
        .encode_padded()
    }

    pub fn actor_respawn_timer(actor: u32, seconds: f32) -> Self {
        RespawnTimerBody { actor, seconds }.encode_padded()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_golden_layouts() {
        let dead = ActorDeadBody { actor: 1504 };
        let padded_dead = dead.encode_padded();
        assert_eq!(padded_dead.body, [0, 0, 5, 224, 0, 0]);
        assert_eq!(
            ActorDeadBody::read_padded_zero(&padded_dead.body).ok(),
            Some(dead)
        );

        let destroy = DestroyEntityBody { actor: 2001 };
        let padded_destroy = destroy.encode_padded();
        assert_eq!(
            DestroyEntityBody::read_with_padding(&padded_destroy.body).ok(),
            Some((destroy, &[0u8, 0][..]))
        );

        let undead = ActorUndeadBody { actor: 1501 };
        assert_eq!(undead.encode().body, 1501u32.to_be_bytes());

        let respawn = ActorRespawnBody {
            actor: 1500,
            position: [10.0, 0.0, -5.0],
        };
        let respawn_padded = respawn.encode_padded();
        assert_eq!(respawn_padded.body.len(), 22);
        assert_eq!(
            ActorRespawnBody::read_padded_zero(&respawn_padded.body).ok(),
            Some(respawn)
        );

        let timer = RespawnTimerBody {
            actor: 1500,
            seconds: 12.5,
        };
        assert_eq!(
            RespawnTimerBody::read_exact(&timer.encode().body).ok(),
            Some(timer)
        );

        let level = LevelUpBody {
            actor: 1500,
            operand: 4,
        };
        let level_padded = level.encode_padded();
        assert_eq!(level_padded.body.len(), 14);
        assert_eq!(
            LevelUpBody::read_padded_zero(&level_padded.body).ok(),
            Some(level)
        );
    }

    #[test]
    fn visibility_bit_and_mask_constants_match_ce_client_semantics() {
        assert_eq!(VISIBILITY_BIT_NORMAL, 0x01);
        assert_eq!(VISIBILITY_BIT_BRUSH, 0x02);
        assert_eq!(VISIBILITY_BIT_STEALTH, 0x04);
        assert_eq!(VISIBILITY_BIT_DEEP_STEALTH, 0x08);
        assert_eq!(MASK_HIDDEN, 0);
        assert_eq!(MASK_NORMAL, 1);
        assert_eq!(MASK_BRUSH, 3);
        assert_eq!(MASK_NORMAL_STEALTH, 5);
        assert_eq!(MASK_TRUE_SIGHT, 7);
        assert_eq!(MASK_FULL, 15);
        assert_eq!(VISIBILITY_VIEWER_COUNT, 8);
        assert_eq!(VISIBILITY_AUX_VIEWERS, [0, 3, 4, 5, 6, 7]);
        assert_eq!(
            ModifyVisibilityBody::VISIBILITY_BIT_STEALTH,
            VISIBILITY_BIT_STEALTH
        );
        assert_eq!(
            ModifyVisibilityBody::MASK_NORMAL_STEALTH,
            MASK_NORMAL_STEALTH
        );
        assert_eq!(ModifyVisibilityBody::MASK_TRUE_SIGHT, MASK_TRUE_SIGHT);

        assert_eq!(VisibilityBody::state_from_flags(false, false), MASK_NORMAL);
        assert_eq!(VisibilityBody::state_from_flags(true, false), MASK_BRUSH);
        assert_eq!(
            VisibilityBody::state_from_flags(false, true),
            MASK_NORMAL_STEALTH
        );
        assert_eq!(
            VisibilityBody::state_from_flags(true, true),
            MASK_TRUE_SIGHT
        );

        assert_eq!(
            VisibilityBody::mask_from_flags(false, false, false),
            MASK_HIDDEN
        );
        assert_eq!(
            VisibilityBody::mask_from_flags(true, false, false),
            MASK_NORMAL
        );
        assert_eq!(
            VisibilityBody::mask_from_flags(false, true, false),
            VISIBILITY_BIT_BRUSH
        );
        assert_eq!(
            VisibilityBody::mask_from_flags(true, true, false),
            MASK_BRUSH
        );
        assert_eq!(
            VisibilityBody::mask_from_flags(true, false, true),
            MASK_NORMAL_STEALTH
        );
        assert_eq!(
            VisibilityBody::mask_from_flags(true, true, true),
            MASK_TRUE_SIGHT
        );

        assert!(VisibilityBody::is_visible_to(
            MASK_NORMAL_STEALTH,
            MASK_NORMAL_STEALTH
        ));
        assert!(!VisibilityBody::is_visible_to(
            MASK_TRUE_SIGHT,
            MASK_NORMAL_STEALTH
        ));
        assert!(!VisibilityBody::is_visible_to(
            MASK_NORMAL,
            VISIBILITY_BIT_BRUSH
        ));
        assert!(VisibilityBody::is_visible_to(MASK_TRUE_SIGHT, MASK_FULL));

        // Dual-layer `masks = [mask_a, mask_b]` checks (ARAL ScoutCam open-ground & brush sight).
        assert_eq!(
            VisibilityBody::aux_mask_from_flags(false, false),
            MASK_HIDDEN
        );
        assert_eq!(
            VisibilityBody::aux_mask_from_flags(false, true),
            MASK_HIDDEN
        );
        assert_eq!(
            VisibilityBody::aux_mask_from_flags(true, false),
            MASK_NORMAL
        );
        assert_eq!(
            VisibilityBody::aux_mask_from_flags(true, true),
            MASK_TRUE_SIGHT
        );
        assert!(VisibilityBody::is_visible_with_masks(
            VISIBILITY_BIT_NORMAL,
            [VISIBILITY_BIT_STEALTH, MASK_NORMAL]
        ));
        assert!(VisibilityBody::is_visible_with_masks(
            MASK_BRUSH,
            [MASK_HIDDEN, MASK_TRUE_SIGHT]
        ));
        assert!(!VisibilityBody::is_visible_with_masks(
            MASK_TRUE_SIGHT,
            [MASK_BRUSH, MASK_HIDDEN]
        ));

        // Non-team aux-viewer (`0, 3..=7`) global / attack / true-sight mask composition.
        assert_eq!(
            VisibilityBody::aux_viewer_mask(false, false, false),
            MASK_HIDDEN
        );
        assert_eq!(
            VisibilityBody::aux_viewer_mask(true, false, false),
            MASK_NORMAL
        );
        assert_eq!(
            VisibilityBody::aux_viewer_mask(false, true, false),
            VISIBILITY_BIT_BRUSH
        );
        assert_eq!(
            VisibilityBody::aux_viewer_mask(true, true, false),
            MASK_BRUSH
        );
        assert_eq!(
            VisibilityBody::aux_viewer_mask(false, false, true),
            MASK_TRUE_SIGHT
        );
        assert_eq!(
            VisibilityBody::aux_viewer_mask(true, true, true),
            MASK_TRUE_SIGHT
        );

        // Neutral-team viewer (`0`) vs spectator viewers (`3..=7`) composition.
        assert_eq!(VisibilityBody::NEUTRAL_VIEWER, 0);
        assert_eq!(VisibilityBody::SPECTATOR_VIEWERS, [3, 4, 5, 6, 7]);
        assert_eq!(
            VisibilityBody::neutral_viewer_mask(false, false, false, false),
            MASK_HIDDEN
        );
        assert_eq!(
            VisibilityBody::neutral_viewer_mask(true, false, false, false),
            MASK_NORMAL
        );
        assert_eq!(
            VisibilityBody::neutral_viewer_mask(true, false, true, false),
            MASK_BRUSH
        );
        assert_eq!(
            VisibilityBody::neutral_viewer_mask(false, false, true, false),
            VISIBILITY_BIT_BRUSH
        );
        assert_eq!(
            VisibilityBody::neutral_viewer_mask(false, true, false, false),
            MASK_NORMAL
        );
        assert_eq!(
            VisibilityBody::neutral_viewer_mask(true, false, false, true),
            MASK_TRUE_SIGHT
        );
    }

    #[test]
    fn set_minimap_spawn_phase_matches_official_c65272bb_golden_bytes() {
        let dormant_wire: [u8; 14] = [
            0x00, 0x00, 0x19, 0xa6, // actor = 0x19a6 (Blackclaw marker)
            0x00, 0x00, 0x00, 0x00, // duration = 0.0
            0x01, // phase = Dormant
            0x00, 0x00, 0x00, 0x00, 0x00, // 5B zero pad
        ];
        let countdown_wire: [u8; 14] = [
            0x00, 0x00, 0x19, 0xb4, // actor = 0x19b4 (camp marker)
            0x41, 0xa0, 0x00, 0x00, // duration = 20.0
            0x02, // phase = Countdown
            0x00, 0x00, 0x00, 0x00, 0x00, // 5B zero pad
        ];

        let dormant = SetMinimapSpawnPhaseBody {
            actor: 0x19a6,
            duration_seconds: 0.0,
            phase: MinimapSpawnPhase::Dormant,
        };
        let countdown = SetMinimapSpawnPhaseBody {
            actor: 0x19b4,
            duration_seconds: 20.0,
            phase: MinimapSpawnPhase::Countdown,
        };

        assert_eq!(SetMinimapSpawnPhaseBody::BODY_LEN, 9);
        assert_eq!(SetMinimapSpawnPhaseBody::PADDED_LEN, 14);
        assert_eq!(dormant.encode_padded().body, dormant_wire);
        assert_eq!(countdown.encode_padded().body, countdown_wire);
        assert_eq!(dormant.encode().body, dormant_wire[..9]);
        assert_eq!(countdown.encode().body, countdown_wire[..9]);

        assert_eq!(
            SetMinimapSpawnPhaseBody::read_padded_zero(&dormant_wire).ok(),
            Some(dormant)
        );
        assert_eq!(
            SetMinimapSpawnPhaseBody::read_padded_zero(&countdown_wire).ok(),
            Some(countdown)
        );
        assert_eq!(
            SetMinimapSpawnPhaseBody::read_exact(&dormant_wire[..9]).ok(),
            Some(dormant)
        );
        assert_eq!(
            SetMinimapSpawnPhaseBody::read_exact(&countdown_wire[..9]).ok(),
            Some(countdown)
        );

        let unknown = SetMinimapSpawnPhaseBody {
            actor: 0x19bf,
            duration_seconds: 5.5,
            phase: MinimapSpawnPhase::Unknown(0xfe),
        };
        assert_eq!(
            SetMinimapSpawnPhaseBody::read_padded_zero(&unknown.encode_padded().body).ok(),
            Some(unknown)
        );
        for raw in 0u8..=u8::MAX {
            assert_eq!(MinimapSpawnPhase::from_wire(raw).raw(), raw);
            assert_eq!(MinimapSpawnPhase::from_raw(raw).raw(), raw);
        }
    }
}
