//! Independent client requests and server records. All match, player and session
//! identifiers are excluded. Actor and instance numbers are local scene IDs.
pub(crate) fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

pub(crate) fn packets(tsv: &str) -> Vec<halcyon_protocol::Message> {
    tsv.lines()
        .map(|line| {
            let (op, body) = line.split_once('\t').unwrap();
            halcyon_protocol::Message::new(u16::from_str_radix(op, 16).unwrap(), bytes(body))
        })
        .collect()
}

pub(crate) fn indexed(
    tsv: &str,
) -> impl Iterator<Item = (u8, usize, halcyon_protocol::Message)> + '_ {
    tsv.lines().skip(1).map(|row| {
        let mut cols = row.split('\t');
        let game = cols.next().unwrap().parse().unwrap();
        let packet = cols.next().unwrap().parse().unwrap();
        let op = u16::from_str_radix(cols.next().unwrap(), 16).unwrap();
        let body = bytes(cols.next().unwrap());
        assert_eq!(cols.next(), None, "{row}");
        (game, packet, halcyon_protocol::Message::new(op, body))
    })
}

pub(crate) struct FlyoutRow {
    pub line: &'static str,
    pub actor: u32,
    pub buff: Option<&'static str>,
    pub text: Option<&'static str>,
}

pub(crate) fn flyouts() -> impl Iterator<Item = FlyoutRow> {
    include_str!("aral_flyouts.tsv")
        .lines()
        .skip(1)
        .map(|line| {
            let columns: Vec<_> = line.split_whitespace().collect();
            let [_, _, actor, buff, text] = columns[..] else {
                panic!("{line}")
            };
            FlyoutRow {
                line,
                actor: actor.parse().unwrap(),
                buff: (buff != "-").then_some(buff),
                text: (text != "-").then_some(text),
            }
        })
}

mod opening;
