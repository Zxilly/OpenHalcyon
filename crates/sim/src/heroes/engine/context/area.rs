//! One geometric selection per release. Capture eligible actors before
//! any damage can change structure protection or move a later victim.
use super::{HeroKitContext, Kind, Position, dir_between};
use crate::ecs::world::basic_attack_collision_radius;

#[derive(Clone, Copy)]
pub(crate) enum Coverage {
    /// Only mobile actors whose center is in range.
    Units,
    /// Reach exposed buildings and the near edge of a unit.
    Attackable,
}

pub(crate) struct Cone {
    origin: Position,
    pub(crate) direction: (f32, f32),
    range: f32,
    threshold: f32,
    near: f32,
}

impl Cone {
    pub(crate) fn directional(origin: Position, aim: Position, range: f32, cosine: f32) -> Self {
        Self {
            origin,
            direction: dir_between(origin, aim),
            range,
            threshold: cosine,
            near: 0.,
        }
    }

    /// The ordinary cone wave also covers the space directly under
    /// the caster. A strictly directional kick does not have that disk.
    pub(crate) fn wave(origin: Position, aim: Position, range: f32, half_angle_deg: f32) -> Self {
        Self {
            near: 0.6,
            ..Self::directional(origin, aim, range, half_angle_deg.to_radians().cos())
        }
    }

    fn contains(&self, pos: Position, radius: f32) -> bool {
        let distance = self.origin.dist(pos);
        if distance > self.range + radius {
            return false;
        }
        if distance <= self.near {
            return true;
        }
        let (dx, dy) = self.direction;
        let forward = dx * (pos.x - self.origin.x) + dy * (pos.y - self.origin.y);
        forward >= distance * self.threshold
    }

    /// Preserve simulation order by default. A phased wave can place
    /// units before heroes after taking this snapshot.
    pub(crate) fn victims(&self, ctx: &HeroKitContext<'_, '_>, coverage: Coverage) -> Vec<usize> {
        coverage.select(ctx, |point, edge| self.contains(point, edge))
    }
}

impl Coverage {
    pub(crate) fn circle(
        self,
        ctx: &HeroKitContext<'_, '_>,
        origin: Position,
        radius: f32,
    ) -> Vec<usize> {
        self.select(ctx, |point, edge| origin.dist(point) <= radius + edge)
    }

    fn select(
        self,
        ctx: &HeroKitContext<'_, '_>,
        contains: impl Fn(Position, f32) -> bool,
    ) -> Vec<usize> {
        let team = ctx.caster_team();
        let room = &ctx.room;
        room.entities
            .iter()
            .enumerate()
            .filter_map(|(i, actor)| {
                if actor.team == team || room.entities.hp(i) <= 0. || room.is_untargetable(i) {
                    return None;
                }
                let radius = match self {
                    Coverage::Units
                        if matches!(actor.kind, Kind::Hero | Kind::Minion | Kind::Neutral) =>
                    {
                        0.
                    }
                    Coverage::Units => return None,
                    Coverage::Attackable => match actor.kind {
                        Kind::Tower | Kind::Crystal if room.structure_protected(actor) => {
                            return None;
                        }
                        Kind::Armory => return None,
                        _ => basic_attack_collision_radius(actor),
                    },
                };
                contains(room.entities.position(i), radius).then_some(i)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_aim_keeps_full_range_and_the_near_circle_is_optional() {
        let start = Position { x: 0., y: 0. };
        let aim = Position { x: 0.25, y: 0. };
        let strict = Cone::directional(start, aim, 5., 0.8);
        let wave = Cone::wave(start, aim, 5., 30.);
        assert!(strict.contains(start, 0.));
        assert!(!strict.contains(Position { x: -0.00001, y: 0. }, 0.));
        assert!(strict.contains(Position { x: 4., y: 3. }, 0.));
        assert!(!strict.contains(Position { x: 3., y: 4. }, 0.));
        for cone in [&strict, &wave] {
            let point = Position { x: 5.25, y: 0. };
            assert!(cone.contains(point, 0.25));
            assert!(!cone.contains(point, 0.24));
            assert!(!cone.contains(Position { x: -1., y: 0. }, 1.));
        }
        let behind = Position { x: -0.6, y: 0. };
        assert!(!strict.contains(behind, 0.));
        assert!(wave.contains(behind, 0.));
    }
}
