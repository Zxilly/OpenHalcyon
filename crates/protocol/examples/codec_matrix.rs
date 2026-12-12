//! Read complete length-prefixed plaintext messages on stdin. Only aggregate
//! counts and the first bad message ordinal per layout leave this process.
#[path = "support/fixed_bodies.rs"]
mod fixed_bodies;

use halcyon_protocol::{Fields, Message, read_frame};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io::{self, BufReader, Read},
};

#[derive(Debug, Default, Serialize)]
struct Layout {
    opcode: u16,
    width: usize,
    rebuilt: usize,
    rebuilt_bytes: usize,
    decoded_only: usize,
    opaque: usize,
    failures: usize,
    first_failure: Option<Failure>,
}

#[derive(Debug, Serialize)]
struct Failure {
    ordinal: usize,
    stage: Stage,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Decode,
    Rebuild,
}

impl Layout {
    fn inspect(&mut self, ordinal: usize, message: &Message) {
        let stage = match message.fields() {
            Err(_) => Stage::Decode,
            Ok(fields) => match fixed_bodies::round_trip(message) {
                Ok(Some(used)) if used <= message.body.len() => {
                    self.rebuilt += 1;
                    self.rebuilt_bytes += used;
                    return;
                }
                Ok(None) => {
                    if matches!(fields, Fields::Opaque(_)) {
                        self.opaque += 1;
                    } else {
                        self.decoded_only += 1;
                    }
                    return;
                }
                Err(_) | Ok(Some(_)) => Stage::Rebuild,
            },
        };
        self.failures += 1;
        self.first_failure.get_or_insert(Failure { ordinal, stage });
    }
}

fn inspect(input: impl Read) -> io::Result<Vec<Layout>> {
    let mut input = BufReader::new(input);
    let mut layouts = BTreeMap::new();
    let mut ordinal = 0;
    while let Some(bytes) = read_frame(&mut input)? {
        let message = Message::from_plain(&bytes)?;
        let key = (message.opcode, bytes.len());
        layouts
            .entry(key)
            .or_insert_with(|| Layout {
                opcode: message.opcode,
                width: bytes.len(),
                ..Layout::default()
            })
            .inspect(ordinal, &message);
        ordinal += 1;
    }
    Ok(layouts.into_values().collect())
}

fn main() -> io::Result<()> {
    let rows = inspect(io::stdin().lock())?;
    serde_json::to_writer(io::stdout().lock(), &rows)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_body_does_not_hide_subsequent_layouts_or_count_padding_as_fields() {
        // Malformed resource, a MoveTo with five nonzero trailing bytes, an
        // unknown opcode and another malformed resource. Length includes opcode.
        let stream = [
            0, 3, 4, 0x1d, 0, 0, 16, 3, 0xf8, 5, 0x3f, 0x80, 0, 0, 0xc0, 0, 0, 0, 1, 2, 3, 4, 5, 0,
            4, 0x77, 0x77, 0xff, 0xfe, 0, 3, 4, 0x1d, 1,
        ];
        let rows = inspect(&stream[..]).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[0].rebuilt, rows[0].rebuilt_bytes), (1, 9));
        assert_eq!(rows[1].failures, 2);
        assert_eq!(rows[1].first_failure.as_ref().unwrap().ordinal, 0);
        assert_eq!(rows[2].opaque, 1);
        assert_eq!(rows[2].rebuilt, 0);
    }

    #[test]
    fn transport_truncation_is_fatal() {
        assert!(inspect(&[0, 4, 0, 0][..]).is_err());
    }
}
