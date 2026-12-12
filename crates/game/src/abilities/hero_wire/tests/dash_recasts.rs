use super::*;
use halcyon_protocol::{ForcedMove, ForcedMoveMode};

#[tokio::test]
async fn recast_precedes_its_own_dash_without_moving_other_play_messages() {
    // ARAL 02 and 03 both carry 0416/3 followed by 0403 mode 0.
    for hero in [EntityTemplate::Amael, EntityTemplate::Inara] {
        let (shared, _, _, _) = setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
        let room = shared.lock().unwrap();
        let motion = |mode| {
            ForcedMove {
                actor: 1500,
                speed: 10.,
                destination: [4., 0., 0.],
                mode,
            }
            .encode()
        };
        let dash = motion(ForcedMoveMode::Dash);
        let play = Message::ability_point_used(1500, [10., 0., 0.], 3);
        let ally = Message::ability_point_used(1501, [4., 0., 0.], 3);
        let mut batch = [dash.clone(), ally.clone(), play.clone()];
        order_dash_plays(&room.world, &mut batch);
        assert_eq!(batch, [play.clone(), ally.clone(), dash.clone()]);
        let b = Message::ability_point_used(1500, [4., 0., 0.], 1);
        let mut batch = [dash.clone(), b.clone()];
        order_dash_plays(&room.world, &mut batch);
        if hero == EntityTemplate::Amael {
            assert_eq!(batch, [b, dash.clone()]);
        } else {
            assert_eq!(batch, [dash.clone(), b]);
        }
        for original in [
            [motion(ForcedMoveMode::Knockback), play.clone()],
            [dash.clone(), ally],
            [
                dash.clone(),
                Message::ability_point_used(1500, [4., 0., 0.], 0),
            ],
            [play, dash],
        ] {
            let mut batch = original.clone();
            order_dash_plays(&room.world, &mut batch);
            assert_eq!(batch, original);
        }
    }
}
