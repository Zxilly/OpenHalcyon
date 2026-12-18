//! Fearsome Shade. Android v7 and Windows v2 Baptiste CFF0 have the
//! same ability variables and attachment transforms. The two forward
//! sockets also fire the client FX. Only the children carry collision.

pub const SHADE_SPEED: f32 = 9.;
pub const SHADE_RANGE: f32 = 22.;
pub const SHADE_CAST_SECONDS: f32 = 0.7;
/// ARAL 06 #19657 -> #19714. The attack after the wave is at +0.707.
pub const SHADE_LAUNCH_SECONDS: f32 = 0.5;
pub const SHADE_MUZZLES: [&str; 2] = ["ZombieForwardLeft", "ZombieForwardRight"];

// Local (forward, left) in model units. The offsets are relative to
// the caster's facing, not the slightly different shot direction.
const SOCKETS: [(f32, f32); 8] = [
    (20., 90.),
    (50., 35.),
    (50., -35.),
    (20., -90.),
    (35., 180.),
    (35., 145.),
    (35., -145.),
    (35., -180.),
];

pub fn shade_offsets(facing: [f32; 2], army: bool) -> impl Iterator<Item = [f32; 2]> {
    const MODEL_SCALE: f32 = 0.0135;
    let [x, z] = facing;
    SOCKETS
        .into_iter()
        .take(if army { 8 } else { 4 })
        .map(move |(forward, left)| {
            let (forward, left) = (forward * MODEL_SCALE, left * MODEL_SCALE);
            [x * forward - z * left, z * forward + x * left]
        })
}
