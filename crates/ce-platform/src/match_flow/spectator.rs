use halcyon_platform::{LobbyPhase, PlayerProfile};
use serde_json::Value;
use uuid::Uuid;

use crate::{ClientBuild, Error, Platform};

pub(crate) async fn begin(
    platform: &Platform,
    build: ClientBuild,
    session: &str,
    params: &[Value],
) -> Result<Value, Error> {
    let target = params.get(1).ok_or(Error::Invalid)?;
    let object;
    let target = if let Some(raw) = target.as_str().filter(|s| s.trim_start().starts_with('{')) {
        object = serde_json::from_str::<Value>(raw).map_err(|_| Error::Invalid)?;
        &object
    } else {
        target
    };
    let friend = if let Some(handle) = target
        .as_object()
        .and_then(|fields| fields.get("handle").or_else(|| fields.get("playerHandle")))
        .and_then(Value::as_str)
    {
        platform.community.resolve_handle(handle.to_owned()).await?
    } else {
        let id = target
            .as_str()
            .or_else(|| {
                ["friendUUID", "playerUUID", "friendId", "playerId"]
                    .iter()
                    .find_map(|key| target.get(*key).and_then(Value::as_str))
            })
            .ok_or(Error::Invalid)?;
        Uuid::parse_str(id).map_err(|_| Error::Invalid)?
    };
    if let Some(peers) = &platform.peers
        && peers.spectate_friend(session, friend).await?
    {
        return platform
            .start_session(build, session, &platform.app.profile(session).await?)
            .await;
    }
    platform.app.start_spectating(session, friend).await?;
    platform
        .start_session(build, session, &platform.app.profile(session).await?)
        .await
}

pub(crate) async fn leave(platform: &Platform, session: &str) -> Result<(), Error> {
    if let Some(peers) = &platform.peers
        && peers.leave_spectating(session).await?
    {
        return Ok(());
    }
    platform.app.leave_spectator(session).await?;
    Ok(())
}

pub(crate) async fn exit(
    platform: &Platform,
    build: ClientBuild,
    session: &str,
) -> Result<Value, Error> {
    leave(platform, session).await?;
    platform
        .project_player_info(build, &platform.app.profile(session).await?)
        .await
}

pub(crate) fn is_spectating(profile: &PlayerProfile) -> bool {
    profile
        .lobby
        .as_ref()
        .is_some_and(|lobby| lobby.phase_kind() == Some(LobbyPhase::Spectating))
}
