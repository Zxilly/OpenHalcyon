use super::*;
use halcyon_matchmaking::{Endpoint, Phase, Queue, Ticket, TicketRef, result_digest};
use std::{collections::BTreeSet, time::Instant};

#[derive(serde::Serialize)]
struct StoredResultSample {
    winner: u8,
    players: [ScoreSample; 1],
    duration: u32,
}
#[derive(serde::Serialize)]
struct ScoreSample {
    kills: u32,
    assists: u32,
    deaths: u32,
}

const HOME: Uuid = Uuid::from_u128(1);
const POOL: Uuid = Uuid::from_u128(2);
fn entry(index: u64, request: Uuid, command: Command) -> Entry<Types> {
    Entry {
        log_id: LogId::new(openraft::CommittedLeaderId::new(1, HOME), index),
        payload: EntryPayload::Normal(Proposal::matchmaking(HOME, request, command)),
    }
}

fn state_entry(index: u64, caller: Uuid, request: Uuid, command: StateCommand) -> Entry<Types> {
    Entry {
        log_id: LogId::new(openraft::CommittedLeaderId::new(1, HOME), index),
        payload: EntryPayload::Normal(Proposal::state(caller, request, command)),
    }
}
fn fixture(rooms: u64) -> Machine {
    let mut m = Machine::default();
    let mut index = 0;
    for n in 0..rooms {
        let id = Uuid::from_u128(100_000 + u128::from(n));
        let ticket = Uuid::from_u128(200_000 + u128::from(n));
        let t = TicketRef {
            id: ticket,
            generation: 1,
        };
        let result = serde_json::to_value(StoredResultSample {
            winner: 0,
            players: [ScoreSample {
                kills: 3,
                assists: 5,
                deaths: 1,
            }],
            duration: 1721,
        })
        .unwrap();
        let digest = result_digest(&result).unwrap();
        let commands = [
            Command::Enqueue(Ticket {
                talent_levels: Vec::new(),
                id: ticket,
                generation: 1,
                home: HOME,
                players: vec![Uuid::from_u128(300_000 + u128::from(n))],
                queue: Queue {
                    name: "sim".into(),
                    build: 147219,
                    rules_digest: "test-rules".into(),
                    seats: 1,
                },
                latency_ms: BTreeMap::from([(HOME, 1)]),
                max_latency_ms: 50,
                mmr: halcyon_matchmaking::DEFAULT_MMR,
                queued_at_ms: 0,
            }),
            Command::Allocate {
                id,
                host: HOME,
                tickets: vec![t],
            },
            Command::Accept { id, ticket: t },
            Command::HostReady {
                id,
                endpoint: Endpoint {
                    host: "localhost".into(),
                    port: 1234,
                },
            },
            Command::Settle { id, digest, result },
        ];
        for cmd in commands {
            index += 1;
            let req = Uuid::from_u128(400_000 + u128::from(index));
            assert_eq!(state::advance(&mut m, &entry(index, req, cmd)), Ok(()));
        }
    }
    m
}
fn legacy_put(db: &rusqlite::Connection, key: &str, value: &impl Serialize) -> anyhow::Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO metadata(key,data) VALUES(?,?)",
        rusqlite::params![key, encode(value)?],
    )?;
    Ok(())
}
fn legacy_file(path: &Path, m: &Machine) {
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
        CREATE TABLE metadata(key TEXT PRIMARY KEY,data BLOB NOT NULL);
        CREATE TABLE log(idx INTEGER PRIMARY KEY,data BLOB NOT NULL);",
    )
    .unwrap();
    legacy_put(&db, "identity", &(POOL, HOME)).unwrap();
    legacy_put(&db, "machine", m).unwrap();
    legacy_put(&db, "pool_revision", &m.applied.unwrap().index).unwrap();
    let old = Machine::default();
    let snap = SnapshotMeta {
        last_log_id: None,
        last_membership: old.membership.clone(),
        snapshot_id: "legacy-snapshot".into(),
    };
    legacy_put(&db, "snapshot", &(snap, encode(&old).unwrap())).unwrap();
}
fn count_journal(store: &Store) -> usize {
    store
        .read(|db| {
            Ok(usize::try_from(
                schema::sm_applied::table.count().get_result::<i64>(db)?,
            )?)
        })
        .unwrap()
}

#[tokio::test]
async fn legacy_upgrade_journal_recovery_retries_and_snapshot_transfer() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("node.db");
    let old = fixture(3);
    legacy_file(&path, &old);
    let mut s = Store::open(&path, POOL, HOME).unwrap();
    assert_eq!(s.machine().unwrap().pool.allocations().len(), 3);
    assert_eq!(
        s.get_current_snapshot()
            .await
            .unwrap()
            .unwrap()
            .meta
            .snapshot_id,
        "legacy-snapshot"
    );
    assert!(s.pool_changes(Some(15)).unwrap().1.is_none());
    let (req, (cmd, _)) = old.results.iter().next().unwrap();
    let same = entry(16, req.1, cmd.clone());
    let conflict = entry(17, req.1, Command::Abort { id: HOME });
    let rejected = entry(18, Uuid::from_u128(99), Command::Abort { id: HOME });
    s.append_to_log([same.clone(), conflict.clone(), rejected.clone()])
        .await
        .unwrap();
    // Inject a SQLite failure half way through one batch. The live machine,
    // cursor and durable journal must all continue to describe the old state.
    s.write(|db|Ok(db.batch_execute("CREATE TRIGGER fail_apply BEFORE INSERT ON sm_applied WHEN NEW.idx=17 BEGIN SELECT RAISE(ABORT,'injected'); END;")?)).unwrap();
    assert!(
        s.apply_to_state_machine(&[same.clone(), conflict.clone()])
            .await
            .is_err()
    );
    assert_eq!(s.last_applied_state().await.unwrap().0, old.applied);
    assert_eq!(count_journal(&s), 0);
    s.write(|db| Ok(db.batch_execute("DROP TRIGGER fail_apply")?))
        .unwrap();
    let outcomes = vec![Ok(()), Err(ApplyError::Conflict), Err(ApplyError::Missing)];
    assert_eq!(
        s.apply_to_state_machine(&[same.clone(), conflict.clone(), rejected.clone()])
            .await
            .unwrap(),
        outcomes
    );
    s.purge_logs_upto(rejected.log_id).await.unwrap();
    drop(s);
    let mut s = Store::open(&path, POOL, HOME).unwrap();
    assert_eq!(count_journal(&s), 3);
    assert_eq!(
        s.apply_to_state_machine(&[same, conflict, rejected])
            .await
            .unwrap(),
        outcomes
    );
    assert_eq!(count_journal(&s), 3);
    let current = s.machine().unwrap();
    assert!(
        current
            .pool
            .allocations()
            .values()
            .all(|r| r.phase == Phase::Finished && r.result.is_some())
    );
    let snap = s.build_snapshot().await.unwrap();
    assert_eq!(count_journal(&s), 0);
    let bytes = snap.snapshot.into_inner();
    let wire: Machine = decode(&bytes).unwrap();
    let home_ticket = TicketRef {
        id: Uuid::from_u128(200_000),
        generation: 1,
    };
    assert!(wire.pool.working_set([], []).allocations.is_empty());
    let work = wire.pool.working_set([home_ticket.id], []);
    assert_eq!(work.allocations.len(), 1);
    assert_eq!(
        work.finished(home_ticket).unwrap().id,
        Uuid::from_u128(100_000)
    );
    assert_eq!(wire.results, current.results);
    let mut fresh = Store::open(&tmp.path().join("fresh.db"), POOL, Uuid::from_u128(33)).unwrap();
    fresh
        .install_snapshot(&snap.meta, Box::new(Cursor::new(bytes)))
        .await
        .unwrap();
    assert_eq!(fresh.machine().unwrap().results, current.results);
    drop(s);
    let mut s = Store::open(&path, POOL, HOME).unwrap();
    assert_eq!(s.machine().unwrap().results, current.results);
    assert_eq!(
        s.get_current_snapshot().await.unwrap().unwrap().meta,
        snap.meta
    );
    let repeat = entry(19, Uuid::from_u128(99), Command::Abort { id: HOME });
    assert_eq!(
        s.apply_to_state_machine(&[repeat]).await.unwrap(),
        [Err(ApplyError::Missing)]
    );
}

#[tokio::test]
async fn checkpoint_at_an_earlier_fence_retains_concurrently_applied_tail() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("node.db");
    let mut store = Store::open(&path, POOL, HOME).unwrap();
    let one = entry(1, Uuid::from_u128(50), Command::Abort { id: HOME });
    let two = entry(2, Uuid::from_u128(51), Command::Abort { id: HOME });
    store.apply_to_state_machine(&[one]).await.unwrap();
    let earlier = store.machine().unwrap();
    let meta = SnapshotMeta {
        last_log_id: earlier.applied,
        last_membership: earlier.membership.clone(),
        snapshot_id: "earlier".into(),
    };
    let raw = encode(&earlier).unwrap();
    store.apply_to_state_machine(&[two]).await.unwrap();
    {
        let mut state = store.0.lock().unwrap();
        state
            .db
            .transaction(|tx| super::state::checkpoint(tx, &meta, &raw))
            .unwrap();
    }
    assert_eq!(count_journal(&store), 1);
    drop(store);
    let mut store = Store::open(&path, POOL, HOME).unwrap();
    assert_eq!(store.machine().unwrap().results.len(), 2);
    assert!(
        store
            .install_snapshot(&meta, Box::new(Cursor::new(raw)))
            .await
            .is_err()
    );
    assert_eq!(store.machine().unwrap().applied.unwrap().index, 2);
}

#[tokio::test]
#[ignore = "release storage benchmark, creates disposable legacy and journal SQLite files"]
async fn store_write_amplification() {
    for rooms in [128, 1024] {
        let tmp = tempfile::tempdir().unwrap();
        let original = fixture(rooms);
        let initial = original.applied.unwrap().index;
        let sequence: Vec<_> = (1..=32)
            .map(|n| {
                entry(
                    initial + n,
                    Uuid::from_u128(900_000 + n as u128),
                    Command::Abort { id: HOME },
                )
            })
            .collect();
        for legacy in [true, false] {
            let path = tmp.path().join(if legacy { "old.db" } else { "new.db" });
            legacy_file(&path, &original);
            let (millis, wal_bytes, checkpoint_ms);
            if legacy {
                let mut c = rusqlite::Connection::open(&path).unwrap();
                c.execute_batch("PRAGMA synchronous=FULL;PRAGMA wal_autocheckpoint=0;PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
                let start = Instant::now();
                for e in &sequence {
                    let tx = c.transaction().unwrap();
                    let mut m: Machine = decode(
                        &tx.query_row("SELECT data FROM metadata WHERE key='machine'", [], |r| {
                            r.get::<_, Vec<u8>>(0)
                        })
                        .unwrap(),
                    )
                    .unwrap();
                    assert_eq!(state::advance(&mut m, e), Err(ApplyError::Missing));
                    legacy_put(&tx, "machine", &m).unwrap();
                    legacy_put(&tx, "pool_revision", &e.log_id.index).unwrap();
                    tx.commit().unwrap();
                }
                millis = start.elapsed().as_secs_f64() * 1000.;
                wal_bytes = std::fs::metadata(tmp.path().join("old.db-wal"))
                    .unwrap()
                    .len();
                checkpoint_ms = None;
            } else {
                let mut store = Store::open(&path, POOL, HOME).unwrap();
                store
                    .read(|db| {
                        Ok(db.batch_execute(
                            "PRAGMA wal_autocheckpoint=0;PRAGMA wal_checkpoint(TRUNCATE)",
                        )?)
                    })
                    .unwrap();
                let start = Instant::now();
                for e in &sequence {
                    assert_eq!(
                        store
                            .apply_to_state_machine(std::slice::from_ref(e))
                            .await
                            .unwrap(),
                        [Err(ApplyError::Missing)]
                    );
                }
                millis = start.elapsed().as_secs_f64() * 1000.;
                wal_bytes = std::fs::metadata(tmp.path().join("new.db-wal"))
                    .unwrap()
                    .len();
                let start = Instant::now();
                store.build_snapshot().await.unwrap();
                checkpoint_ms = Some(start.elapsed().as_secs_f64() * 1000.);
            }
            println!(
                "rooms={rooms} previous_outcomes={initial} legacy={legacy} apply_32_ms={millis:.1} wal_bytes={wal_bytes} checkpoint_ms={checkpoint_ms:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_preparing_deadline_and_replayed_acceptance_survive_storage_restart() {
    use halcyon_matchmaking::{OFFER_WINDOW_SECS, TicketPhase};

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("offers.db");
    let id = Uuid::from_u128(80);
    let ticket = Ticket {
        talent_levels: Vec::new(),
        id: Uuid::from_u128(81),
        generation: 1,
        home: HOME,
        players: vec![Uuid::from_u128(82)],
        queue: Queue {
            name: "casual".into(),
            build: 147219,
            rules_digest: "test-rules".into(),
            seats: 1,
        },
        latency_ms: BTreeMap::from([(HOME, 1)]),
        max_latency_ms: 50,
        mmr: halcyon_matchmaking::DEFAULT_MMR,
        queued_at_ms: 0,
    };
    let reference = TicketRef {
        id: ticket.id,
        generation: 1,
    };
    let timed = |index: u64, request: u128, epoch, command| {
        let mut entry = entry(index, Uuid::from_u128(request), command);
        if let EntryPayload::Normal(proposal) = &mut entry.payload {
            proposal.epoch = Some(epoch);
        }
        entry
    };
    let deadline = 100 + OFFER_WINDOW_SECS;
    let accept = Command::Accept {
        id,
        ticket: reference,
    };
    let mut store = Store::open(&path, POOL, HOME).unwrap();
    assert_eq!(
        store
            .apply_to_state_machine(&[
                entry(1, Uuid::from_u128(86), Command::Enqueue(ticket)),
                timed(
                    2,
                    87,
                    100,
                    Command::Allocate {
                        id,
                        host: HOME,
                        tickets: vec![reference]
                    }
                ),
                timed(3, 88, deadline - 1, accept.clone()),
            ])
            .await
            .unwrap(),
        [Ok(()); 3]
    );
    store.build_snapshot().await.unwrap();
    drop(store);

    let mut reopened = Store::open(&path, POOL, HOME).unwrap();
    let saved = reopened.machine().unwrap();
    assert_eq!(saved.pool.allocations()[&id].expires_at, Some(deadline));
    assert_eq!(saved.pool.allocations()[&id].phase, Phase::Preparing);
    assert_eq!(
        reopened
            .apply_to_state_machine(&[
                timed(4, 88, deadline, accept), // same request and outcome, no new deadline
                timed(
                    5,
                    89,
                    deadline,
                    Command::HostReady {
                        id,
                        endpoint: Endpoint {
                            host: "test.example".into(),
                            port: 7
                        },
                    }
                ),
                timed(6, 90, deadline, Command::Expire { id }),
            ])
            .await
            .unwrap(),
        [Ok(()), Err(ApplyError::Conflict), Ok(())]
    );
    let expired = reopened.machine().unwrap();
    assert_eq!(expired.pool.allocations()[&id].expires_at, Some(deadline));
    assert_eq!(expired.pool.allocations()[&id].phase, Phase::Aborted);
    assert_eq!(
        expired.pool.tickets()[&reference.id].phase,
        TicketPhase::Queued
    );
}

#[tokio::test]
async fn joint_voters_vote_commit_and_purge_survive_reopen_and_invalid_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("raft.db");
    let remote = Uuid::from_u128(3);
    let nodes = BTreeMap::from([
        (HOME, BasicNode::new("local")),
        (remote, BasicNode::new("remote")),
    ]);
    let member = Entry::<Types> {
        log_id: LogId::new(openraft::CommittedLeaderId::new(4, HOME), 1),
        payload: EntryPayload::Membership(openraft::Membership::new(
            vec![[HOME].into(), [HOME, remote].into()],
            nodes,
        )),
    };
    let vote = Vote::new_committed(4, HOME);
    let mut store = Store::open(&path, POOL, HOME).unwrap();
    store.save_vote(&vote).await.unwrap();
    store.append_to_log([member.clone()]).await.unwrap();
    store
        .apply_to_state_machine(std::slice::from_ref(&member))
        .await
        .unwrap();
    store.save_committed(Some(member.log_id)).await.unwrap();
    let snap = store.build_snapshot().await.unwrap();
    store.purge_logs_upto(member.log_id).await.unwrap();
    let mut invalid = snap.meta.clone();
    invalid.last_membership = StoredMembership::default();
    assert!(
        store
            .install_snapshot(&invalid, snap.snapshot)
            .await
            .is_err()
    );
    drop(store);
    assert!(Store::open(&path, POOL, remote).is_err());
    let mut store = Store::open(&path, POOL, HOME).unwrap();
    assert_eq!(store.read_vote().await.unwrap(), Some(vote));
    assert_eq!(store.read_committed().await.unwrap(), Some(member.log_id));
    assert_eq!(store.membership(), snap.meta.last_membership);
    assert_eq!(
        store.get_log_state().await.unwrap().last_purged_log_id,
        Some(member.log_id)
    );
    assert!(store.try_get_log_entries(..).await.unwrap().is_empty());
    assert_eq!(
        store.get_current_snapshot().await.unwrap().unwrap().meta,
        snap.meta
    );
}

#[tokio::test]
async fn replicated_sessions_social_and_match_ledgers_are_idempotent_deterministic_and_recoverable()
{
    let tmp = tempfile::tempdir().unwrap();
    let path_a = tmp.path().join("node_a.db");
    let path_b = tmp.path().join("node_b.db");
    let mut store_a = Store::open(&path_a, POOL, HOME).unwrap();
    let mut store_b = Store::open(&path_b, POOL, Uuid::from_u128(99)).unwrap();

    let node_b = Uuid::from_u128(20);
    let account_id = Uuid::from_u128(1001);
    let player_a = Uuid::from_u128(1002);
    let player_b = Uuid::from_u128(1003);
    let player_c = Uuid::from_u128(1004);
    let party_id = Uuid::from_u128(2001);
    let guild_id = Uuid::from_u128(3001);
    let match_id = Uuid::from_u128(4001);
    let guild_delta_id = Uuid::from_u128(5001);
    let penalty_event_id = Uuid::from_u128(6001);

    let session_v1 = PlayerSessionEntry {
        player_id: player_a,
        account_id,
        session_token: "token-v1".into(),
        handle: "Alpha".into(),
        owner_node: HOME,
        status: PresenceStatus::Online,
        invisible: false,
        status_message: Some("In lobby".into()),
        active_room: None,
        version: 1,
        updated_at_ms: 10_000,
    };
    let session_v2 = PlayerSessionEntry {
        player_id: player_a,
        account_id,
        session_token: "token-v2".into(),
        handle: "Alpha".into(),
        owner_node: node_b,
        status: PresenceStatus::InMatch,
        invisible: false,
        status_message: Some("Playing 5v5".into()),
        active_room: Some(match_id),
        version: 2,
        updated_at_ms: 20_000,
    };

    let mut friend_entries = BTreeMap::new();
    friend_entries.insert(
        player_b,
        FriendEntry {
            friend_id: player_b,
            handle: "Bravo".into(),
            favorite: false,
            since_ms: 5_000,
        },
    );
    let friends_v1 = PlayerFriendsSnapshot {
        player_id: player_a,
        version: 1,
        friends: friend_entries,
        pending_requests: BTreeMap::new(),
        updated_at_ms: 10_000,
    };

    let party_v1 = PartyMembershipSnapshot {
        party_id,
        version: 1,
        leader_id: player_a,
        mode: "5v5_pvp_casual".into(),
        members: BTreeMap::from([
            (
                player_a,
                PartyMemberEntry {
                    player_id: player_a,
                    role: PartyRole::Leader,
                    side: 0,
                    ready: true,
                },
            ),
            (
                player_b,
                PartyMemberEntry {
                    player_id: player_b,
                    role: PartyRole::Member,
                    side: 0,
                    ready: false,
                },
            ),
        ]),
        invites: BTreeSet::new(),
        disbanded: false,
        updated_at_ms: 11_000,
    };

    let guild_v1 = GuildSnapshot {
        guild_id,
        version: 1,
        name: "Halcyon Vanguard".into(),
        tag: "HV".into(),
        motto: "Fold strong".into(),
        members: BTreeMap::from([(
            player_a,
            GuildMemberEntry {
                player_id: player_a,
                handle: "Alpha".into(),
                role: GuildRole::Leader,
                fame_contributed: 100,
            },
        )]),
        fame: 100,
        xp: 250,
        level: 1,
        season_chest_level: 1,
        tier: 0,
        disbanded: false,
        applied_deltas: BTreeSet::new(),
        updated_at_ms: 12_000,
    };

    let ledger_summary = MatchLedgerSummary {
        match_id,
        queue: "5v5_pvp_ranked".into(),
        host_node: node_b,
        winner_team: Some(0),
        duration_secs: 1420,
        result_digest: "deadbeef".into(),
        settled_at_ms: 30_000,
        participants: BTreeMap::from([
            (
                player_a,
                MatchParticipantLedger {
                    player_id: player_a,
                    team: 0,
                    won: true,
                    mmr_before: 1200,
                    mmr_after: 1224,
                    mmr_delta: 24,
                    vst_before_milli: 1_500_000,
                    vst_after_milli: 1_532_000,
                    penalty: LedgerPenaltyKind::None,
                    penalty_delta: 0,
                    karma_delta: 2,
                },
            ),
            (
                player_b,
                MatchParticipantLedger {
                    player_id: player_b,
                    team: 1,
                    won: false,
                    mmr_before: 1200,
                    mmr_after: 1180,
                    mmr_delta: -20,
                    vst_before_milli: 1_500_000,
                    vst_after_milli: 1_475_000,
                    penalty: LedgerPenaltyKind::Afk,
                    penalty_delta: 1,
                    karma_delta: -5,
                },
            ),
        ]),
    };

    let entries = vec![
        state_entry(
            1,
            HOME,
            Uuid::from_u128(7001),
            StateCommand::UpsertSession(session_v1.clone()),
        ),
        // Same session payload with new request_id is idempotent by key/version.
        state_entry(
            2,
            HOME,
            Uuid::from_u128(7002),
            StateCommand::UpsertSession(session_v1),
        ),
        // Node B takes over session at version 2.
        state_entry(
            3,
            node_b,
            Uuid::from_u128(7003),
            StateCommand::UpsertSession(session_v2.clone()),
        ),
        // Stale node HOME attempting to mutate or end session must be rejected.
        state_entry(
            4,
            HOME,
            Uuid::from_u128(7004),
            StateCommand::EndSession {
                player_id: player_a,
                session_token: "token-v1".into(),
                version: 3,
                updated_at_ms: 21_000,
            },
        ),
        state_entry(
            5,
            HOME,
            Uuid::from_u128(7005),
            StateCommand::UpsertFriendsSnapshot(friends_v1),
        ),
        state_entry(
            6,
            HOME,
            Uuid::from_u128(7006),
            StateCommand::ApplyFriendDelta {
                player_id: player_a,
                version: 2,
                delta: FriendDelta::SetFavorite {
                    friend_id: player_b,
                    favorite: true,
                },
                updated_at_ms: 15_000,
            },
        ),
        state_entry(
            7,
            HOME,
            Uuid::from_u128(7007),
            StateCommand::UpsertPartySnapshot(party_v1),
        ),
        state_entry(
            8,
            HOME,
            Uuid::from_u128(7008),
            StateCommand::ApplyPartyDelta {
                party_id,
                version: 2,
                delta: PartyDelta::Join {
                    player_id: player_c,
                    side: 1,
                },
                updated_at_ms: 16_000,
            },
        ),
        state_entry(
            9,
            HOME,
            Uuid::from_u128(7009),
            StateCommand::ApplyPartyDelta {
                party_id,
                version: 3,
                delta: PartyDelta::Leave {
                    player_id: player_a,
                },
                updated_at_ms: 17_000,
            },
        ),
        state_entry(
            10,
            HOME,
            Uuid::from_u128(7010),
            StateCommand::UpsertGuildSnapshot(guild_v1),
        ),
        state_entry(
            11,
            HOME,
            Uuid::from_u128(7011),
            StateCommand::ApplyGuildDelta {
                guild_id,
                version: 2,
                delta: GuildDelta::RecordProgression {
                    delta_id: guild_delta_id,
                    contributor_id: Some(player_a),
                    fame_delta: 40,
                    xp_delta: 120,
                    level: Some(2),
                    season_chest_level: Some(2),
                    tier: Some(1),
                },
                updated_at_ms: 18_000,
            },
        ),
        // Duplicate delta_id with same version is idempotent; bumping version rejects double-apply.
        state_entry(
            12,
            HOME,
            Uuid::from_u128(7012),
            StateCommand::ApplyGuildDelta {
                guild_id,
                version: 2,
                delta: GuildDelta::RecordProgression {
                    delta_id: guild_delta_id,
                    contributor_id: Some(player_a),
                    fame_delta: 40,
                    xp_delta: 120,
                    level: Some(2),
                    season_chest_level: Some(2),
                    tier: Some(1),
                },
                updated_at_ms: 18_000,
            },
        ),
        state_entry(
            13,
            HOME,
            Uuid::from_u128(7013),
            StateCommand::ApplyGuildDelta {
                guild_id,
                version: 3,
                delta: GuildDelta::RecordProgression {
                    delta_id: guild_delta_id,
                    contributor_id: Some(player_a),
                    fame_delta: 40,
                    xp_delta: 120,
                    level: Some(2),
                    season_chest_level: Some(2),
                    tier: Some(1),
                },
                updated_at_ms: 18_500,
            },
        ),
        state_entry(
            14,
            node_b,
            Uuid::from_u128(7014),
            StateCommand::CommitMatchLedger(ledger_summary.clone()),
        ),
        // Identical match_id summary is idempotent; altered summary conflicts.
        state_entry(
            15,
            HOME,
            Uuid::from_u128(7015),
            StateCommand::CommitMatchLedger(ledger_summary.clone()),
        ),
        state_entry(
            16,
            HOME,
            Uuid::from_u128(7016),
            StateCommand::CommitMatchLedger(MatchLedgerSummary {
                duration_secs: 999,
                ..ledger_summary.clone()
            }),
        ),
        state_entry(
            17,
            HOME,
            Uuid::from_u128(7017),
            StateCommand::RecordPenaltyLedger(PenaltyLedgerEntry {
                event_id: penalty_event_id,
                player_id: player_b,
                penalty: LedgerPenaltyKind::LowPriorityQueue,
                penalty_delta: 1,
                lpq_matches_delta: 3,
                karma_delta: -10,
                occurred_at_ms: 31_000,
            }),
        ),
    ];

    let expected_outcomes = vec![
        Ok(()),
        Ok(()),
        Ok(()),
        Err(ApplyError::Forbidden),
        Ok(()),
        Ok(()),
        Ok(()),
        Ok(()),
        Ok(()),
        Ok(()),
        Ok(()),
        Ok(()),
        Err(ApplyError::Conflict),
        Ok(()),
        Ok(()),
        Err(ApplyError::Conflict),
        Ok(()),
    ];

    let outcomes_a = store_a.apply_to_state_machine(&entries).await.unwrap();
    let outcomes_b = store_b.apply_to_state_machine(&entries).await.unwrap();
    assert_eq!(outcomes_a, expected_outcomes);
    assert_eq!(outcomes_b, expected_outcomes);

    // Replay returns the exact same outcomes without mutating state.
    assert_eq!(
        store_a.apply_to_state_machine(&entries).await.unwrap(),
        expected_outcomes
    );

    let snap_a = store_a.build_snapshot().await.unwrap();
    let snap_b = store_b.build_snapshot().await.unwrap();
    let bytes_a = snap_a.snapshot.into_inner();
    let bytes_b = snap_b.snapshot.into_inner();
    // Snapshots across nodes applying the same entries are byte-for-byte identical.
    assert_eq!(bytes_a, bytes_b);

    let mut fresh = Store::open(&tmp.path().join("fresh_state.db"), POOL, node_b).unwrap();
    fresh
        .install_snapshot(&snap_a.meta, Box::new(Cursor::new(bytes_a)))
        .await
        .unwrap();
    drop(store_a);
    let reopened = Store::open(&path_a, POOL, HOME).unwrap();

    for store in [&fresh, &reopened] {
        store.inspect_state(|replicated| {
            assert!(replicated.session_by_token("token-v1").is_none());
            assert_eq!(replicated.session_by_token("token-v2"), Some(&session_v2));
            assert_eq!(replicated.session_owner(player_a), Some(node_b));

            let friends = replicated.friends_snapshot(player_a).unwrap();
            assert_eq!(friends.version, 2);
            assert!(friends.friends[&player_b].favorite);

            let party = replicated.party_snapshot(party_id).unwrap();
            assert_eq!(party.leader_id, player_b);
            assert_eq!(party.members.len(), 2);
            assert!(replicated.player_party(player_a).is_none());
            assert_eq!(
                replicated.player_party(player_c).unwrap().party_id,
                party_id
            );

            let guild = replicated.guild_snapshot(guild_id).unwrap();
            assert_eq!(guild.fame, 140);
            assert_eq!(guild.xp, 370);
            assert_eq!(guild.level, 2);
            assert_eq!(guild.season_chest_level, 2);
            assert_eq!(guild.tier, 1);
            assert_eq!(guild.members[&player_a].fame_contributed, 140);

            assert_eq!(replicated.match_ledger(match_id), Some(&ledger_summary));
            let ledger_a = replicated.player_ledger(player_a).unwrap();
            assert_eq!(ledger_a.matches_completed, 1);
            assert_eq!(ledger_a.wins, 1);
            assert_eq!(ledger_a.mmr_by_queue["5v5_pvp_ranked"], 1224);
            assert_eq!(ledger_a.vst_milli_by_queue["5v5_pvp_ranked"], 1_532_000);
            assert_eq!(ledger_a.karma_score, 52);

            let ledger_b = replicated.player_ledger(player_b).unwrap();
            assert_eq!(ledger_b.matches_completed, 1);
            assert_eq!(ledger_b.wins, 0);
            assert_eq!(ledger_b.afk_count, 1);
            assert_eq!(ledger_b.lpq_matches_remaining, 3);
            assert_eq!(ledger_b.karma_score, 35);
            assert_eq!(ledger_b.last_penalty, LedgerPenaltyKind::LowPriorityQueue);
        });
    }
}

#[test]
fn legacy_proposal_wire_format_deserializes_with_state_command_defaulting_to_none() {
    #[derive(serde::Serialize)]
    struct LegacyProposal {
        caller: Uuid,
        request_id: Uuid,
        command: Command,
        epoch: Option<i64>,
    }

    let legacy = LegacyProposal {
        caller: HOME,
        request_id: Uuid::from_u128(11),
        command: Command::Abort {
            id: Uuid::from_u128(22),
        },
        epoch: Some(42),
    };
    let wire = encode(&legacy).unwrap();
    let decoded: Proposal = decode(&wire).unwrap();
    assert_eq!(decoded.caller, HOME);
    assert_eq!(decoded.request_id, Uuid::from_u128(11));
    assert_eq!(
        decoded.command,
        Some(Command::Abort {
            id: Uuid::from_u128(22)
        })
    );
    assert_eq!(decoded.state_command, None);
    assert_eq!(decoded.epoch, Some(42));
}
