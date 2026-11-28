use halcyon_game::Rooms;
use halcyon_protocol::{
    ACK_FRAME, BuyItemBody, DraftRosterBody, EndMatchBody, EndMatchReason, HeroSpawnBody,
    ImpactBody, MatchCipher, MatchSettingsBody, Message, MovePointRequestBody, Opcode,
    PlayTargetAbilityBody, PlayerInfoBody, ReplayManifest, ReplayReader, RequestPointAbilityBody,
    RequestTargetAbilityBody, async_frame::FrameReader,
};
use halcyon_protocol::{Fields, hello_with_port};
use halcyon_types::{MatchHost, Reservation};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::path::Path;
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::io::AsyncReadExt;
use tokio::{
    io::AsyncWriteExt,
    net::TcpStream,
    time::{Instant, timeout},
};
use uuid::Uuid;

#[path = "six_seat_support/policy_operator.rs"]
mod policy_operator;

const PLAYERS: usize = 6;
const MODE: &str = "blitz_pvp_pure";
const TEAMS: [u8; PLAYERS] = [0, 1, 0, 1, 0, 1];

struct Client {
    socket: TcpStream,
    reader: FrameReader,
    received: Vec<Message>,
    inputs: Vec<Message>,
    trace: Trace,
}

struct Trace {
    output: PathBuf,
    stream: String,
    origin: Instant,
    received_ms: Vec<u64>,
    sent: Vec<Sent>,
}

#[derive(Serialize)]
struct Sent {
    capture_ms: u64,
    scheduled_ms: Option<u64>,
    opcode: u16,
    body_hex: String,
}

impl Trace {
    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let stem = self.trace.output.join(&self.trace.stream);
        // These are evidence for an interrupted run. A complete receipt is written only
        // after every participant has passed all terminal checks.
        let result = (|| -> std::io::Result<()> {
            write_message_rows(&stem.with_extension("down.tsv"), &self.received)?;
            std::fs::write(
                stem.with_extension("down-ms.json"),
                serde_json::to_vec(&self.trace.received_ms)?,
            )?;
            std::fs::write(
                stem.with_extension("up.json"),
                serde_json::to_vec_pretty(&self.trace.sent)?,
            )
        })();
        if let Err(error) = result {
            eprintln!("failed to preserve {}: {error}", self.trace.stream);
        }
    }
}

impl Client {
    async fn connect(address: &str, player: Uuid, cipher: &MatchCipher, trace: Trace) -> Self {
        let (host, port) = address
            .rsplit_once(':')
            .expect("match address needs a port");
        let port = port.parse::<u16>().expect("invalid match port");
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        assert!(!host.is_empty() && port > 0, "invalid match address");
        let socket = timeout(Duration::from_secs(10), TcpStream::connect((host, port)))
            .await
            .expect("match address connect timed out")
            .unwrap();
        let mut client = Self {
            socket,
            reader: FrameReader::new(),
            received: Vec::new(),
            inputs: Vec::new(),
            trace,
        };
        client
            .socket
            .write_all(&hello_with_port(host, port).unwrap())
            .await
            .unwrap();
        let mut ack = [0; 5];
        timeout(Duration::from_secs(10), client.socket.read_exact(&mut ack))
            .await
            .expect("socket handshake timed out")
            .unwrap();
        assert_eq!(ack, ACK_FRAME);
        client
            .send(
                cipher,
                Message::known(Opcode::RegisterPlayerUuid, player.to_string().as_bytes()),
            )
            .await;
        client
    }

    async fn send(&mut self, cipher: &MatchCipher, message: Message) {
        self.send_scheduled(cipher, message, None).await;
    }

    async fn send_scheduled(
        &mut self,
        cipher: &MatchCipher,
        message: Message,
        scheduled_ms: Option<u64>,
    ) {
        self.socket
            .write_all(&cipher.encode(&message).unwrap())
            .await
            .unwrap();
        let body_hex = message.body.iter().fold(String::new(), |mut text, byte| {
            write!(&mut text, "{byte:02x}").unwrap();
            text
        });
        self.trace.sent.push(Sent {
            capture_ms: self.trace.elapsed_ms(),
            scheduled_ms,
            opcode: message.opcode,
            body_hex,
        });
    }

    async fn play(&mut self, cipher: &MatchCipher, scheduled_ms: u64, message: Message) {
        self.send_scheduled(cipher, message.clone(), Some(scheduled_ms))
            .await;
        self.inputs.push(message);
    }

    async fn read(&mut self, cipher: &MatchCipher) -> Message {
        let message = cipher
            .decode(&self.reader.required(&mut self.socket).await.unwrap())
            .unwrap();
        self.trace.received_ms.push(self.trace.elapsed_ms());
        message
    }

    async fn wait_for(&mut self, cipher: &MatchCipher, predicate: impl Fn(&Message) -> bool) {
        timeout(Duration::from_secs(23), async {
            loop {
                let message = self.read(cipher).await;
                let stop = predicate(&message);
                self.received.push(message);
                if stop {
                    break;
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "{} expected wire event absent, last message {:?}",
                self.trace.stream,
                self.received.last().map(|m| m.known_opcode())
            )
        });
    }

    async fn first_wave(&mut self, cipher: &MatchCipher) -> u64 {
        let is_tank = |message: &Message| {
            message.is(Opcode::EntitySpawn)
                && halcyon_protocol::EntitySpawnBody::read_padded(&message.body).is_ok_and(
                    |(spawn, _)| {
                        spawn.template
                            == u32::from(halcyon_data::EntityTemplate::TankMinion.as_raw())
                    },
                )
        };
        if let Some(index) = self.received.iter().position(is_tank) {
            return self.trace.received_ms[index];
        }
        self.wait_for(cipher, is_tank).await;
        *self.trace.received_ms.last().unwrap()
    }

    async fn observe_loading(&mut self, cipher: &MatchCipher, budget: Duration) -> bool {
        timeout(budget, async {
            loop {
                let Some(payload) = self.reader.next(&mut self.socket).await.unwrap() else {
                    return false;
                };
                let message = cipher.decode(&payload).unwrap();
                let loading = message.is(Opcode::DraftTransitionToLoading);
                self.trace.received_ms.push(self.trace.elapsed_ms());
                self.received.push(message);
                if loading {
                    return true;
                }
            }
        })
        .await
        .unwrap_or(false)
    }

    async fn confirm_owner(&mut self, cipher: &MatchCipher, actor: u32) {
        let mut owner = [0u8; 6];
        owner[..4].copy_from_slice(&actor.to_be_bytes());
        owner[4] = 1;
        self.send(cipher, Message::known(Opcode::ConfirmSceneOwner, owner))
            .await;
    }

    async fn wait_for_opcode(&mut self, cipher: &MatchCipher, opcode: Opcode) {
        self.wait_for(cipher, |m| m.is(opcode)).await;
    }
}

#[derive(Deserialize)]
struct ReferenceRoster {
    plan_sha256: String,
    seats: [ReferenceSeat; PLAYERS],
}

#[derive(Deserialize)]
struct ReferenceSeat {
    actor: u32,
    plan_seat: usize,
    team: u8,
}

impl ReferenceRoster {
    fn load(path: &Path, plan: &Plan, plan_sha256: &str) -> Self {
        let mut reference: Self =
            serde_json::from_slice(&std::fs::read(path).expect("read reference receipt"))
                .expect("decode six-seat reference receipt");
        assert_eq!(reference.plan_sha256, plan_sha256, "reference plan differs");
        reference.seats.sort_by_key(|s| s.actor);
        let mut seen = [false; PLAYERS];
        for (rank, seat) in reference.seats.iter().enumerate() {
            assert!(rank == 0 || reference.seats[rank - 1].actor != seat.actor);
            assert!(seat.plan_seat < PLAYERS && !seen[seat.plan_seat]);
            seen[seat.plan_seat] = true;
            assert!(
                seat.team < 2
                    && plan.seats[seat.plan_seat]
                        .team
                        .is_none_or(|team| team == seat.team),
                "reference seat has the wrong team"
            );
        }
        assert_eq!(
            reference.seats.iter().filter(|s| s.team == 0).count(),
            PLAYERS / 2,
            "reference must have three seats per team"
        );
        reference
    }
}

#[derive(Serialize)]
struct SeatReceipt {
    seat: usize,
    plan_seat: usize,
    team: u8,
    actor: u32,
    start: [f32; 2],
    destination: [f32; 2],
    wire: String,
    control_wire: String,
    inputs: String,
    game_down_ms: String,
    game_up: String,
}

#[derive(Serialize)]
struct Receipt {
    version: u8,
    room: Uuid,
    mode: &'static str,
    finish_reason: &'static str,
    finish_tick: Option<u64>,
    winner_wire_team: u8,
    winner: u8,
    start_marker: &'static str,
    plan_sha256: String,
    capture_origin_utc: String,
    action_origin_capture_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_wave_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_delay_ms: Option<u64>,
    host_replay: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_projectiles: Option<&'static str>,
    /// Roster plan given to `--ai-plan-out`; `plan_sha256` is then the emitted plan's hash.
    #[serde(skip_serializing_if = "Option::is_none")]
    roster_plan_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ai_plan: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ai_journal: Option<&'static str>,
    /// Per-seat outcomes recorded instead of asserted when the plan is recorded.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    recorded_outcomes: Vec<RecordedOutcome>,
    seats: Vec<SeatReceipt>,
}

/// Replay outcome of one seat's recorded sends.
#[derive(Default, Serialize)]
struct RecordedOutcome {
    seat: usize,
    /// Attack and unit-targeted cast sends in this seat's plan.
    targeted_actions: usize,
    /// Sends with a matching release before this seat's next gameplay input.
    witnessed_release: usize,
    /// Sends with a matching source/target damage event in the same observation window.
    witnessed_damage: usize,
    first_move_acknowledged: Option<bool>,
    moved: bool,
}

#[derive(Serialize)]
struct Progress<'a> {
    room: Uuid,
    stage: &'a str,
    plan_sha256: &'a str,
}

fn progress(output: &Path, room: Uuid, stage: &str, plan_sha256: &str) {
    let body = Progress {
        room,
        stage,
        plan_sha256,
    };
    std::fs::write(
        output.join("progress.json"),
        serde_json::to_vec_pretty(&body).unwrap(),
    )
    .expect("write capture progress");
}

fn write_messages(path: &Path, messages: &[Message]) {
    write_message_rows(path, messages).unwrap();
}

fn write_message_rows(path: &Path, messages: &[Message]) -> std::io::Result<()> {
    let mut rows = String::from("sequence\topcode\tbody_hex\n");
    for (sequence, message) in messages.iter().enumerate() {
        write!(rows, "{sequence}\t{}\t", message.opcode).unwrap();
        for byte in &message.body {
            write!(rows, "{byte:02x}").unwrap();
        }
        rows.push('\n');
    }
    std::fs::write(path, rows)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MatchDescriptor {
    version: u8,
    mode: String,
    match_id: Uuid,
    address: String,
    seats: [SeatIdentity; PLAYERS],
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeatIdentity {
    player_id: Uuid,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    seats: [SeatPlan; PLAYERS],
    /// Present when the plan records policy sends rather than a hand-written script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recorded: Option<RecordedPlan>,
}
/// Provenance of a plan emitted by `--ai-plan-out`.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RecordedPlan {
    version: u8,
    source: RecordedSource,
    /// SHA-256 of the roster plan that fixed the heroes and teams.
    roster_plan_sha256: String,
    /// Native room whose accepted-for-send gameplay this plan records.
    reference_room: Uuid,
    timing_origin: TimingOrigin,
    evaluation_interval_ms: u64,
    /// Policy journal written next to the reference receipt.
    journal: String,
}
#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum RecordedSource {
    /// `halcyon_sim::World::evaluate_hero_policy` on an observation-fed team mirror.
    BuiltInHeroPolicy,
}
#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum TimingOrigin {
    /// `at_ms` counts from the receipt's `action_origin_capture_ms` to the socket write.
    ActionOrigin,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SeatPlan {
    hero: String,
    team: Option<u8>,
    actions: Vec<ScheduledAction>,
}
#[derive(Clone, Deserialize, Serialize)]
struct ScheduledAction {
    at_ms: u64,
    #[serde(flatten)]
    action: Action,
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Action {
    Move {
        x: f32,
        z: f32,
    },
    Buy {
        item: u32,
    },
    Attack {
        target_seat: usize,
    },
    Learn {
        selector: u8,
    },
    CastTarget {
        selector: u8,
        target_seat: usize,
    },
    /// `0x0412 RequestPointAbility` at `[x, 0, z]` for a point-accepting selector.
    CastPoint {
        selector: u8,
        x: f32,
        z: f32,
    },
    /// `0x0412 RequestPointAbility` at the caster's position for a self-only selector.
    CastSelf {
        selector: u8,
        x: f32,
        z: f32,
    },
    Surrender,
}

fn action_message(action: Action, owner: u32, actors: &[u32; PLAYERS]) -> Message {
    match action {
        Action::Move { x, z } => MovePointRequestBody { x, y: z }.encode(),
        Action::Buy { item } => BuyItemBody { actor: owner, item }.encode(),
        Action::Attack { target_seat } => {
            let mut body = actors[target_seat].to_be_bytes().to_vec();
            body.push(0);
            Message::known(Opcode::RequestModifyBasicAttackTarget, body)
        }
        Action::Learn { selector } => Message::known(Opcode::RequestUpgradeAbility, [selector]),
        Action::CastTarget {
            selector,
            target_seat,
        } => RequestTargetAbilityBody {
            target: actors[target_seat],
            selector,
        }
        .encode(),
        Action::CastPoint { selector, x, z } | Action::CastSelf { selector, x, z } => {
            RequestPointAbilityBody {
                coordinates: [x, 0.0, z],
                selector,
            }
            .encode()
        }
        Action::Surrender => Message::aral_surrender_request(),
    }
}

/// Upper bound for a hand-written action time.
const SCRIPTED_LIMIT_MS: u64 = 300_000;
/// Upper bound for a recorded send time: the per-seat gameplay observation window.
const RECORDED_LIMIT_MS: u64 = 360_000;

/// Checks a plan before any socket opens and returns each seat's hero template.
///
/// A roster plan (for `--ai-plan-out`) fixes heroes and teams only. Scripted and
/// recorded plans need ordered actions. A policy may leave an individual seat idle.
fn validate_plan(plan: &Plan, data: &halcyon_data::GameData, roster_only: bool) -> [u16; PLAYERS] {
    let limit_ms = if let Some(recorded) = &plan.recorded {
        assert!(
            recorded.version == 1 && !roster_only,
            "unsupported recorded plan"
        );
        RECORDED_LIMIT_MS
    } else {
        SCRIPTED_LIMIT_MS
    };
    plan.seats.each_ref().map(|seat| {
        if roster_only {
            assert!(
                seat.actions.is_empty(),
                "--ai-plan-out expects a roster plan without actions"
            );
        } else if plan.recorded.is_none() {
            assert!(!seat.actions.is_empty());
        }
        let mut last = 0;
        for action in &seat.actions {
            assert!(action.at_ms >= last && action.at_ms < limit_ms);
            last = action.at_ms;
            match action.action {
                Action::Move { x, z }
                | Action::CastPoint { x, z, .. }
                | Action::CastSelf { x, z, .. } => assert!(x.is_finite() && z.is_finite()),
                Action::Buy { item } => assert!(
                    halcyon_sim::BasicItem::from_template(item).is_some(),
                    "unknown shop item {item}"
                ),
                Action::Attack { target_seat } | Action::CastTarget { target_seat, .. } => {
                    assert!(target_seat < PLAYERS)
                }
                Action::Learn { .. } | Action::Surrender => {}
            }
        }
        data.type_id(&seat.hero)
            .unwrap_or_else(|| panic!("unknown hero {}", seat.hero))
    })
}

fn own_spawn(client: &Client, player: Uuid, template: u16) -> HeroSpawnBody {
    let id = player.to_string();
    let actor = client
        .received
        .iter()
        .filter(|m| m.is(Opcode::PlayerInfo))
        .filter_map(|m| PlayerInfoBody::read_summary_prefix(&m.body).ok())
        .find(|info| info.player_uuid.trimmed_bytes() == id.as_bytes())
        .expect("player identity missing from game roster")
        .actor_id;
    let hero = client
        .received
        .iter()
        .filter(|m| m.is(Opcode::HeroSpawn))
        .filter_map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).ok())
        .find(|hero| hero.actor == actor)
        .expect("own hero missing from game opening");
    assert_eq!(
        hero.template,
        u32::from(template),
        "draft selected a different hero"
    );
    hero
}

async fn stream(
    mut client: Client,
    room: Uuid,
    start: Instant,
    actions: Vec<ScheduledAction>,
    owner: u32,
    actors: [u32; PLAYERS],
    recorded_plan: bool,
) -> Client {
    let cipher = MatchCipher::new(&room.to_string());
    let mut actions = actions.into_iter().peekable();
    timeout(Duration::from_secs(360), async {
        loop {
            let due = actions.peek().map_or(start + Duration::from_secs(360), |a| start + Duration::from_millis(a.at_ms));
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(due), if actions.peek().is_some() => {
                    let action = actions.next().unwrap();
                    client.play(&cipher, action.at_ms, action_message(action.action, owner, &actors)).await;
                }
                message = client.read(&cipher) => {
                    let ended = message.is(Opcode::EndMatch);
                    client.received.push(message);
                    if ended {
                        assert!(recorded_plan || actions.peek().is_none(), "match ended before scheduled inputs completed");
                        break;
                    }
                }
            }
        }
    }).await.expect("match did not end within QA observation window");
    client
}

/// Whether `messages` hold a release, and a damaging impact, from `source` to `target`.
fn attack_or_cast_witnessed(
    messages: &[Message],
    source: u32,
    target: u32,
    selector: Option<u8>,
) -> (bool, bool) {
    let released = messages.iter().any(|m| {
        m.is(Opcode::PlayTargetAbility)
            && PlayTargetAbilityBody::read_padded_zero(&m.body).is_ok_and(|play| {
                play.actor == source
                    && play.target == target
                    && selector.map_or_else(
                        || halcyon_data::is_valid_hero_basic_selector(play.selector),
                        |expected| play.selector == expected,
                    )
            })
    });
    let damaged = messages.iter().any(|m| {
        m.is(Opcode::HealthImpact)
            && ImpactBody::read_body(&m.body)
                .is_ok_and(|hp| hp.source == source && hp.target == target && hp.operand < 0.0)
    });
    (released, damaged)
}

fn assert_attack_or_cast(messages: &[Message], source: u32, target: u32, selector: Option<u8>) {
    let (released, damaged) = attack_or_cast_witnessed(messages, source, target, selector);
    assert!(
        released,
        "no authoritative release from actor {source} to {target} for {selector:?}"
    );
    assert!(
        damaged,
        "no authoritative damaging impact from actor {source} to {target}"
    );
}

async fn finalized_host_replay(
    output: &Path,
    room: Uuid,
    terminal: &EndMatchBody,
) -> (String, u64) {
    let room_dir = output.join("host-replay").join(room.to_string());
    let (manifest, segment) = timeout(Duration::from_secs(15), async {
        loop {
            let mut segments = tokio::fs::read_dir(&room_dir)
                .await
                .expect("missing host replay room");
            let mut candidate = None;
            while let Some(entry) = segments.next_entry().await.unwrap() {
                if entry.file_type().await.unwrap().is_dir()
                    && entry.file_name().to_string_lossy().starts_with("seat-0-")
                {
                    assert!(
                        candidate.replace(entry.path()).is_none(),
                        "multiple replay generations"
                    );
                }
            }
            if let Some(segment) = candidate
                && let Ok(bytes) = tokio::fs::read(segment.join("replay_manifest.json")).await
                && let Ok(manifest) = serde_json::from_slice::<ReplayManifest>(&bytes)
                && manifest.duration_ticks > 0
                && let Some((chunk, earlier)) = manifest.chunks.split_last()
                && earlier.iter().all(|entry| entry.complete)
                && !chunk.file_name.contains(['/', '\\'])
                && let Ok(bytes) = tokio::fs::read(segment.join(&chunk.file_name)).await
                && u64::try_from(bytes.len()).is_ok_and(|size| size == chunk.bytes)
                && replay_matches_terminal(&bytes, terminal)
            {
                break (manifest, segment);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("host VGR did not finalize after all six clients received settlement");
    assert_eq!(manifest.match_id, room.to_string());
    let name = format!(
        "host-replay/{room}/{}/replay_manifest.json",
        segment.file_name().unwrap().to_string_lossy()
    );
    (name, manifest.chunks.last().unwrap().last_tick)
}

fn replay_matches_terminal(bytes: &[u8], terminal: &EndMatchBody) -> bool {
    let mut reader = ReplayReader::new(bytes);
    let mut seen = None;
    loop {
        match reader.next_record() {
            Ok(Some(record)) if record.message.is(Opcode::EndMatch) => {
                if seen.is_some() {
                    return false;
                }
                seen = EndMatchBody::read_exact_or_padded(&record.message.body).ok();
            }
            Ok(Some(_)) => {}
            Ok(None) => return seen.as_ref() == Some(terminal),
            Err(_) => return false,
        }
    }
}

/// Journal written next to a policy capture's receipt.
const POLICY_JOURNAL: &str = "ai-journal.jsonl";

/// What one seat's operator sent, and every evaluation behind it.
#[derive(Default)]
struct SeatCapture {
    actions: Vec<ScheduledAction>,
    journal: Vec<JournalRecord>,
}

/// One policy evaluation for one seat.
///
/// `evaluation.own`, the stale seat lists and `evaluation.unsupported` describe
/// observed input; `evaluation.decision` and `mirror_tick` are inferred state.
#[derive(Serialize)]
struct JournalRecord {
    seat: usize,
    /// Capture clock (see the receipt's `capture_origin_utc`) at the evaluation.
    capture_ms: u64,
    /// What the mirror clock counts from.
    clock: MirrorClock,
    evaluation: policy_operator::Evaluation,
    intentions: Vec<IntentionRecord>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum MirrorClock {
    /// This seat's observed `StartMatch` frame.
    StartMatch,
    /// The receipt's action origin; no `StartMatch` frame was observed.
    ActionOrigin,
}

#[derive(Serialize)]
struct IntentionRecord {
    source: policy_operator::IntentionSource,
    command: halcyon_sim::Command,
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<Action>,
    #[serde(flatten)]
    disposition: Disposition,
}

#[derive(Serialize)]
#[serde(tag = "disposition", rename_all = "snake_case")]
enum Disposition {
    /// Written to the socket; `plan_index` indexes this seat's emitted actions.
    Sent {
        plan_index: usize,
        at_ms: u64,
    },
    Withheld {
        reason: policy_operator::Withheld,
    },
}

/// Plays one seat with the built-in hero policy until the match ends.
async fn operate(
    mut client: Client,
    room: Uuid,
    start: Instant,
    seat: usize,
    actors: [u32; PLAYERS],
    mut mirror: policy_operator::SeatMirror,
) -> (Client, SeatCapture) {
    use policy_operator::{EVALUATION_INTERVAL_MS, IntentionSource, RepeatGuard, Withheld};
    let cipher = MatchCipher::new(&room.to_string());
    {
        for (message, &ms) in client.received.iter().zip(&client.trace.received_ms) {
            mirror.observe(seat, message, ms);
        }
    }
    let action_origin_ms = u64::try_from(
        start
            .saturating_duration_since(client.trace.origin)
            .as_millis(),
    )
    .unwrap();
    let (clock, clock_origin_ms) = client
        .received
        .iter()
        .position(|m| m.is(Opcode::StartMatch))
        .map_or((MirrorClock::ActionOrigin, action_origin_ms), |index| {
            (MirrorClock::StartMatch, client.trace.received_ms[index])
        });
    let mut guard = RepeatGuard::default();
    let mut capture = SeatCapture::default();
    let mut next = Instant::now();
    timeout(Duration::from_secs(360), async {
        loop {
            tokio::select! {
                biased;
                () = tokio::time::sleep_until(next) => {
                    next += Duration::from_millis(EVALUATION_INTERVAL_MS);
                    let capture_ms = client.trace.elapsed_ms();
                    let (evaluation, encoded) = {

                        let match_ms = capture_ms.saturating_sub(clock_origin_ms);
                        let evaluation = mirror.evaluate(seat, match_ms, capture_ms);
                        let encoded: Vec<_> = evaluation
                            .decision
                            .iter()
                            .flat_map(|d| {
                                [
                                    (IntentionSource::Purchase, d.purchase.map(halcyon_sim::Command::Buy)),
                                    (IntentionSource::Learn, d.learn.map(halcyon_sim::Command::Learn)),
                                    (IntentionSource::ActiveItem, d.active_item),
                                    (IntentionSource::Order, Some(d.order)),
                                ]
                            })
                            .filter_map(|(source, command)| {
                                command.map(|command| (source, command, mirror.encode(seat, command)))
                            })
                            .collect();
                        (evaluation, encoded)
                    };
                    let mut intentions = Vec::new();
                    for (source, command, result) in encoded {
                        let disposition = match result {
                            Err(reason) => Disposition::Withheld { reason },
                            Ok(_) if !evaluation.own.alive => Disposition::Withheld {
                                reason: Withheld::OwnHeroDead,
                            },
                            Ok(action) if guard.admit(action, client.trace.elapsed_ms()) => {
                                let at_ms = u64::try_from(start.elapsed().as_millis()).unwrap();
                                let message = action_message(action, actors[seat], &actors);
                                client.play(&cipher, at_ms, message).await;
                                capture.actions.push(ScheduledAction { at_ms, action });
                                Disposition::Sent {
                                    plan_index: capture.actions.len() - 1,
                                    at_ms,
                                }
                            }
                            Ok(_) => Disposition::Withheld { reason: Withheld::Repeat },
                        };
                        intentions.push(IntentionRecord {
                            source,
                            command,
                            action: result.ok(),
                            disposition,
                        });
                    }
                    capture.journal.push(JournalRecord {
                        seat,
                        capture_ms,
                        clock,
                        evaluation,
                        intentions,
                    });
                }
                message = client.read(&cipher) => {
                    let ms = client.trace.received_ms.last().copied().unwrap_or_default();
                    mirror.observe(seat, &message, ms);
                    let ended = message.is(Opcode::EndMatch);
                    client.received.push(message);
                    if ended {
                        break;
                    }
                }
            }
        }
    })
    .await
    .expect("match did not end within the policy observation window");
    (client, capture)
}

/// Writes the journal and the recorded plan, re-reads the plan through the
/// replay parser and validator, and returns the SHA-256 of the bytes on disk.
fn emit_policy_plan(
    path: &Path,
    output: &Path,
    plan: &mut Plan,
    captures: Vec<SeatCapture>,
    room: Uuid,
    roster_plan_sha256: String,
    data: &halcyon_data::GameData,
) -> String {
    let mut journal = Vec::new();
    for (seat_plan, capture) in plan.seats.iter_mut().zip(captures) {
        seat_plan.actions = capture.actions;
        journal.extend(capture.journal);
    }
    journal.sort_by_key(|record| (record.capture_ms, record.seat));
    let mut lines = Vec::new();
    for record in &journal {
        serde_json::to_writer(&mut lines, record).unwrap();
        lines.push(b'\n');
    }
    std::fs::write(output.join(POLICY_JOURNAL), lines).expect("write policy journal");
    plan.recorded = Some(RecordedPlan {
        version: 1,
        source: RecordedSource::BuiltInHeroPolicy,
        roster_plan_sha256,
        reference_room: room,
        timing_origin: TimingOrigin::ActionOrigin,
        evaluation_interval_ms: policy_operator::EVALUATION_INTERVAL_MS,
        journal: POLICY_JOURNAL.into(),
    });
    let partial = path.with_extension("json.partial");
    std::fs::write(&partial, serde_json::to_vec_pretty(plan).unwrap())
        .expect("write recorded plan");
    std::fs::rename(&partial, path).expect("publish recorded plan");
    let bytes = std::fs::read(path).expect("re-read recorded plan");
    let reread: Plan =
        serde_json::from_slice(&bytes).expect("recorded plan parses as a replay plan");
    validate_plan(&reread, data, false);
    format!("{:x}", Sha256::digest(&bytes))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Transport {
    NativeControl,
    OpenHalcyonDual,
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args_os().skip(1);
    let mut descriptor = None;
    let mut plan = None;
    let mut output = None;
    let mut self_host = false;
    let mut self_host_match_id = None;
    let mut reference_roster_path = None;
    let mut first_wave_at_ms: Option<u64> = None;
    let mut input_delay_ms: Option<u64> = None;
    let mut resume_draft = false;
    let mut transport = None;
    let mut ai_plan_out: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--self-host") if !self_host => self_host = true,
            Some("--self-host-match-id") if self_host_match_id.is_none() => {
                self_host_match_id = Some(
                    args.next()
                        .as_deref()
                        .and_then(|id| id.to_str())
                        .and_then(|id| Uuid::parse_str(id).ok())
                        .expect("--self-host-match-id expects a UUID"),
                );
            }
            Some("--reference-roster") if reference_roster_path.is_none() => {
                reference_roster_path = Some(PathBuf::from(
                    args.next().expect("--reference-roster receipt path"),
                ));
            }
            Some("--first-wave-at-ms") if first_wave_at_ms.is_none() => {
                first_wave_at_ms = Some(
                    args.next()
                        .as_deref()
                        .and_then(|v| v.to_str())
                        .and_then(|v| v.parse().ok())
                        .expect("--first-wave-at-ms expects a nonnegative script time"),
                );
            }
            Some("--input-delay-ms") if input_delay_ms.is_none() => {
                input_delay_ms = Some(
                    args.next()
                        .as_deref()
                        .and_then(|s| s.to_str())
                        .and_then(|s| s.parse().ok())
                        .expect("--input-delay-ms expects milliseconds"),
                );
            }
            Some("--resume-draft") if !resume_draft => resume_draft = true,
            Some("--ai-plan-out") if ai_plan_out.is_none() => {
                ai_plan_out = Some(PathBuf::from(args.next().expect("--ai-plan-out plan path")));
            }
            Some("--transport") if transport.is_none() => {
                transport = Some(match args.next().as_deref().and_then(|a| a.to_str()) {
                    Some("native-control") => Transport::NativeControl,
                    Some("openhalcyon-dual") => Transport::OpenHalcyonDual,
                    _ => panic!("--transport expects native-control or openhalcyon-dual"),
                });
            }
            Some("--match") if descriptor.is_none() => {
                descriptor = Some(PathBuf::from(args.next().expect("--match path")))
            }
            Some("--plan") if plan.is_none() => {
                plan = Some(PathBuf::from(args.next().expect("--plan path")))
            }
            Some("--output") if output.is_none() => {
                output = Some(PathBuf::from(args.next().expect("--output path")))
            }
            _ => panic!(
                "usage: six_seat_client (--self-host [--self-host-match-id UUID] [--reference-roster RECEIPT] [--first-wave-at-ms MS] [--input-delay-ms MS] | --match FILE) [--ai-plan-out NEW_PLAN] --plan FILE --output NEW_DIR"
            ),
        }
    }
    assert_ne!(
        self_host,
        descriptor.is_some(),
        "choose exactly one of --self-host or --match"
    );
    assert!(
        self_host_match_id.is_none() || self_host,
        "--self-host-match-id requires --self-host"
    );
    let transport = transport.unwrap_or(if self_host {
        Transport::OpenHalcyonDual
    } else {
        Transport::NativeControl
    });
    assert!(
        !resume_draft || (!self_host && transport == Transport::NativeControl),
        "--resume-draft expects an existing native control match"
    );
    let output = output.expect("--output NEW_DIR");
    let plan_bytes = std::fs::read(plan.expect("--plan FILE")).unwrap();
    let mut plan_sha256 = format!("{:x}", Sha256::digest(&plan_bytes));
    let mut plan: Plan = serde_json::from_slice(&plan_bytes).unwrap();
    let roster_plan_sha256 = ai_plan_out.as_ref().map(|_| plan_sha256.clone());
    if let Some(path) = &ai_plan_out {
        assert!(
            reference_roster_path.is_none()
                && first_wave_at_ms.is_none()
                && input_delay_ms.is_none()
                && !resume_draft,
            "--ai-plan-out records a new reference; replay its plan with --reference-roster"
        );
        assert!(
            plan.recorded.is_none(),
            "--ai-plan-out expects a roster plan, not a recorded plan"
        );
        assert!(!path.exists(), "--ai-plan-out must name a new file");
    }
    let recorded_plan = plan.recorded.is_some() || ai_plan_out.is_some();
    assert!(
        plan.seats.iter().all(|seat| seat.team.is_none())
            || [0, 1].into_iter().all(|team| {
                plan.seats
                    .iter()
                    .filter(|seat| seat.team == Some(team))
                    .count()
                    == 3
            }),
        "set three planned seats per team, or omit all team assignments"
    );
    assert!(
        reference_roster_path.is_none() || self_host,
        "--reference-roster requires --self-host"
    );
    let reference_roster = reference_roster_path
        .as_deref()
        .map(|path| ReferenceRoster::load(path, &plan, &plan_sha256));
    let data = halcyon_data::GameData::builtin();
    let templates = validate_plan(&plan, data, ai_plan_out.is_some());
    if let Some(delay) = input_delay_ms {
        let limit = if recorded_plan {
            RECORDED_LIMIT_MS
        } else {
            SCRIPTED_LIMIT_MS
        };
        assert!(
            self_host
                && plan
                    .seats
                    .iter()
                    .flat_map(|s| &s.actions)
                    .all(|a| a.at_ms.checked_add(delay).is_some_and(|ms| ms < limit)),
            "delayed self-hosted inputs must fit in the match"
        );
    }
    if let Some(reference) = first_wave_at_ms {
        assert!(
            self_host
                && plan
                    .seats
                    .iter()
                    .all(|seat| seat.actions.first().is_none_or(|a| a.at_ms > reference)),
            "first-wave alignment requires a self-hosted plan whose actions follow the reference birth"
        );
    }
    std::fs::create_dir(&output).expect("create fresh output directory");
    let capture_origin = Instant::now();
    let capture_origin_utc = chrono::Utc::now().to_rfc3339();
    let trace = |index, channel| Trace {
        output: output.clone(),
        stream: format!("seat-{index}-{channel}"),
        origin: capture_origin,
        received_ms: Vec::new(),
        sent: Vec::new(),
    };
    let rooms = self_host.then(|| {
        let rooms = Rooms::new(
            "127.0.0.1".parse().unwrap(),
            "127.0.0.1".into(),
            1,
            Some(Arc::clone(data)),
        );
        rooms
            .set_replay_directory(&output.join("host-replay"))
            .unwrap();
        rooms
    });
    let matched: MatchDescriptor = if let Some(rooms) = &rooms {
        let match_id = self_host_match_id.unwrap_or_else(Uuid::new_v4);
        let seats = std::array::from_fn(|_| SeatIdentity {
            player_id: Uuid::new_v4(),
        });
        let hosted = rooms
            .reserve(Reservation {
                match_id,
                players: seats.iter().map(|seat| seat.player_id).collect(),
                teams: reference_roster
                    .as_ref()
                    .map_or(TEAMS, |reference| {
                        reference.seats.each_ref().map(|s| s.team)
                    })
                    .to_vec(),
                mode: MODE.into(),
                talent_levels: Vec::new(),
                difficulty: None,
            })
            .unwrap();
        MatchDescriptor {
            version: 1,
            mode: MODE.into(),
            match_id,
            address: hosted.address,
            seats,
        }
    } else {
        serde_json::from_slice(&std::fs::read(descriptor.unwrap()).unwrap()).unwrap()
    };
    let projectile_trace = rooms.as_ref().map(|rooms| {
        let mut rx = rooms
            .subscribe_projectiles(matched.match_id)
            .expect("reserved room");
        let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
        let path = output.join("projectiles.jsonl");
        let writer = tokio::spawn(async move {
            let partial = path.with_extension("jsonl.partial");
            let mut file =
                tokio::io::BufWriter::new(tokio::fs::File::create(&partial).await.unwrap());
            loop {
                let frame = tokio::select! {
                    biased;
                    result = rx.recv() => match result {
                        Ok(frame) => frame,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        Err(error) => panic!("incomplete projectile trace: {error}"),
                    },
                    result = &mut stopped => {
                        result.expect("match did not reach the terminal receipt");
                        break;
                    }
                };
                let mut line = serde_json::to_vec(&frame).unwrap();
                line.push(b'\n');
                file.write_all(&line).await.unwrap();
            }
            file.flush().await.unwrap();
            drop(file);
            tokio::fs::rename(partial, path).await.unwrap();
        });
        (stop, writer)
    });
    assert_eq!(matched.version, 1);
    assert_eq!(matched.mode, MODE);
    for (i, seat) in matched.seats.iter().enumerate() {
        assert!(
            !matched.seats[..i]
                .iter()
                .any(|prev| prev.player_id == seat.player_id),
            "duplicate seats"
        );
    }
    let address = matched.address.to_string();
    let cipher = MatchCipher::new(&matched.match_id.to_string());
    progress(
        &output,
        matched.match_id,
        "control_registration",
        &plan_sha256,
    );
    let mut registrations = tokio::task::JoinSet::new();
    for (index, seat) in matched.seats.iter().enumerate() {
        let address = address.clone();
        let trace = trace(index, "control");
        let room = matched.match_id;
        let player = seat.player_id;
        registrations.spawn(async move {
            let cipher = MatchCipher::new(&room.to_string());
            let mut client = Client::connect(&address, player, &cipher, trace).await;
            client.wait_for_opcode(&cipher, Opcode::MatchSettings).await;
            let (settings, _) =
                MatchSettingsBody::read_padded(&client.received.last().unwrap().body)
                    .expect("initial draft MatchSettings");
            assert_eq!(
                settings.state_input, 1,
                "expected draft, not an active match"
            );
            assert_eq!(settings.team_sizes, [3, 3]);
            assert!((1..=2).contains(&settings.team));
            (index, (settings, player, client))
        });
    }
    let mut registered = Vec::new();
    while let Some(joined) = registrations.join_next().await {
        registered.push(joined.unwrap());
    }
    registered.sort_by_key(|(index, _)| *index);
    let mut draft_peers: Vec<_> = registered.into_iter().map(|(_, peer)| peer).collect();
    if reference_roster.is_some() || plan.seats[0].team.is_some() {
        draft_peers.sort_by_key(|(settings, _, _)| settings.local_actor);
    }
    let mut actor_by_plan_seat = [None; PLAYERS];
    if let Some(reference) = &reference_roster {
        for (registered, expected) in draft_peers.iter().zip(&reference.seats) {
            assert_eq!(
                registered.0.team,
                expected.team + 1,
                "reference team allocation differs"
            );
            actor_by_plan_seat[expected.plan_seat] = Some(registered.0.local_actor);
        }
    }
    let mut players = Vec::new();
    let mut controls = Vec::new();
    let mut draft_actors = Vec::new();
    for (index, plan) in plan.seats.iter().enumerate() {
        let pick = draft_peers
            .iter()
            .position(|(draft, _, _)| {
                plan.team.is_none_or(|team| draft.team == team + 1)
                    && actor_by_plan_seat[index].is_none_or(|id| draft.local_actor == id)
            })
            .expect("match assignment lacks a required seat");
        let (draft, player, mut client) = draft_peers.remove(pick);
        client.trace.stream = format!("seat-{index}-control-confirmed");
        players.push(player);
        draft_actors.push(draft.local_actor);
        controls.push(client);
    }
    let expected_roster: [(u32, u16); PLAYERS] =
        std::array::from_fn(|index| (draft_actors[index], templates[index]));
    progress(&output, matched.match_id, "draft", &plan_sha256);
    let mut draft_tasks = tokio::task::JoinSet::new();
    for (index, (mut client, template)) in controls.into_iter().zip(templates).enumerate() {
        let room = matched.match_id;
        let skin = halcyon_data::skins::default_skin_hash(&plan.seats[index].hero);
        draft_tasks.spawn(async move {
            let cipher = MatchCipher::new(&room.to_string());
            client.send(&cipher, Message::known(Opcode::DraftRefreshRequest, [0; 6])).await;
            client.wait_for_opcode(&cipher, Opcode::DraftRefreshRequest).await;
            assert!(client.received.iter().any(|m| m.is(Opcode::DraftRosterFull)),
                "draft refresh produced no native roster");
            if !resume_draft {
                client.send(&cipher, Message::known(Opcode::DraftReadyControl, [0])).await;
                client.wait_for_opcode(&cipher, Opcode::DraftReadyControl).await;
                let select = [u32::from(template).to_be_bytes(), skin.to_be_bytes()].concat();
                client.send(&cipher, Message::known(Opcode::DraftSelectHero, select)).await;
                client.wait_for(&cipher, |message| {
                    message.is(Opcode::DraftSelectHero) && matches!(message.fields(),
                        Ok(Fields::HeroSelection { template: actual, .. }) if actual == u32::from(template))
                }).await;
                client.send(&cipher, Message::known(Opcode::DraftLockHero, [])).await;
            }
            let locked = |message: &Message| {
                message.is(Opcode::DraftRosterFull)
                    && DraftRosterBody::read_body(&message.body).is_ok_and(|roster| {
                        expected_roster.iter().all(|&(actor, template)| roster.slots.iter().any(|seat| {
                            seat.occupied != 0 && seat.selected != 0 && seat.locked != 0
                                && u32::from(seat.entity) == actor && seat.template == template
                        }))
                    })
            };
            if !client.received.iter().any(locked) {
                client.wait_for(&cipher, locked).await;
            }
            let remaining = client.received.iter().rev().find(|frame| frame.is(Opcode::DraftRosterFull))
                .and_then(|frame| DraftRosterBody::read_body(&frame.body).ok())
                .map_or(30.0, |roster| roster.remaining_seconds);
            let budget = match transport {
                Transport::OpenHalcyonDual => Duration::from_secs(3),
                Transport::NativeControl => Duration::from_secs_f32(
                    if remaining.is_finite() { remaining.clamp(0.0, 300.0) + 8.0 } else { 38.0 }
                ),
            };
            let control_loading = client.received.iter().any(|frame| frame.is(Opcode::DraftTransitionToLoading))
                || client.observe_loading(&cipher, budget).await;
            (index, client, control_loading)
        });
    }
    let mut controls = Vec::new();
    while let Some(joined) = draft_tasks.join_next().await {
        controls.push(joined.unwrap());
    }
    controls.sort_by_key(|(index, _, _)| *index);
    let control_launches = controls.iter().filter(|(_, _, loading)| *loading).count();
    let use_control = transport == Transport::NativeControl;
    if use_control {
        assert_eq!(
            control_launches, PLAYERS,
            "not all control streams reached native loading"
        );
    }
    let controls: Vec<_> = controls.into_iter().map(|(_, client, _)| client).collect();
    let control_wire: Vec<_> = controls
        .iter()
        .map(|client| client.received.clone())
        .collect();

    progress(&output, matched.match_id, "scene_opening", &plan_sha256);
    let mut retained_controls = Vec::new();
    let mut live: Vec<_> = if use_control {
        let mut live = controls;
        for (index, client) in live.iter_mut().enumerate() {
            client.trace.stream = format!("seat-{index}-game");
            client
                .send(
                    &cipher,
                    Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
                )
                .await;
        }
        for (client, &actor) in live.iter_mut().zip(&draft_actors) {
            client.confirm_owner(&cipher, actor).await;
        }
        live
    } else {
        let mut scene_tasks = tokio::task::JoinSet::new();
        for (index, &player) in players.iter().enumerate() {
            let address = address.clone();
            let trace = trace(index, "game");
            let room = matched.match_id;
            scene_tasks.spawn(async move {
                let cipher = MatchCipher::new(&room.to_string());
                (
                    index,
                    Client::connect(&address, player, &cipher, trace).await,
                )
            });
        }
        let mut connected = Vec::new();
        while let Some(joined) = scene_tasks.join_next().await {
            connected.push(joined.unwrap());
        }
        connected.sort_by_key(|(index, _)| *index);
        retained_controls = controls;
        connected.into_iter().map(|(_, client)| client).collect()
    };
    for (client, &template) in live.iter_mut().zip(&templates) {
        client
            .wait_for(&cipher, |m| {
                m.is(Opcode::HeroSpawn)
                    && HeroSpawnBody::read_summary_prefix(&m.body)
                        .is_ok_and(|spawn| spawn.template == u32::from(template))
            })
            .await;
    }
    let mut actors = [0; PLAYERS];
    let mut seats = Vec::new();
    for (index, ((client, identity), plan)) in
        live.iter().zip(&players).zip(&plan.seats).enumerate()
    {
        let hero = own_spawn(client, *identity, templates[index]);
        assert_eq!(hero.actor, draft_actors[index]);
        if let Some(team) = plan.team {
            assert_eq!(hero.team, u32::from(team) + 1);
        }
        actors[index] = hero.actor;
        let destination = plan
            .actions
            .iter()
            .find_map(|a| match a.action {
                Action::Move { x, z } => Some([x, z]),
                _ => None,
            })
            .unwrap_or_else(|| {
                // A policy capture learns each first move only once the seat has sent it.
                assert!(recorded_plan, "each seat needs its first move destination");
                [hero.position[0], hero.position[2]]
            });
        seats.push(SeatReceipt {
            // Fill from the actual settlement roster. Public gameplay actor IDs are not
            // necessarily allocated from the local host's contiguous hero range.
            seat: index,
            plan_seat: index,
            team: u8::try_from(hero.team - 1).unwrap(),
            actor: hero.actor,
            start: [hero.position[0], hero.position[2]],
            destination,
            wire: format!("seat-{index}-wire.tsv"),
            control_wire: format!("seat-{index}-control-wire.tsv"),
            inputs: format!("seat-{index}-inputs.tsv"),
            game_down_ms: format!("seat-{index}-game.down-ms.json"),
            game_up: format!("seat-{index}-game.up.json"),
        });
    }
    for (index, plan) in plan.seats.iter().enumerate().filter(|_| !recorded_plan) {
        for action in &plan.actions {
            if let Action::Attack { target_seat } | Action::CastTarget { target_seat, .. } =
                action.action
            {
                assert_ne!(
                    seats[index].team, seats[target_seat].team,
                    "plan seat {index} attacks its own team"
                );
            }
        }
    }
    // A busy socket must not postpone the read timestamps on the other five.
    let ready = async |client: &mut Client, actor| {
        if !use_control {
            client.confirm_owner(&cipher, actor).await;
        }
        client
            .send(&cipher, Message::known(Opcode::SceneReadyConfirm, [0; 6]))
            .await;
        client
            .wait_for_opcode(&cipher, Opcode::SceneReadyConfirm)
            .await;
        if use_control && !client.received.iter().any(|m| m.is(Opcode::StartMatch)) {
            client.wait_for_opcode(&cipher, Opcode::StartMatch).await;
        }
    };
    let [a, b, c, d, e, f] = live.as_mut_slice() else {
        unreachable!()
    };
    tokio::join!(
        ready(a, actors[0]),
        ready(b, actors[1]),
        ready(c, actors[2]),
        ready(d, actors[3]),
        ready(e, actors[4]),
        ready(f, actors[5])
    );
    let start = if let Some(reference) = first_wave_at_ms {
        let [a, b, c, d, e, f] = live.as_mut_slice() else {
            unreachable!()
        };
        let (birth_ms, ..) = tokio::join!(
            a.first_wave(&cipher),
            b.first_wave(&cipher),
            c.first_wave(&cipher),
            d.first_wave(&cipher),
            e.first_wave(&cipher),
            f.first_wave(&cipher)
        );
        capture_origin + Duration::from_millis(birth_ms) - Duration::from_millis(reference)
    } else {
        Instant::now()
    };
    let earliest = plan
        .seats
        .iter()
        .filter_map(|s| s.actions.first().map(|a| a.at_ms))
        .min()
        .unwrap_or(0);
    assert!(
        first_wave_at_ms.is_none() || Instant::now() <= start + Duration::from_millis(earliest),
        "a seat observed the first wave after the first scripted action was due"
    );
    progress(&output, matched.match_id, "scripted_gameplay", &plan_sha256);
    let action_origin_capture_ms = if start >= capture_origin {
        i64::try_from((start - capture_origin).as_millis()).unwrap()
    } else {
        -i64::try_from((capture_origin - start).as_millis()).unwrap()
    };
    let input_start = start + Duration::from_millis(input_delay_ms.unwrap_or(0));
    let roster: [_; PLAYERS] = std::array::from_fn(|index| policy_operator::RosterSeat {
        native_actor: actors[index],
        team: seats[index].team,
        template: templates[index],
    });
    let heroes = plan.seats.each_ref().map(|s| s.hero.as_str());
    let mut tasks = tokio::task::JoinSet::new();
    for (index, (client, seat_plan)) in live.into_iter().zip(&plan.seats).enumerate() {
        let actions = seat_plan.actions.clone();
        let mirror = ai_plan_out.as_ref().map(|_| {
            policy_operator::SeatMirror::new(seats[index].team, roster, heroes, data)
                .unwrap_or_else(|error| panic!("policy mirror for seat {index}: {error}"))
        });
        tasks.spawn(async move {
            if let Some(mirror) = mirror {
                let (client, capture) =
                    operate(client, matched.match_id, start, index, actors, mirror).await;
                return (index, client, Some(capture));
            }
            let client = stream(
                client,
                matched.match_id,
                input_start,
                actions,
                actors[index],
                actors,
                recorded_plan,
            )
            .await;
            (index, client, None)
        });
    }
    let mut finished = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        finished.push(joined.unwrap());
    }
    finished.sort_by_key(|(index, ..)| *index);
    let mut ai_plan = None;
    if let Some(path) = &ai_plan_out {
        let captures: Vec<_> = finished
            .iter_mut()
            .map(|(_, _, capture)| capture.take().expect("policy capture"))
            .collect();
        let emitted = emit_policy_plan(
            path,
            &output,
            &mut plan,
            captures,
            matched.match_id,
            roster_plan_sha256.clone().expect("roster hash"),
            data,
        );
        for (seat, seat_plan) in seats.iter_mut().zip(&plan.seats) {
            seat.destination = seat_plan
                .actions
                .iter()
                .find_map(|a| match a.action {
                    Action::Move { x, z } => Some([x, z]),
                    _ => None,
                })
                .unwrap_or(seat.start);
        }
        plan_sha256 = emitted;
        ai_plan = Some(path.display().to_string());
    }
    let mut result = None;
    let mut settlement_seats = None;
    let mut recorded_outcomes = Vec::new();
    for (index, client, _) in finished {
        let seat = &seats[index];
        let mut outcome = RecordedOutcome {
            seat: index,
            ..RecordedOutcome::default()
        };
        let sent: Vec<_> = client
            .trace
            .sent
            .iter()
            .filter(|r| r.scheduled_ms.is_some())
            .map(|r| r.capture_ms)
            .collect();
        for (source, seat_plan) in plan.seats.iter().enumerate() {
            for (action_index, action) in seat_plan.actions.iter().enumerate() {
                let (target, selector) = match action.action {
                    Action::Attack { target_seat } => (target_seat, None),
                    Action::CastTarget {
                        target_seat,
                        selector,
                    } => (target_seat, Some(selector)),
                    _ => continue,
                };
                if recorded_plan {
                    if index == source
                        && let Some(&start) = sent.get(action_index)
                    {
                        let stop = sent.get(action_index + 1).copied().unwrap_or(u64::MAX);
                        let times = &client.trace.received_ms;
                        let window = times.partition_point(|&t| t < start)
                            ..times.partition_point(|&t| t < stop);
                        let (released, damaged) = attack_or_cast_witnessed(
                            &client.received[window],
                            actors[source],
                            actors[target],
                            selector,
                        );
                        outcome.targeted_actions += 1;
                        outcome.witnessed_release += usize::from(released);
                        outcome.witnessed_damage += usize::from(damaged);
                    }
                } else if index == source || index == target {
                    assert_attack_or_cast(
                        &client.received,
                        actors[source],
                        actors[target],
                        selector,
                    );
                }
            }
        }
        let stats = client
            .received
            .iter()
            .find(|m| m.is(Opcode::PostMatchStats))
            .expect("missing score report");
        let Fields::MatchStatistics(report) = stats.fields().unwrap() else {
            panic!("invalid score report")
        };
        let slots: Vec<_> = seats
            .iter()
            .map(|seat| {
                (0..10)
                    .find(|&slot| {
                        report.slot(slot).is_some_and(|row| {
                            (row.player, row.team) == (seat.actor, seat.team + 1)
                        })
                    })
                    .expect("planned actor absent from settlement roster")
            })
            .collect();
        if let Some(first) = &settlement_seats {
            assert_eq!(first, &slots, "receiver settlement roster disagreement");
        } else {
            settlement_seats = Some(slots);
        }
        let acknowledged = client.received.iter().any(|m| {
            matches!(m.fields(),
            Ok(Fields::MoveAction { x, y, .. }) if [x, y] == seat.destination)
        });
        let moved = client.received.iter().any(|m| matches!(m.fields(),
            Ok(Fields::Position { entity, x, y }) if u32::from(entity) == seat.actor && (x-seat.start[0]).hypot(y-seat.start[1]) >= 0.2));
        if recorded_plan {
            outcome.first_move_acknowledged = plan.seats[index]
                .actions
                .iter()
                .any(|a| matches!(a.action, Action::Move { .. }))
                .then_some(acknowledged);
            outcome.moved = moved;
            recorded_outcomes.push(outcome);
        } else {
            assert!(acknowledged, "seat {} move not acknowledged", seat.seat);
            assert!(moved, "seat {} never moved", seat.seat);
        }
        let ending = EndMatchBody::read_padded_zero(&client.received.last().unwrap().body).unwrap();
        assert!((1..=2).contains(&ending.team_word));
        if let Some(first) = &result {
            assert_eq!(first, &ending, "receiver terminal disagreement");
        } else {
            result = Some(ending);
        }
        write_messages(&output.join(&seat.wire), &client.received);
        write_messages(&output.join(&seat.inputs), &client.inputs);
        write_messages(&output.join(&seat.control_wire), &control_wire[index]);
    }
    drop(retained_controls);
    let result = result.unwrap();
    let reason = match result.reason {
        EndMatchReason::Surrender => "unanimous_surrender",
        EndMatchReason::ScoreOrTimeLimit => "score_or_time",
        EndMatchReason::CrystalShattered => "crystal",
        _ => panic!("unexpected end reason {:?}", result.reason),
    };
    for (seat, slot) in seats.iter_mut().zip(settlement_seats.unwrap()) {
        seat.seat = slot;
    }
    seats.sort_by_key(|seat| seat.seat);
    let winner_wire_team = u8::try_from(result.team_word).unwrap();
    progress(&output, matched.match_id, "checking_terminal", &plan_sha256);
    let host = if self_host {
        Some(finalized_host_replay(&output, matched.match_id, &result).await)
    } else {
        None
    };
    let host_projectiles = if let Some((stop, writer)) = projectile_trace {
        let _ = stop.send(());
        writer.await.expect("complete projectile trace");
        Some("projectiles.jsonl")
    } else {
        None
    };
    let receipt = Receipt {
        host_projectiles,
        roster_plan_sha256,
        ai_plan,
        ai_journal: ai_plan_out.as_ref().map(|_| POLICY_JOURNAL),
        recorded_outcomes,
        version: 1,
        room: matched.match_id,
        mode: MODE,
        finish_reason: reason,
        finish_tick: host.as_ref().map(|(_, tick)| *tick),
        winner: winner_wire_team - 1,
        winner_wire_team,
        start_marker: if use_control {
            "single_control_ready"
        } else {
            "dual_channel_ready"
        },
        plan_sha256,
        capture_origin_utc,
        action_origin_capture_ms,
        first_wave_at_ms,
        input_delay_ms,
        host_replay: host.map(|(name, _)| name),
        seats,
    };
    std::fs::write(
        output.join("receipt.json"),
        serde_json::to_vec_pretty(&receipt).unwrap(),
    )
    .unwrap();
    progress(&output, matched.match_id, "complete", &receipt.plan_sha256);
    println!(
        "six-seat match {} ended via {reason}, winning wire team {winner_wire_team}",
        matched.match_id
    );
}
