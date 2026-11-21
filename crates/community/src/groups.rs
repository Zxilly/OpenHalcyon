pub(crate) mod store;

use serde::{Deserialize, Serialize};

use crate::{CommunityError, Result, validated};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    Party,
    Team,
    Guild,
}

impl GroupKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Party => "party",
            Self::Team => "team",
            Self::Guild => "guild",
        }
    }

    pub(crate) fn limit(self) -> u8 {
        match self {
            Self::Party => 10,
            Self::Team => 10,
            Self::Guild => 50,
        }
    }

    pub(crate) fn parse(kind: &str) -> Result<Self> {
        match kind {
            "party" => Ok(Self::Party),
            "team" => Ok(Self::Team),
            "guild" => Ok(Self::Guild),
            _ => Err(CommunityError::Invalid("unknown group type")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Owner,
    Officer,
    Member,
}

impl Role {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Officer => "officer",
            Self::Member => "member",
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupSettings {
    pub name: Option<String>,
    pub tag: Option<String>,
    pub motto: Option<String>,
    pub mode: Option<String>,
    pub invite_only: Option<bool>,
    pub region: Option<String>,
    pub language_code: Option<String>,
    pub guild_type: Option<String>,
    pub minimum_skill_tier: Option<i32>,
}

pub(crate) fn require_owner(role: &str) -> Result<()> {
    if role == Role::Owner.as_str() {
        Ok(())
    } else {
        Err(CommunityError::Forbidden)
    }
}

pub(crate) fn validate_settings_scope(kind: GroupKind, settings: &GroupSettings) -> Result<()> {
    if kind == GroupKind::Party
        && (settings.tag.is_some()
            || settings.motto.is_some()
            || settings.invite_only.is_some()
            || settings.region.is_some()
            || settings.language_code.is_some()
            || settings.guild_type.is_some()
            || settings.minimum_skill_tier.is_some())
    {
        return Err(CommunityError::Invalid(
            "guild or team settings cannot apply to a party",
        ));
    }
    if kind == GroupKind::Team
        && (settings.language_code.is_some()
            || settings.guild_type.is_some()
            || settings.minimum_skill_tier.is_some())
    {
        return Err(CommunityError::Invalid("guild settings require a guild"));
    }
    if kind != GroupKind::Party && settings.mode.is_some() {
        return Err(CommunityError::Invalid("queue mode requires a party"));
    }
    Ok(())
}

fn validated_token(value: String, max: usize, err: &'static str) -> Result<String> {
    let value = validated(value, max, true)?;
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(CommunityError::Invalid(err));
    }
    Ok(value)
}

pub(crate) fn normalize_settings(settings: GroupSettings) -> Result<GroupSettings> {
    let name = settings
        .name
        .map(|value| validated(value, 48, true))
        .transpose()?;
    let tag = settings
        .tag
        .map(|value| validated(value, 8, false))
        .transpose()?;
    let motto = settings
        .motto
        .map(|value| validated(value, 180, false))
        .transpose()?;
    let mode = settings
        .mode
        .map(|value| {
            let value = validated(value, 32, false)?;
            if !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Err(CommunityError::Invalid("invalid party queue mode"));
            }
            Ok(value)
        })
        .transpose()?;
    let region = settings
        .region
        .map(|value| {
            Ok::<_, CommunityError>(
                validated_token(value, 16, "invalid group region")?.to_ascii_lowercase(),
            )
        })
        .transpose()?;
    let language_code = settings
        .language_code
        .map(|value| {
            Ok::<_, CommunityError>(
                validated_token(value, 16, "invalid guild language code")?.to_ascii_uppercase(),
            )
        })
        .transpose()?;
    let guild_type = settings
        .guild_type
        .map(|value| validated_token(value, 48, "invalid guild type"))
        .transpose()?;
    if let Some(tier) = settings.minimum_skill_tier
        && !(-2..=29).contains(&tier)
    {
        return Err(CommunityError::Invalid("invalid minimum skill tier"));
    }
    Ok(GroupSettings {
        name,
        tag,
        motto,
        mode,
        invite_only: settings.invite_only,
        region,
        language_code,
        guild_type,
        minimum_skill_tier: settings.minimum_skill_tier,
    })
}
