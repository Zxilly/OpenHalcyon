//! ARAL 06 carries 16 Bad Mojo launches. 040E copies all three play
//! coordinates, and every witnessed hit has one 0410.
//! 01 and 07 carry 192 Triple Tap launches and 140 early stops. Last Rites
//! pierces targets and reaches the end of its ray without a stop message.
//! Stormforged Spear has 70 ARAL launches and 51 witnessed hits. Only
//! the exact connections that saw a launch may receive its 0410.
use super::AbilityWireState;
use super::{
    PendingProjectileFire, PendingProjectilePayload, View, data_slot, hero_wire_profile, packets,
};
use halcyon_data::EntityTemplate;
use halcyon_protocol::Message;
use halcyon_sim::{AbilitySlot, World};
use halcyon_sim::{
    CombatEvent, Event, Position, ProjectileDefinition, ProjectileEnd, ProjectileId,
    ProjectileLaunchKind,
};

const LANE_HIT_HEIGHT: f32 = f32::from_bits(0x3fd1_8e0d);
const SPEAR_OVERDRIVE_RANK: u8 = 5;
const SPEAR_HEIGHT: f32 = 1.5525;
// All three c65272bb stops use this word, one ULP above adding
// the rounded muzzle offset to F002's rounded ground elevation.
const RISE_SPEAR_HEIGHT: f32 = f32::from_bits(0x3fce_6644);
const CENTER_BODY_HEIGHT: f32 = 1.0125;

pub(crate) struct Flight {
    generation: Option<u64>,
    height: f32,
}

pub(super) struct Recipe {
    hero: EntityTemplate,
    slot: AbilitySlot,
    form: Form,
}

enum Form {
    Mojo,
    Spear,
    Bullet { stop: Option<f32> },
}

/// The generic projector and the contact plan use the same selector.
/// Last Rites pierces, so the client completes it without a 0410.
pub(super) fn recipe(def: ProjectileDefinition) -> Option<Recipe> {
    use ProjectileDefinition::*;
    let (hero, slot, form) = match def {
        BaptisteBadMojo | BaptisteBadMojoEmpowered => {
            (EntityTemplate::Baptiste, AbilitySlot::A, Form::Mojo)
        }
        VaryaSpear => (EntityTemplate::Varya, AbilitySlot::A, Form::Spear),
        CaineTripleTap => (
            EntityTemplate::Caine,
            AbilitySlot::A,
            Form::Bullet {
                stop: Some(LANE_HIT_HEIGHT),
            },
        ),
        CaineExecution => (
            EntityTemplate::Caine,
            AbilitySlot::C,
            Form::Bullet { stop: None },
        ),
        _ => return None,
    };
    Some(Recipe { hero, slot, form })
}

#[derive(Clone, Copy)]
enum Bullet {
    Launch(PendingProjectileFire, Option<f32>),
    End(u32, Option<Position>),
}

impl Bullet {
    fn project(self, view: &mut View, generation: Option<u64>) -> Option<Message> {
        match self {
            Self::Launch(launch, stop) => {
                let message = launch.fire_for_view(view)?;
                if let Some(height) = stop {
                    view.point_flights
                        .insert(launch.proj_id, Flight { generation, height });
                }
                Some(message)
            }
            Self::End(wire, hit) => {
                let flight = view.point_flights.remove(&wire)?;
                if flight.generation != generation {
                    return None;
                }
                packets::detonate_projectile(wire, hit?, flight.height, 1)
            }
        }
    }
}

impl Bullet {
    fn mojo(
        source: u32,
        proj_id: u32,
        def: ProjectileDefinition,
        aim: [f32; 3],
        ground: f32,
    ) -> Self {
        let [x, height, y] = aim;
        Self::Launch(
            PendingProjectileFire {
                source,
                proj_id,
                profile_word: halcyon_data::ability_profiles::DEFAULT_MUZZLE_LOCATOR_HASH,
                baron_tube_instance: None,
                operand: def as u16,
                payload: PendingProjectilePayload::Point {
                    destination: Position { x, y },
                    height,
                    param: 0.,
                },
            },
            Some(ground + CENTER_BODY_HEIGHT),
        )
    }

    fn spear(source: u32, proj_id: u32, cast: super::varya::Spear, rank: u8, ground: f32) -> Self {
        let [x, height, y] = cast.coordinates;
        let (profile, offset) = if cast.quick {
            ("CenterBody", CENTER_BODY_HEIGHT)
        } else {
            ("SpearThrow", SPEAR_HEIGHT)
        };
        let hit_height = if !cast.quick
            && ground.to_bits() == halcyon_protocol::HeroSpawnBody::GROUND_HEIGHT_BITS
        {
            RISE_SPEAR_HEIGHT
        } else {
            ground + offset
        };
        Self::Launch(
            PendingProjectileFire {
                source,
                proj_id,
                profile_word: super::fnv1a_32_const(profile),
                baron_tube_instance: None,
                operand: ProjectileDefinition::VaryaSpear as u16,
                payload: PendingProjectilePayload::Point {
                    destination: Position { x, y },
                    height,
                    param: f32::from(rank == SPEAR_OVERDRIVE_RANK),
                },
            },
            Some(hit_height),
        )
    }
}

/// A point flight is recorded only in the view that received its launch.
/// The terminal action borrows the same connection generation and runs at
/// ProjectileEnded, between the last contact and the resulting rewards.
pub(super) struct Dispatch {
    action: Bullet,
    sight: Option<u8>,
}

impl Dispatch {
    pub(super) fn prepare(
        world: &World,
        state: &mut AbilityWireState,
        aral: bool,
        event: &Event,
    ) -> Option<Self> {
        if let Event::Combat(CombatEvent::ProjectileEnded {
            projectile: id @ ProjectileId::Hero(_),
            source,
            reason,
            target,
            position,
        }) = *event
        {
            let wire = state.take_point(id, source)?;
            let hit = position.filter(|_| reason == ProjectileEnd::Arrived && target.is_some());
            return Some(Self {
                action: Bullet::End(wire, hit),
                sight: None,
            });
        }
        let Event::Combat(CombatEvent::ProjectileSpawned {
            projectile: id @ ProjectileId::Hero(_),
            source,
            slot: Some(slot),
            kind: ProjectileLaunchKind::Point { destination, .. },
            def_override: Some(def),
            origin_actor: None,
        }) = *event
        else {
            return None;
        };
        let recipe = recipe(def)?;
        let index = world.entities.gameplay_index(source)?;
        let actor = &world.entities[index];
        if actor.type_id != recipe.hero.as_raw()
            || slot != recipe.slot
            || state.active_projectiles.contains_key(&id)
        {
            return None;
        }
        let ground = || {
            crate::replication::messages::movement_point(world, world.entities.position(index))[1]
        };
        let aim = [destination.x, packets::GROUND_Y, destination.y];
        let wire = state.projectile_ids.allocate();
        let action = match recipe.form {
            Form::Spear => {
                let cast = state
                    .spear_casts
                    .remove(&source)
                    .unwrap_or(super::varya::Spear {
                        coordinates: aim,
                        quick: false,
                    });
                Bullet::spear(
                    source,
                    wire,
                    cast,
                    world.entities.ability_ranks(index)[super::sim_slot_idx(slot)],
                    ground(),
                )
            }
            Form::Mojo => {
                let coords = state.primary_aim.remove(&source).unwrap_or(aim);
                Bullet::mojo(source, wire, def, coords, ground())
            }
            Form::Bullet { stop } => {
                let spec = hero_wire_profile(actor.type_id)?.slot(data_slot(slot), 0);
                Bullet::Launch(
                    PendingProjectileFire {
                        source,
                        proj_id: wire,
                        profile_word: spec.muzzle_hash(),
                        baron_tube_instance: None,
                        operand: def as u16,
                        payload: PendingProjectilePayload::Point {
                            height: packets::GROUND_Y,
                            destination,
                            param: 0.,
                        },
                    },
                    stop,
                )
            }
        };
        if matches!(action, Bullet::Launch(_, Some(_))) {
            state.track_point(id, source, wire);
        }
        let sight = (aral || world.is_stealthed(index)).then_some(actor.team);
        Some(Self { action, sight })
    }

    pub(super) fn launches(&self) -> bool {
        matches!(self.action, Bullet::Launch(..))
    }

    pub(super) fn arrived(&self) -> bool {
        matches!(self.action, Bullet::End(_, Some(_)))
    }

    pub(super) fn seat(
        &self,
        view: &mut View,
        generation: Option<u64>,
        viewer: u8,
        visible: impl Fn(u32) -> bool,
    ) -> Option<Message> {
        if let Bullet::Launch(shot, _) = self.action
            && (generation.is_none()
                || self
                    .sight
                    .is_some_and(|team| viewer != team && !visible(shot.source)))
        {
            return None;
        }
        self.action.project(view, generation)
    }

    pub(super) fn observer(&self, view: &mut View) -> Option<Message> {
        self.action.project(view, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baptiste_reuses_the_play_height_but_explodes_above_the_launch_ground() {
        use crate::modes::aral::fixtures::indexed;
        use halcyon_protocol::{HeroSpawnBody, Opcode, PlayPointAbilityBody, ProjectileAction};
        let mut counts = [0; 2];
        let mut play = None;
        let mut pending = None;
        for (_, line, message) in indexed(include_str!("../../modes/aral/fixtures/bad_mojo.tsv")) {
            if message.is(Opcode::PlayPointAbility) {
                assert!(play.is_none());
                play = Some((
                    line,
                    PlayPointAbilityBody::read_exact_or_padded(&message.body).unwrap(),
                ));
            }
            if message.is(Opcode::FirePointProjectile) {
                assert!(pending.replace(message.body).is_none());
                continue;
            }
            if !message.is(Opcode::DetonateProjectile) {
                continue;
            }
            let (packet, play) = play.take().unwrap();
            let fire = pending.take().unwrap();
            let end = message.body;
            let Some(ProjectileAction::FirePoint(shot)) =
                ProjectileAction::read_body(Opcode::FirePointProjectile, &fire)
            else {
                panic!("{line}");
            };
            let Some(ProjectileAction::Detonate { position, .. }) =
                ProjectileAction::read_body(Opcode::DetonateProjectile, &end)
            else {
                panic!("{line}");
            };
            let def = match shot.operand {
                6 => {
                    counts[0] += 1;
                    ProjectileDefinition::BaptisteBadMojo
                }
                7 => {
                    counts[1] += 1;
                    ProjectileDefinition::BaptisteBadMojoEmpowered
                }
                _ => panic!("{line}"),
            };
            // The last 03FA / 03FB before the cast supplies the ground.
            // #15496 is the only stop above the flat part of the lane.
            let origin_height = f32::from_bits(if packet == 15536 {
                0x3df8_7926
            } else {
                0x3d19_2e1f
            });
            let launch = Bullet::mojo(1, shot.projectile, def, play.coordinates, origin_height);
            let hit = Bullet::End(
                shot.projectile,
                Some(Position {
                    x: position[0],
                    y: position[2],
                }),
            );
            let mut view = View::default();
            view.declarations(&[HeroSpawnBody::new(399, 0, 1500, 0, 16).encode()]);
            for (action, original) in [(launch, fire), (hit, end)] {
                let mut actual = action.project(&mut view, Some(5)).unwrap();
                assert!(crate::transport::recording::is_recordable_message(
                    actual.clone()
                ));
                actual.pad_transport_body();
                assert_eq!(actual.body, original, "{line}");
            }
            assert!(hit.project(&mut view, Some(5)).is_none());
        }
        assert_eq!(counts, [9, 7]);
    }

    #[test]
    fn varya_flights_copy_the_selected_form_and_only_end_on_witnessed_hits() {
        use crate::modes::aral::fixtures::bytes;
        use halcyon_protocol::{HeroSpawnBody, Opcode, PlayPointAbilityBody, ProjectileAction};
        let fixture = include_str!("../../modes/aral/fixtures/aral_varya_flights.tsv");
        for line in fixture.lines().skip(1) {
            let [_, _, rank, play, fire, end]: [&str; 6] = line
                .split_whitespace()
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            let play = PlayPointAbilityBody::read_exact_or_padded(&bytes(play)).unwrap();
            let fire = bytes(fire);
            let end = bytes(end);
            let Some(ProjectileAction::FirePoint(observed)) =
                ProjectileAction::read_body(Opcode::FirePointProjectile, &fire)
            else {
                panic!("{line}");
            };
            let Some(ProjectileAction::Detonate { position, .. }) =
                ProjectileAction::read_body(Opcode::DetonateProjectile, &end)
            else {
                panic!("{line}");
            };
            let source = 1;
            let mut state = super::super::AbilityWireState::default();
            let mut batch = vec![];
            super::super::varya::begin_spear(&mut state, source, 0, play, &mut batch);
            let cast = state.spear_casts.remove(&source).unwrap();
            let shot = Bullet::spear(
                source,
                observed.projectile,
                cast,
                rank.parse().unwrap(),
                f32::from_bits(0x3d19_2e1f),
            );
            let wire = observed.projectile;
            let hit = Bullet::End(
                wire,
                Some(Position {
                    x: position[0],
                    y: position[2],
                }),
            );
            let mut view = View::default();
            assert!(shot.project(&mut view, Some(1)).is_none());
            view.declarations(&[HeroSpawnBody::new(413, 0, 1500, 0, observed.slots[0]).encode()]);
            assert!(hit.project(&mut view, Some(1)).is_none());
            for (action, expected) in [(shot, fire), (hit, end)] {
                let mut message = action.project(&mut view, Some(1)).unwrap();
                assert!(crate::transport::recording::is_recordable_message(
                    message.clone()
                ));
                message.pad_transport_body();
                assert_eq!(message.body, expected, "{line}");
            }
            assert!(hit.project(&mut view, Some(1)).is_none());
            assert!(shot.project(&mut view, Some(1)).is_some());
            assert!(hit.project(&mut view, Some(2)).is_none());
            assert!(shot.project(&mut view, Some(2)).is_some());
            assert!(
                Bullet::End(wire, None)
                    .project(&mut view, Some(2))
                    .is_none()
            );
            assert!(view.point_flights.is_empty());
        }
    }

    #[test]
    fn caine_flights_match_01_and_only_a_witness_gets_a_hit() {
        let mut view = View::default();
        let shot = |slot, def, proj_id, x, z| {
            let profile = hero_wire_profile(EntityTemplate::Caine.as_raw()).unwrap();
            let Form::Bullet { stop } = recipe(def).unwrap().form else {
                panic!("Caine bullet")
            };
            Bullet::Launch(
                PendingProjectileFire {
                    source: 1,
                    proj_id,
                    profile_word: profile.slot(data_slot(slot), 0).muzzle_hash(),
                    baron_tube_instance: None,
                    operand: def as u16,
                    payload: PendingProjectilePayload::Point {
                        height: packets::GROUND_Y,
                        destination: Position {
                            x: f32::from_bits(x),
                            y: f32::from_bits(z),
                        },
                        param: 0.,
                    },
                },
                stop,
            )
        };
        let a = shot(
            AbilitySlot::A,
            ProjectileDefinition::CaineTripleTap,
            4428,
            0xc02f_9f1c,
            0x412b_cb36,
        );
        let c = shot(
            AbilitySlot::C,
            ProjectileDefinition::CaineExecution,
            7373,
            0x4249_fea2,
            0x40c5_cdc8,
        );
        let hit = Bullet::End(
            4428,
            Some(Position {
                x: f32::from_bits(0xc089_400c),
                y: f32::from_bits(0x4128_aaa6),
            }),
        );
        assert!(a.project(&mut view, Some(1)).is_none());
        view.declarations(&[halcyon_protocol::HeroSpawnBody::new(915, 0, 1500, 0, 16).encode()]);
        assert!(hit.project(&mut view, Some(1)).is_none());
        let fixture = include_str!("../../modes/aral/fixtures/aral_caine_bullets.tsv");
        for (action, row) in [a, hit, c].into_iter().zip(fixture.lines().skip(1)) {
            let mut message = action.project(&mut view, Some(1)).unwrap();
            assert!(crate::transport::recording::is_recordable_message(
                message.clone()
            ));
            message.pad_transport_body();
            let [_, op, body]: [&str; 3] = row
                .split_whitespace()
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            assert_eq!(message.opcode, u16::from_str_radix(op, 16).unwrap());
            assert_eq!(message.body, crate::modes::aral::fixtures::bytes(body));
        }
        assert!(hit.project(&mut view, Some(1)).is_none());
        assert!(a.project(&mut view, Some(1)).is_some());
        assert!(hit.project(&mut view, Some(2)).is_none());
        assert!(a.project(&mut view, Some(2)).is_some());
        assert!(
            Bullet::End(4428, None)
                .project(&mut view, Some(2))
                .is_none()
        );
        assert!(view.point_flights.is_empty());
    }
}

#[test]
fn caine_once_more_preserves_the_duration_of_all_30_aral_dashes() {
    use crate::modes::aral::fixtures::bytes;
    use halcyon_data::ability_profiles::{CAINE_DASH_RANGE, CAINE_DASH_SECONDS};
    use halcyon_protocol::{ForcedMove, PlayPointAbilityBody, PositionBody};
    use halcyon_sim::AbilitySlot;
    let mut clipped = 0;
    let mut total = 0;
    for line in include_str!("../../modes/aral/fixtures/aral_caine_dashes.tsv").lines() {
        let [_, play, origin, dash]: [&str; 4] = line
            .split_whitespace()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let play = PlayPointAbilityBody::read_exact_or_padded(&bytes(play)).unwrap();
        let origin = PositionBody::read_body(&bytes(origin)).unwrap();
        let dash = ForcedMove::read_exact_or_padded(&bytes(dash)).unwrap();
        assert_eq!([play.actor, origin.actor], [dash.actor; 2]);
        assert_eq!(
            Some(play.selector),
            super::catalog::primary_selector(EntityTemplate::Caine.as_raw(), AbilitySlot::B)
        );
        let distance = (dash.destination[0] - origin.x).hypot(dash.destination[2] - origin.y);
        assert!(distance <= CAINE_DASH_RANGE + 0.001);
        clipped += usize::from(distance < CAINE_DASH_RANGE - 0.001);
        let travel = distance.hypot(dash.destination[1]) / dash.speed;
        assert!((travel - CAINE_DASH_SECONDS).abs() < 0.000001, "{line}");
        total += 1;
    }
    assert_eq!((total, clipped), (30, 2));
}
