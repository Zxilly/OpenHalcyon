use crate::Message;
use crate::replication::{Batch, messages::wire_id};
use halcyon_data::EntityTemplate;
use halcyon_protocol::ce::NativeMode;
use halcyon_sim::{Entity, Kind};
use std::{collections::HashSet, sync::OnceLock};

mod profiles;

pub(crate) fn sigil(source: u32, seconds: f32) -> Message {
    halcyon_protocol::ModifyCooldownBody::from_mode(
        u32::from(wire_id(source)),
        fnv1a_32("Ability__Lyra__A"),
        seconds,
        halcyon_protocol::CooldownMode::Set,
    )
    .encode_padded()
}

enum ModeSet {
    Blitz,
    Aral,
    Solo,
    Both,
}

impl ModeSet {
    fn includes(&self, mode: NativeMode) -> bool {
        matches!(
            (self, mode),
            (Self::Blitz, NativeMode::Blitz)
                | (Self::Aral | Self::Both, NativeMode::Aral)
                | (Self::Solo | Self::Both, NativeMode::SoloBots)
        )
    }
}

struct Opening {
    template: EntityTemplate,
    modes: ModeSet,
    rows: &'static [Row],
}

#[derive(Clone, Copy)]
enum Preset {
    EmoteFive,
    EmoteHalf,
    Ability,
    Ultimate,
    Internal,
    AlternateOne,
    AlternateZero,
    MovementVariant,
    SharedHalf,
    SharedSixTenths,
    SharedSevenTenths,
    SharedEightTenths,
}

impl Preset {
    fn operands(self) -> (f32, [u8; 6]) {
        use Preset::*;
        const SHARED: [u8; 6] = [1, 1, 0, 0, 0, 1];
        match self {
            EmoteFive => (5.0, [1, 1, 1, 0, 1, 0]),
            EmoteHalf => (0.5, [1, 1, 1, 0, 1, 0]),
            Ability => (0.0, [0, 0, 1, 0, 1, 0]),
            Ultimate => (0.0, [0, 0, 1, 1, 1, 0]),
            Internal => (0.0, [1, 1, 1, 1, 0, 0]),
            AlternateOne => (1.0, [1, 1, 1, 0, 1, 1]),
            AlternateZero => (0.0, [1, 1, 1, 0, 0, 0]),
            MovementVariant => (0.0, [0, 0, 1, 0, 0, 0]),
            SharedHalf => (0.5, SHARED),
            SharedSixTenths => (0.6, SHARED),
            SharedSevenTenths => (0.7, SHARED),
            SharedEightTenths => (0.8, SHARED),
        }
    }
}

#[derive(Clone, Copy)]
struct Row {
    key: u32,
    preset: Preset,
}

impl Row {
    const fn raw(key: u32, preset: Preset) -> Self {
        Self { key, preset }
    }

    fn payload(self) -> [u8; 18] {
        let (configured, flags) = self.preset.operands();
        // The opening value at +4 is positive zero for every recorded hero.
        halcyon_protocol::InitCooldownBody {
            owner: 0,
            key: self.key,
            value: 0.0,
            config_value: configured,
            flags,
        }
        .encode_payload()
    }
}

/// FNV-1a 32-bit hash over a case-sensitive Android definition name.
pub(super) const fn fnv1a_32(name: &str) -> u32 {
    let bytes = name.as_bytes();
    let mut hash = 0x811c9dc5u32;
    let mut i = 0;
    while i < bytes.len() {
        hash = (hash ^ bytes[i] as u32).wrapping_mul(0x01000193);
        i += 1;
    }
    hash
}

pub(crate) const ALPHA_REBOOT_KEY: u32 = fnv1a_32("Reboot");
pub(crate) fn alpha_reboot_timer(owner: u32, remaining: f32) -> halcyon_protocol::InitCooldownBody {
    let (config_value, mut flags) = Preset::Internal.operands();
    flags[0] = u8::from(remaining == 0.);
    halcyon_protocol::InitCooldownBody {
        owner,
        key: ALPHA_REBOOT_KEY,
        value: remaining,
        config_value,
        flags,
    }
}

const fn row(name: &str, preset: Preset) -> Row {
    Row::raw(fnv1a_32(name), preset)
}

const FLASK_KEY: u32 = fnv1a_32("Ability__Item__HealingFlask");
const TOTEM_KEY: u32 = fnv1a_32("Ability__Item__VisionTotem");
const SPRINT_KEY: u32 = fnv1a_32("Ability__Item__SprintBoots");
const ITEM_COOLDOWN_GROUP: u8 = 2;
pub(crate) const SHARED_ATTACK_KEY: u32 = 0xd60c_580b;

/// In c65272bb these five heroes have nonzero shared timers without a
/// preceding 0428. The 22 ordinary attacks follow the attack period within
/// one simulation tick. Tony's two empowered swings have shorter periods.
/// Use the combat deadline, not the newest 0415 or the registration value:
/// at 100.029 s Skye's new windup still shows the previous shot's timer.
pub(crate) fn rise_attack_timer(
    world: &halcyon_sim::World,
    index: usize,
) -> Option<halcyon_protocol::InitCooldownBody> {
    use EntityTemplate::{Alpha, Idris, Inara, Skye, Tony};
    let actor = &world.entities[index];
    if !world.is_5v5_enabled()
        || !matches!(
            EntityTemplate::from_raw(actor.type_id),
            Some(Alpha | Idris | Inara | Skye | Tony)
        )
    {
        return None;
    }
    let ticks = world.basic_attack_recovery_ticks(actor.id)?;
    if ticks == 0 {
        return None;
    }
    let profile = profiles::ALL
        .iter()
        .find(|p| p.template.as_raw() == actor.type_id && p.modes.includes(NativeMode::SoloBots))?;
    let shared = profile
        .rows
        .iter()
        .find(|row| row.key == SHARED_ATTACK_KEY)?;
    let (config_value, mut flags) = shared.preset.operands();
    const READY: usize = 0;
    flags[READY] = 0;
    Some(halcyon_protocol::InitCooldownBody {
        owner: u32::from(wire_id(actor.id)),
        key: shared.key,
        value: ticks as f32 / halcyon_sim::TICK_HZ as f32,
        config_value,
        flags,
    })
}

pub(crate) fn is_stormguard(template: u32) -> bool {
    use halcyon_sim::BasicItem;
    matches!(
        BasicItem::from_template(template),
        Some(BasicItem::StormguardBanner | BasicItem::Stormcrown)
    )
}

pub(crate) fn rise_inventory_key(key: u32) -> bool {
    matches!(
        key,
        FLASK_KEY | TOTEM_KEY | SPRINT_KEY | halcyon_sim::STORMGUARD_COOLDOWN_KEY
    )
}

/// The client registers purchased timers ahead of the two starters and the
/// intrinsic hero presets. A shared passive keeps one timer through upgrades.
pub(crate) fn rise_inventory(world: &halcyon_sim::World, index: usize, out: &mut Batch) {
    use halcyon_sim::{AralStarter, BasicItem, STORMGUARD_COOLDOWN_KEY, TICK_HZ};
    let owner = u32::from(wire_id(world.entities[index].id));
    let mut keys = Vec::new();
    for slot in world.hero_item_wire_slots(index).into_iter().rev() {
        let value = slot.cooldown_remaining;
        let (key, config, charges, capacity) =
            if slot.item_id == AralStarter::HealingFlask.grant().template {
                let Some(ticks) = world.flask_cooldown_ticks() else {
                    continue;
                };
                (FLASK_KEY, ticks, slot.charges, 1)
            } else if slot.item_id == AralStarter::VisionTotem.grant().template {
                let Some((capacity, ticks)) = world.cam_recharge_rules(index) else {
                    continue;
                };
                (TOTEM_KEY, ticks, slot.charges, capacity)
            } else if slot.item_id == BasicItem::SprintBoots.template() {
                let Some(ticks) = world.sprint_boots_cooldown_ticks() else {
                    continue;
                };
                (SPRINT_KEY, ticks, slot.charges, 1)
            } else if is_stormguard(slot.item_id) {
                (STORMGUARD_COOLDOWN_KEY, 0, u8::from(value == 0.), 1)
            } else {
                continue;
            };
        if !keys.contains(&key) {
            keys.push(key);
            out.push(
                halcyon_protocol::InitCooldownBody {
                    owner,
                    key,
                    value,
                    config_value: config as f32 / TICK_HZ as f32,
                    flags: [charges, capacity, ITEM_COOLDOWN_GROUP, 0, 0, 0],
                }
                .encode(),
            );
        }
    }
}

/// Refresh the two 3v3 starters after a reconnect. A fresh 03F3 embeds the
/// item handles, but the local controller would otherwise use Rise's capacity.
pub(crate) fn resume_starters(world: &halcyon_sim::World, index: usize, out: &mut Batch) {
    use halcyon_sim::{AralStarter, TICK_HZ};
    if !world.standard_totem_adjustment() {
        return;
    }
    let id = world.entities[index].id;
    let owner = u32::from(wire_id(id));
    for slot in world.hero_item_wire_slots(index) {
        if slot.item_id == AralStarter::VisionTotem.grant().template
            && let Some((capacity, period)) = world.cam_recharge_rules(index)
        {
            out.push(
                halcyon_protocol::InitCooldownBody {
                    owner,
                    key: TOTEM_KEY,
                    value: slot.cooldown_remaining,
                    config_value: period as f32 / TICK_HZ as f32,
                    flags: [slot.charges, capacity, ITEM_COOLDOWN_GROUP, 0, 0, 0],
                }
                .encode(),
            );
        } else if slot.item_id == AralStarter::HealingFlask.grant().template {
            out.push(Message::cooldown_adjustment(
                owner,
                FLASK_KEY,
                slot.cooldown_remaining,
                halcyon_protocol::CooldownMode::Set,
            ));
        }
    }
}

/// Called immediately after a hero declaration on the initial native scene.
pub(crate) fn opening(batch: &mut Batch, actor: &Entity, mode: NativeMode) {
    if actor.kind != Kind::Hero {
        return;
    }
    let Some(profile) = profiles::ALL
        .iter()
        .find(|p| p.template.as_raw() == actor.type_id && p.modes.includes(mode))
    else {
        return;
    };
    let owner = u32::from(wire_id(actor.id));
    batch.reserve(profile.rows.len());
    for row in profile.rows {
        batch.push(halcyon_protocol::InitCooldownBody::from_payload(owner, row.payload()).encode());
    }
}

/// ARAL 08 #38258..63. Only adjust keys declared by the caster's
/// opening. Internal recast timers and the shared attack timer stay put.
pub(crate) fn clockwork_adjustments(
    actor: u32,
    template: u32,
    reductions: [u64; 3],
    out: &mut Batch,
) {
    let Some(profile) = profiles::ALL
        .iter()
        .find(|p| u32::from(p.template.as_raw()) == template && p.modes.includes(NativeMode::Aral))
    else {
        return;
    };
    let [taunt, dance, withdraw, ..] = profile.rows else {
        return;
    };
    let Some([c, b, a]) = profile.rows.windows(3).find(|rows| {
        matches!(
            (rows[0].preset, rows[1].preset, rows[2].preset),
            (Preset::Ultimate, Preset::Ability, Preset::Ability)
        )
    }) else {
        return;
    };
    let [a_ticks, b_ticks, c_ticks] = reductions;
    for (row, ticks) in [
        (taunt, 0),
        (dance, 0),
        (withdraw, 0),
        (c, c_ticks),
        (b, b_ticks),
        (a, a_ticks),
    ] {
        out.push(
            halcyon_protocol::ModifyCooldownBody::from_mode(
                u32::from(wire_id(actor)),
                row.key,
                -(ticks as f32) / halcyon_sim::TICK_HZ as f32,
                halcyon_protocol::CooldownMode::Adjust,
            )
            .encode_padded(),
        );
    }
}

pub(crate) fn recordable(msg: &Message) -> bool {
    let Ok(body) = halcyon_protocol::InitCooldownBody::read_exact(&msg.body) else {
        return false;
    };
    if !(1500..=1509).contains(&body.owner) {
        return false;
    }
    if body.key == ALPHA_REBOOT_KEY {
        return (0.0..=85.).contains(&body.value)
            && body == alpha_reboot_timer(body.owner, body.value);
    }
    static VERIFIED: OnceLock<HashSet<[u8; 18]>> = OnceLock::new();
    VERIFIED
        .get_or_init(|| {
            profiles::ALL
                .iter()
                .flat_map(|p| p.rows.iter().map(|r| r.payload()))
                .collect()
        })
        .contains(&body.encode_payload())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn clockwork_follows_the_declared_c_b_a_rows_and_skips_recast_timers() {
        use halcyon_protocol::{CooldownMode, ModifyCooldownBody};
        let mut out = Batch::new();
        let hz = halcyon_sim::TICK_HZ;
        clockwork_adjustments(
            1,
            u32::from(EntityTemplate::Blackfeather.as_raw()),
            [hz / 2, hz, 3 * hz],
            &mut out,
        );
        let names = [
            "Ability__Emote_Taunt",
            "Ability__Emote_Dance",
            "Ability__Withdraw",
            "Ability__Blackfeather__C",
            "Ability__Blackfeather__B",
            "Ability__Blackfeather__A",
        ];
        assert_eq!(out.len(), names.len());
        for ((message, name), seconds) in out
            .iter()
            .zip(names)
            .zip([-0.0f32, -0., -0., -3., -1., -0.5])
        {
            let cd = ModifyCooldownBody::read_exact_or_padded(&message.body).unwrap();
            assert_eq!(cd.owner, 1500);
            assert_eq!(cd.key, fnv1a_32(name));
            assert_eq!(cd.cooldown_mode(), Some(CooldownMode::Adjust));
            assert_eq!(cd.value.to_bits(), seconds.to_bits());
        }
        out.clear();
        clockwork_adjustments(1, u32::MAX, [hz; 3], &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn rise_inventory_matches_native_checkpoint_order_charges_and_configuration() {
        use halcyon_sim::BasicItem;
        let data = halcyon_data::GameData::builtin();
        let mut world = halcyon_sim::World::from_data(28, 10, data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        world.purchase(1, BasicItem::SprintBoots).unwrap();
        world.purchase(2, BasicItem::StormguardBanner).unwrap();
        // c65272bb at 10.04 and 20.04, actors 1516/1517 remapped to 1500/1501.
        let mut rows = Batch::new();
        rise_inventory(&world, 0, &mut rows);
        assert_eq!(rows.len(), 3);
        for (row, expected) in rows.iter().zip([
            [
                0x8c, 0x2e, 0xef, 0x5b, 0, 0, 0, 0, 0x43, 0x16, 0, 0, 1, 1, 2, 0, 0, 0,
            ],
            [
                0x6b, 0x3e, 0xbf, 0x4f, 0, 0, 0, 0, 0x43, 0x16, 0, 0, 2, 2, 2, 0, 0, 0,
            ],
            [
                0x1b, 0x18, 0x4a, 0xdf, 0, 0, 0, 0, 0x42, 0xf0, 0, 0, 1, 1, 2, 0, 0, 0,
            ],
        ]) {
            assert!(row.is(crate::Opcode::InitCooldown));
            assert_eq!(&row.body[..4], &[0, 0, 5, 0xdc]);
            assert_eq!(&row.body[4..], &expected);
        }
        rows.clear();
        rise_inventory(&world, 1, &mut rows);
        assert_eq!(rows.len(), 3);
        assert_eq!(
            &rows[0].body[..],
            &[
                0, 0, 5, 0xdd, 0xdb, 0x16, 0x19, 0x49, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 0, 0, 0
            ]
        );
        world.activate_healing_flask(1, 2000).unwrap();
        rows.clear();
        rise_inventory(&world, 0, &mut rows);
        assert_eq!(
            &rows[2].body[8..],
            &[0x42, 0xf0, 0, 0, 0x42, 0xf0, 0, 0, 0, 1, 2, 0, 0, 0]
        );
    }

    #[test]
    fn native_initializers_match_original_aral_and_first_solo_chunk() {
        let mut world = halcyon_sim::World::new(1, 10);
        let hero = &mut world.entities[0];
        for (mode, templates, rows, expected) in [
            (
                NativeMode::Aral,
                30,
                228,
                "7f7c078337111ee4803bac3b030dcd18884f1443353db2e7db08db48c1a239bd",
            ),
            (
                NativeMode::SoloBots,
                9,
                72,
                "ca7626305d8c7a483cdb0acf6bd448eb5398fa581e300fbbf12ea592953dd05b",
            ),
        ] {
            let mut digest = Sha256::new();
            let mut counts = (0, 0);
            for profile in profiles::ALL {
                hero.type_id = profile.template.as_raw();
                let mut batch = Vec::new();
                opening(&mut batch, hero, mode);
                if batch.is_empty() {
                    continue;
                }
                counts.0 += 1;
                counts.1 += batch.len();
                digest.update(hero.type_id.to_be_bytes());
                digest.update([u8::try_from(batch.len()).unwrap()]);
                for mut msg in batch {
                    assert!(msg.is(crate::Opcode::InitCooldown));
                    assert_eq!(msg.body[..4], 1500u32.to_be_bytes());
                    assert!(recordable(&msg));
                    digest.update(&msg.body[4..]);
                    msg.body[8] = 1;
                    assert!(!recordable(&msg));
                }
            }
            assert_eq!(counts, (templates, rows));
            assert_eq!(format!("{:x}", digest.finalize()), expected);
        }
    }

    #[test]
    fn resolved_item_cooldown_hashes_match_cff0_names() {
        assert_eq!(fnv1a_32("Ability__Item__HealingFlask"), 0x1b184adf);
        assert_eq!(fnv1a_32("StormguardBanner"), 0xdb161949);
    }
}
