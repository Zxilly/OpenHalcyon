//! Compare the bidirectional fixed layouts against the original prefix and
//! any opaque capture suffix, independently of the transport round trip.
use halcyon_protocol::{
    CampVisibilityBody, DeathBody, Fields, ImpactBody, Message, MoveCmd, Opcode, PositionBody,
    SetMinimapSpawnPhaseBody, VisibilityBody,
};
use std::io;

pub(super) fn verify(message: &Message) -> io::Result<()> {
    let body = &message.body;
    let mut buf = [0; 46]; // Largest supported projectile body after cipher padding.
    let used = match message.known_opcode() {
        Some(Opcode::ModifyVisibility) if matches!(body.len(), 8 | 14) => {
            VisibilityBody::read_body(body)?.write_body(&mut buf)?
        }
        Some(Opcode::CampVisibility) => {
            CampVisibilityBody::read_body(body)?.write_body(&mut buf)?
        }
        Some(Opcode::SetMinimapSpawnPhase)
            if matches!(
                body.len(),
                SetMinimapSpawnPhaseBody::BODY_LEN | SetMinimapSpawnPhaseBody::PADDED_LEN
            ) =>
        {
            SetMinimapSpawnPhaseBody::read_body(body)?.write_body(&mut buf)?
        }
        Some(Opcode::RequestMoveJoystick) => MoveCmd::read_body(body)?.write_body(&mut buf)?,
        Some(Opcode::MoveToCorrection) => PositionBody::read_body(body)?.write_body(&mut buf)?,
        Some(Opcode::ActorDeath) => DeathBody::read_body(body)?.write_body(&mut buf)?,
        Some(Opcode::HealthImpact) => ImpactBody::read_body(body)?.write_body(&mut buf)?,
        Some(
            Opcode::SellItem
            | Opcode::ReorderItem
            | Opcode::RequestActivateItemSelf
            | Opcode::RequestActivateItemTarget
            | Opcode::RequestActivateItemPoint
            | Opcode::ItemActivated,
        ) => {
            let Fields::Live(halcyon_protocol::LiveFields::Item(action)) = message.fields()? else {
                return Err(io::Error::other("unrecognized original item body"));
            };
            let used = action.write_body(&mut buf)?;
            if used != body.len() || Some(action.opcode()) != message.known_opcode() {
                return Err(io::Error::other("item opcode or suffix length mismatch"));
            }
            used
        }
        Some(
            Opcode::FireProjectile
            | Opcode::FirePointProjectile
            | Opcode::FireDirectedProjectile
            | Opcode::DetonateProjectile,
        ) => {
            let Fields::Projectile(p) = message.fields()? else {
                return Ok(());
            };
            let used = p.write_body(&mut buf)?;
            if used != body.len() {
                return Err(io::Error::other("projectile suffix length mismatch"));
            }
            used
        }
        _ => return Ok(()),
    };
    if body.get(..used) != Some(&buf[..used]) {
        return Err(io::Error::other("fixed codec differs from original bytes"));
    }
    Ok(())
}
