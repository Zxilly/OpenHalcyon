//! ARAL 02 #15106..15112, #18686..18692, #27558..27564.
//! The client attaches projectile 21 to the moving hero in all three
//! slot operands. Bind that projectile before starting the dash.
use super::{
    AbilityWireState, BuffDefinition, GLAIVE_A_PROJ_DEF, Message, Position, View, field, wire_id,
};
use halcyon_protocol::{
    BuffApplication, BuffExtras, BuffPrefix, Fields, ForcedMoveMode, Opcode, ProjectileAction,
};

const SELF_PROJECTILE_SECONDS: f32 = 8. / 30. + 0.1;

pub(in crate::abilities) fn arm(
    source: u32,
    origin: Position,
    state: &mut AbilityWireState,
    out: &mut Vec<Message>,
) {
    field::reveal_cast(source, origin, state, out);
    let actor = wire_id(source).into();
    out.push(
        BuffApplication {
            prefix: BuffPrefix {
                target: actor,
                source: actor,
                instance: state.alloc_buff(),
                definition: BuffDefinition::SelfProjectile.as_raw(),
                duration_bits: BuffPrefix::truncated_duration_bits(SELF_PROJECTILE_SECONDS),
            },
            extras: Some(BuffExtras {
                stacks: 1,
                words: [0, 0, GLAIVE_A_PROJ_DEF.into(), 0],
            }),
            suffix: &[],
        }
        .to_message()
        .expect("Afterburn projectile"),
    );
}

pub(crate) fn order(world: &super::World, view: &View, batch: &mut Vec<Message>) {
    for flight in (0..batch.len()).rev() {
        if !batch[flight].is(Opcode::FireProjectile) {
            continue;
        }
        let Ok(Fields::Projectile(ProjectileAction::FireTracked(fire))) = batch[flight].fields()
        else {
            continue;
        };
        if fire.operand != GLAIVE_A_PROJ_DEF {
            continue;
        }
        let Some((index, actor)) = batch[..flight].iter().enumerate().find_map(|(i, m)| {
            let d = m.forced_move()?;
            let actor = d.actor.checked_sub(u32::from(wire_id(0)))?;
            (d.mode == ForcedMoveMode::Dash && view.slot(actor) == Some(fire.slots[0]))
                .then_some((i, actor))
        }) else {
            continue;
        };
        batch[index..=flight].rotate_right(1);
        if world.is_aral_lane()
            && let Some(i) = world.entities.gameplay_index(actor)
        {
            // #15107 and #15112 are the same 042E. The second anchors
            // the 0403, including when an unrelated hero also moved.
            let p = world.entities.position(i);
            let anchor = Message::position(wire_id(actor), p.x, p.y);
            let at = index + 2;
            if batch.get(at) != Some(&anchor) {
                if let Some(offset) = batch[at..].iter().position(|m| m == &anchor) {
                    batch[at..=at + offset].rotate_right(1);
                } else {
                    batch.insert(at, anchor);
                }
            }
        }
    }
}
