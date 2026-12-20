use crate::{Message, abilities::catalog, modes::aral::fixtures::bytes};
use halcyon_protocol::GrantAbilityBody;
use halcyon_sim::{AbilitySlot, Command, World, native_learn_request};

/// Levels count the originating 03F3 and all preceding hero 0434s. Several
/// captures omit one seat's grants. No synthetic grants are added for it.
#[test]
fn all_recorded_grants_fit_the_live_rank_gates() {
    let rows: Vec<_> = include_str!("grants.tsv")
        .lines()
        .skip(1)
        .map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let capture = fields.next().unwrap();
            let index: usize = fields.next().unwrap().parse().unwrap();
            let template: u16 = fields.next().unwrap().parse().unwrap();
            let level: u8 = fields.next().unwrap().parse().unwrap();
            let body = bytes(fields.next().unwrap());
            assert_eq!(fields.next(), None);
            let grant = GrantAbilityBody::read_padded_zero(&body).unwrap();
            (capture, index, template, level, grant, body)
        })
        .collect();
    assert_eq!(rows.len(), 335);
    let mut recorded_ranks = [0; 4];
    for sample in rows.chunk_by(|a, b| a.0 == b.0) {
        let rise = sample[0].0 == "rise";
        let mut world = World::new(26, if rise { 10 } else { 6 });
        if rise {
            world.use_sovereigns_rise_5v5(None).unwrap();
        } else {
            world.use_six_human_roster().unwrap();
            world.use_aral_lane().unwrap();
        }
        world.enable_builtin_hero_kits();
        for (capture, index, template, level, grant, body) in sample {
            let seat = (grant.actor - if rise { 1515 } else { 1500 }) as usize;
            let context = format!("{capture} #{index} hero {template} level {level}");
            let actor = world.entities[seat].id;
            world.entities[seat].type_id = *template;
            let before = world.entities.ability_ranks(seat);
            let points = level.checked_sub(before.iter().sum()).unwrap();
            world.entities.set_level(seat, *level);
            world.entities.set_skill_points(seat, points);
            let mut matching = (0..3).filter_map(|button| {
                native_learn_request(*template, button)
                    .or_else(|| catalog::learn_request(*template, button))
                    .filter(|(_, operand)| u32::from(*operand) == grant.operand)
            });
            let (slot, operand) = matching.next().unwrap_or_else(|| panic!("{context}"));
            assert_eq!(matching.next(), None, "{context}");
            world
                .command(actor, Command::Learn(slot))
                .unwrap_or_else(|e| panic!("{context} {before:?} {slot:?}: {e}"));
            let mut expected = before;
            expected[slot as usize] += 1;
            assert_eq!(world.entities.ability_ranks(seat), expected, "{context}");
            assert_eq!(world.entities.skill_points(seat), points - 1, "{context}");
            let mut message = Message::ability_learned(grant.actor, operand.into());
            message.pad_transport_body();
            assert_eq!(&message.body[..], &body[..], "{context}");
            if slot != AbilitySlot::C && *level == 2 * before[slot as usize] {
                recorded_ranks[usize::from(before[slot as usize] - 1)] += 1;
            }
        }
    }
    assert_eq!(recorded_ranks, [8, 27, 4, 20]);
}
