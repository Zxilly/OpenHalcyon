//! Equipped ARAL basic attacks, including Rona's owner-only renewal.
use super::*;
use measurements::{Step::*, actions};

struct Contact {
    id: &'static str,
    play: u64,
    hand: u8,
    contact: u64,
    amount: u32,
    byte: u8,
    handles: [u32; 4],
    hp: [u32; 2],
}

async fn equipped(path: Route, case: Contact) {
    let (seat, start) = replay_client(case.id);
    let mut d = Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    };
    let [logical, wire, spectator, restored] = case.handles;
    let t = case.play;
    let mut expected = vec![
        (t, Target(case.hand, ENEMY)),
        (t, Compact(OWNER, 61, logical, 0x4066)),
        (t, Compact(OWNER, 66, logical - 1, 0x4066)),
    ];
    let rona = case.id == "aral_hero016_opens_ardan_3453_duel";
    if rona {
        // Bloodrage renews 61 locally. The retail teammate sees the original
        // pair only, as checked independently by the corresponding micro-trace.
        expected.push((case.contact, Compact(OWNER, 61, 100112, 0x4066)));
    }
    expected.push((case.contact, Impact(ENEMY, case.amount, 5, case.byte, 0)));
    let actual: Vec<_> = actions(&d, start)
        .into_iter()
        .filter(|(_, s)| {
            matches!(
                s,
                Target(..) | Impact(..) | Compact(_, 61 | 66, ..) | Extended(_, 61 | 66, ..)
            )
        })
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(d.tick(), t + 12);
    let (_, model) = view(&mut d, path).await;
    // The fixture installs levels and gear directly after the live opening.
    // Fresh declarations include that setup in the victim's absolute HP.
    assert_eq!(
        model.actors[&ENEMY].hp.to_bits(),
        case.hp[usize::from(path != Live)]
    );
    let revealed = active(&model, OWNER, Def::Revealed).unwrap();
    let local = matches!(path, Live | Seek);
    let deadline = if rona && local {
        case.contact + 44
    } else {
        t + 44
    };
    let bits = match path {
        Live => 0x4066,
        Seek if rona => 0x3f32,
        _ => 0x3e66,
    };
    let (instance, handle) = match path {
        Live | Seek => path.ids(logical, wire),
        Observer | Reconnect => path.ids(
            4194576,
            if path == Observer {
                spectator
            } else {
                restored
            },
        ),
    };
    assert_eq!(
        (
            revealed.prefix.source,
            revealed.prefix.instance,
            revealed.wire_instance,
            revealed.prefix.duration_bits,
            revealed.expires
        ),
        (OWNER, instance, handle, bits, Some(deadline))
    );
    let global = active(&model, OWNER, Def::GloballyVisible);
    if local {
        let b = global.unwrap();
        assert_eq!(
            (b.prefix.instance, b.wire_instance),
            path.ids(logical - 1, wire + 1)
        );
        assert_eq!((b.prefix.source, b.expires), (OWNER, Some(t + 44)));
    } else {
        assert!(global.is_none());
    }
}

macro_rules! contacts {
    ($($case:ident, $play:literal, $hand:literal, $hit:literal, $amount:literal, $byte:literal, $handles:expr, $hp:expr;)+) => {
        $(async fn $case(path:Route) {
            equipped(path, Contact{id:stringify!($case),play:$play,hand:$hand,contact:$hit,amount:$amount,byte:$byte,handles:$handles,hp:$hp}).await;
        })+
        delivery_routes!($($case),+);
    }
}

contacts! {
    aral_inara_alternate_glaive_12400_duel, 16, 10, 20, 0xc28b3333, 0,
        [100067, 7103, 7162, 7168], [0x44a12614, 0x44ac2385];
    aral_hero016_opens_ardan_3453_duel, 18, 10, 22, 0xc247b7fb, 0,
        [100071, 7106, 7196, 7208], [0x44a61d71, 0x44b8dfb1];
    aral_karas_opens_hero016_6323_duel, 18, 8, 20, 0xc294313a, 1,
        [100072, 7108, 7198, 7209], [0x447d2c4a, 0x4488de44];
    aral_ardan_alternate_hero016_10262_duel, 19, 8, 23, 0xc2a2aaab, 0,
        [100071, 7106, 7195, 7207], [0x449e1ae1, 0x44baf92c];
    aral_magnus_opens_hero009_10547_duel, 17, 8, 23, 0xc2908889, 0,
        [100072, 7110, 7163, 7168], [0x449c5d71, 0x44ba2963];
    aral_hero010_opens_caine_9994_duel, 20, 10, 26, 0xc295ee19, 0,
        [100071, 7106, 7196, 7208], [0x448a0000, 0x448f611e];
}
