use halcyon_game::Rooms;
use halcyon_protocol::{
    ACK_FRAME, BuyItemBody, DraftRosterBody, EndMatchBody, EndMatchReason, HeroSpawnBody,
    ImpactBody, MatchCipher, MatchSettingsBody, Message, MovePointRequestBody, Opcode,
    PlayTargetAbilityBody, PlayerInfoBody, ReplayManifest, ReplayReader, RequestTargetAbilityBody,
    async_frame::FrameReader,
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
    seats: Vec<SeatReceipt>,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    seats: [SeatPlan; PLAYERS],
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeatPlan {
    hero: String,
    team: Option<u8>,
    actions: Vec<ScheduledAction>,
}
#[derive(Clone, Deserialize)]
struct ScheduledAction {
    at_ms: u64,
    #[serde(flatten)]
    action: Action,
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Action {
    Move { x: f32, z: f32 },
    Buy { item: u32 },
    Attack { target_seat: usize },
    Learn { selector: u8 },
    CastTarget { selector: u8, target_seat: usize },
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
        Action::Surrender => Message::aral_surrender_request(),
    }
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
                        assert!(actions.peek().is_none(), "match ended before scheduled inputs completed");
                        break;
                    }
                }
            }
        }
    }).await.expect("match did not end within QA observation window");
    client
}

fn assert_attack_or_cast(messages: &[Message], source: u32, target: u32, selector: Option<u8>) {
    assert!(
        messages.iter().any(|m| {
            m.is(Opcode::PlayTargetAbility)
                && PlayTargetAbilityBody::read_padded_zero(&m.body).is_ok_and(|play| {
                    play.actor == source
                        && play.target == target
                        && selector.map_or_else(
                            || halcyon_data::is_valid_hero_basic_selector(play.selector),
                            |expected| play.selector == expected,
                        )
                })
        }),
        "no authoritative release from actor {source} to {target} for {selector:?}"
    );
    assert!(
        messages.iter().any(|m| m.is(Opcode::HealthImpact)
            && ImpactBody::read_body(&m.body)
                .is_ok_and(|hp| hp.source == source && hp.target == target && hp.operand < 0.0)),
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
                "usage: six_seat_client (--self-host [--self-host-match-id UUID] [--reference-roster RECEIPT] [--first-wave-at-ms MS] [--input-delay-ms MS] | --match FILE) --plan FILE --output NEW_DIR"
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
    let plan_sha256 = format!("{:x}", Sha256::digest(&plan_bytes));
    let plan: Plan = serde_json::from_slice(&plan_bytes).unwrap();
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
    let templates = plan.seats.each_ref().map(|seat| {
        assert!(!seat.actions.is_empty());
        let mut last = 0;
        for action in &seat.actions {
            assert!(action.at_ms >= last && action.at_ms < 300_000);
            last = action.at_ms;
            match action.action {
                Action::Move { x, z } => assert!(x.is_finite() && z.is_finite()),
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
    });
    if let Some(delay) = input_delay_ms {
        assert!(
            self_host
                && plan
                    .seats
                    .iter()
                    .flat_map(|s| &s.actions)
                    .all(|a| a.at_ms.checked_add(delay).is_some_and(|ms| ms < 300_000)),
            "delayed self-hosted inputs must fit in the match"
        );
    }
    if let Some(reference) = first_wave_at_ms {
        assert!(
            self_host
                && plan
                    .seats
                    .iter()
                    .all(|seat| seat.actions[0].at_ms > reference),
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
            .expect("each seat needs its first move destination");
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
    for (index, plan) in plan.seats.iter().enumerate() {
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
    for (client, seat) in live.iter_mut().zip(&seats) {
        if !use_control {
            client.confirm_owner(&cipher, seat.actor).await;
        }
        client
            .send(&cipher, Message::known(Opcode::SceneReadyConfirm, [0; 6]))
            .await;
        client
            .wait_for_opcode(&cipher, Opcode::SceneReadyConfirm)
            .await;
    }
    if use_control {
        for client in &mut live {
            if !client.received.iter().any(|m| m.is(Opcode::StartMatch)) {
                client.wait_for_opcode(&cipher, Opcode::StartMatch).await;
            }
        }
    }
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
    let earliest = plan.seats.iter().map(|s| s.actions[0].at_ms).min().unwrap();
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
    let mut tasks = tokio::task::JoinSet::new();
    for (index, (client, plan)) in live.into_iter().zip(&plan.seats).enumerate() {
        let actions = plan.actions.clone();
        tasks.spawn(async move {
            (
                index,
                stream(
                    client,
                    matched.match_id,
                    input_start,
                    actions,
                    actors[index],
                    actors,
                )
                .await,
            )
        });
    }
    let mut result = None;
    let mut settlement_seats = None;
    while let Some(joined) = tasks.join_next().await {
        let (index, client) = joined.unwrap();
        let seat = &seats[index];
        for (source, seat_plan) in plan.seats.iter().enumerate() {
            for action in &seat_plan.actions {
                let (target, selector) = match action.action {
                    Action::Attack { target_seat } => (target_seat, None),
                    Action::CastTarget {
                        target_seat,
                        selector,
                    } => (target_seat, Some(selector)),
                    _ => continue,
                };
                if index == source || index == target {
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
        assert!(
            client.received.iter().any(|m| matches!(m.fields(),
            Ok(Fields::MoveAction { x, y, .. }) if [x, y] == seat.destination)),
            "seat {} move not acknowledged",
            seat.seat
        );
        assert!(client.received.iter().any(|m| matches!(m.fields(),
            Ok(Fields::Position { entity, x, y }) if u32::from(entity) == seat.actor && (x-seat.start[0]).hypot(y-seat.start[1]) >= 0.2)),
            "seat {} never moved", seat.seat);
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
