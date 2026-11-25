use halcyon_sim::{AbilitySlot, CastTarget, Command, Position};

pub fn command(
    slot: &str,
    point: Option<Position>,
    entity: Option<u32>,
) -> Result<Command, &'static str> {
    let (slot, target) = match (slot, point, entity) {
        ("A", Some(point), None) if point.x.is_finite() && point.y.is_finite() => {
            (AbilitySlot::A, CastTarget::Point(point))
        }
        ("B", None, Some(entity)) => (AbilitySlot::B, CastTarget::Entity(entity)),
        ("C", None, None) => (AbilitySlot::C, CastTarget::SelfCast),
        _ => return Err("unsupported Alpha primary cast slot or target form"),
    };
    Ok(Command::Cast { slot, target })
}
