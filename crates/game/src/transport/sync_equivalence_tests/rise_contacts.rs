//! Solo Rise c65272bb. Match the release pair and every contact in order,
//! then check the timers a handler can actually see at the checkpoint.
use super::*;

async fn contact(path: Route, id: &str, selector: u8, level: u8) {
    let (seat, start) = replay_client(id);
    let mut d = Duel {
        seat,
        source: 1,
        victim: 6,
        enemy: 5,
    };
    let chain = selector == 13;
    let release = batch(&d.seat, 29);
    play(&release[12], OWNER, RISE_ENEMY, selector);
    let mut grants = Vec::new();
    for (t, b) in &d.seat.history[start..] {
        for (i, m) in b.iter().enumerate() {
            if let Some(g) = application(m)
                && ((g.target == OWNER && matches!(g.definition, 61 | 66))
                    || (g.target == RISE_ENEMY && g.definition == 826))
            {
                assert!(m.is(Opcode::ApplyBuffCompact));
                assert_eq!(g.source, g.target);
                grants.push((*t, i, g.definition, g.instance, g.duration_bits));
            }
        }
    }
    let mut expected = vec![(29, 13, 61, 100076, 0x4066), (29, 14, 66, 100075, 0x4066)];
    let hits: Vec<_> = impacts(&d.seat, OWNER, RISE_ENEMY)
        .into_iter()
        .map(|(t, v, w, b, f)| (t, v.to_bits(), w, b, f))
        .collect();
    if chain {
        assert_eq!(
            hits,
            [
                (30, 0xc2c02614, 5, 1, 0),
                (40, 0xc280ecf6, 1, 1, 0),
                (40, 0xbf4b2cb3, 5, 0, 0)
            ]
        );
    } else {
        // A ready Banner has no secondary crystal hit on a hero.
        assert_eq!(
            hits,
            [(
                33,
                if level == 1 { 0xc2840000 } else { 0xc28a54f5 },
                5,
                0,
                0
            )]
        );
        expected.push((33, 2, 826, 30000, 0x4700));
    }
    assert_eq!(grants, expected);
    assert_eq!(d.tick(), 46);
    let (_, m) = view(&mut d, path).await;
    let sight = if matches!(path, Live | Seek) {
        (100076, 7080)
    } else {
        (4194576, if chain { 7137 } else { 7129 })
    };
    timed(
        &m,
        path,
        OWNER,
        Def::Revealed,
        sight,
        (0x4066, 73),
        (0x3d66, 73),
    );
    // A timeline replays both witnessed grants. A fresh roster only
    // advertises the current reveal and allocates a new scene handle.
    if matches!(path, Live | Seek) {
        timed(
            &m,
            path,
            OWNER,
            Def::GloballyVisible,
            (100075, 7081),
            (0x4066, 73),
            (0x3d66, 73),
        );
    } else {
        assert!(active(&m, OWNER, Def::GloballyVisible).is_none());
    }
    let hp = if chain {
        0x44027d63
    } else if level == 1 {
        0x441f2000
    } else if path == Live {
        0x441e6561
    } else {
        0x4441d9dc
    };
    assert_eq!(m.actors[&RISE_ENEMY].hp.to_bits(), hp);
    let lock = active(&m, RISE_ENEMY, Def::IdrisABarrierLockout);
    if chain {
        assert!(lock.is_none());
    } else {
        let g = lock.unwrap();
        let (logical, wire) = path.ids(30000, 7103);
        assert_eq!(
            (
                g.prefix.target,
                g.prefix.source,
                g.prefix.instance,
                g.wire_instance
            ),
            (RISE_ENEMY, RISE_ENEMY, logical, wire)
        );
        assert_eq!(
            (g.prefix.duration_bits, g.expires),
            if path == Live {
                (0x4700, Some(173))
            } else {
                (0x465a, Some(174))
            }
        );
    }
}
async fn chain_lightning(path: Route) {
    contact(path, "rise_solo_varya_contact_baron_23108", 13, 1).await;
}
async fn banner_first(path: Route) {
    contact(path, "rise_solo_inara_contact_idris_8671", 9, 1).await;
}
async fn banner_alternate(path: Route) {
    contact(path, "rise_solo_inara_contact_idris_9641", 10, 1).await;
}
async fn banner_second_level(path: Route) {
    contact(path, "rise_solo_inara_contact_idris_27438", 9, 2).await;
}
async fn banner_second_alternate(path: Route) {
    contact(path, "rise_solo_inara_contact_idris_29412", 10, 2).await;
}

delivery_routes!(
    chain_lightning,
    banner_first,
    banner_alternate,
    banner_second_level,
    banner_second_alternate
);
