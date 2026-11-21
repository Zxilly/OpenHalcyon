use crate::invalid;
use quick_xml::{Reader, Writer, events::Event};
use roxmltree::Document;
use std::{
    io,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncRead, AsyncReadExt, BufReader, Take};

pub(crate) const CLIENT: &str = "jabber:client";
pub(crate) const STREAM: &str = "http://etherx.jabber.org/streams";
pub(crate) const SASL: &str = "urn:ietf:params:xml:ns:xmpp-sasl";
pub(crate) const STARTTLS: &str = "urn:ietf:params:xml:ns:xmpp-tls";
pub(crate) const BIND: &str = "urn:ietf:params:xml:ns:xmpp-bind";
pub(crate) const ROSTER: &str = "jabber:iq:roster";
pub(crate) const PING: &str = "urn:xmpp:ping";
pub(crate) const SESSION: &str = "urn:ietf:params:xml:ns:xmpp-session";
pub(crate) const STANZAS: &str = "urn:ietf:params:xml:ns:xmpp-stanzas";
pub(crate) const DISCO_INFO: &str = "http://jabber.org/protocol/disco#info";
pub(crate) const DISCO_ITEMS: &str = "http://jabber.org/protocol/disco#items";
pub(crate) const MUC: &str = "http://jabber.org/protocol/muc";
pub(crate) const MUC_USER: &str = "http://jabber.org/protocol/muc#user";
pub(crate) const DELAY: &str = "urn:xmpp:delay";
const MAX_STANZA: u64 = 16 * 1024;

pub(crate) fn escape(s: &str) -> String {
    quick_xml::escape::escape(s).into_owned()
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Convert Unix epoch milliseconds into XEP-0082 UTC ISO-8601 timestamp string.
pub(crate) fn format_utc_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem_secs = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = rem_secs / 3600;
    let minute = (rem_secs % 3600) / 60;
    let second = rem_secs % 60;
    if millis == 0 {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
    } else {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
    }
}

/// Howard Hinnant's civil-from-days algorithm for proleptic Gregorian calendar dates.
fn civil_from_days(days_since_epoch: i64) -> (i64, i64, i64) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    (year, m, d)
}
pub(crate) struct Input<R> {
    reader: Reader<Take<BufReader<R>>>,
    prefix: String,
    suffix: String,
}
impl<R: AsyncRead + Unpin> Input<R> {
    pub fn new(input: R) -> Self {
        Self::from_buffer(BufReader::new(input))
    }
    fn from_buffer(r: BufReader<R>) -> Self {
        Self {
            reader: Reader::from_reader(r.take(MAX_STANZA)),
            prefix: String::new(),
            suffix: String::new(),
        }
    }
    pub fn into_buffer(self) -> BufReader<R> {
        self.reader.into_inner().into_inner()
    }
    pub fn restart(self) -> Self {
        Self::from_buffer(self.into_buffer())
    }
    pub fn raw(&mut self) -> &mut R {
        self.reader.get_mut().get_mut().get_mut()
    }

    /// Restarted XML streams retain the bookending namespace declarations.
    /// Take limits every stanza before the parser allocates for an entire tag.
    pub async fn open(&mut self, domain: &str) -> io::Result<()> {
        self.reader.get_mut().set_limit(4096);
        let mut buf = vec![];
        loop {
            match self
                .reader
                .read_event_into_async(&mut buf)
                .await
                .map_err(|_| invalid())?
            {
                Event::Decl(_) => {}
                Event::Text(t) if t.as_ref().iter().all(u8::is_ascii_whitespace) => {}
                Event::Start(e) => {
                    self.suffix = format!(
                        "</{}>",
                        std::str::from_utf8(e.name().as_ref()).map_err(|_| invalid())?
                    );
                    let mut w = Writer::new(vec![]);
                    w.write_event(Event::Start(e))?;
                    self.prefix = String::from_utf8(w.into_inner()).map_err(|_| invalid())?;
                    let complete = format!("{}{}", self.prefix, self.suffix);
                    let d = Document::parse(&complete).map_err(|_| invalid())?;
                    let root = d.root_element();
                    if !root.has_tag_name((STREAM, "stream"))
                        || root.default_namespace() != Some(CLIENT)
                        || root.attribute("to") != Some(domain)
                        || root.attribute("version") != Some("1.0")
                    {
                        return Err(invalid());
                    }
                    return Ok(());
                }
                _ => return Err(invalid()),
            }
            buf.clear();
        }
    }

    pub async fn stanza(&mut self) -> io::Result<Option<String>> {
        self.reader.get_mut().set_limit(MAX_STANZA);
        let mut out = Writer::new(Vec::new());
        let mut buf = Vec::new();
        let mut depth = 0usize;
        loop {
            let evt = self
                .reader
                .read_event_into_async(&mut buf)
                .await
                .map_err(|_| invalid())?;
            match &evt {
                Event::End(_) if depth == 0 => return Ok(None),
                Event::Eof if depth == 0 && self.reader.get_ref().limit() > 0 => return Ok(None),
                Event::Text(v) if depth == 0 && v.as_ref().iter().all(u8::is_ascii_whitespace) => {
                    buf.clear();
                    continue;
                }
                Event::Start(_) => {
                    depth += 1;
                    if depth > 32 {
                        return Err(invalid());
                    }
                }
                Event::End(_) => depth -= 1,
                Event::Empty(_) => {}
                Event::Text(_) | Event::CData(_) | Event::GeneralRef(_) if depth > 0 => {}
                _ => return Err(invalid()),
            }
            out.write_event(evt)?;
            buf.clear();
            if depth == 0 {
                break;
            }
        }
        let raw = String::from_utf8(out.into_inner()).map_err(|_| invalid())?;
        Ok(Some(format!("{}{}{}", self.prefix, raw, self.suffix)))
    }
}
pub(crate) fn root<'a>(d: &'a Document<'a>) -> io::Result<roxmltree::Node<'a, 'a>> {
    d.root_element().first_element_child().ok_or_else(invalid)
}
