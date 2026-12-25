//! Buff stack-limit wire codec.

use crate::Opcode;
use crate::codec::fixed_body::fixed_packet;
use binrw::{BinRead, BinWrite};

/// `0x0442 ModifyBuffMaxStacks`: three big-endian words (12 bytes).
///
/// Native receiver `0x82d3a0`, handler `0xc047cc -> 0xc67c30`. The client stores
/// only the low 16 bits of `max_stacks` and lowers the current stacks to that limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct ModifyBuffMaxStacksBody {
    pub target: u32,
    pub instance: u32,
    /// Full wire word. Use [`Self::native_max_stacks`] for the value the client keeps.
    pub max_stacks: u32,
}
fixed_packet!(ModifyBuffMaxStacksBody, Opcode::ModifyBuffMaxStacks, 12);

impl ModifyBuffMaxStacksBody {
    /// The limit after the native `strh` at `0xc67c30`, which drops the high half.
    #[must_use]
    pub const fn native_max_stacks(self) -> u16 {
        self.max_stacks as u16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_stacks_is_three_big_endian_words_and_truncates_like_the_client() {
        let body = ModifyBuffMaxStacksBody {
            target: 1500,
            instance: 7001,
            max_stacks: 0x0001_0003,
        };
        let message = body.encode();
        assert!(message.is(Opcode::ModifyBuffMaxStacks));
        assert_eq!(
            message.body,
            [0, 0, 0x05, 0xdc, 0, 0, 0x1b, 0x59, 0, 1, 0, 3]
        );
        assert_eq!(
            ModifyBuffMaxStacksBody::read_exact(&message.body).unwrap(),
            body
        );
        assert_eq!(body.native_max_stacks(), 3);
        assert!(ModifyBuffMaxStacksBody::read_exact(&message.body[..11]).is_err());
    }
}
