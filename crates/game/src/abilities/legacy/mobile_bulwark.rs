//! Legacy replay acceptance for the original 22..199 slot allocator.
//! Live fields use hero_wire::bulwark and the shared child slots.
use crate::{Message, Opcode};
use halcyon_protocol::{EntitySpawnBody, EntityStatMask, OrbitAction, ZoneAction};

const GROUND: u32 = 0x3d192e1f;
const END_HEIGHT: u32 = 0x3f86630b;
const BULWARK_TEMPLATE: u32 = 272;
const BULWARK_SKIN: u32 = 0x34bd_643e;

pub(crate) fn recordable(m: &Message) -> bool {
    let dynamic = |id: u32| (2084..=65535).contains(&id);
    let hero = |id: u32| (1500..=1509).contains(&id);
    let finite = |value: u32| f32::from_bits(value).is_finite();
    match m.known_opcode() {
        Some(Opcode::EntitySpawn) => {
            let Ok(spawn) = EntitySpawnBody::read_body(&m.body) else {
                return false;
            };
            spawn.template == BULWARK_TEMPLATE
                && spawn.skin == BULWARK_SKIN
                && dynamic(spawn.actor)
                && spawn.position[0].is_finite()
                && spawn.position[1].to_bits() == GROUND
                && spawn.position[2].is_finite()
                && spawn.forward[0].is_finite()
                && spawn.forward[1].to_bits() == 0
                && spawn.forward[2].is_finite()
                && spawn.hp.to_bits() == 0
                && spawn.max_hp.to_bits() == 0
                && spawn.reserved_44 == [0; 8]
                && spawn.radius.to_bits() == 0
                && spawn.reserved_56 == [0; 8]
                && spawn.word64.to_bits() == 0
                && spawn.reserved_68 == [0; 16]
                && spawn.word84.to_bits() == 0
                && spawn.visibility_required == EntitySpawnBody::BULWARK_VISIBILITY_REQUIRED
                && matches!(
                    spawn.visibility_mask,
                    [0, 1, 0, 0, 0, 0, 0, 0] | [0, 0, 1, 0, 0, 0, 0, 0]
                )
                && spawn.visibility_aux == [0; 8]
                && hero(spawn.word112)
                && (22..=199).contains(&spawn.slot)
                && spawn.stat_mask() == EntityStatMask::Pristine
                && spawn.flag118 == 0
                && spawn.level == 1
                && spawn.lane_index == EntitySpawnBody::NO_LANE_INDEX
                && matches!(spawn.team_index, 1 | 2)
        }
        Some(Opcode::ApplyBuffCompact) => {
            matches!(m.fields(),Ok(halcyon_protocol::Fields::BuffApplication(e)) if dynamic(e.prefix.target) && hero(e.prefix.source) && e.prefix.duration_bits==0xbc00 && e.suffix.is_empty() && matches!((e.prefix.definition,e.prefix.instance.checked_sub(e.prefix.target)),(66,Some(1))|(709,Some(2))))
        }
        Some(Opcode::AutoOrbit) => {
            matches!(m.orbit_action(),Some(OrbitAction::Start{actor,unknown:[0,0],center,parameter:0x3e3270a0,position,padding:None}) if dynamic(actor)&&hero(center)&&position.y_bits==GROUND&&finite(position.x_bits)&&finite(position.z_bits))
        }
        Some(Opcode::CancelAutoOrbit) => {
            matches!(m.orbit_action(),Some(OrbitAction::Cancel{actor,position,padding:None}) if dynamic(actor)&&position.y_bits==END_HEIGHT&&finite(position.x_bits)&&finite(position.z_bits))
        }
        Some(Opcode::CreateZoneOfControl) => {
            matches!(m.zone_action(),Some(ZoneAction::Create{id,source,anchor,parameters:[r,c,a],flag:1,suffix:[]}) if dynamic(anchor)&&id==anchor+3&&hero(source)&&r==5.5f32.to_bits()&&c==(-1f32).to_bits()&&finite(a))
        }
        Some(Opcode::DestroyZoneOfControl) => {
            matches!(m.zone_action(),Some(ZoneAction::Destroy{id,suffix:[]}) if dynamic(id.saturating_sub(3)))
        }
        _ => false,
    }
}
