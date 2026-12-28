//! Sight can be renewed by a hit or a new attack. Only the exact
//! play in this tick may carry its extra visibility and charge grant.
use super::{Message, wire_id};
use crate::{
    Room,
    replication::{Batch, attack_reveal_buff_message},
};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{BuffDefinition, PlayTargetAbilityBody};
use halcyon_sim::{CombatEvent, Event, Kind};

pub(crate) struct AttackReveal {
    pub actor: u32,
    pub(in crate::replication) instance: u32,
    pub(in crate::replication) release: Option<AttackReleaseEffects>,
}

pub(in crate::replication) struct AttackReleaseEffects {
    pub(in crate::replication) event: usize,
    pub(in crate::replication) global: Option<u32>,
    pub(in crate::replication) baron_charge: Option<u32>,
}

// c65272bb contains 42 hero and 18 outer-turret attacks with 61 followed
// by 66. All 298 minion and camp attacks omit 66.
pub(in crate::replication) fn release_reveals_globally(
    rise: bool,
    kind: Kind,
    template: u16,
) -> bool {
    kind == Kind::Hero
        || (rise && kind == Kind::Tower && template == EntityTemplate::OuterTurret5v5.as_raw())
}

/// c65272bb, actor 1523: all 21 default/alternate rocket releases have
/// 043F(590) after 61 and (only against heroes) 66. Despite its name this
/// is not an effect of casting Jump Jets. No quick volley was observed.
fn baron_rocket_charge(
    play: halcyon_protocol::PlayTargetAbilityBody,
    instance: u32,
) -> Option<Message> {
    use halcyon_protocol::{BuffApplication, BuffDefinition, BuffExtras, BuffPrefix};
    let profile = halcyon_data::hero_basic_attack_profile(EntityTemplate::Baron)?;
    if ![profile.default_selector, profile.alt_selector].contains(&play.selector) {
        return None;
    }
    BuffApplication {
        prefix: BuffPrefix::timed_self(play.actor, instance, BuffDefinition::BaronBCharging, 0.5),
        extras: Some(BuffExtras {
            stacks: 0,
            words: [0; 4],
        }),
        suffix: &[0; 4],
    }
    .to_message()
    .ok()
}

#[derive(Default)]
pub(in crate::replication) struct Grants {
    sight: Batch,
    charge: Option<Message>,
}

impl Grants {
    pub(in crate::replication) fn append(&self, witnessed: bool, out: &mut Batch) {
        out.extend_from_slice(&self.sight);
        if witnessed {
            out.extend(self.charge.iter().cloned());
        }
    }
}

impl AttackReveal {
    pub(super) fn event(&self) -> Option<usize> {
        Some(self.release.as_ref()?.event)
    }

    pub(in crate::replication) fn grants(&self, play: Option<PlayTargetAbilityBody>) -> Grants {
        let revealed =
            attack_reveal_buff_message(self.actor, self.instance, BuffDefinition::Revealed);
        let visible = self
            .release
            .as_ref()
            .and_then(|r| r.global)
            .and_then(|instance| {
                attack_reveal_buff_message(self.actor, instance, BuffDefinition::GloballyVisible)
            });
        let charge = self
            .release
            .as_ref()
            .and_then(|r| r.baron_charge)
            .and_then(|id| baron_rocket_charge(play?, id));
        Grants {
            sight: revealed.into_iter().chain(visible).collect(),
            charge,
        }
    }
}

impl Room {
    /// Rona's owner receives a local 61 on the bloodrage hit (the Red Mist
    /// and minimum-rage delivery chains). Teammates see only the release
    /// pair in 8454884c #3453..3466. Do not extend team vision or duplicate
    /// the ordinary grant if contact had to re-establish lost sight.
    pub(in crate::replication) fn bloodrage_owner_contact(
        &self,
        seat: usize,
        events: &[Event],
    ) -> Option<Message> {
        let hero = self.world.entities.view(seat);
        if hero.hp() <= 0.
            || !events.iter().any(|event| matches!(event,
                Event::Progression(halcyon_sim::ProgressionEvent::Bloodrage { id, delta })
                    if *id == hero.id && *delta > 0.
            ))
            || self.world.attack_revealed_this_tick(seat)
            || !events.iter().any(|event| matches!(event,
                Event::Combat(CombatEvent::Damage { source, target, presentation: Some(hit), .. })
                    if *source == hero.id && hit.origin == halcyon_sim::DamageOrigin::BasicAttack
                        && !hit.critical && self.world.entities.gameplay_index(*target)
                            .is_some_and(|i| self.world.entities[i].kind == Kind::Hero)
            ))
        {
            return None;
        }
        attack_reveal_buff_message(
            hero.id,
            self.allocate_combat_buff_instance(),
            BuffDefinition::Revealed,
        )
    }

    pub(crate) fn next_attack_reveals(&mut self, events: &[Event]) -> Vec<AttackReveal> {
        let mut reveals = Vec::new();
        let rise = self.known_queue == Some(halcyon_protocol::ce::KnownQueue::SoloBots);
        let aral = self.legacy_aral();
        for idx in 0..self.world.entities.len() {
            let e = self.world.entities.view(idx);
            if e.hp() > 0.0
                && self.world.attack_revealed_this_tick(idx)
                && wire_id(e.id) != u16::MAX
            {
                let actor = e.id;
                let baron = e.type_id == EntityTemplate::Baron.as_raw();
                let attack = if e.kind == Kind::Hero
                    && (aral || self.is_standard_blitz() || rise || baron)
                {
                    events.iter().enumerate().find_map(|(event, ev)| match *ev {
                        Event::Combat(
                            CombatEvent::Attack { source, target, .. }
                            | CombatEvent::CaineDryFire { source, target },
                        ) if source == actor => {
                            let global =
                                self.world.entities.gameplay_index(target).is_some_and(|i| {
                                    let victim = &self.world.entities[i];
                                    if aral {
                                        // All three ARAL lane templates get only 61.
                                        // Heroes, structures and destructible traps get 61/66.
                                        !EntityTemplate::from_raw(victim.type_id)
                                            .is_some_and(|t| t.is_aral_lane_minion())
                                    } else {
                                        release_reveals_globally(rise, victim.kind, victim.type_id)
                                    }
                                });
                            (aral || baron || global).then_some((event, global))
                        }
                        _ => None,
                    })
                } else if (self.world.is_aral_lane() || self.world.is_solo_rise())
                    && (e.kind == Kind::Tower
                        || e.kind == Kind::Minion
                            && EntityTemplate::from_raw(e.type_id).is_some_and(|t| {
                                t.is_aral_lane_minion() || t.is_solo_lane_minion()
                            }))
                {
                    // An impact can extend simulated sight. Only the release
                    // itself has a wire reveal, before the next actor's play.
                    let Some(index) = events.iter().enumerate().find_map(|(event, ev)| match *ev {
                        Event::Combat(CombatEvent::Attack { source, .. }) if source == actor => {
                            Some(event)
                        }
                        _ => None,
                    }) else {
                        continue;
                    };
                    Some((index, false))
                } else {
                    None
                };
                let release = attack.map(|(event, global)| {
                    if global {
                        self.ability_wire.record_global_reveal(
                            actor,
                            self.world.tick + halcyon_sim::ATTACK_REVEAL_TICKS,
                        );
                    }
                    AttackReleaseEffects {
                        event,
                        global: global.then(|| self.allocate_combat_buff_instance()),
                        baron_charge: baron.then(|| self.allocate_combat_buff_instance()),
                    }
                });
                reveals.push(AttackReveal {
                    actor,
                    instance: self.allocate_combat_buff_instance(),
                    release,
                });
            }
        }
        reveals
    }
}
