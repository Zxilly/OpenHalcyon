//! Community projection for cataloged RPC names. The friend-list envelope is
//! captured, along with empty native guild/team responses. Populated local
//! guild/team projections still need validation against original clients.

use crate::RpcMethod;
use std::collections::BTreeMap;

use crate::rpc::wire::Empty;
use halcyon_community::views::{
    Friends, GroupView, Inventory, InventoryItem, Items, Quest, QuestStatus,
};
use halcyon_community::{Action, Community, GroupKind, GroupSettings, Role};
use halcyon_platform::{AppState, PlayerProfile};
use halcyon_storage::social::{GuildListingWithProgression, GuildSearchFilter};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::Error;

struct Args<'a> {
    entries: &'a [Value],
    structured: Option<Value>,
}

impl<'a> Args<'a> {
    /// Positional scalars and the equivalent named payload share the same validation.
    fn new(params: &'a [Value]) -> Result<Self, Error> {
        let entries = params.get(1..).ok_or(Error::Invalid)?;
        let structured = match entries.first() {
            Some(value) if value.is_object() => Some(value.clone()),
            Some(Value::String(raw)) if raw.trim_start().starts_with('{') => {
                Some(serde_json::from_str::<Value>(raw).map_err(|_| Error::Invalid)?)
            }
            _ => None,
        };
        Ok(Self {
            entries,
            structured,
        })
    }

    fn field(&self, position: usize, keys: &[&str]) -> Option<&Value> {
        match &self.structured {
            Some(value) => keys.iter().find_map(|key| value.get(*key)),
            None => self.entries.get(position),
        }
    }

    fn text(&self, position: usize, keys: &[&str]) -> Result<String, Error> {
        self.field(position, keys)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(Error::Invalid)
    }

    fn flag(&self, position: usize, keys: &[&str]) -> Result<bool, Error> {
        match self.field(position, keys) {
            Some(Value::Bool(value)) => Ok(*value),
            Some(Value::Number(value)) if value.as_u64() == Some(0) => Ok(false),
            Some(Value::Number(value)) if value.as_u64() == Some(1) => Ok(true),
            _ => Err(Error::Invalid),
        }
    }

    fn id(&self, position: usize, keys: &[&str]) -> Result<Uuid, Error> {
        Uuid::parse_str(&self.text(position, keys)?).map_err(|_| Error::Invalid)
    }

    fn item(&self, position: usize, keys: &[&str]) -> Result<Option<String>, Error> {
        match self.field(position, keys) {
            Some(Value::Null) => Ok(None),
            Some(Value::String(value)) if value.is_empty() => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            _ => Err(Error::Invalid),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GuildSearchRequest {
    page: Option<u32>,
    limit: Option<usize>,
    page_size: Option<usize>,
    #[serde(alias = "minSkillTier")]
    minimum_skill_tier: Option<i32>,
    min_num_members: Option<u32>,
    max_num_members: Option<u32>,
    guild_type: Option<String>,
    #[serde(alias = "languageCode", alias = "language")]
    guild_language_code: Option<String>,
    #[serde(alias = "guildRegion")]
    region: Option<String>,
    #[serde(alias = "inviteOnly")]
    guild_invite_only: Option<bool>,
    name: Option<String>,
    tag: Option<String>,
    #[serde(alias = "term")]
    query: Option<String>,
}

fn parse_guild_search(args: &Args<'_>) -> Result<(GuildSearchFilter, bool), Error> {
    if let Some(payload) = args.structured.as_ref() {
        if args.entries.len() != 1 {
            return Err(Error::Invalid);
        }
        let req = GuildSearchRequest::deserialize(payload).map_err(|_| Error::Invalid)?;
        if req.page == Some(0) {
            return Err(Error::Invalid);
        }
        let limit = req.limit.or(req.page_size).unwrap_or(50);
        if !(1..=100).contains(&limit) {
            return Err(Error::Invalid);
        }
        let is_browse_preset = payload.as_object().is_some_and(|options| {
            options.contains_key("page")
                || options.contains_key("minimumSkillTier")
                || options.contains_key("guildType")
        });
        return Ok((
            GuildSearchFilter {
                query: req.query,
                name: req.name,
                tag: req.tag,
                region: req.region,
                language_code: req.guild_language_code,
                guild_type: req.guild_type,
                minimum_skill_tier: req.minimum_skill_tier,
                min_num_members: req.min_num_members,
                max_num_members: req.max_num_members,
                invite_only: req.guild_invite_only,
                page: req.page.unwrap_or(1),
                limit,
            },
            is_browse_preset,
        ));
    }
    if args.entries.is_empty() {
        return Err(Error::Invalid);
    }
    let term = args.text(0, &[])?;
    let page = match args.entries.get(1) {
        Some(value) => value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&p| p != 0)
            .ok_or(Error::Invalid)?,
        None => 1,
    };
    Ok((
        GuildSearchFilter {
            query: Some(term),
            page,
            limit: 50,
            ..Default::default()
        },
        false,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum GuildMembershipChange {
    Join,
    Leave,
}

const PLAYER_ID: &[&str] = &["playerUUID", "playerId", "uuid", "targetUUID"];
const GROUP_ID: &[&str] = &["partyUUID", "partyUuid", "guildUUID", "teamUUID", "groupId"];
const MODE: &[&str] = &["partyQueueMode", "queueMode", "mode", "lobby"];
const SLOT: &[&str] = &["slot", "slotId", "equipmentSlot"];
const ITEM: &[&str] = &["item", "itemId", "resourceId", "equipped"];

enum View {
    Ack,
    Friends,
    Party,
    PartyInvites,
    Team,
    TeamInvites,
    Guild,
    GuildInvites,
    Inventory,
    Quests,
}

#[derive(Serialize)]
struct Acknowledged {
    success: bool,
    code: u8,
}

fn basic() -> Result<Value, Error> {
    Ok(serde_json::to_value(Acknowledged {
        success: true,
        code: 0,
    })?)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FriendList<'a> {
    confirmed: Vec<ConfirmedFriend<'a>>,
    pending: Vec<PendingFriend<'a>>,
    num_offline: usize,
}

#[derive(Serialize)]
struct ConfirmedFriend<'a> {
    #[serde(rename = "playerUUID")]
    player_uuid: &'a str,
    uuid: &'a str,
    handle: &'a str,
    status: &'a Option<String>,
    online: bool,
    favorite: bool,
}

#[derive(Serialize)]
struct PendingFriend<'a> {
    #[serde(rename = "playerUUID")]
    player_uuid: &'a str,
    uuid: &'a str,
    handle: &'a str,
    incoming: bool,
}

fn friends(result: Value) -> Result<Value, Error> {
    let result = Friends::deserialize(result)?;
    let view = FriendList {
        num_offline: result.friends.iter().filter(|entry| !entry.online).count(),
        confirmed: result
            .friends
            .iter()
            .map(|friend| ConfirmedFriend {
                player_uuid: &friend.player_id,
                uuid: &friend.player_id,
                handle: &friend.handle,
                status: &friend.status,
                online: friend.online,
                favorite: friend.favorite,
            })
            .collect(),
        pending: result
            .requests
            .iter()
            .map(|request| PendingFriend {
                player_uuid: &request.player_id,
                uuid: &request.player_id,
                handle: &request.handle,
                incoming: request.incoming,
            })
            .collect(),
    };
    Ok(serde_json::to_value(view)?)
}

fn array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Member<'a> {
    uuid: &'a str,
    #[serde(rename = "playerUUID")]
    player_uuid: &'a str,
    player_id: &'a str,
    handle: &'a str,
    player_handle: &'a str,
    member_type: Role,
    is_captain: bool,
    is_organizer: bool,
    allowed_to_invite: bool,
    is_self: bool,
    user_team: u8,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PartyView<'a> {
    success: bool,
    #[serde(rename = "partyUUID")]
    party_uuid: Option<&'a str>,
    party_members: &'a [Member<'a>],
    #[serde(flatten)]
    details: Option<PartyDetails<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PartyDetails<'a> {
    party_type: GroupKind,
    party_queue_mode: &'a str,
    quint_code: &'a Option<String>,
    lobby_open: bool,
    members: &'a [Member<'a>],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TeamView<'a> {
    success: bool,
    #[serde(rename = "teamUUID")]
    team_uuid: Option<&'a str>,
    members: &'a [Member<'a>],
    #[serde(flatten)]
    details: Option<TeamDetails<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TeamDetails<'a> {
    team_name: &'a str,
    team_tag: &'a str,
    num_members: usize,
    max_members: u8,
    fame: i64,
    team_fame: i64,
    tier: i32,
    team_tier: i32,
    skill_tier: i32,
    region: &'a str,
    created_time: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GuildView<'a> {
    success: bool,
    #[serde(rename = "guildUUID")]
    guild_uuid: Option<&'a str>,
    members: &'a [Member<'a>],
    #[serde(flatten)]
    details: Option<GuildDetails<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GuildDetails<'a> {
    guild_name: &'a str,
    guild_tag: &'a str,
    guild_message: &'a str,
    guild_invite_only: bool,
    num_members: usize,
    max_members: u8,
    created_time: i64,
    fame: i64,
    guild_fame: i64,
    xp: i64,
    guild_xp: i64,
    level: i32,
    guild_level: i32,
    season_chest_level: i32,
    region: &'a str,
    guild_language_code: &'a str,
    guild_type: &'a str,
    minimum_skill_tier: i32,
}

const fn default_level() -> i32 {
    1
}

const fn default_skill_tier() -> i32 {
    -2
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommunityGroupPayload {
    #[serde(flatten)]
    base: GroupView,
    #[serde(default)]
    fame: i64,
    #[serde(default)]
    xp: i64,
    #[serde(default = "default_level")]
    level: i32,
    #[serde(default = "default_level")]
    season_chest_level: i32,
    #[serde(default)]
    tier: i32,
    #[serde(default)]
    region: String,
    #[serde(default)]
    language_code: String,
    #[serde(default)]
    guild_type: String,
    #[serde(default = "default_skill_tier")]
    minimum_skill_tier: i32,
}

fn group(view: View, result: Value, actor: Uuid) -> Result<Value, Error> {
    let result = Option::<CommunityGroupPayload>::deserialize(result)?;
    let payload = result.as_ref();
    let group = payload.map(|p| &p.base);
    let actor = actor.to_string();
    let members: Vec<_> = group
        .and_then(|g| g.members.as_ref())
        .iter()
        .flat_map(|members| members.iter())
        .map(|m| Member {
            uuid: &m.player_id,
            player_uuid: &m.player_id,
            player_id: &m.player_id,
            handle: &m.handle,
            player_handle: &m.handle,
            member_type: m.role,
            is_captain: m.role == Role::Owner,
            is_organizer: m.role == Role::Owner,
            allowed_to_invite: matches!(m.role, Role::Owner | Role::Officer),
            is_self: m.player_id == actor,
            user_team: m.side,
        })
        .collect();
    let id = group.map(|g| g.id.as_str());
    Ok(match view {
        View::Party => serde_json::to_value(PartyView {
            success: true,
            party_uuid: id,
            party_members: &members,
            details: group.map(|g| PartyDetails {
                party_type: g.kind,
                party_queue_mode: &g.mode,
                quint_code: &g.join_code,
                lobby_open: g.lobby_open,
                members: &members,
            }),
        })?,
        View::Team => serde_json::to_value(TeamView {
            success: true,
            team_uuid: id,
            members: &members,
            details: payload.map(|p| TeamDetails {
                team_name: &p.base.name,
                team_tag: &p.base.tag,
                num_members: p.base.member_count,
                max_members: p.base.max_members,
                fame: p.fame,
                team_fame: p.fame,
                tier: p.tier,
                team_tier: p.tier,
                skill_tier: p.tier,
                region: &p.region,
                created_time: p.base.created,
            }),
        })?,
        _ => serde_json::to_value(GuildView {
            success: true,
            guild_uuid: id,
            members: &members,
            details: payload.map(|p| GuildDetails {
                guild_name: &p.base.name,
                guild_tag: &p.base.tag,
                guild_message: &p.base.motto,
                guild_invite_only: p.base.invite_only,
                num_members: p.base.member_count,
                max_members: p.base.max_members,
                created_time: p.base.created,
                fame: p.fame,
                guild_fame: p.fame,
                xp: p.xp,
                guild_xp: p.xp,
                level: p.level,
                guild_level: p.level,
                season_chest_level: p.season_chest_level,
                region: &p.region,
                guild_language_code: &p.language_code,
                guild_type: &p.guild_type,
                minimum_skill_tier: p.minimum_skill_tier,
            }),
        })?,
    })
}

pub(crate) async fn guild_state(community: &Community, actor: Uuid) -> Result<Value, Error> {
    let data = community
        .execute(
            actor,
            Action::Group {
                kind: GroupKind::Guild,
            },
        )
        .await?;
    group(View::Guild, data, actor)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NativeSlot {
    Hat,
    Charm,
    SocialPingPack,
}

impl NativeSlot {
    fn as_str(self) -> &'static str {
        match self {
            Self::Hat => "hat",
            Self::Charm => "charm",
            Self::SocialPingPack => "social_ping_pack",
        }
    }

    fn parse(slot: &str) -> Option<Self> {
        [Self::Hat, Self::Charm, Self::SocialPingPack]
            .into_iter()
            .find(|kind| kind.as_str() == slot)
    }
}

// Android 147219 and Windows 102405 read slot names, item keys and boolean
// flags. The existing flat camel-case map is retained for local callers.
#[derive(Default, Serialize)]
struct NativeLoadout<'a> {
    social_ping_pack: BTreeMap<&'a str, Equipment<PingPack>>,
    hat: BTreeMap<&'a str, Equipment<Ownership>>,
    charm: BTreeMap<&'a str, Equipment<Ownership>>,
}

#[derive(Serialize)]
struct Equipment<T> {
    equipped: bool,
    metadata: T,
}

#[derive(Serialize)]
struct Ownership {
    owned: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PingPack {
    thumbs_up: bool,
    smile: bool,
    frown: bool,
    toast: bool,
    ok: bool,
}

impl<'a> NativeLoadout<'a> {
    fn add(&mut self, item: &'a InventoryItem) {
        if item.count == 0 {
            return;
        }
        let equipped = item.equipped;
        match NativeSlot::parse(&item.slot) {
            Some(NativeSlot::SocialPingPack) => {
                // Local pack grants are indivisible. No partial grants are inferred
                // from the separately configurable emoji slot.
                self.social_ping_pack.insert(
                    &item.id,
                    Equipment {
                        equipped,
                        metadata: PingPack {
                            thumbs_up: true,
                            smile: true,
                            frown: true,
                            toast: true,
                            ok: true,
                        },
                    },
                );
            }
            Some(kind @ (NativeSlot::Hat | NativeSlot::Charm)) => {
                let slot = if kind == NativeSlot::Hat {
                    &mut self.hat
                } else {
                    &mut self.charm
                };
                slot.insert(
                    &item.id,
                    Equipment {
                        equipped,
                        metadata: Ownership { owned: true },
                    },
                );
            }
            None => {}
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Loadout<'a> {
    #[serde(rename = "player_global_loadout")]
    native: NativeLoadout<'a>,
    player_global_loadout: &'a BTreeMap<String, String>,
    equipped: &'a BTreeMap<String, String>,
    owned: &'a [InventoryItem],
    inventory_groups: BTreeMap<&'a str, Vec<&'a InventoryItem>>,
}

fn inventory(result: Value) -> Result<Value, Error> {
    let result = Inventory::deserialize(result)?;
    let mut groups = BTreeMap::<&str, Vec<&InventoryItem>>::new();
    let mut native = NativeLoadout::default();
    for item in &result.items {
        groups.entry(&item.slot).or_default().push(item);
        native.add(item);
    }
    Ok(serde_json::to_value(Loadout {
        native,
        player_global_loadout: &result.equipped,
        equipped: &result.equipped,
        owned: &result.items,
        inventory_groups: groups,
    })?)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QuestDisplay<'a> {
    quest_id: &'a str,
    short_desc: &'a str,
    progress: u32,
    progress_max: u32,
    progress_state: QuestStatus,
    redeemed: bool,
    metadata: QuestMetadata<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QuestMetadata<'a> {
    category: &'a str,
    reward_item: &'a Option<String>,
    reward_count: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QuestsView<'a> {
    quest_display_data: Vec<QuestDisplay<'a>>,
}

fn quests(result: Value) -> Result<Value, Error> {
    let quests = Items::<Quest>::deserialize(result)?;
    let data: Vec<_> = quests
        .items
        .iter()
        .map(|quest| QuestDisplay {
            quest_id: &quest.id,
            short_desc: &quest.title,
            progress: quest.progress,
            progress_max: quest.goal,
            progress_state: quest.state,
            redeemed: quest.state == QuestStatus::Claimed,
            metadata: QuestMetadata {
                category: &quest.category,
                reward_item: &quest.reward_item,
                reward_count: quest.reward_count,
            },
        })
        .collect();
    Ok(serde_json::to_value(QuestsView {
        quest_display_data: data,
    })?)
}

fn optional_text(payload: &Value, keys: &[&str]) -> Result<Option<String>, Error> {
    keys.iter()
        .find_map(|key| payload.get(*key))
        .map(|value| value.as_str().map(str::to_owned).ok_or(Error::Invalid))
        .transpose()
}

fn optional_bool(payload: &Value, keys: &[&str]) -> Result<Option<bool>, Error> {
    keys.iter()
        .find_map(|key| payload.get(*key))
        .map(|value| value.as_bool().ok_or(Error::Invalid))
        .transpose()
}

fn optional_i32(payload: &Value, keys: &[&str]) -> Result<Option<i32>, Error> {
    keys.iter()
        .find_map(|key| payload.get(*key))
        .map(|value| {
            value
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .ok_or(Error::Invalid)
        })
        .transpose()
}

fn group_settings(args: &Args<'_>) -> Result<GroupSettings, Error> {
    let payload = args.structured.as_ref().ok_or(Error::Invalid)?;
    if payload.as_object().is_none_or(|object| {
        object.is_empty()
            || object.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "name"
                        | "guildName"
                        | "tag"
                        | "guildTag"
                        | "motto"
                        | "guildMessage"
                        | "inviteOnly"
                        | "guildInviteOnly"
                        | "region"
                        | "guildRegion"
                        | "languageCode"
                        | "guildLanguageCode"
                        | "language"
                        | "guildType"
                        | "minimumSkillTier"
                        | "minSkillTier"
                )
            })
    }) {
        return Err(Error::Invalid);
    }
    Ok(GroupSettings {
        name: optional_text(payload, &["guildName", "name"])?,
        tag: optional_text(payload, &["guildTag", "tag"])?,
        motto: optional_text(payload, &["guildMessage", "motto"])?,
        invite_only: optional_bool(payload, &["inviteOnly", "guildInviteOnly"])?,
        mode: None,
        region: optional_text(payload, &["region", "guildRegion"])?,
        language_code: optional_text(payload, &["guildLanguageCode", "languageCode", "language"])?,
        guild_type: optional_text(payload, &["guildType"])?,
        minimum_skill_tier: optional_i32(payload, &["minimumSkillTier", "minSkillTier"])?,
    })
}

fn is_known_region(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "na" | "eu" | "ea" | "sa" | "sea" | "sg" | "cn"
    )
}

fn parse_create_team(args: &Args<'_>) -> Result<(String, GroupSettings), Error> {
    if let Some(payload) = args.structured.as_ref() {
        let name = args.text(0, &["name", "teamName"])?;
        let settings = GroupSettings {
            tag: optional_text(payload, &["tag", "teamTag"])?,
            motto: optional_text(payload, &["motto", "teamMessage"])?,
            invite_only: optional_bool(payload, &["inviteOnly", "teamInviteOnly"])?,
            region: optional_text(payload, &["region", "teamRegion"])?,
            ..Default::default()
        };
        return Ok((name, settings));
    }
    match args.entries {
        [Value::String(name)] => Ok((name.clone(), GroupSettings::default())),
        [Value::String(name), Value::String(tag)] => Ok((
            name.clone(),
            GroupSettings {
                tag: Some(tag.clone()),
                ..Default::default()
            },
        )),
        [
            Value::String(prefix),
            Value::String(name),
            Value::String(tag),
        ] if prefix.is_empty() => {
            if name.trim().is_empty() || tag.trim().is_empty() {
                return Err(Error::Invalid);
            }
            Ok((
                name.clone(),
                GroupSettings {
                    tag: Some(tag.clone()),
                    ..Default::default()
                },
            ))
        }
        [Value::String(name), Value::String(tag), extra] => {
            if name.trim().is_empty() {
                return Err(Error::Invalid);
            }
            let mut settings = GroupSettings {
                tag: Some(tag.clone()),
                ..Default::default()
            };
            match extra {
                Value::Null => {}
                Value::Bool(invite_only) => settings.invite_only = Some(*invite_only),
                Value::String(raw) => {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        if is_known_region(trimmed) {
                            settings.region = Some(trimmed.to_owned());
                        } else {
                            settings.motto = Some(raw.clone());
                        }
                    }
                }
                _ => return Err(Error::Invalid),
            }
            Ok((name.clone(), settings))
        }
        _ => Err(Error::Invalid),
    }
}

pub(crate) enum Reply {
    Standalone(Value),
    PlayerInfo(Value),
}

pub(crate) async fn dispatch(
    community: &Community,
    profile: &PlayerProfile,
    method: RpcMethod,
    params: &[Value],
    notify: Option<&AppState>,
) -> Result<Reply, Error> {
    let args = Args::new(params)?;
    let actor = profile.player_id;
    let native_info = method == RpcMethod::QueryGuildInfo
        && matches!(args.entries, [Value::String(_), Value::Bool(true)]);
    let native_empty = native_info
        || (args.entries.is_empty()
            && matches!(
                method,
                RpcMethod::GuildGetData
                    | RpcMethod::QueryGuildInvites
                    | RpcMethod::QueryTeamInvites
            ));
    if matches!(
        (method, args.entries),
        (RpcMethod::JoinGuild, [Value::String(group)]) if group.is_empty()
    ) {
        return Ok(Reply::Standalone(serde_json::to_value(Empty {})?));
    }

    let (action, view) = match method {
        RpcMethod::FriendListAll | RpcMethod::FriendsListUpdate => (Action::Friends, View::Friends),
        RpcMethod::FriendRequestIssueByHandle => {
            let handle = args.text(0, &["handle", "playerHandle"])?;
            let target = community.resolve_handle(handle).await?;
            (Action::RequestFriend { target }, View::Friends)
        }
        RpcMethod::FriendRequestConfirm | RpcMethod::FriendRequestReject => (
            Action::ResolveFriend {
                requester: args.id(0, PLAYER_ID)?,
                accept: method == RpcMethod::FriendRequestConfirm,
            },
            View::Friends,
        ),
        RpcMethod::FriendDelete => (
            Action::RemoveFriend {
                target: args.id(0, PLAYER_ID)?,
            },
            View::Ack,
        ),
        RpcMethod::FriendAddFavorite | RpcMethod::FriendDeleteFavorite => (
            Action::FavoriteFriend {
                target: args.id(0, PLAYER_ID)?,
                favorite: method == RpcMethod::FriendAddFavorite,
            },
            View::Ack,
        ),
        RpcMethod::PresenceBroadcast => (
            Action::SetPresence {
                status: args.text(0, &["status", "presence"])?,
            },
            View::Ack,
        ),
        RpcMethod::PresenceSetReceiveBroadcast => (
            Action::SetReceivePresence {
                receive: args.flag(0, &["receive", "enabled"])?,
            },
            View::Ack,
        ),
        RpcMethod::SetPresenceInvisibility => (
            Action::SetInvisible {
                invisible: args.flag(0, &["invisible", "enabled"])?,
            },
            View::Ack,
        ),
        RpcMethod::CreateParty | RpcMethod::CreateQuintParty => (
            Action::CreateGroup {
                kind: GroupKind::Party,
                name: format!("{} party", profile.name),
                settings: GroupSettings {
                    mode: args
                        .field(0, MODE)
                        .map(|v| v.as_str().map(str::to_owned).ok_or(Error::Invalid))
                        .transpose()?,
                    ..Default::default()
                },
            },
            View::Party,
        ),
        RpcMethod::JoinQuintParty => (
            Action::JoinPartyByCode {
                code: args.text(0, &["quintCode", "code"])?,
            },
            View::Party,
        ),
        RpcMethod::DestroyQuintParty => (
            Action::DisbandGroup {
                kind: GroupKind::Party,
            },
            View::Party,
        ),
        RpcMethod::LeaveParty | RpcMethod::LeaveQuintParty => (
            Action::LeaveGroup {
                kind: GroupKind::Party,
            },
            View::Party,
        ),
        RpcMethod::QueryPartyInfo => (
            Action::Group {
                kind: GroupKind::Party,
            },
            View::Party,
        ),
        RpcMethod::QueryPartyInvites => (
            Action::GroupInvites {
                kind: GroupKind::Party,
            },
            View::PartyInvites,
        ),
        RpcMethod::PartyInviteSend => (
            Action::Invite {
                kind: GroupKind::Party,
                target: args.id(0, PLAYER_ID)?,
            },
            View::Party,
        ),
        RpcMethod::PartyInviteConfirm | RpcMethod::PartyInviteReject => {
            return resolve_invite(
                community,
                actor,
                &args,
                GroupKind::Party,
                method == RpcMethod::PartyInviteConfirm,
                notify,
            )
            .await
            .map(Reply::Standalone);
        }
        RpcMethod::PartyMemberKick => (
            Action::Kick {
                kind: GroupKind::Party,
                target: args.id(0, PLAYER_ID)?,
            },
            View::Party,
        ),
        RpcMethod::PartyMemberMove => (
            Action::MovePartyMember {
                target: args.id(0, PLAYER_ID)?,
                side: args
                    .field(1, &["userTeam", "side", "team"])
                    .and_then(Value::as_u64)
                    .and_then(|value| u8::try_from(value).ok())
                    .ok_or(Error::Invalid)?,
            },
            View::Party,
        ),
        RpcMethod::PartyBalanceTeams => (Action::BalanceParty, View::Party),
        RpcMethod::UpdateQuintPartyState => {
            if args
                .structured
                .as_ref()
                .and_then(Value::as_object)
                .is_some_and(|object| {
                    object
                        .keys()
                        .any(|key| !MODE.contains(&key.as_str()) && key != "lobbyOpen")
                })
            {
                return Err(Error::Invalid);
            }
            let (mode, open) = if args.structured.is_some() {
                (
                    args.field(0, MODE)
                        .map(|_| args.text(0, MODE))
                        .transpose()?,
                    args.field(0, &["lobbyOpen"])
                        .map(|_| args.flag(0, &["lobbyOpen"]))
                        .transpose()?,
                )
            } else if args.entries.first().is_some_and(Value::is_boolean) {
                (None, Some(args.flag(0, &[])?))
            } else {
                (Some(args.text(0, &[])?), None)
            };
            (Action::UpdatePartyState { mode, open }, View::Party)
        }
        RpcMethod::PartyChangeQueueMode => (
            Action::UpdateGroup {
                kind: GroupKind::Party,
                settings: GroupSettings {
                    mode: Some(args.text(0, MODE)?),
                    ..Default::default()
                },
            },
            View::Party,
        ),
        RpcMethod::PartyLobbyEnter
        | RpcMethod::QuintPartyLobbyEnter
        | RpcMethod::PartyLobbyExit => (
            Action::SetPartyLobby {
                open: method != RpcMethod::PartyLobbyExit,
            },
            View::Party,
        ),
        RpcMethod::CreateTeam => {
            let (name, settings) = parse_create_team(&args)?;
            (
                Action::CreateGroup {
                    kind: GroupKind::Team,
                    name,
                    settings,
                },
                View::Team,
            )
        }
        RpcMethod::LeaveTeam => (
            Action::LeaveGroup {
                kind: GroupKind::Team,
            },
            View::Team,
        ),
        RpcMethod::QueryTeamInfo => (
            Action::Group {
                kind: GroupKind::Team,
            },
            View::Team,
        ),
        RpcMethod::QueryTeamInvites => (
            Action::GroupInvites {
                kind: GroupKind::Team,
            },
            View::TeamInvites,
        ),
        RpcMethod::TeamInviteSend => (
            Action::Invite {
                kind: GroupKind::Team,
                target: args.id(0, PLAYER_ID)?,
            },
            View::Team,
        ),
        RpcMethod::TeamInviteConfirm | RpcMethod::TeamInviteReject => {
            return resolve_invite(
                community,
                actor,
                &args,
                GroupKind::Team,
                method == RpcMethod::TeamInviteConfirm,
                None,
            )
            .await
            .map(Reply::Standalone);
        }
        RpcMethod::TeamMemberKick => (
            Action::Kick {
                kind: GroupKind::Team,
                target: args.id(0, PLAYER_ID)?,
            },
            View::Team,
        ),
        RpcMethod::CreateGuild => (
            Action::CreateGroup {
                kind: GroupKind::Guild,
                name: args.text(0, &["name", "guildName"])?,
                settings: if args.structured.is_some() {
                    group_settings(&args)?
                } else {
                    GroupSettings {
                        tag: args
                            .field(1, &[])
                            .map(|v| v.as_str().map(str::to_owned).ok_or(Error::Invalid))
                            .transpose()?,
                        ..Default::default()
                    }
                },
            },
            View::Guild,
        ),
        RpcMethod::JoinGuild => (
            Action::JoinOpenGuild {
                group: args.id(0, GROUP_ID)?,
            },
            View::Guild,
        ),
        RpcMethod::ChangeGuildMembership => {
            let join = match args.field(1, &["join", "action"]) {
                Some(value @ Value::String(_)) => {
                    match GuildMembershipChange::deserialize(value).map_err(|_| Error::Invalid)? {
                        GuildMembershipChange::Join => true,
                        GuildMembershipChange::Leave => false,
                    }
                }
                _ => args.flag(1, &["join", "action"])?,
            };
            (
                Action::ChangeGuildMembership {
                    group: args.id(0, GROUP_ID)?,
                    join,
                },
                View::Guild,
            )
        }
        RpcMethod::LeaveGuild => (
            Action::LeaveGroup {
                kind: GroupKind::Guild,
            },
            View::Guild,
        ),
        RpcMethod::QueryGuildInfo | RpcMethod::GuildGetData => {
            let action = match args.field(0, GROUP_ID) {
                Some(_) => Action::GroupById {
                    group: args.id(0, GROUP_ID)?,
                },
                None => Action::Group {
                    kind: GroupKind::Guild,
                },
            };
            (action, View::Guild)
        }
        RpcMethod::QueryGuildInvites => (
            Action::GroupInvites {
                kind: GroupKind::Guild,
            },
            View::GuildInvites,
        ),
        RpcMethod::GuildInviteSend => (
            Action::Invite {
                kind: GroupKind::Guild,
                target: args.id(0, PLAYER_ID)?,
            },
            View::Guild,
        ),
        RpcMethod::GuildInviteConfirm | RpcMethod::GuildInviteReject => {
            return resolve_invite(
                community,
                actor,
                &args,
                GroupKind::Guild,
                method == RpcMethod::GuildInviteConfirm,
                None,
            )
            .await
            .map(Reply::Standalone);
        }
        RpcMethod::GuildMemberKick => (
            Action::Kick {
                kind: GroupKind::Guild,
                target: args.id(0, PLAYER_ID)?,
            },
            View::Guild,
        ),
        RpcMethod::GuildTransferCaptain => (
            Action::TransferOwnership {
                kind: GroupKind::Guild,
                target: args.id(0, PLAYER_ID)?,
            },
            View::Guild,
        ),
        RpcMethod::GuildChangeOfficerStatus => (
            Action::SetRole {
                kind: GroupKind::Guild,
                target: args.id(0, PLAYER_ID)?,
                role: if args.flag(1, &["officer", "isOfficer"])? {
                    Role::Officer
                } else {
                    Role::Member
                },
            },
            View::Guild,
        ),
        RpcMethod::GuildChangeName
        | RpcMethod::GuildChangeTag
        | RpcMethod::ChangeGuildMotto
        | RpcMethod::GuildChangeSettings
        | RpcMethod::GuildInviteOnly => {
            let mut settings = GroupSettings::default();
            match method {
                RpcMethod::GuildChangeName => {
                    settings.name = Some(args.text(0, &["guildName", "name"])?)
                }
                RpcMethod::GuildChangeTag => {
                    settings.tag = Some(args.text(0, &["guildTag", "tag"])?)
                }
                RpcMethod::ChangeGuildMotto => {
                    settings.motto = Some(args.text(0, &["guildMessage", "motto"])?)
                }
                RpcMethod::GuildInviteOnly => {
                    settings.invite_only = Some(args.flag(0, &["guildInviteOnly", "inviteOnly"])?)
                }
                _ => settings = group_settings(&args)?,
            }
            (
                Action::UpdateGroup {
                    kind: GroupKind::Guild,
                    settings,
                },
                View::Guild,
            )
        }
        RpcMethod::GuildSearch => {
            let (filter, empty_as_empty_object) = parse_guild_search(&args)?;
            let nearest_guilds = community.search_guilds_filtered(filter).await?;
            if empty_as_empty_object && nearest_guilds.is_empty() {
                return Ok(Reply::Standalone(serde_json::to_value(Empty {})?));
            }
            return Ok(Reply::Standalone(serde_json::to_value(GuildSearch {
                success: true,
                nearest_guilds,
            })?));
        }
        RpcMethod::GetInventoryGroups | RpcMethod::GetEquipmentSlotInfo => {
            (Action::Inventory, View::Inventory)
        }
        RpcMethod::EquipToSlot => {
            let native = matches!(args.entries.first(), Some(Value::String(group))
                if group == RpcMethod::PlayerGlobalLoadout.as_str());
            let offset = usize::from(native);
            let slot = args.text(offset, SLOT)?;
            if native && (args.entries.len() != 3 || NativeSlot::parse(&slot).is_none()) {
                return Err(Error::Invalid);
            }
            (
                Action::Equip {
                    slot,
                    item: args.item(offset + 1, ITEM)?,
                },
                View::Inventory,
            )
        }
        RpcMethod::EquippedHat
        | RpcMethod::EquippedEmoji
        | RpcMethod::EquippedPingPack
        | RpcMethod::Charm
        | RpcMethod::SocialPingPack => {
            let slot = match method {
                RpcMethod::EquippedHat => NativeSlot::Hat.as_str(),
                RpcMethod::EquippedEmoji => "emoji",
                RpcMethod::Charm => NativeSlot::Charm.as_str(),
                _ => NativeSlot::SocialPingPack.as_str(),
            };
            let action = if args.field(0, ITEM).is_some() {
                Action::Equip {
                    slot: slot.into(),
                    item: args.item(0, ITEM)?,
                }
            } else {
                Action::Inventory
            };
            (action, View::Inventory)
        }
        RpcMethod::PlayerGlobalLoadout => {
            let action = if let Some(payload) = &args.structured {
                let payload = payload
                    .get("playerGlobalLoadout")
                    .unwrap_or(payload)
                    .clone();
                let slots = serde_json::from_value(payload).map_err(|_| Error::Invalid)?;
                Action::SetLoadout { slots }
            } else if args.entries.is_empty() {
                Action::Inventory
            } else {
                return Err(Error::Invalid);
            };
            (action, View::Inventory)
        }
        RpcMethod::GetQuestDisplayDataForPlayer => {
            (Action::Quests { category: None }, View::Quests)
        }
        RpcMethod::GetQuestDisplayDataForPlayerAndType => (
            Action::Quests {
                category: Some(args.text(0, &["category", "questType", "type"])?),
            },
            View::Quests,
        ),
        RpcMethod::RedeemQuestForPlayer => (
            Action::ClaimQuest {
                quest: args.text(0, &["questId", "id"])?,
            },
            View::Quests,
        ),
        RpcMethod::SkipQuestForPlayer => (
            Action::SkipQuest {
                quest: args.text(0, &["questId", "id"])?,
            },
            View::Quests,
        ),
        _ => return Err(Error::Unsupported),
    };
    let mut refresh = match &action {
        Action::RequestFriend { target } | Action::RemoveFriend { target } => vec![actor, *target],
        Action::ResolveFriend { requester, .. } => vec![actor, *requester],
        Action::FavoriteFriend { .. } | Action::SetReceivePresence { .. } => vec![actor],
        _ => Vec::new(),
    };
    let publish_presence = matches!(
        action,
        Action::SetPresence { .. } | Action::SetInvisible { .. }
    );
    let data = if super::party_notify::is_mutation(&action) {
        super::party_notify::execute(community, notify, actor, action).await?
    } else {
        match community.execute(actor, action).await {
            Ok(data) => data,
            Err(
                halcyon_community::CommunityError::Missing(_)
                | halcyon_community::CommunityError::Forbidden,
            ) if native_info => {
                return Ok(Reply::Standalone(serde_json::to_value(Empty {})?));
            }
            Err(error) => return Err(error.into()),
        }
    };
    if native_empty
        && (data.is_null()
            || (matches!(view, View::GuildInvites | View::TeamInvites)
                && array(&data, "items").is_empty())
            || (native_info && group_kind(&data) != Some(GroupKind::Guild)))
    {
        return Ok(Reply::Standalone(serde_json::to_value(Empty {})?));
    }
    if let Some(notify) = notify {
        if publish_presence {
            refresh.extend(
                array(&data, "friends")
                    .iter()
                    .filter_map(|entry| Uuid::parse_str(entry["playerId"].as_str()?).ok()),
            );
        }
        if !refresh.is_empty()
            && let Err(error) = notify.refresh_friends(refresh).await
        {
            tracing::warn!(%error, "local friends refresh could not be published");
        }
    }
    if matches!(view, View::Guild) && !data.is_null() && group_kind(&data) != Some(GroupKind::Guild)
    {
        return Err(Error::Invalid);
    }
    let projects_profile = matches!(view, View::Quests);
    let value = match view {
        View::Ack => basic(),
        View::Friends => friends(data),
        View::Party | View::Team | View::Guild => group(view, data, actor),
        View::PartyInvites | View::TeamInvites | View::GuildInvites => {
            let invitations =
                Items::<halcyon_community::views::Invitation>::deserialize(data)?.items;
            let pending = match view {
                View::PartyInvites => PendingInvites::Party(invitations),
                View::TeamInvites => PendingInvites::Team(invitations),
                _ => PendingInvites::Guild(invitations),
            };
            Ok(serde_json::to_value(InviteList {
                success: true,
                pending,
            })?)
        }
        View::Inventory => inventory(data),
        View::Quests => quests(data),
    }?;
    Ok(if projects_profile {
        Reply::PlayerInfo(value)
    } else {
        Reply::Standalone(value)
    })
}

#[derive(Serialize)]
struct InviteList {
    success: bool,
    #[serde(flatten)]
    pending: PendingInvites,
}

#[derive(Serialize)]
enum PendingInvites {
    #[serde(rename = "pendingPartyInvites")]
    Party(Vec<halcyon_community::views::Invitation>),
    #[serde(rename = "pendingTeamInvites")]
    Team(Vec<halcyon_community::views::Invitation>),
    #[serde(rename = "pendingGuildInvites")]
    Guild(Vec<halcyon_community::views::Invitation>),
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GuildSearch {
    success: bool,
    nearest_guilds: Vec<GuildListingWithProgression>,
}

fn group_kind(value: &Value) -> Option<GroupKind> {
    GroupKind::deserialize(value.get("kind")?).ok()
}

async fn resolve_invite(
    community: &Community,
    actor: Uuid,
    args: &Args<'_>,
    kind: GroupKind,
    accept: bool,
    notify: Option<&halcyon_platform::AppState>,
) -> Result<Value, Error> {
    let id = args.id(0, GROUP_ID)?;
    let observed = community
        .execute(actor, Action::GroupById { group: id })
        .await?;
    if group_kind(&observed) != Some(kind) {
        return Err(Error::Invalid);
    }
    let action = Action::ResolveInvite { group: id, accept };
    let result = if kind == GroupKind::Party {
        super::party_notify::execute(community, notify, actor, action).await?
    } else {
        community.execute(actor, action).await?
    };
    let view = match kind {
        GroupKind::Party => View::Party,
        GroupKind::Team => View::Team,
        GroupKind::Guild => View::Guild,
    };
    if accept {
        group(view, result, actor)
    } else {
        basic()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize)]
    struct HandleArgument<'a> {
        handle: &'a str,
    }
    #[derive(Serialize)]
    struct PresenceArgument {
        invisible: bool,
    }
    #[derive(Serialize)]
    struct PlayerArgument {
        #[serde(rename = "playerUUID")]
        player_uuid: Uuid,
    }
    #[derive(Serialize)]
    struct GuildArgument<'a> {
        name: &'a str,
        tag: &'a str,
    }
    #[derive(Serialize)]
    struct EquipmentArgument<'a> {
        slot: &'a str,
        item: &'a str,
    }

    fn player(name: &str) -> PlayerProfile {
        PlayerProfile {
            player_id: Uuid::new_v4(),
            name: name.into(),
            lobby: None,
        }
    }

    async fn call(
        community: &Community,
        player: &PlayerProfile,
        name: RpcMethod,
        payload: Option<Value>,
    ) -> Result<Value, Error> {
        let mut params = vec![Value::Null];
        params.extend(payload);
        Ok(
            match dispatch(community, player, name, &params, None).await? {
                Reply::Standalone(value) | Reply::PlayerInfo(value) => value,
            },
        )
    }

    #[tokio::test]
    async fn friend_parser_shape_uses_real_requests_presence_and_favorites() {
        let community = Community::open(":memory:".as_ref()).unwrap();
        let harbor = player("Harbor");
        let beacon = player("Beacon");
        for profile in [&harbor, &beacon] {
            community
                .observe_player(profile.player_id, profile.name.clone(), true)
                .await
                .unwrap();
        }
        let empty = call(&community, &harbor, RpcMethod::FriendListAll, None)
            .await
            .unwrap();
        assert_eq!(
            empty,
            serde_json::to_value(FriendList {
                confirmed: Vec::new(),
                pending: Vec::new(),
                num_offline: 0
            })
            .unwrap()
        );
        call(
            &community,
            &harbor,
            RpcMethod::FriendRequestIssueByHandle,
            Some(serde_json::to_value(HandleArgument { handle: "Beacon" }).unwrap()),
        )
        .await
        .unwrap();
        let pending = call(&community, &beacon, RpcMethod::FriendListAll, None)
            .await
            .unwrap();
        assert_eq!(pending["pending"][0]["incoming"], true);
        assert_eq!(
            pending["pending"][0]["playerUUID"],
            harbor.player_id.to_string()
        );
        call(
            &community,
            &beacon,
            RpcMethod::FriendRequestConfirm,
            Some(serde_json::to_value(harbor.player_id).unwrap()),
        )
        .await
        .unwrap();
        call(
            &community,
            &harbor,
            RpcMethod::SetPresenceInvisibility,
            Some(serde_json::to_value(PresenceArgument { invisible: true }).unwrap()),
        )
        .await
        .unwrap();
        call(
            &community,
            &beacon,
            RpcMethod::FriendAddFavorite,
            Some(
                serde_json::to_value(PlayerArgument {
                    player_uuid: harbor.player_id,
                })
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        let friends = call(&community, &beacon, RpcMethod::FriendListAll, None)
            .await
            .unwrap();
        assert_eq!(friends["confirmed"][0]["handle"], "Harbor");
        assert_eq!(friends["confirmed"][0]["favorite"], true);
        assert_eq!(friends["numOffline"], 1);
    }

    #[tokio::test]
    async fn membership_invites_and_real_inventory_have_expected_wire_fields() {
        let community = Community::open(":memory:".as_ref()).unwrap();
        let owner = player("Captain");
        let guest = player("Ranger");
        for profile in [&owner, &guest] {
            community
                .observe_player(profile.player_id, profile.name.clone(), true)
                .await
                .unwrap();
        }
        let guild = call(
            &community,
            &owner,
            RpcMethod::CreateGuild,
            Some(
                serde_json::to_value(GuildArgument {
                    name: "Pathfinders",
                    tag: "PATH",
                })
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        assert_eq!(guild["guildName"], "Pathfinders");
        assert_eq!(guild["members"][0]["isCaptain"], true);
        call(
            &community,
            &owner,
            RpcMethod::GuildInviteSend,
            Some(serde_json::to_value(guest.player_id).unwrap()),
        )
        .await
        .unwrap();
        let invite = &call(&community, &guest, RpcMethod::QueryGuildInvites, None)
            .await
            .unwrap()["pendingGuildInvites"][0]["groupId"];
        assert_eq!(invite, &guild["guildUUID"]);
        assert!(matches!(
            call(
                &community,
                &guest,
                RpcMethod::TeamInviteConfirm,
                Some(invite.clone())
            )
            .await,
            Err(Error::Invalid)
        ));
        let accepted = call(
            &community,
            &guest,
            RpcMethod::GuildInviteConfirm,
            Some(invite.clone()),
        )
        .await
        .unwrap();
        assert_eq!(accepted["numMembers"], 2);
        community
            .define_item(halcyon_community::ItemDefinition {
                id: "wayfinder_badge".into(),
                slot: "badge".into(),
                name: "Wayfinder".into(),
            })
            .await
            .unwrap();
        community
            .award_item(Uuid::new_v4(), guest.player_id, "wayfinder_badge".into(), 1)
            .await
            .unwrap();
        let equipment = call(
            &community,
            &guest,
            RpcMethod::EquipToSlot,
            Some(
                serde_json::to_value(EquipmentArgument {
                    slot: "badge",
                    item: "wayfinder_badge",
                })
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        assert_eq!(equipment["playerGlobalLoadout"]["badge"], "wayfinder_badge");
        assert_eq!(equipment["inventoryGroups"]["badge"][0]["count"], 1);
        assert!(matches!(
            call(&community, &guest, RpcMethod::StoreProcessIAP, None).await,
            Err(Error::Unsupported)
        ));
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct GuildCreateParams<'a> {
        name: &'a str,
        tag: &'a str,
        motto: &'a str,
        invite_only: bool,
        region: &'a str,
        guild_language_code: &'a str,
        guild_type: &'a str,
        minimum_skill_tier: i32,
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct GuildFilterParams<'a> {
        page: u32,
        minimum_skill_tier: i32,
        min_num_members: u32,
        max_num_members: u32,
        guild_type: &'a str,
        guild_language_code: &'a str,
        region: &'a str,
        guild_invite_only: bool,
        name: &'a str,
        tag: &'a str,
    }

    #[derive(Serialize)]
    struct MatchSeat<'a> {
        team: u8,
        victory: bool,
        hero: &'a str,
    }

    #[derive(Serialize)]
    struct MatchResultPayload<'a> {
        reason: &'a str,
        players: BTreeMap<String, MatchSeat<'a>>,
    }

    #[tokio::test]
    async fn guild_team_progression_three_arg_create_team_and_search_filters_persist() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("social-prog.sqlite");
        let community = Community::open(&db_path).unwrap();
        let captain = player("Captain");
        let wingman = player("Wingman");
        let scout = player("Scout");
        for profile in [&captain, &wingman, &scout] {
            community
                .observe_player(profile.player_id, profile.name.clone(), true)
                .await
                .unwrap();
        }

        // 3-arg CreateTeam variants: ("", name, tag) and (name, tag, region) and (name, tag, bool).
        let team_reply = match dispatch(
            &community,
            &captain,
            RpcMethod::CreateTeam,
            &[
                Value::Null,
                Value::String(String::new()),
                Value::String("Aegis".into()),
                Value::String("AEG".into()),
            ],
            None,
        )
        .await
        .unwrap()
        {
            Reply::Standalone(v) | Reply::PlayerInfo(v) => v,
        };
        assert_eq!(team_reply["teamName"], "Aegis");
        assert_eq!(team_reply["teamTag"], "AEG");
        assert_eq!(team_reply["teamFame"], 0);
        assert_eq!(team_reply["teamTier"], 0);

        let team2 = match dispatch(
            &community,
            &scout,
            RpcMethod::CreateTeam,
            &[
                Value::Null,
                Value::String("Horizon".into()),
                Value::String("HRZ".into()),
                Value::String("eu".into()),
            ],
            None,
        )
        .await
        .unwrap()
        {
            Reply::Standalone(v) | Reply::PlayerInfo(v) => v,
        };
        assert_eq!(team2["teamName"], "Horizon");
        assert_eq!(team2["teamTag"], "HRZ");
        assert_eq!(team2["region"], "eu");

        assert!(matches!(
            dispatch(
                &community,
                &wingman,
                RpcMethod::CreateTeam,
                &[
                    Value::Null,
                    Value::String(String::new()),
                    Value::String("   ".into()),
                    Value::String("TAG".into()),
                ],
                None,
            )
            .await,
            Err(Error::Invalid)
        ));

        // Create two guilds with different region/language/type/skill-tier/privacy.
        let g1 = call(
            &community,
            &captain,
            RpcMethod::CreateGuild,
            Some(
                serde_json::to_value(GuildCreateParams {
                    name: "Vanguard Prime",
                    tag: "VGP",
                    motto: "Ranked push",
                    invite_only: false,
                    region: "eu",
                    guild_language_code: "DE",
                    guild_type: "GUILD_TYPE_COMPETITIVE",
                    minimum_skill_tier: 6,
                })
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        let g1_id = g1["guildUUID"].as_str().unwrap().to_owned();
        call(
            &community,
            &wingman,
            RpcMethod::JoinGuild,
            Some(Value::String(g1_id.clone())),
        )
        .await
        .unwrap();

        call(
            &community,
            &scout,
            RpcMethod::CreateGuild,
            Some(
                serde_json::to_value(GuildCreateParams {
                    name: "Night Watch",
                    tag: "NWT",
                    motto: "Casual",
                    invite_only: true,
                    region: "na",
                    guild_language_code: "EN",
                    guild_type: "GUILD_TYPE_ANY",
                    minimum_skill_tier: -2,
                })
                .unwrap(),
            ),
        )
        .await
        .unwrap();

        // Simulate completed match involving captain (in g1 + Aegis team) and wingman (in g1).
        let finish_payload = serde_json::to_value(MatchResultPayload {
            reason: "completed",
            players: BTreeMap::from([
                (
                    captain.player_id.to_string(),
                    MatchSeat {
                        team: 0,
                        victory: true,
                        hero: "Ringo",
                    },
                ),
                (
                    wingman.player_id.to_string(),
                    MatchSeat {
                        team: 0,
                        victory: true,
                        hero: "Ardan",
                    },
                ),
            ]),
        })
        .unwrap();
        community
            .orm_transaction(move |db| {
                halcyon_storage::ce_stats::record_match_finished(
                    db,
                    "room-guild-prog",
                    Some("ranked_5v5"),
                    &[captain.player_id.to_string(), wingman.player_id.to_string()],
                    Some(&finish_payload),
                )?;
                Ok(())
            })
            .await
            .unwrap();

        let guild_info = call(
            &community,
            &captain,
            RpcMethod::QueryGuildInfo,
            Some(Value::String(g1_id.clone())),
        )
        .await
        .unwrap();
        assert_eq!(guild_info["guildFame"], 250);
        assert_eq!(guild_info["guildXp"], 250);
        assert_eq!(guild_info["guildLevel"], 3);
        assert_eq!(guild_info["seasonChestLevel"], 2);

        let team_info = call(&community, &captain, RpcMethod::QueryTeamInfo, None)
            .await
            .unwrap();
        assert_eq!(team_info["teamFame"], 100);
        assert_eq!(team_info["teamTier"], 1);

        // Filtered GuildSearch matches Vanguard Prime with region/lang/type/tier/member-count/tag.
        let search_eu = call(
            &community,
            &scout,
            RpcMethod::GuildSearch,
            Some(
                serde_json::to_value(GuildFilterParams {
                    page: 1,
                    minimum_skill_tier: 5,
                    min_num_members: 2,
                    max_num_members: 10,
                    guild_type: "GUILD_TYPE_COMPETITIVE",
                    guild_language_code: "DE",
                    region: "eu",
                    guild_invite_only: false,
                    name: "",
                    tag: "vgp",
                })
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        assert_eq!(search_eu["nearestGuilds"][0]["id"], g1_id);
        assert_eq!(search_eu["nearestGuilds"][0]["fame"], 250);
        assert_eq!(search_eu["nearestGuilds"][0]["seasonChestLevel"], 2);

        // Private filter matches Night Watch.
        let search_private = call(
            &community,
            &captain,
            RpcMethod::GuildSearch,
            Some(
                serde_json::to_value(GuildFilterParams {
                    page: 1,
                    minimum_skill_tier: -2,
                    min_num_members: 0,
                    max_num_members: 50,
                    guild_type: "GUILD_TYPE_ANY",
                    guild_language_code: "EN",
                    region: "na",
                    guild_invite_only: true,
                    name: "Night",
                    tag: "",
                })
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        assert_eq!(search_private["nearestGuilds"][0]["tag"], "NWT");
    }
}
