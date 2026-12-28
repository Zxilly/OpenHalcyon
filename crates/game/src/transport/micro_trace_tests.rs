//! Replays short cause-and-effect chains from official captures.
//!
//! `scripts/extract_micro_traces.py` decodes every expected sequence from the
//! capture rows named in its fixture. The runner performs the same action in a
//! real room and reads only the packets one client receives: the subject's own,
//! or that of the teammate or enemy who recorded the capture.

use serde::Deserialize;
use std::{collections::BTreeMap, fs, path::PathBuf};

// Recording and sync tests use the same room driver and observer as the directory runner.
#[path = "sync_equivalence_tests/micro_trace/replay.rs"]
mod replay;
pub(super) use replay::{
    Observer, assert_lucky_strike, replay_client, replay_client_until, replay_observer,
    rose_contact_grants, stationary_owner_control, witnessed_cast,
};

fn directory() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/micro_traces")
}

// Extraction inputs specify extra assertions only where the ordinary ordered
// packet match is insufficient. New JSON fixtures always get the ordinary check.
#[derive(Deserialize)]
struct Slice {
    id: String,
    invariant: Option<replay::Invariant>,
}

#[tokio::test]
async fn replay_canonical_captures() {
    let directory = directory();
    let mut slices = BTreeMap::new();
    for line in fs::read_to_string(directory.join("slices.jsonl"))
        .unwrap()
        .lines()
    {
        let slice: Slice = serde_json::from_str(line).unwrap();
        assert!(
            slices.insert(slice.id, slice.invariant).is_none(),
            "duplicate slice"
        );
    }
    let mut files: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort_unstable();
    assert!(files.len() >= 150, "only {} canonical traces", files.len());
    for path in files {
        let id = path.file_stem().unwrap().to_str().unwrap();
        eprintln!("replaying {id}");
        replay::verify(id, slices.remove(id).flatten());
    }
    assert!(slices.is_empty(), "missing fixtures: {:?}", slices.keys());
}
