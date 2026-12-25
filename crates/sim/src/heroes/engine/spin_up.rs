//! SAW's Spin Up. The regular attack adds a stack at release.
//! A shot refreshes the hold even at cap. Once the hold ends, drop
//! individual stacks every 0.2s (36d93919 #5778..#6050).
use super::{HeroKitContext, HeroKitState, marks};
use crate::{CombatEvent, Event, NativeItemStat, Room, TICK_HZ};
use halcyon_data::EntityTemplate;

pub const SPIN_UP_ATTACK_SPEED: f32 = 0.15;
pub const SPIN_UP_MOVE_SPEED: f32 = -0.09;
const SPIN_UP_MAX: u8 = 12;
const SPIN_UP_HOLD: u64 = 7 * TICK_HZ / 2;
const SPIN_UP_DECAY: u64 = TICK_HZ / 5;

pub(crate) fn change(actor: u32, old: u8, new: u8, events: &mut Vec<Event>) {
    if old != new {
        events.push(
            CombatEvent::DynamicStatDelta {
                actor,
                source: actor,
                stat: NativeItemStat::AttackSpeed,
                delta: (f32::from(new) - f32::from(old)) * SPIN_UP_ATTACK_SPEED,
            }
            .into(),
        );
    }
}

pub(crate) fn decay(kit: &mut HeroKitState, actor: u32, tick: u64, events: &mut Vec<Event>) {
    if let Some(mark) = kit.marks.get_mut(&marks::SPIN_UP)
        && tick >= mark.until
    {
        let old = mark.stacks;
        mark.stacks = old.saturating_sub(1);
        change(actor, old, mark.stacks, events);
        if mark.stacks > 0 {
            mark.until = tick + SPIN_UP_DECAY;
        }
    }
}

pub(crate) fn clear(kit: &mut HeroKitState, actor: u32, events: &mut Vec<Event>) {
    if let Some(mark) = kit.marks.remove(&marks::SPIN_UP) {
        change(actor, mark.stacks, 0, events);
    }
}

impl Room<'_> {
    pub(crate) fn spin_up_on_release(&mut self, seat: usize, events: &mut Vec<Event>) {
        if self.entities[seat].type_id != EntityTemplate::Saw.as_raw() || !self.hero_kit_enabled() {
            return;
        }
        let mut ctx = HeroKitContext::new(self, events, seat);
        if ctx.mark_stacks(seat, marks::SAW_ROADIE) == 0 {
            ctx.add_mark_ticks(seat, marks::SPIN_UP, 1, SPIN_UP_MAX, SPIN_UP_HOLD);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SimBuffKind, World};

    fn saw() -> World {
        let mut w = World::from_data(67, 6, halcyon_data::GameData::builtin()).unwrap();
        w.use_six_human_roster().unwrap();
        w.use_aral_lane().unwrap();
        w.select_hero(0, "SAW", halcyon_data::GameData::builtin())
            .unwrap();
        w
    }

    #[test]
    fn hold_then_decay_at_the_recorded_cadence() {
        let mut w = saw();
        let mut events = Vec::new();
        let mut delta = 0.;
        for tick in 1..=200 {
            w.tick = tick;
            events.clear();
            w.tick_hero_kits(&mut events);
            if tick <= 81 && tick % 10 == 1 {
                w.spin_up_on_release(0, &mut events);
            }
            w.reconcile_sim_buffs(&mut events);
            // The controller loses stacks at the decay boundary. None
            // of these steps is a new attack (36d93919 #5778..6050).
            let grants = events.iter().filter(|event| matches!(event,
                Event::Combat(CombatEvent::BuffApplied { buff, .. }) if buff.kind==SimBuffKind::SawSpinUp
            )).count();
            assert_eq!(
                grants,
                usize::from(tick <= 81 && tick % 10 == 1),
                "tick {tick}"
            );
            for event in &events {
                if let Event::Combat(CombatEvent::DynamicStatDelta {
                    actor: 1,
                    stat: NativeItemStat::AttackSpeed,
                    delta: v,
                    ..
                }) = event
                {
                    delta += *v;
                }
            }
            // 36d93919, nine applications through #5128. First -0.15
            // 3.5 seconds later at #5778, then eight more 0.2s apart.
            let expected = if tick < 151 {
                ((tick - 1) / 10 + 1).min(9)
            } else {
                8_u64.saturating_sub((tick - 151) / 4)
            };
            assert_eq!(
                w.kit_mark_stacks(1, marks::SPIN_UP),
                expected as u8,
                "tick {tick}"
            );
            assert!((delta - 0.15 * expected as f32).abs() < 1e-5);
            assert!((w.hero_stat_layers(0).attack_speed_bonus - delta).abs() < 1e-5);
            assert!(
                (w.actor_move_speed_snapshot(0).flat_bonus - (0.5 - 0.09 * expected as f32)).abs()
                    < 1e-5
            );
        }
    }

    #[test]
    fn refreshing_full_spin_up_extends_without_increasing_stats() {
        let mut w = saw();
        let mut events = Vec::new();
        for i in 1..=13 {
            events.clear();
            w.tick = i;
            w.spin_up_on_release(0, &mut events);
            assert!(events.iter().any(
                |event| matches!(event, Event::Combat(CombatEvent::BuffApplied{ buff, .. })
                if buff.kind==SimBuffKind::SawSpinUp && buff.remaining_seconds==3.5)
            ));
            assert_eq!(
                events.iter().any(|event| matches!(
                    event,
                    Event::Combat(CombatEvent::DynamicStatDelta { .. })
                )),
                i <= 12
            );
        }
        w.tick = 82;
        w.tick_hero_kits(&mut events);
        assert_eq!(w.kit_mark_stacks(1, marks::SPIN_UP), 12);
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        assert_eq!(ctx.consume_mark(0, marks::SPIN_UP), 12);
        assert!(
            events
                .iter()
                .any(|e| matches!(e,Event::Combat(CombatEvent::DynamicStatDelta{
            actor:1,stat:NativeItemStat::AttackSpeed,delta,..})if (*delta + 1.8).abs()<1e-5))
        );
    }

    #[test]
    fn death_clears_spin_up_and_reverts_attack_speed_once() {
        let mut w = saw();
        let mut events = Vec::new();
        let mut net_delta = 0.0_f32;
        for tick in 1..=8 {
            events.clear();
            w.tick = tick;
            w.spin_up_on_release(0, &mut events);
            w.reconcile_sim_buffs(&mut events);
            for event in &events {
                if let Event::Combat(CombatEvent::DynamicStatDelta {
                    actor: 1,
                    stat: NativeItemStat::AttackSpeed,
                    delta,
                    ..
                }) = event
                {
                    net_delta += *delta;
                }
            }
        }
        assert_eq!(w.kit_mark_stacks(1, marks::SPIN_UP), 8);
        assert!((net_delta - 8.0 * SPIN_UP_ATTACK_SPEED).abs() < 1e-5);
        assert!((w.hero_stat_layers(0).attack_speed_bonus - net_delta).abs() < 1e-5);

        w.entities.set_hp(0, 0.0);
        events.clear();
        w.reconcile_sim_buffs(&mut events);
        let death_deltas: Vec<f32> = events
            .iter()
            .filter_map(|event| match *event {
                Event::Combat(CombatEvent::DynamicStatDelta {
                    actor: 1,
                    source: 1,
                    stat: NativeItemStat::AttackSpeed,
                    delta,
                }) => Some(delta),
                _ => None,
            })
            .collect();
        assert_eq!(death_deltas.len(), 1);
        assert!((death_deltas[0] + 8.0 * SPIN_UP_ATTACK_SPEED).abs() < 1e-5);
        net_delta += death_deltas[0];
        assert!(net_delta.abs() < 1e-5);
        assert_eq!(w.kit_mark_stacks(1, marks::SPIN_UP), 0);
        assert!(w.hero_stat_layers(0).attack_speed_bonus.abs() < 1e-5);

        // Subsequent dead ticks must not emit duplicate attack-speed revert deltas.
        events.clear();
        w.reconcile_sim_buffs(&mut events);
        assert!(
            !events.iter().any(|event| matches!(
                event,
                Event::Combat(CombatEvent::DynamicStatDelta {
                    actor: 1,
                    stat: NativeItemStat::AttackSpeed,
                    ..
                })
            )),
            "duplicate Spin Up revert emitted after death"
        );
    }
}
