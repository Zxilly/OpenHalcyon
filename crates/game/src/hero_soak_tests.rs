use crate::protocol_invariants_tests::{
    AuditCounters, confirm_solo_room, step_and_audit, verify_03f3_slots,
};
use halcyon_data::playable_hero_ability_profiles;
use halcyon_sim::map_blitz;
use halcyon_types::BotDifficulty;
use std::collections::HashSet;

#[tokio::test]
async fn layer4_all_57_playable_heroes_blitz_soak_passes_protocol_and_range_invariants() {
    let profiles: Vec<&'static str> = playable_hero_ability_profiles()
        .map(|p| p.hero_id)
        .collect();
    assert_eq!(
        profiles.len(),
        57,
        "expected exactly 57 playable heroes in halcyon_data"
    );

    let mut seen = HashSet::new();
    let mut totals = AuditCounters::default();
    let batch_count = profiles.len().div_ceil(6);
    assert_eq!(batch_count, 10);

    // Run all 57 playable heroes across 10 batches (plus 1 wrap-up match = 11 total Blitz games)
    // so every single hero gets Blitz opening + active combat AI soak without slow debug runtime.
    let mut matches: Vec<[&'static str; 6]> = Vec::with_capacity(11);
    for chunk in profiles.chunks(6) {
        let mut roster = ["Ringo"; 6];
        for (i, &name) in chunk.iter().enumerate() {
            roster[i] = name;
            seen.insert(name);
        }
        matches.push(roster);
    }
    matches.push([
        profiles[54],
        profiles[55],
        profiles[56],
        profiles[0],
        profiles[1],
        profiles[2],
    ]);
    assert_eq!(matches.len(), 11);
    assert_eq!(seen.len(), 57);

    for (match_idx, roster) in matches.into_iter().enumerate() {
        // Actor wire IDs and relative ticks restart in every independent room.
        totals.visibility_toggles.clear();
        totals.visibility_last_mask.clear();
        let label = format!("soak_blitz_{match_idx}");
        let (_rooms, _id, shared, mut rx, opening) =
            confirm_solo_room("blitz_bots_solo", Some(roster), Some(BotDifficulty::Medium));
        verify_03f3_slots(&label, &opening, &mut totals);

        {
            let mut room = shared.lock().unwrap();
            for seat in 0..6 {
                room.world.entities[seat].bot = true;
            }
            // Start just before the next post-prep wave so every hero clashes.
            room.world.tick = map_blitz::BLITZ_WAVE_START + map_blitz::BLITZ_WAVE_INTERVAL - 10;
        }
        for _ in 0..450 {
            let mut room = shared.lock().unwrap();
            let _ = step_and_audit(&label, &mut room, &mut rx, false, true, &mut totals);
        }
    }

    assert!(
        totals.hero_03f3_checked >= 66,
        "expected >= 66 verified 0x03F3 hero declarations across 11 matches, got {}",
        totals.hero_03f3_checked
    );
    assert!(
        totals.hero_basic_0415 > 0 && totals.bot_casts_checked > 0,
        "expected hero basic attacks and AI casts across 57-hero soak"
    );
}
