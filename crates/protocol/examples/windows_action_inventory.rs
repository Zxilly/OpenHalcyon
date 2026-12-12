//! Join a Windows client's action names to the protocol catalog and one VGR stream.
//! No code from the client is executed. A class name alone does not prove a wire layout.
use halcyon_protocol::{
    Message, MoveToBody, Opcode, OutboundLayout, PlayPointAbilityBody, PlayTargetAbilityBody,
    ReplayReader, StaticActionLayout, VisibilityBody, spec::Entry,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, BufReader},
    path::Path,
};

fn action_names(image: &[u8]) -> BTreeSet<&str> {
    image
        .split(|&byte| byte == 0)
        .filter_map(|s| s.strip_prefix(b".?AV")?.strip_suffix(b"@Kindred@Nuo@@"))
        .filter(|s| {
            s.starts_with(b"Action")
                && s.len() > "Action".len()
                && s.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
        })
        .filter_map(|s| std::str::from_utf8(s).ok())
        .collect()
}

#[derive(Default, Serialize)]
struct Observations {
    records: usize,
    body_lengths: BTreeMap<usize, usize>,
}

#[derive(Serialize)]
struct Action {
    opcode: u16,
    wire_name: &'static str,
    android_catalog_body_bytes: Option<usize>,
    windows_names: Vec<&'static str>,
    replay: Observations,
}

#[derive(Default, Serialize)]
struct Stream {
    chunks: usize,
    records: usize,
    matched_name_records: usize,
    moves: usize,
    visibility_changes: usize,
    target_plays: usize,
    point_plays: usize,
    #[serde(skip)]
    counts: BTreeMap<u16, Observations>,
}

impl Stream {
    fn observe(&mut self, message: &Message) -> io::Result<()> {
        let body = &message.body;
        match Opcode::try_from(message.opcode) {
            Ok(Opcode::MoveTo) => {
                const COMPACT_ID_LIMIT: u8 = 200;
                let (m, tail) = MoveToBody::read_with_padding(body)?;
                if tail.iter().any(|&b| b != 0)
                    || m.selector >= COMPACT_ID_LIMIT
                    || !m.x.is_finite()
                    || !m.y.is_finite()
                {
                    return Err(io::Error::other("invalid MoveTo slot or position"));
                }
                self.moves += 1;
            }
            Ok(Opcode::ModifyVisibility) => {
                const VISIBILITY_BANKS: u8 = 8;
                const PAD_BYTES: usize = 6;
                let m = VisibilityBody::read_body(body)?;
                let padding = &body[VisibilityBody::BODY_LEN..];
                if m.index >= VISIBILITY_BANKS
                    || !matches!(padding.len(), 0 | PAD_BYTES)
                    || padding.iter().any(|&b| b != 0)
                {
                    return Err(io::Error::other("unexpected visibility index or suffix"));
                }
                self.visibility_changes += 1;
            }
            Ok(Opcode::PlayTargetAbility) => {
                PlayTargetAbilityBody::read_exact_or_padded(body)?;
                self.target_plays += 1;
            }
            Ok(Opcode::PlayPointAbility) => {
                let play = PlayPointAbilityBody::read_exact_or_padded(body)?;
                if play.coordinates.iter().any(|v| !v.is_finite()) {
                    return Err(io::Error::other("non-finite ability position"));
                }
                self.point_plays += 1;
            }
            _ => {}
        }
        self.records += 1;
        let observed = self.counts.entry(message.opcode).or_default();
        observed.records += 1;
        *observed.body_lengths.entry(body.len()).or_default() += 1;
        Ok(())
    }

    fn load(dir: &Path) -> io::Result<Self> {
        let mut result = Self::default();
        for entry in fs::read_dir(dir)? {
            let file = entry?.path();
            if file.extension().is_none_or(|ext| ext != "vgr")
                || file.file_name().is_some_and(|name| name == "header.vgr")
            {
                continue;
            }
            let mut reader = ReplayReader::new(BufReader::new(fs::File::open(&file)?));
            while let Some(record) = reader.next_record()? {
                result.observe(&record.message).map_err(|err| {
                    io::Error::other(format!("{} at {}s: {err}", file.display(), record.time))
                })?;
            }
            result.chunks += 1;
        }
        if result.records == 0 {
            return Err(io::Error::other(
                "expected a directory with VGR data chunks",
            ));
        }
        Ok(result)
    }
}

#[derive(Serialize)]
struct Report<'a> {
    windows_action_classes: usize,
    distinct_names_matched: usize,
    opcodes_with_name_evidence: usize,
    unmatched_classes: Vec<&'a str>,
    unknown_opcodes: BTreeMap<u16, Observations>,
    stream: Stream,
    actions: Vec<Action>,
}

fn compare(image: &[u8], mut stream: Stream) -> io::Result<Report<'_>> {
    let names = action_names(image);
    if names.is_empty() {
        return Err(io::Error::other("no Kindred action class names found"));
    }
    let mut matched = BTreeSet::new();
    let mut actions = Vec::new();
    for &op in Opcode::ALL {
        let raw = op.raw();
        let candidates = [
            Some(op.as_str()),
            StaticActionLayout::for_opcode(raw).and_then(|x| x.action_name),
            OutboundLayout::for_opcode(raw).and_then(|x| x.action_name),
        ];
        let mut windows_names = Vec::new();
        for name in candidates.into_iter().flatten() {
            if names.contains(name) && !windows_names.contains(&name) {
                matched.insert(name);
                windows_names.push(name);
            }
        }
        let replay = stream.counts.remove(&raw).unwrap_or_default();
        if !windows_names.is_empty() {
            stream.matched_name_records += replay.records;
        }
        actions.push(Action {
            opcode: raw,
            wire_name: op.as_str(),
            android_catalog_body_bytes: Entry::lookup(raw)
                .and_then(|e| e.layout)
                .map(|l| l.body_bytes),
            windows_names,
            replay,
        });
    }
    Ok(Report {
        windows_action_classes: names.len(),
        distinct_names_matched: matched.len(),
        opcodes_with_name_evidence: actions
            .iter()
            .filter(|a| !a.windows_names.is_empty())
            .count(),
        unmatched_classes: names.difference(&matched).copied().collect(),
        unknown_opcodes: std::mem::take(&mut stream.counts),
        stream,
        actions,
    })
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [client, chunks] = args.as_slice() else {
        return Err(io::Error::other(
            "expected Vainglory.exe and one VGR chunk directory",
        ));
    };
    let image = fs::read(client)?;
    let report = compare(&image, Stream::load(Path::new(chunks))?)?;
    serde_json::to_writer_pretty(io::stdout().lock(), &report)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_exact_and_one_client_class_can_have_several_wire_forms() {
        let names = b".?AVActionMoveTo@Kindred@Nuo@@\0.?AVActionMoveTo@Other@@\0ActionMoveTo\0\
                      .?AVActionRequestMoveTo_Client@Kindred@Nuo@@\0.?AVActionExtra@Kindred@Nuo@@\0";
        let mut stream = Stream::default();
        stream.observe(&Message::new(0xffff, [5])).unwrap();
        let r = compare(names, stream).unwrap();
        assert_eq!(r.windows_action_classes, 3);
        assert_eq!(r.distinct_names_matched, 2);
        assert_eq!(r.unmatched_classes, ["ActionExtra"]);
        assert_eq!(r.unknown_opcodes[&0xffff].records, 1);
        assert!(r.opcodes_with_name_evidence > r.distinct_names_matched);
        assert!(compare(b"ActionMoveTo", Stream::default()).is_err());
    }

    #[test]
    fn movement_and_visibility_accept_compact_and_zero_padded_records_only() {
        let mut stream = Stream::default();
        for (op, body) in [
            (Opcode::MoveTo, &[199, 0x3f, 0x80, 0, 0, 0xc0, 0, 0, 0][..]),
            (Opcode::ModifyVisibility, &[0, 0, 5, 220, 7, 1, 3, 0][..]),
        ] {
            let mut bytes = body.to_vec();
            stream
                .observe(&Message::known(op, bytes.as_slice()))
                .unwrap();
            bytes.resize(14, 0);
            stream
                .observe(&Message::known(op, bytes.as_slice()))
                .unwrap();
            bytes[13] = 1;
            assert!(stream.observe(&Message::known(op, bytes)).is_err());
            assert!(stream.observe(&Message::known(op, &body[1..])).is_err());
        }
        assert_eq!((stream.moves, stream.visibility_changes), (2, 2));
    }
}
