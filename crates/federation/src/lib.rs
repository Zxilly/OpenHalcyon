use halcyon_matchmaking::{Command, Error as ApplyError, Pool};
pub use openraft::ServerState;
use openraft::{BasicNode, LogId, StoredMembership};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::BTreeMap, net::SocketAddr, path::PathBuf};
use uuid::Uuid;
mod capacity;
mod membership;
pub use capacity::Capacity;
pub use membership::{MemberChange, Members, PoolAdmin};
mod actions;
mod chat;
mod net;
pub use chat::MatchChat;
mod observation;
pub use observation::{OBSERVER_EXIT_BATCH, ObserverExitCandidate, ObserverReply, ObserverRequest};
mod genesis;
mod rtt;
mod service;
pub mod state;
mod store;
pub use service::Federation;
pub use state::{
    FriendDelta, FriendEntry, FriendRequestEntry, GuildDelta, GuildMemberEntry, GuildRole,
    GuildSnapshot, LedgerPenaltyKind, MatchLedgerSummary, MatchParticipantLedger, PartyDelta,
    PartyMemberEntry, PartyMembershipSnapshot, PartyRole, PenaltyLedgerEntry,
    PlayerFriendsSnapshot, PlayerLedgerSummary, PlayerSessionEntry, PresenceStatus,
    ReplicatedState, StateCommand,
};
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, skip_serializing_if = "Uuid::is_nil")]
    pub pool_id: Uuid,
    pub node_id: Uuid,
    pub listen: SocketAddr,
    pub database: PathBuf,
    pub ca: PathBuf,
    pub cert: PathBuf,
    pub key: PathBuf,
    pub peers: BTreeMap<Uuid, Peer>,
    pub bootstrap: Bootstrap,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Bootstrap {
    Manual(bool),
    Automatic(AutomaticBootstrap),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutomaticBootstrap {
    Auto,
}

impl Bootstrap {
    pub const AUTO: Self = Self::Automatic(AutomaticBootstrap::Auto);
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Peer {
    pub address: String,
    pub cert: PathBuf,
}
impl Config {
    pub fn read(path: &std::path::Path) -> anyhow::Result<Self> {
        let mut cfg: Self = serde_json::from_reader(std::fs::File::open(path)?)?;
        let base = path.parent().unwrap_or(std::path::Path::new("."));
        for dest in [&mut cfg.database, &mut cfg.ca, &mut cfg.cert, &mut cfg.key]
            .into_iter()
            .chain(cfg.peers.values_mut().map(|p| &mut p.cert))
        {
            *dest = base.join(&*dest);
        }
        genesis::resolve(&mut cfg)?;
        Ok(cfg)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Proposal {
    pub caller: Uuid,
    pub request_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Command>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_command: Option<StateCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<i64>,
}

impl Proposal {
    pub fn matchmaking(caller: Uuid, request_id: Uuid, command: Command) -> Self {
        Self {
            caller,
            request_id,
            command: Some(command),
            state_command: None,
            epoch: None,
        }
    }

    pub fn state(caller: Uuid, request_id: Uuid, state_command: StateCommand) -> Self {
        Self {
            caller,
            request_id,
            command: None,
            state_command: Some(state_command),
            epoch: None,
        }
    }
}

type Outcome = Result<(), ApplyError>;
openraft::declare_raft_types!(pub Types: D=Proposal,R=Outcome,NodeId=Uuid);
type Raft = openraft::Raft<Types>;
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Machine {
    applied: Option<LogId<Uuid>>,
    membership: StoredMembership<Uuid, BasicNode>,
    pool: Pool,
    results: BTreeMap<(Uuid, Uuid), (Command, Outcome)>,
    #[serde(default, skip_serializing_if = "ReplicatedState::is_empty")]
    replicated: ReplicatedState,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    state_results: BTreeMap<(Uuid, Uuid), (StateCommand, Outcome)>,
}
fn encode(v: &impl Serialize) -> anyhow::Result<Vec<u8>> {
    let mut b = Vec::new();
    ciborium::into_writer(v, &mut b)?;
    Ok(b)
}
fn decode<T: DeserializeOwned>(b: &[u8]) -> anyhow::Result<T> {
    Ok(ciborium::from_reader(b)?)
}
use std::io::Cursor;

#[cfg(test)]
extern crate self as halcyon_federation;
#[cfg(test)]
#[path = "../tests/support/pool.rs"]
mod test_pool;
#[cfg(test)]
mod tests {
    use super::test_pool::configs;
    use super::*;
    use crate::Federation;
    use halcyon_matchmaking::{Endpoint, Phase, Queue, Ticket, TicketRef};
    use std::{collections::BTreeSet, time::Duration};
    use tokio::time::{sleep, timeout};
    async fn elected(nodes: &[Option<Federation>]) -> usize {
        timeout(Duration::from_secs(20), async {
            loop {
                let views: Vec<_> = nodes
                    .iter()
                    .flatten()
                    .map(|f| f.metrics().current_leader)
                    .collect();
                if let Some(Some(id)) = views.first()
                    && views.iter().all(|v| *v == Some(*id))
                    && let Some(i) = nodes
                        .iter()
                        .position(|f| f.as_ref().is_some_and(|f| f.metrics().id == *id))
                    && nodes[i].as_ref().unwrap().read().await.is_ok()
                {
                    break i;
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("majority elects a leader")
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn voter_can_discover_and_change_committed_membership() {
        let dir = tempfile::tempdir().unwrap();
        let (cfg, listeners) = configs(dir.path());
        let mut nodes = Vec::new();
        for (c, listener) in cfg.iter().zip(listeners) {
            nodes.push(Some(
                Federation::start_prebound(c.clone(), listener)
                    .await
                    .unwrap(),
            ));
        }
        let leader = elected(&nodes).await;
        let caller = (leader + 1) % 3;
        let removed = (leader + 2) % 3;
        let admin = PoolAdmin::new(cfg[caller].clone()).unwrap();
        let members = admin.members().await.unwrap();
        let all = members.configurations[0].clone();
        assert_eq!(all.len(), 3);
        let mut two = all.clone();
        two.remove(&cfg[removed].node_id);
        assert!(
            admin
                .change(&MemberChange {
                    expected: BTreeSet::new(),
                    voters: two.clone()
                })
                .await
                .is_err()
        );
        admin
            .change(&MemberChange {
                expected: all.clone(),
                voters: two.clone(),
            })
            .await
            .unwrap();
        assert_eq!(
            admin.members().await.unwrap().configurations,
            vec![two.clone()]
        );
        let outsider = PoolAdmin::new(cfg[removed].clone()).unwrap();
        assert!(
            outsider
                .change(&MemberChange {
                    expected: two.clone(),
                    voters: all.clone()
                })
                .await
                .is_err()
        );
        admin
            .change(&MemberChange {
                expected: two,
                voters: all.clone(),
            })
            .await
            .unwrap();
        assert_eq!(admin.members().await.unwrap().configurations, vec![all]);
        for node in nodes.into_iter().flatten() {
            node.shutdown().await.unwrap();
        }
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "slow soak; run with cargo nextest run --run-ignored all"]
    async fn three_tls_nodes_failover_restart_and_minority() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, listeners) = configs(tmp.path());
        let mut nodes = Vec::new();
        for (c, listener) in cfg.iter().zip(listeners) {
            nodes.push(Some(
                Federation::start_prebound(c.clone(), listener)
                    .await
                    .unwrap(),
            ));
        }
        let leader = elected(&nodes).await;
        let home = (leader + 1) % 3;
        let host = (leader + 2) % 3;
        let t = Ticket {
            talent_levels: Vec::new(),
            id: Uuid::new_v4(),
            generation: 1,
            home: cfg[home].node_id,
            players: vec![Uuid::new_v4()],
            queue: Queue {
                name: "lane".into(),
                build: 147219,
                rules_digest: "r".into(),
                seats: 1,
            },
            latency_ms: BTreeMap::from([(cfg[host].node_id, 20)]),
            max_latency_ms: 50,
            mmr: halcyon_matchmaking::DEFAULT_MMR,
            queued_at_ms: 0,
        };
        let r = Uuid::new_v4();
        let f = nodes[home].as_ref().unwrap();
        let enqueue = Command::Enqueue(t.clone());
        f.submit(r, enqueue.clone()).await.unwrap().unwrap();
        let key = TicketRef {
            id: t.id,
            generation: 1,
        };
        let room = Uuid::new_v4();
        f.submit(
            Uuid::new_v4(),
            Command::Allocate {
                id: room,
                host: cfg[host].node_id,
                tickets: vec![key],
            },
        )
        .await
        .unwrap()
        .unwrap();
        let deadline = f.read().await.unwrap().allocations()[&room]
            .expires_at
            .unwrap();
        nodes[leader].take().unwrap().shutdown().await.unwrap();
        elected(&nodes).await;
        let f = nodes[home].as_ref().unwrap();
        f.submit(r, enqueue.clone()).await.unwrap().unwrap();
        assert_eq!(
            f.read().await.unwrap().allocations()[&room].expires_at,
            Some(deadline)
        );
        assert_eq!(
            f.submit(r, Command::Cancel(key)).await.unwrap(),
            Err(ApplyError::Conflict)
        );
        f.submit(
            Uuid::new_v4(),
            Command::Accept {
                id: room,
                ticket: key,
            },
        )
        .await
        .unwrap()
        .unwrap();
        nodes[host]
            .as_ref()
            .unwrap()
            .submit(
                Uuid::new_v4(),
                Command::HostReady {
                    id: room,
                    endpoint: Endpoint {
                        host: "localhost".into(),
                        port: 9333,
                    },
                },
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            f.read().await.unwrap().allocations()[&room].phase,
            Phase::Ready
        );
        let primary = elected(&nodes).await;
        nodes[primary].as_ref().unwrap().read_state().await.unwrap();
        nodes[primary].as_ref().unwrap().snapshot_then_purge().await;
        nodes[leader] = Some(Federation::start(cfg[leader].clone()).await.unwrap());
        timeout(Duration::from_secs(10), async {
            while nodes[leader].as_ref().unwrap().metrics().snapshot.is_none() {
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("restarted follower installs remote snapshot");
        elected(&nodes).await;
        let second = elected(&nodes).await;
        nodes[second].take().unwrap().shutdown().await.unwrap();
        elected(&nodes).await;

        let surviving = nodes.iter().flatten().next().unwrap();
        let restored = surviving.read().await.unwrap();
        assert_eq!(restored.allocations()[&room].phase, Phase::Ready);
        assert_eq!(restored.allocations()[&room].expires_at, Some(deadline));
        let next = nodes.iter().position(Option::is_some).unwrap();
        nodes[next].take().unwrap().shutdown().await.unwrap();
        let alone = nodes.iter().flatten().next().unwrap();
        assert!(alone.submit(Uuid::new_v4(), enqueue).await.is_err());
        assert!(alone.read().await.is_err());
        let result: anyhow::Result<()> = alone
            .inspect(|_| panic!("a minority must not expose a working set"))
            .await;
        assert!(result.is_err());
        alone.shutdown().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn three_tls_nodes_replicate_sessions_social_ledgers_and_recover_from_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, listeners) = configs(tmp.path());
        let mut nodes = Vec::new();
        for (c, listener) in cfg.iter().zip(listeners) {
            nodes.push(Some(
                Federation::start_prebound(c.clone(), listener)
                    .await
                    .unwrap(),
            ));
        }
        let leader = elected(&nodes).await;
        let home_a = (leader + 1) % 3;
        let home_b = (leader + 2) % 3;
        let node_a = cfg[home_a].node_id;
        let node_b = cfg[home_b].node_id;

        let player_1 = Uuid::new_v4();
        let player_2 = Uuid::new_v4();
        let account_1 = Uuid::new_v4();
        let party_id = Uuid::new_v4();
        let guild_id = Uuid::new_v4();
        let match_id = Uuid::new_v4();
        let delta_id = Uuid::new_v4();

        nodes[home_b].as_ref().unwrap().attach_session_actions(
            move |_origin, player, kind, payload| {
                (player == player_1 && kind == "ping")
                    .then(|| [b"pong:".as_slice(), payload].concat())
            },
        );

        // Register on node A, then migrate ownership to node B.
        let fed_a = nodes[home_a].as_ref().unwrap();
        let fed_b = nodes[home_b].as_ref().unwrap();
        fed_a
            .upsert_session(
                Uuid::new_v4(),
                PlayerSessionEntry {
                    player_id: player_1,
                    account_id: account_1,
                    session_token: "sess-alpha".into(),
                    handle: "Alpha".into(),
                    owner_node: node_a,
                    status: PresenceStatus::Online,
                    invisible: false,
                    status_message: None,
                    active_room: None,
                    version: 1,
                    updated_at_ms: 1_000,
                },
            )
            .await
            .unwrap()
            .unwrap();
        fed_b
            .upsert_session(
                Uuid::new_v4(),
                PlayerSessionEntry {
                    player_id: player_1,
                    account_id: account_1,
                    session_token: "sess-beta".into(),
                    handle: "Alpha".into(),
                    owner_node: node_b,
                    status: PresenceStatus::InMatch,
                    invisible: false,
                    status_message: Some("Ranked".into()),
                    active_room: Some(match_id),
                    version: 2,
                    updated_at_ms: 2_000,
                },
            )
            .await
            .unwrap()
            .unwrap();

        // Forward session action from node A to owner node B over mTLS.
        let reply = fed_a
            .forward_session_action(player_1, "ping", b"ok")
            .await
            .unwrap();
        assert_eq!(
            reply,
            crate::actions::SessionActionReply::Delivered(b"pong:ok".to_vec())
        );

        // Social state: friends, party, guild + progression delta.
        fed_a
            .upsert_friends_snapshot(
                Uuid::new_v4(),
                PlayerFriendsSnapshot {
                    player_id: player_1,
                    version: 1,
                    friends: BTreeMap::from([(
                        player_2,
                        FriendEntry {
                            friend_id: player_2,
                            handle: "Bravo".into(),
                            favorite: true,
                            since_ms: 900,
                        },
                    )]),
                    pending_requests: BTreeMap::new(),
                    updated_at_ms: 2_100,
                },
            )
            .await
            .unwrap()
            .unwrap();
        fed_a
            .upsert_party_snapshot(
                Uuid::new_v4(),
                PartyMembershipSnapshot {
                    party_id,
                    version: 1,
                    leader_id: player_1,
                    mode: "5v5_pvp_ranked".into(),
                    members: BTreeMap::from([
                        (
                            player_1,
                            PartyMemberEntry {
                                player_id: player_1,
                                role: PartyRole::Leader,
                                side: 0,
                                ready: true,
                            },
                        ),
                        (
                            player_2,
                            PartyMemberEntry {
                                player_id: player_2,
                                role: PartyRole::Member,
                                side: 0,
                                ready: true,
                            },
                        ),
                    ]),
                    invites: BTreeSet::new(),
                    disbanded: false,
                    updated_at_ms: 2_200,
                },
            )
            .await
            .unwrap()
            .unwrap();
        fed_b
            .upsert_guild_snapshot(
                Uuid::new_v4(),
                GuildSnapshot {
                    guild_id,
                    version: 1,
                    name: "Fold Knights".into(),
                    tag: "FK".into(),
                    motto: "Win together".into(),
                    members: BTreeMap::from([(
                        player_1,
                        GuildMemberEntry {
                            player_id: player_1,
                            handle: "Alpha".into(),
                            role: GuildRole::Leader,
                            fame_contributed: 50,
                        },
                    )]),
                    fame: 50,
                    xp: 100,
                    level: 1,
                    season_chest_level: 1,
                    tier: 0,
                    disbanded: false,
                    applied_deltas: BTreeSet::new(),
                    updated_at_ms: 2_300,
                },
            )
            .await
            .unwrap()
            .unwrap();
        // Shut down follower home_a BEFORE final mutations so its log falls behind
        // the purged snapshot boundary and restart must install a remote snapshot.
        nodes[home_a].take().unwrap().shutdown().await.unwrap();
        let primary = elected(&nodes).await;
        let fed_b = nodes[home_b].as_ref().unwrap();
        fed_b
            .apply_guild_delta(
                Uuid::new_v4(),
                guild_id,
                2,
                GuildDelta::RecordProgression {
                    delta_id,
                    contributor_id: Some(player_1),
                    fame_delta: 30,
                    xp_delta: 80,
                    level: Some(2),
                    season_chest_level: Some(2),
                    tier: Some(1),
                },
                2_400,
            )
            .await
            .unwrap()
            .unwrap();

        // Match & MMR/penalty ledger committed while home_a is offline, plus idempotent retry.
        let summary = MatchLedgerSummary {
            match_id,
            queue: "5v5_pvp_ranked".into(),
            host_node: node_b,
            winner_team: Some(0),
            duration_secs: 1200,
            result_digest: "cafebabe".into(),
            settled_at_ms: 3_000,
            participants: BTreeMap::from([(
                player_1,
                MatchParticipantLedger {
                    player_id: player_1,
                    team: 0,
                    won: true,
                    mmr_before: 1200,
                    mmr_after: 1225,
                    mmr_delta: 25,
                    vst_before_milli: 1_400_000,
                    vst_after_milli: 1_430_000,
                    penalty: LedgerPenaltyKind::None,
                    penalty_delta: 0,
                    karma_delta: 1,
                },
            )]),
        };
        fed_b
            .commit_match_ledger(Uuid::new_v4(), summary.clone())
            .await
            .unwrap()
            .unwrap();
        nodes[primary]
            .as_ref()
            .unwrap()
            .commit_match_ledger(Uuid::new_v4(), summary.clone())
            .await
            .unwrap()
            .unwrap();

        nodes[primary].as_ref().unwrap().read_state().await.unwrap();
        nodes[primary].as_ref().unwrap().snapshot_then_purge().await;
        nodes[home_a] = Some(Federation::start(cfg[home_a].clone()).await.unwrap());
        timeout(Duration::from_secs(10), async {
            while nodes[home_a].as_ref().unwrap().metrics().snapshot.is_none() {
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("restarted follower installs snapshot");
        elected(&nodes).await;

        // Verify follower reads restored state across the surviving cluster.
        let restored = nodes[home_a].as_ref().unwrap();
        assert_eq!(
            restored
                .session_by_token("sess-beta")
                .await
                .unwrap()
                .unwrap()
                .owner_node,
            node_b
        );
        assert!(
            restored
                .session_by_token("sess-alpha")
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            restored
                .player_party(player_2)
                .await
                .unwrap()
                .unwrap()
                .party_id,
            party_id
        );
        let guild = restored.player_guild(player_1).await.unwrap().unwrap();
        assert_eq!(guild.fame, 80);
        assert_eq!(guild.level, 2);
        assert_eq!(
            restored.match_ledger(match_id).await.unwrap(),
            Some(summary)
        );
        let player_ledger = restored.player_ledger(player_1).await.unwrap().unwrap();
        assert_eq!(player_ledger.matches_completed, 1);
        assert_eq!(player_ledger.mmr_by_queue["5v5_pvp_ranked"], 1225);

        for node in nodes.into_iter().flatten() {
            node.shutdown().await.unwrap();
        }
    }
}
