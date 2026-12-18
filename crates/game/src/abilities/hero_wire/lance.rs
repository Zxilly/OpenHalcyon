//! Lance's ARAL publisher pairs the resource debit with the play. Reuse
//! the same child and status lifetime tracking as Blitz for the rest.
use super::*;
use halcyon_data::ability_profiles::LANCE_IMPALE_RANGE;
use halcyon_protocol::{Fields, Opcode};

/// 0416, (Impale marker + 753), 752, 0403 in both archived ARAL matches.
/// Move only this actor's dash. Unrelated displacements stay in phase 2.
pub(super) fn order_dash(batch: &mut [Message], actor: u32, dash: usize) {
    if let Some(offset) = batch[dash + 1..].iter().position(|message| {
        message.is(Opcode::ApplyBuffCompact)
            && matches!(message.fields(), Ok(Fields::BuffApplication(buff))
                if buff.prefix.target == actor && buff.prefix.source == actor
                    && buff.prefix.definition == BuffDefinition::LanceStaminaPause.as_raw())
    }) {
        batch[dash..=dash + 1 + offset].rotate_left(1);
    }
}

pub(in crate::abilities) fn impale_aim(origin: Position, target: Position) -> Position {
    let (dx, dy) = (target.x - origin.x, target.y - origin.y);
    let distance = dx.hypot(dy);
    let dir = if distance <= 0.0001 {
        (1., 0.)
    } else {
        (dx / distance, dy / distance)
    };
    landing_point(origin, dir)
}

pub(super) fn landing_point(origin: Position, dir: (f32, f32)) -> Position {
    Position {
        x: origin.x + dir.0 * LANCE_IMPALE_RANGE,
        y: origin.y + dir.1 * LANCE_IMPALE_RANGE,
    }
}

#[test]
fn lance_dash_timings_and_pause_bodies_match_all_75_releases() {
    use crate::modes::aral::fixtures::bytes;
    use halcyon_data::ability_profiles::{
        LANCE_IMPALE_SECONDS, LANCE_IMPALE_STAMINA_PAUSE, LANCE_ROLL_SECONDS,
        LANCE_ROLL_STAMINA_PAUSE,
    };
    use halcyon_protocol::{ForcedMove, PlayPointAbilityBody, PositionBody};
    // ff8a37e1, b98d3255. Columns are sample ordinal, point play,
    // origin correction, actual dash and the self-effect preceding it.
    let mut counts = [0; 2];
    let hero = EntityTemplate::Lance.as_raw();
    for line in include_str!("../../modes/aral/fixtures/aral_lance.tsv").lines() {
        let [_, play, origin, dash, pause]: [&str; 5] = line
            .split_whitespace()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let play = PlayPointAbilityBody::read_exact_or_padded(&bytes(play)).unwrap();
        let origin = PositionBody::read_body(&bytes(origin)).unwrap();
        let dash = ForcedMove::read_exact_or_padded(&bytes(dash)).unwrap();
        let captured = Message::known(Opcode::ApplyBuffCompact, bytes(pause));
        let Fields::BuffApplication(app) = captured.fields().unwrap() else {
            panic!("{line}")
        };
        assert_eq!(
            [
                play.actor,
                origin.actor,
                app.prefix.source,
                app.prefix.target
            ],
            [dash.actor; 4]
        );
        let (seconds, delay) =
            if Some(play.selector) == catalog::primary_selector(hero, AbilitySlot::A) {
                counts[0] += 1;
                let reach = (play.coordinates[0] - origin.x).hypot(play.coordinates[2] - origin.y);
                assert!((reach - LANCE_IMPALE_RANGE).abs() < 0.001, "{line}");
                (LANCE_IMPALE_SECONDS, LANCE_IMPALE_STAMINA_PAUSE)
            } else {
                assert_eq!(
                    Some(play.selector),
                    catalog::primary_selector(hero, AbilitySlot::C)
                );
                counts[1] += 1;
                (LANCE_ROLL_SECONDS, LANCE_ROLL_STAMINA_PAUSE)
            };
        let planar = (dash.destination[0] - origin.x).hypot(dash.destination[2] - origin.y);
        let distance = if Some(play.selector) == catalog::primary_selector(hero, AbilitySlot::C) {
            planar.hypot(dash.destination[1])
        } else {
            planar
        };
        assert!(
            (distance / dash.speed - seconds).abs() <= 0.000001,
            "{line}"
        );
        let mut actual = packets::apply_buff(
            dash.actor,
            dash.actor,
            app.prefix.instance,
            BuffDefinition::LanceStaminaPause,
            delay,
        )
        .unwrap();
        actual.pad_transport_body();
        assert_eq!(actual.body, captured.body, "{line}");
    }
    assert_eq!(counts, [34, 41]);
}
