//! Player discriminators carried by CE's fixed-width game registration field.
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Maximum ASCII prefix length preserved by unmodified CE 4.13.4 in `c2s 1000`
/// (`0x03E8` `RegisterPlayerUuid`, `FixedAscii<64>` = 63 ASCII bytes + NUL).
pub const TRUNCATED_JWT_WINDOW_BYTES: usize = 63;

/// Hexadecimal character count of the leading `"d"` player discriminator claim.
pub const PLAYER_TAG_HEX_LEN: usize = 12;

/// Computes the deterministic 12-hex-char discriminator placed first in every
/// minted CE guest and session JWT so `token[..63]` stays uniquely attributable
/// per player across reconnects and token rotations.
#[must_use]
pub fn player_truncation_tag(player_id: Uuid) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"halcyon-ce-player-tag:");
    hasher.update(player_id.as_bytes());
    let digest = hasher.finalize();
    format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5]
    )
}

/// Extracts the leading `"d"` 12-hex-char player discriminator from either a full
/// JWT or a 63-byte truncated prefix (`header.payload_prefix`).
#[must_use]
pub fn extract_truncated_jwt_tag(token_or_prefix: &str) -> Option<String> {
    let mut parts = token_or_prefix.split('.');
    let header = parts.next()?;
    let payload = parts.next()?;
    if header.is_empty() || payload.is_empty() {
        return None;
    }
    let decoded = decode_base64url_prefix(payload)?;
    let text = std::str::from_utf8(&decoded).ok()?;
    let rest = text.strip_prefix("{\"d\":\"")?;
    let (tag, _) = rest.split_once('"')?;
    (tag.len() == PLAYER_TAG_HEX_LEN && tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .then(|| tag.to_owned())
}

fn decode_base64url_prefix(input: &str) -> Option<Vec<u8>> {
    let raw = input.trim_end_matches('=');
    let mut vals = Vec::with_capacity(raw.len());
    for byte in raw.bytes() {
        let val = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        vals.push(val);
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4 + 2);
    let (chunks, remainder) = vals.as_chunks::<4>();
    for chunk in chunks {
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        out.push((chunk[1] << 4) | (chunk[2] >> 2));
        out.push((chunk[2] << 6) | chunk[3]);
    }
    match remainder {
        [] | [_] => {}
        [a, b] => {
            out.push((a << 2) | (b >> 4));
        }
        [a, b, c] => {
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        }
        _ => unreachable!("as_chunks::<4> remainder has len < 4"),
    }
    Some(out)
}
