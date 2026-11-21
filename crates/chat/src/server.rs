use crate::{Contact, Directory, RoomKind, RoomRole, invalid, xml::*};
use base64::{Engine, engine::general_purpose::STANDARD};
use roxmltree::{Document, Node};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    task::JoinSet,
    time::{Instant, timeout},
};
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

struct Resource {
    user: Uuid,
    available: bool,
    session: String,
    peers: HashSet<Uuid>,
    tx: mpsc::Sender<Delivery>,
}

#[derive(Clone)]
struct RoomOccupant {
    nick: String,
    role: RoomRole,
    tx: mpsc::Sender<Delivery>,
}

#[derive(Default)]
struct HubState {
    resources: BTreeMap<String, Resource>,
    rooms: BTreeMap<String, BTreeMap<String, RoomOccupant>>,
}

enum DeliveryKind {
    DirectPresence {
        session: String,
    },
    DirectChat,
    Room {
        kind: RoomKind,
        group_id: Uuid,
        room_jid: String,
    },
}

struct Delivery {
    from: Uuid,
    body: String,
    kind: DeliveryKind,
}

impl Delivery {
    fn presence(from: Uuid, body: String, session: &str) -> Self {
        Self {
            from,
            body,
            kind: DeliveryKind::DirectPresence {
                session: session.to_owned(),
            },
        }
    }

    fn room(from: Uuid, kind: RoomKind, group_id: Uuid, room_jid: &str, body: String) -> Self {
        Self {
            from,
            body,
            kind: DeliveryKind::Room {
                kind,
                group_id,
                room_jid: room_jid.to_owned(),
            },
        }
    }
}

type Encrypted = tokio_rustls::server::TlsStream<tokio::io::BufReader<TcpStream>>;
type Hub = Arc<Mutex<HubState>>;

#[derive(Clone)]
pub struct Server {
    domain: String,
    directory: Arc<dyn Directory>,
    tls: TlsAcceptor,
    hub: Hub,
}

struct Bound {
    jid: String,
    user: Uuid,
    session: String,
    domain: String,
    hub: Hub,
}

struct HandleOutcome {
    stanzas: Vec<String>,
    ack_offline_ids: Vec<i64>,
}

impl HandleOutcome {
    fn empty() -> Self {
        Self {
            stanzas: Vec::new(),
            ack_offline_ids: Vec::new(),
        }
    }

    fn single(stanza: String) -> Self {
        Self {
            stanzas: vec![stanza],
            ack_offline_ids: Vec::new(),
        }
    }
}

fn leave_all_rooms(
    hub: &mut HubState,
    jid: &str,
    user: Uuid,
    conference_domain: &str,
) -> Vec<(mpsc::Sender<Delivery>, Delivery)> {
    let mut notifications = Vec::new();
    let room_jids: Vec<String> = hub
        .rooms
        .iter()
        .filter(|(_, occupants)| occupants.contains_key(jid))
        .map(|(room, _)| room.clone())
        .collect();
    for room_jid in room_jids {
        let Some(occupants) = hub.rooms.get_mut(&room_jid) else {
            continue;
        };
        let Some(removed) = occupants.remove(jid) else {
            continue;
        };
        if let Some((kind, group_id, _)) = parse_room_jid(&room_jid, conference_domain) {
            for (other_jid, other) in occupants.iter() {
                let stanza = format!(
                    "<presence from='{}/{}' to='{}' type='unavailable'><x xmlns='{MUC_USER}'><item affiliation='{}' role='none'/></x></presence>",
                    escape(&room_jid),
                    escape(&removed.nick),
                    escape(other_jid),
                    removed.role.affiliation(),
                );
                notifications.push((
                    other.tx.clone(),
                    Delivery::room(user, kind, group_id, &room_jid, stanza),
                ));
            }
        }
        if occupants.is_empty() {
            hub.rooms.remove(&room_jid);
        }
    }
    notifications
}

impl Drop for Bound {
    fn drop(&mut self) {
        let conf_domain = format!("conference.{}", self.domain);
        let room_notices = {
            let mut hub = self.hub.lock().unwrap();
            if let Some(old) = hub.resources.remove(&self.jid)
                && old.available
            {
                let stanza = format!(
                    "<presence from='{}' type='unavailable'/>",
                    escape(&self.jid)
                );
                for entry in hub
                    .resources
                    .values()
                    .filter(|e| old.peers.contains(&e.user) && e.available)
                {
                    let _ = entry.tx.try_send(Delivery::presence(
                        self.user,
                        stanza.clone(),
                        &self.session,
                    ));
                }
            }
            leave_all_rooms(&mut hub, &self.jid, self.user, &conf_domain)
        };
        for (tx, delivery) in room_notices {
            let _ = tx.try_send(delivery);
        }
    }
}

async fn send(w: &mut (impl AsyncWrite + Unpin), s: &str) -> io::Result<()> {
    timeout(Duration::from_secs(5), async {
        w.write_all(s.as_bytes()).await?;
        w.flush().await
    })
    .await?
}

fn parse(s: &str) -> io::Result<Document<'_>> {
    Document::parse(s).map_err(|_| invalid())
}

fn user(s: &str, domain: &str) -> Option<Uuid> {
    let bare = match s.split_once('@') {
        Some((u, d)) if d == domain => u,
        Some(_) => return None,
        None => s,
    };
    Uuid::parse_str(bare).ok()
}

fn parse_room_jid(bare: &str, conference_domain: &str) -> Option<(RoomKind, Uuid, String)> {
    let (local, dom) = bare.split_once('@')?;
    if dom != conference_domain {
        return None;
    }
    let (kind, id) = RoomKind::parse_localpart(local)?;
    let canonical = format!("{}-{id}@{conference_domain}", kind.prefix());
    Some((kind, id, canonical))
}

fn valid_nick(nick: &str) -> bool {
    !nick.is_empty() && nick.len() <= 64 && !nick.chars().any(char::is_control)
}

fn history_nick(sender: &str) -> &str {
    sender.rsplit_once('/').map_or(sender, |(_, nick)| nick)
}

impl Server {
    pub fn new(
        domain: String,
        directory: Arc<dyn Directory>,
        tls: Arc<rustls::ServerConfig>,
    ) -> io::Result<Self> {
        if domain.len() > 253
            || domain.split('.').any(|p| {
                p.is_empty()
                    || p.len() > 63
                    || p.starts_with('-')
                    || p.ends_with('-')
                    || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err(invalid());
        }
        Ok(Self {
            domain,
            directory,
            tls: tls.into(),
            hub: Default::default(),
        })
    }

    fn conference_domain(&self) -> String {
        format!("conference.{}", self.domain)
    }

    pub async fn serve(self, listener: TcpListener) -> io::Result<()> {
        let mut tasks = JoinSet::new();
        loop {
            tokio::select! {
                result = listener.accept() => {
                    let (sock, _) = result?;
                    if tasks.len() < 256 {
                        let server = self.clone();
                        tasks.spawn(async move {
                            let _ = server.connection(sock).await;
                        });
                    }
                }
                _ = tasks.join_next(), if !tasks.is_empty() => {}
            }
        }
    }

    fn features(&self, body: &str) -> String {
        format!(
            "<stream:stream from='{}' id='{}' version='1.0' xmlns='jabber:client' xmlns:stream='{STREAM}'><stream:features>{body}</stream:features>",
            self.domain,
            Uuid::new_v4()
        )
    }

    async fn contacts(&self, session: &str) -> io::Result<Vec<Contact>> {
        timeout(Duration::from_secs(5), self.directory.contacts(session))
            .await?
            .filter(|v| v.len() <= 2048)
            .ok_or_else(invalid)
    }

    async fn negotiate(
        &self,
        sock: TcpStream,
    ) -> io::Result<(
        Input<tokio::io::ReadHalf<Encrypted>>,
        tokio::io::WriteHalf<Encrypted>,
        mpsc::Receiver<Delivery>,
        Bound,
    )> {
        tracing::debug!("XMPP TCP connection accepted");
        let mut plain = Input::new(sock);
        plain.open(&self.domain).await?;
        send(
            plain.raw(),
            &self.features(&format!(
                "<starttls xmlns='{STARTTLS}'><required/></starttls>"
            )),
        )
        .await?;
        let frame = plain.stanza().await?.ok_or_else(invalid)?;
        if !root(&parse(&frame)?)?.has_tag_name((STARTTLS, "starttls")) {
            return Err(invalid());
        }
        send(plain.raw(), &format!("<proceed xmlns='{STARTTLS}'/>")).await?;
        let tls = self.tls.accept(plain.into_buffer()).await?;
        tracing::debug!("XMPP STARTTLS negotiated");
        let (r, mut w) = tokio::io::split(tls);
        let mut input = Input::new(r);
        input.open(&self.domain).await?;
        send(
            &mut w,
            &self.features(&format!(
                "<mechanisms xmlns='{SASL}'><mechanism>PLAIN</mechanism></mechanisms>"
            )),
        )
        .await?;
        let frame = input.stanza().await?.ok_or_else(invalid)?;
        let identity = async {
            let d = parse(&frame).ok()?;
            let n = root(&d).ok()?;
            if !n.has_tag_name((SASL, "auth")) || n.attribute("mechanism") != Some("PLAIN") {
                return None;
            }
            let bytes = STANDARD.decode(n.text()?).ok()?;
            let mut fields = std::str::from_utf8(&bytes).ok()?.split('\0');
            let authz = fields.next()?;
            let id = user(fields.next()?, &self.domain)?;
            let pass = fields.next()?;
            if fields.next().is_some()
                || pass.is_empty()
                || (!authz.is_empty() && user(authz, &self.domain) != Some(id))
            {
                return None;
            }
            Some((id, self.directory.authenticate(id, pass).await?))
        }
        .await;
        let Some((id, session)) = identity else {
            send(
                &mut w,
                &format!("<failure xmlns='{SASL}'><not-authorized/></failure>"),
            )
            .await?;
            return Err(invalid());
        };
        send(&mut w, &format!("<success xmlns='{SASL}'/>")).await?;
        let mut input = input.restart();
        input.open(&self.domain).await?;
        send(
            &mut w,
            &self.features(&format!(
                "<bind xmlns='{BIND}'/><session xmlns='{SESSION}'><optional/></session>"
            )),
        )
        .await?;
        let frame = input.stanza().await?.ok_or_else(invalid)?;
        let d = parse(&frame)?;
        let n = root(&d)?;
        let bind = n
            .first_element_child()
            .filter(|x| x.has_tag_name((BIND, "bind")))
            .ok_or_else(invalid)?;
        if !n.has_tag_name((CLIENT, "iq")) || n.attribute("type") != Some("set") {
            return Err(invalid());
        }
        let tag = escape(n.attribute("id").ok_or_else(invalid)?);
        let resource = bind
            .children()
            .find(|x| x.has_tag_name((BIND, "resource")))
            .and_then(|x| x.text())
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        if resource.is_empty() || resource.len() > 128 || resource.chars().any(char::is_control) {
            return Err(invalid());
        }
        let jid = format!("{id}@{}/{resource}", self.domain);
        let (tx, rx) = mpsc::channel(128);
        {
            let mut hub = self.hub.lock().unwrap();
            if hub.resources.contains_key(&jid)
                || hub.resources.values().filter(|e| e.user == id).count() >= 8
            {
                return Err(invalid());
            }
            hub.resources.insert(
                jid.clone(),
                Resource {
                    user: id,
                    session: session.clone(),
                    available: false,
                    peers: HashSet::new(),
                    tx,
                },
            );
        }
        let bound = Bound {
            user: id,
            jid,
            session,
            domain: self.domain.clone(),
            hub: self.hub.clone(),
        };
        send(
            &mut w,
            &format!(
                "<iq type='result' id='{tag}'><bind xmlns='{BIND}'><jid>{}</jid></bind></iq>",
                escape(&bound.jid)
            ),
        )
        .await?;
        tracing::debug!("XMPP resource bound");
        Ok((input, w, rx, bound))
    }

    async fn connection(&self, sock: TcpStream) -> io::Result<()> {
        let (mut input, mut w, mut rx, bound) =
            timeout(Duration::from_secs(30), self.negotiate(sock)).await??;
        let conf_domain = self.conference_domain();

        let mut start = Instant::now();
        let mut count = 0;
        loop {
            let frame = input.stanza();
            tokio::pin!(frame);
            let frame = timeout(Duration::from_secs(600), async {
                loop {
                    tokio::select! {
                        f = &mut frame => break f,
                        delivery = rx.recv() => {
                            let delivery = delivery.ok_or_else(invalid)?;
                            match delivery.kind {
                                DeliveryKind::DirectPresence { session } => {
                                    let visible = timeout(Duration::from_secs(5), async {
                                        self.directory.presence_allowed(&session).await
                                            && self.directory.receives_presence(&bound.session).await
                                    })
                                    .await
                                    .unwrap_or(false);
                                    if visible
                                        && self
                                            .contacts(&bound.session)
                                            .await?
                                            .iter()
                                            .any(|c| c.id == delivery.from)
                                    {
                                        send(&mut w, &delivery.body).await?;
                                    }
                                }
                                DeliveryKind::DirectChat => {
                                    if self
                                        .contacts(&bound.session)
                                        .await?
                                        .iter()
                                        .any(|c| c.id == delivery.from)
                                    {
                                        send(&mut w, &delivery.body).await?;
                                    }
                                }
                                DeliveryKind::Room { kind, group_id, room_jid } => {
                                    let allowed = timeout(
                                        Duration::from_secs(5),
                                        self.directory.authorize_room(
                                            &bound.session,
                                            kind,
                                            group_id,
                                            &conf_domain,
                                        ),
                                    )
                                    .await
                                    .ok()
                                    .flatten()
                                    .is_some();
                                    if allowed {
                                        send(&mut w, &delivery.body).await?;
                                    } else {
                                        let mut hub = self.hub.lock().unwrap();
                                        if let Some(occ) = hub.rooms.get_mut(&room_jid) {
                                            occ.remove(&bound.jid);
                                            if occ.is_empty() {
                                                hub.rooms.remove(&room_jid);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            })
            .await??;
            let Some(frame) = frame else {
                send(&mut w, "</stream:stream>").await?;
                return Ok(());
            };
            if start.elapsed() >= Duration::from_secs(1) {
                start = Instant::now();
                count = 0;
            }
            count += 1;
            if count > 64 {
                return Err(invalid());
            }
            let contacts = self.contacts(&bound.session).await?;
            let outcome = self.handle(&bound, &frame, &contacts).await?;
            for reply in &outcome.stanzas {
                send(&mut w, reply).await?;
            }
            if !outcome.ack_offline_ids.is_empty() {
                let _ = timeout(
                    Duration::from_secs(5),
                    self.directory
                        .ack_offline_messages(&bound.session, &outcome.ack_offline_ids),
                )
                .await;
            }
        }
    }

    async fn handle(
        &self,
        b: &Bound,
        frame: &str,
        contacts: &[Contact],
    ) -> io::Result<HandleOutcome> {
        let d = parse(frame)?;
        let n = root(&d)?;
        let from = escape(&b.jid);
        let id = escape(n.attribute("id").unwrap_or(""));
        if n.has_tag_name((CLIENT, "iq")) {
            return self.handle_iq(b, n, contacts, &from, &id).await;
        }
        if n.has_tag_name((CLIENT, "presence")) {
            return self.handle_presence(b, n, contacts, &from).await;
        }
        if n.has_tag_name((CLIENT, "message")) {
            return self.handle_message(b, n, contacts, &from, &id).await;
        }
        Ok(HandleOutcome::empty())
    }

    async fn handle_iq(
        &self,
        b: &Bound,
        n: Node<'_, '_>,
        contacts: &[Contact],
        from: &str,
        id: &str,
    ) -> io::Result<HandleOutcome> {
        let child = n.first_element_child();
        let kind = n.attribute("type");
        if kind == Some("get") && child.is_some_and(|c| c.has_tag_name((ROSTER, "query"))) {
            let mut roster = format!("<iq type='result' id='{id}'><query xmlns='{ROSTER}'>");
            for c in contacts {
                roster.push_str(&format!(
                    "<item jid='{}@{}' name='{}' subscription='both'/>",
                    c.id,
                    self.domain,
                    escape(&c.name)
                ));
            }
            roster.push_str("</query></iq>");
            return Ok(HandleOutcome::single(roster));
        }
        if child.is_some_and(|c| {
            kind == Some("get") && c.has_tag_name((PING, "ping"))
                || kind == Some("set") && c.has_tag_name((SESSION, "session"))
        }) {
            return Ok(HandleOutcome::single(format!(
                "<iq type='result' id='{id}'/>"
            )));
        }
        let conf_domain = self.conference_domain();
        let to = n.attribute("to");
        if kind == Some("get") && child.is_some_and(|c| c.has_tag_name((DISCO_INFO, "query"))) {
            if to.is_none() || to == Some(self.domain.as_str()) {
                return Ok(HandleOutcome::single(format!(
                    "<iq type='result' from='{}' to='{from}' id='{id}'><query xmlns='{DISCO_INFO}'><identity category='server' type='im' name='Halcyon XMPP'/><feature var='{DISCO_INFO}'/><feature var='{DISCO_ITEMS}'/><feature var='{PING}'/></query></iq>",
                    escape(&self.domain)
                )));
            }
            if to == Some(conf_domain.as_str()) {
                return Ok(HandleOutcome::single(format!(
                    "<iq type='result' from='{}' to='{from}' id='{id}'><query xmlns='{DISCO_INFO}'><identity category='conference' type='text' name='Halcyon MUC'/><feature var='{MUC}'/><feature var='{DISCO_INFO}'/><feature var='{DISCO_ITEMS}'/></query></iq>",
                    escape(&conf_domain)
                )));
            }
            if let Some(target) = to
                && !target.contains('/')
                && let Some((room_kind, group_id, canonical_room)) =
                    parse_room_jid(target, &conf_domain)
            {
                let access = timeout(
                    Duration::from_secs(5),
                    self.directory
                        .authorize_room(&b.session, room_kind, group_id, &conf_domain),
                )
                .await
                .ok()
                .flatten();
                let Some(access) = access else {
                    return Ok(HandleOutcome::single(format!(
                        "<iq type='error' from='{}' to='{from}' id='{id}'><error type='auth'><forbidden xmlns='{STANZAS}'/></error></iq>",
                        escape(&canonical_room)
                    )));
                };
                return Ok(HandleOutcome::single(format!(
                    "<iq type='result' from='{}' to='{from}' id='{id}'><query xmlns='{DISCO_INFO}'><identity category='conference' type='text' name='{}'/><feature var='{MUC}'/><feature var='muc_membersonly'/><feature var='muc_persistent'/></query></iq>",
                    escape(&access.room_jid),
                    escape(&access.room_name)
                )));
            }
            return Ok(HandleOutcome::single(format!(
                "<iq type='error' id='{id}'><error type='cancel'><item-not-found xmlns='{STANZAS}'/></error></iq>"
            )));
        }
        if kind == Some("get") && child.is_some_and(|c| c.has_tag_name((DISCO_ITEMS, "query"))) {
            if to.is_none() || to == Some(self.domain.as_str()) {
                return Ok(HandleOutcome::single(format!(
                    "<iq type='result' from='{}' to='{from}' id='{id}'><query xmlns='{DISCO_ITEMS}'><item jid='{}' name='Multi-User Chat'/></query></iq>",
                    escape(&self.domain),
                    escape(&conf_domain)
                )));
            }
            if to == Some(conf_domain.as_str()) {
                let rooms = timeout(
                    Duration::from_secs(5),
                    self.directory.list_rooms(&b.session, &conf_domain),
                )
                .await
                .unwrap_or_default();
                let mut reply = format!(
                    "<iq type='result' from='{}' to='{from}' id='{id}'><query xmlns='{DISCO_ITEMS}'>",
                    escape(&conf_domain)
                );
                for room in rooms {
                    reply.push_str(&format!(
                        "<item jid='{}' name='{}'/>",
                        escape(&room.room_jid),
                        escape(&room.room_name)
                    ));
                }
                reply.push_str("</query></iq>");
                return Ok(HandleOutcome::single(reply));
            }
            if let Some(target) = to
                && !target.contains('/')
                && let Some((room_kind, group_id, canonical_room)) =
                    parse_room_jid(target, &conf_domain)
            {
                let access = timeout(
                    Duration::from_secs(5),
                    self.directory
                        .authorize_room(&b.session, room_kind, group_id, &conf_domain),
                )
                .await
                .ok()
                .flatten();
                if access.is_none() {
                    return Ok(HandleOutcome::single(format!(
                        "<iq type='error' from='{}' to='{from}' id='{id}'><error type='auth'><forbidden xmlns='{STANZAS}'/></error></iq>",
                        escape(&canonical_room)
                    )));
                }
                let occupant_nicks: Vec<String> = {
                    let hub = self.hub.lock().unwrap();
                    hub.rooms
                        .get(&canonical_room)
                        .map(|m| m.values().map(|occ| occ.nick.clone()).collect())
                        .unwrap_or_default()
                };
                let mut reply = format!(
                    "<iq type='result' from='{}' to='{from}' id='{id}'><query xmlns='{DISCO_ITEMS}'>",
                    escape(&canonical_room)
                );
                for nick in occupant_nicks {
                    reply.push_str(&format!(
                        "<item jid='{}/{}' name='{}'/>",
                        escape(&canonical_room),
                        escape(&nick),
                        escape(&nick)
                    ));
                }
                reply.push_str("</query></iq>");
                return Ok(HandleOutcome::single(reply));
            }
            return Ok(HandleOutcome::single(format!(
                "<iq type='error' id='{id}'><error type='cancel'><item-not-found xmlns='{STANZAS}'/></error></iq>"
            )));
        }
        if matches!(kind, Some("get" | "set")) {
            return Ok(HandleOutcome::single(format!(
                "<iq type='error' id='{id}'><error type='cancel'><feature-not-implemented xmlns='{STANZAS}'/></error></iq>"
            )));
        }
        Ok(HandleOutcome::empty())
    }

    async fn handle_presence(
        &self,
        b: &Bound,
        n: Node<'_, '_>,
        contacts: &[Contact],
        from: &str,
    ) -> io::Result<HandleOutcome> {
        let conf_domain = self.conference_domain();
        if let Some(to) = n.attribute("to") {
            let presence_type = n.attribute("type");
            if !matches!(presence_type, None | Some("unavailable")) {
                return Ok(HandleOutcome::empty());
            }
            let (bare_to, opt_nick) = match to.split_once('/') {
                Some((bare, nick)) => (bare, Some(nick)),
                None => (to, None),
            };
            let Some((kind, group_id, canonical_room)) = parse_room_jid(bare_to, &conf_domain)
            else {
                return Ok(HandleOutcome::single(format!(
                    "<presence from='{}' to='{from}' type='error'><error type='modify'><jid-malformed xmlns='{STANZAS}'/></error></presence>",
                    escape(to)
                )));
            };
            if presence_type == Some("unavailable") {
                let (removed, others) = {
                    let mut hub = self.hub.lock().unwrap();
                    let Some(occupants) = hub.rooms.get_mut(&canonical_room) else {
                        return Ok(HandleOutcome::empty());
                    };
                    let removed = occupants.remove(&b.jid);
                    let others: Vec<(String, mpsc::Sender<Delivery>)> = occupants
                        .iter()
                        .map(|(other_jid, occ)| (other_jid.clone(), occ.tx.clone()))
                        .collect();
                    if occupants.is_empty() {
                        hub.rooms.remove(&canonical_room);
                    }
                    (removed, others)
                };
                let Some(removed) = removed else {
                    return Ok(HandleOutcome::empty());
                };
                for (other_jid, other_tx) in others {
                    let stanza = format!(
                        "<presence from='{}/{}' to='{}' type='unavailable'><x xmlns='{MUC_USER}'><item affiliation='{}' role='none'/></x></presence>",
                        escape(&canonical_room),
                        escape(&removed.nick),
                        escape(&other_jid),
                        removed.role.affiliation(),
                    );
                    let _ = other_tx.try_send(Delivery::room(
                        b.user,
                        kind,
                        group_id,
                        &canonical_room,
                        stanza,
                    ));
                }
                let self_leave = format!(
                    "<presence from='{}/{}' to='{from}' type='unavailable'><x xmlns='{MUC_USER}'><item affiliation='{}' role='none'/><status code='110'/></x></presence>",
                    escape(&canonical_room),
                    escape(&removed.nick),
                    removed.role.affiliation(),
                );
                return Ok(HandleOutcome::single(self_leave));
            }

            let access = timeout(
                Duration::from_secs(5),
                self.directory
                    .authorize_room(&b.session, kind, group_id, &conf_domain),
            )
            .await
            .ok()
            .flatten();
            let Some(access) = access else {
                return Ok(HandleOutcome::single(format!(
                    "<presence from='{}' to='{from}' type='error'><x xmlns='{MUC}'/><error type='auth'><forbidden xmlns='{STANZAS}'/></error></presence>",
                    escape(&canonical_room)
                )));
            };
            let nick = match opt_nick {
                Some(raw) if valid_nick(raw) => raw.to_owned(),
                Some(_) => {
                    return Ok(HandleOutcome::single(format!(
                        "<presence from='{}' to='{from}' type='error'><error type='modify'><jid-malformed xmlns='{STANZAS}'/></error></presence>",
                        escape(to)
                    )));
                }
                None => {
                    if valid_nick(&access.default_nick) {
                        access.default_nick.clone()
                    } else {
                        b.user.to_string()
                    }
                }
            };
            let max_history = n
                .children()
                .find(|c| c.has_tag_name((MUC, "x")))
                .and_then(|x| x.children().find(|c| c.has_tag_name((MUC, "history"))))
                .and_then(|h| h.attribute("maxstanzas"))
                .and_then(|raw| raw.parse::<usize>().ok())
                .map_or(50, |v| v.min(100));

            let (existing_occupants, conflict) = {
                let mut hub = self.hub.lock().unwrap();
                let Some(own_tx) = hub.resources.get(&b.jid).map(|r| r.tx.clone()) else {
                    return Err(invalid());
                };
                let occupants = hub.rooms.entry(canonical_room.clone()).or_default();
                let nick_taken = occupants
                    .iter()
                    .any(|(other_jid, occ)| other_jid != &b.jid && occ.nick == nick);
                if nick_taken {
                    (Vec::new(), true)
                } else {
                    let existing: Vec<(String, RoomOccupant)> = occupants
                        .iter()
                        .filter(|(other_jid, _)| other_jid.as_str() != b.jid)
                        .map(|(other_jid, occ)| (other_jid.clone(), occ.clone()))
                        .collect();
                    occupants.insert(
                        b.jid.clone(),
                        RoomOccupant {
                            nick: nick.clone(),
                            role: access.role,
                            tx: own_tx,
                        },
                    );
                    (existing, false)
                }
            };
            if conflict {
                return Ok(HandleOutcome::single(format!(
                    "<presence from='{}/{}' to='{from}' type='error'><x xmlns='{MUC}'/><error type='cancel'><conflict xmlns='{STANZAS}'/></error></presence>",
                    escape(&canonical_room),
                    escape(&nick)
                )));
            }

            let mut out = Vec::new();
            let aff = access.role.affiliation();
            let muc_role = access.role.muc_role();
            for (other_jid, other) in existing_occupants {
                out.push(format!(
                    "<presence from='{}/{}' to='{from}'><x xmlns='{MUC_USER}'><item affiliation='{}' role='{}' jid='{}'/></x></presence>",
                    escape(&canonical_room),
                    escape(&other.nick),
                    other.role.affiliation(),
                    other.role.muc_role(),
                    escape(&other_jid),
                ));
                let broadcast = format!(
                    "<presence from='{}/{}' to='{}'><x xmlns='{MUC_USER}'><item affiliation='{aff}' role='{muc_role}' jid='{from}'/></x></presence>",
                    escape(&canonical_room),
                    escape(&nick),
                    escape(&other_jid),
                );
                let _ = other.tx.try_send(Delivery::room(
                    b.user,
                    kind,
                    group_id,
                    &canonical_room,
                    broadcast,
                ));
            }
            out.push(format!(
                "<presence from='{}/{}' to='{from}'><x xmlns='{MUC_USER}'><item affiliation='{aff}' role='{muc_role}' jid='{from}'/><status code='110'/></x></presence>",
                escape(&canonical_room),
                escape(&nick),
            ));
            if max_history > 0 {
                let history = timeout(
                    Duration::from_secs(5),
                    self.directory
                        .room_history(&b.session, &canonical_room, max_history),
                )
                .await
                .unwrap_or_default();
                for msg in history {
                    let stamp = format_utc_ms(msg.created_at_ms);
                    let sender_nick = history_nick(&msg.sender);
                    out.push(format!(
                        "<message type='groupchat' from='{}/{}' to='{from}'><body>{}</body><delay xmlns='{DELAY}' from='{}' stamp='{}'/></message>",
                        escape(&canonical_room),
                        escape(sender_nick),
                        escape(&msg.body),
                        escape(&canonical_room),
                        escape(&stamp),
                    ));
                }
            }
            return Ok(HandleOutcome {
                stanzas: out,
                ack_offline_ids: Vec::new(),
            });
        }

        if !matches!(n.attribute("type"), None | Some("unavailable")) {
            return Ok(HandleOutcome::empty());
        }

        let available = n.attribute("type").is_none();
        let (initial, room_notices) = {
            let mut hub = self.hub.lock().unwrap();
            let peers: HashSet<_> = contacts.iter().map(|c| c.id).collect();
            let own = hub.resources.get_mut(&b.jid).ok_or_else(invalid)?;
            let initial = available && !own.available;
            own.available = available;
            own.peers = peers.clone();
            let tx = own.tx.clone();
            let stanza = if available {
                format!("<presence from='{from}'/>")
            } else {
                format!("<presence from='{from}' type='unavailable'/>")
            };
            for (jid, r) in hub
                .resources
                .iter()
                .filter(|(_, r)| r.available && peers.contains(&r.user))
            {
                let _ =
                    r.tx.try_send(Delivery::presence(b.user, stanza.clone(), &b.session));
                if initial {
                    let _ = tx.try_send(Delivery::presence(
                        r.user,
                        format!("<presence from='{}'/>", escape(jid)),
                        &r.session,
                    ));
                }
            }
            let room_notices = if !available {
                leave_all_rooms(&mut hub, &b.jid, b.user, &conf_domain)
            } else {
                Vec::new()
            };
            (initial, room_notices)
        };
        for (tx, delivery) in room_notices {
            let _ = tx.try_send(delivery);
        }

        if initial {
            let offline = timeout(
                Duration::from_secs(5),
                self.directory.fetch_offline_messages(&b.session),
            )
            .await
            .unwrap_or_default();
            let mut stanzas = Vec::with_capacity(offline.len());
            let mut ack_offline_ids = Vec::with_capacity(offline.len());
            for msg in offline {
                let sender_jid = if msg.sender.contains('@') {
                    msg.sender
                } else {
                    format!("{}@{}", msg.sender, self.domain)
                };
                let stamp = format_utc_ms(msg.created_at_ms);
                stanzas.push(format!(
                    "<message type='chat' from='{}' to='{from}'><body>{}</body><delay xmlns='{DELAY}' from='{}' stamp='{}'/></message>",
                    escape(&sender_jid),
                    escape(&msg.body),
                    escape(&self.domain),
                    escape(&stamp),
                ));
                ack_offline_ids.push(msg.id);
            }
            return Ok(HandleOutcome {
                stanzas,
                ack_offline_ids,
            });
        }
        Ok(HandleOutcome::empty())
    }

    async fn handle_message(
        &self,
        b: &Bound,
        n: Node<'_, '_>,
        contacts: &[Contact],
        from: &str,
        id: &str,
    ) -> io::Result<HandleOutcome> {
        let msg_type = n.attribute("type");
        if msg_type == Some("groupchat") {
            let to = n.attribute("to").ok_or_else(invalid)?;
            let conf_domain = self.conference_domain();
            if to.contains('/') {
                return Ok(HandleOutcome::single(format!(
                    "<message type='error' id='{id}' from='{}' to='{from}'><error type='modify'><jid-malformed xmlns='{STANZAS}'/></error></message>",
                    escape(to)
                )));
            }
            let Some((kind, group_id, canonical_room)) = parse_room_jid(to, &conf_domain) else {
                return Ok(HandleOutcome::single(format!(
                    "<message type='error' id='{id}' from='{}' to='{from}'><error type='modify'><jid-malformed xmlns='{STANZAS}'/></error></message>",
                    escape(to)
                )));
            };
            let body = n
                .children()
                .find(|c| c.has_tag_name((CLIENT, "body")))
                .and_then(|c| c.text())
                .ok_or_else(invalid)?;
            if body.len() > 4096 {
                return Err(invalid());
            }
            let authorized = timeout(
                Duration::from_secs(5),
                self.directory
                    .authorize_room(&b.session, kind, group_id, &conf_domain),
            )
            .await
            .ok()
            .flatten()
            .is_some();
            if !authorized {
                let mut hub = self.hub.lock().unwrap();
                if let Some(occupants) = hub.rooms.get_mut(&canonical_room) {
                    occupants.remove(&b.jid);
                    if occupants.is_empty() {
                        hub.rooms.remove(&canonical_room);
                    }
                }
                return Ok(HandleOutcome::single(format!(
                    "<message type='error' id='{id}' from='{}' to='{from}'><error type='auth'><forbidden xmlns='{STANZAS}'/></error></message>",
                    escape(&canonical_room)
                )));
            }
            let snapshot = {
                let hub = self.hub.lock().unwrap();
                let Some(occupants) = hub.rooms.get(&canonical_room) else {
                    return Ok(HandleOutcome::single(format!(
                        "<message type='error' id='{id}' from='{}' to='{from}'><error type='modify'><not-acceptable xmlns='{STANZAS}'/></error></message>",
                        escape(&canonical_room)
                    )));
                };
                let Some(sender_occ) = occupants.get(&b.jid) else {
                    return Ok(HandleOutcome::single(format!(
                        "<message type='error' id='{id}' from='{}' to='{from}'><error type='modify'><not-acceptable xmlns='{STANZAS}'/></error></message>",
                        escape(&canonical_room)
                    )));
                };
                let others: Vec<(String, mpsc::Sender<Delivery>)> = occupants
                    .iter()
                    .filter(|(other_jid, _)| other_jid.as_str() != b.jid)
                    .map(|(other_jid, occ)| (other_jid.clone(), occ.tx.clone()))
                    .collect();
                (sender_occ.nick.clone(), others)
            };
            let (sender_nick, others) = snapshot;
            let _ = timeout(
                Duration::from_secs(5),
                self.directory.save_room_message(
                    &canonical_room,
                    b.user,
                    &sender_nick,
                    body,
                    now_ms(),
                ),
            )
            .await;

            for (other_jid, other_tx) in others {
                let stanza = format!(
                    "<message type='groupchat' id='{id}' from='{}/{}' to='{}'><body>{}</body></message>",
                    escape(&canonical_room),
                    escape(&sender_nick),
                    escape(&other_jid),
                    escape(body),
                );
                let _ = other_tx.try_send(Delivery::room(
                    b.user,
                    kind,
                    group_id,
                    &canonical_room,
                    stanza,
                ));
            }
            let reflection = format!(
                "<message type='groupchat' id='{id}' from='{}/{}' to='{from}'><body>{}</body></message>",
                escape(&canonical_room),
                escape(&sender_nick),
                escape(body),
            );
            return Ok(HandleOutcome::single(reflection));
        }

        if matches!(msg_type, Some("chat") | None) {
            let to = n.attribute("to").ok_or_else(invalid)?;
            let bare = to.split('/').next().unwrap_or(to);
            let target = bare
                .split_once('@')
                .filter(|(_, d)| *d == self.domain)
                .and_then(|(u, _)| Uuid::parse_str(u).ok());
            let body = n
                .children()
                .find(|c| c.has_tag_name((CLIENT, "body")))
                .and_then(|c| c.text())
                .ok_or_else(invalid)?;
            if body.len() > 4096 {
                return Err(invalid());
            }
            if let Some(target) = target.filter(|id| contacts.iter().any(|c| c.id == *id)) {
                let (delivered_live, any_available) = {
                    let hub = self.hub.lock().unwrap();
                    let any_available = hub
                        .resources
                        .values()
                        .any(|r| r.user == target && r.available);
                    let mut sent = false;
                    for (jid, r) in hub.resources.iter().filter(|(jid, r)| {
                        r.user == target
                            && if to.contains('/') {
                                jid.as_str() == to
                            } else {
                                r.available
                            }
                    }) {
                        let stanza = format!(
                            "<message type='chat' id='{id}' from='{from}' to='{}'><body>{}</body></message>",
                            escape(jid),
                            escape(body)
                        );
                        if r.tx
                            .try_send(Delivery {
                                from: b.user,
                                body: stanza,
                                kind: DeliveryKind::DirectChat,
                            })
                            .is_ok()
                        {
                            sent = true;
                            break;
                        }
                    }
                    (sent, any_available)
                };
                if delivered_live {
                    return Ok(HandleOutcome::empty());
                }
                if (!to.contains('/') || !any_available)
                    && matches!(
                        timeout(
                            Duration::from_secs(5),
                            self.directory
                                .persist_offline_message(b.user, target, body, now_ms()),
                        )
                        .await,
                        Ok(Ok(true))
                    )
                {
                    return Ok(HandleOutcome::empty());
                }
            }
            return Ok(HandleOutcome::single(format!(
                "<message type='error' id='{id}'><error type='cancel'><service-unavailable xmlns='{STANZAS}'/></error></message>"
            )));
        }
        Ok(HandleOutcome::empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RoomAccess;
    use async_trait::async_trait;
    use rustls::{ClientConfig, RootCertStore, ServerConfig, pki_types::PrivatePkcs8KeyDer};
    use tokio::io::AsyncReadExt;
    use tokio_rustls::{TlsConnector, client::TlsStream};

    const OPEN: &str = "<stream:stream xmlns='jabber:client' xmlns:stream='http://etherx.jabber.org/streams' to='localhost' version='1.0'>";

    #[derive(Default)]
    struct MockSocialDirectory {
        guild_id: Uuid,
        offline: Mutex<Vec<crate::StoredChatMessage>>,
        room_msgs: Mutex<Vec<crate::StoredChatMessage>>,
        next_id: Mutex<i64>,
    }

    #[async_trait]
    impl Directory for MockSocialDirectory {
        async fn authenticate(&self, user: Uuid, pass: &str) -> Option<String> {
            (pass == "secret").then(|| user.to_string())
        }

        async fn contacts(&self, session: &str) -> Option<Vec<Contact>> {
            let id = Uuid::parse_str(session).ok()?;
            // 1 and 2 are 1v1 friends; 3 is NOT a 1v1 friend (only shares guild with 1 & 2).
            match id.as_u128() {
                1 => Some(vec![Contact {
                    id: Uuid::from_u128(2),
                    name: "Two".into(),
                }]),
                2 => Some(vec![Contact {
                    id: Uuid::from_u128(1),
                    name: "One".into(),
                }]),
                _ => Some(Vec::new()),
            }
        }

        async fn authorize_room(
            &self,
            session: &str,
            kind: RoomKind,
            group_id: Uuid,
            conference_domain: &str,
        ) -> Option<RoomAccess> {
            let id = Uuid::parse_str(session).ok()?;
            if kind == RoomKind::Guild && group_id == self.guild_id && matches!(id.as_u128(), 1..=3)
            {
                let role = if id.as_u128() == 1 {
                    RoomRole::Owner
                } else {
                    RoomRole::Participant
                };
                return Some(RoomAccess {
                    room_jid: format!("guild-{group_id}@{conference_domain}"),
                    room_name: "Vanguard".into(),
                    role,
                    default_nick: format!("Player{}", id.as_u128()),
                });
            }
            None
        }

        async fn list_rooms(&self, session: &str, conference_domain: &str) -> Vec<RoomAccess> {
            match self
                .authorize_room(session, RoomKind::Guild, self.guild_id, conference_domain)
                .await
            {
                Some(room) => vec![room],
                None => Vec::new(),
            }
        }

        async fn persist_offline_message(
            &self,
            sender: Uuid,
            recipient: Uuid,
            body: &str,
            created_at_ms: i64,
        ) -> Result<bool, String> {
            let mut next = self.next_id.lock().unwrap();
            *next += 1;
            self.offline.lock().unwrap().push(crate::StoredChatMessage {
                id: *next,
                room_jid: None,
                sender: sender.to_string(),
                recipient: Some(recipient.to_string()),
                body: body.to_owned(),
                created_at_ms,
            });
            Ok(true)
        }

        async fn fetch_offline_messages(&self, session: &str) -> Vec<crate::StoredChatMessage> {
            self.offline
                .lock()
                .unwrap()
                .iter()
                .filter(|m| m.recipient.as_deref() == Some(session))
                .cloned()
                .collect()
        }

        async fn ack_offline_messages(&self, session: &str, ids: &[i64]) -> Result<(), String> {
            self.offline
                .lock()
                .unwrap()
                .retain(|m| !(m.recipient.as_deref() == Some(session) && ids.contains(&m.id)));
            Ok(())
        }

        async fn save_room_message(
            &self,
            room_jid: &str,
            sender: Uuid,
            nick: &str,
            body: &str,
            created_at_ms: i64,
        ) -> Result<(), String> {
            let mut next = self.next_id.lock().unwrap();
            *next += 1;
            self.room_msgs
                .lock()
                .unwrap()
                .push(crate::StoredChatMessage {
                    id: *next,
                    room_jid: Some(room_jid.to_owned()),
                    sender: format!("{sender}/{nick}"),
                    recipient: None,
                    body: body.to_owned(),
                    created_at_ms,
                });
            Ok(())
        }

        async fn room_history(
            &self,
            _session: &str,
            room_jid: &str,
            limit: usize,
        ) -> Vec<crate::StoredChatMessage> {
            let msgs = self.room_msgs.lock().unwrap();
            let matching: Vec<_> = msgs
                .iter()
                .filter(|m| m.room_jid.as_deref() == Some(room_jid))
                .cloned()
                .collect();
            let start = matching.len().saturating_sub(limit);
            matching[start..].to_vec()
        }
    }

    async fn read_until(r: &mut (impl tokio::io::AsyncRead + Unpin), end: &str) -> String {
        timeout(Duration::from_secs(4), async {
            let mut bytes = Vec::new();
            while !bytes.ends_with(end.as_bytes()) {
                bytes.push(r.read_u8().await.unwrap());
                assert!(bytes.len() < 16384);
            }
            String::from_utf8(bytes).unwrap()
        })
        .await
        .unwrap()
    }

    async fn connect_client(
        addr: std::net::SocketAddr,
        tls: &TlsConnector,
        n: u128,
    ) -> TlsStream<TcpStream> {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(OPEN.as_bytes()).await.unwrap();
        read_until(&mut s, "</stream:features>").await;
        s.write_all(b"<starttls xmlns='urn:ietf:params:xml:ns:xmpp-tls'/>")
            .await
            .unwrap();
        read_until(&mut s, "/>").await;
        let mut s = tls
            .connect("localhost".try_into().unwrap(), s)
            .await
            .unwrap();
        s.write_all(OPEN.as_bytes()).await.unwrap();
        read_until(&mut s, "</stream:features>").await;
        let id = Uuid::from_u128(n);
        let token = STANDARD.encode(format!("\0{id}\0secret"));
        s.write_all(
            format!(
                "<auth xmlns='urn:ietf:params:xml:ns:xmpp-sasl' mechanism='PLAIN'>{token}</auth>"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        assert!(read_until(&mut s, "/>").await.contains("<success"));
        s.write_all(OPEN.as_bytes()).await.unwrap();
        read_until(&mut s, "</stream:features>").await;
        s.write_all(b"<iq type='set' id='bind1'><bind xmlns='urn:ietf:params:xml:ns:xmpp-bind'><resource>cli</resource></bind></iq>").await.unwrap();
        assert!(read_until(&mut s, "</iq>").await.contains("<jid>"));
        s
    }

    #[test]
    fn format_utc_ms_formats_known_epochs_cleanly() {
        assert_eq!(format_utc_ms(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc_ms(1_700_000_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_utc_ms(1_709_164_800_123), "2024-02-29T00:00:00.123Z");
    }

    #[tokio::test]
    async fn muc_rooms_disco_history_and_offline_delay_flush_work_end_to_end() {
        let key = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert = key.cert.der().clone();
        let mut roots = RootCertStore::empty();
        roots.add(cert.clone()).unwrap();
        let tls = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert],
                PrivatePkcs8KeyDer::from(key.key_pair.serialize_der()).into(),
            )
            .unwrap();
        let client_tls = TlsConnector::from(Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        ));

        let guild_id = Uuid::new_v4();
        let dir = Arc::new(MockSocialDirectory {
            guild_id,
            ..Default::default()
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(
            Server::new("localhost".into(), dir.clone(), Arc::new(tls))
                .unwrap()
                .serve(listener),
        );

        let room_jid = format!("guild-{guild_id}@conference.localhost");
        let mut c1 = connect_client(addr, &client_tls, 1).await;
        c1.write_all(b"<presence/>").await.unwrap();

        // Disco#items on conference.localhost lists authorized guild room.
        c1.write_all(
            b"<iq type='get' id='d1' to='conference.localhost'><query xmlns='http://jabber.org/protocol/disco#items'/></iq>",
        )
        .await
        .unwrap();
        let disco = read_until(&mut c1, "</iq>").await;
        assert!(disco.contains(&room_jid));
        assert!(disco.contains("Vanguard"));

        // Offline 1v1 message to user 2 (currently offline) is persisted rather than erroring.
        let u2 = Uuid::from_u128(2);
        c1.write_all(
            format!(
                "<message type='chat' id='off1' to='{u2}@localhost'><body>miss you</body></message>"
            )
            .as_bytes(),
        )
        .await
        .unwrap();

        // User 4 (unauthorized) cannot join guild room.
        let mut c4 = connect_client(addr, &client_tls, 4).await;
        c4.write_all(format!("<presence to='{room_jid}/Intruder'/>").as_bytes())
            .await
            .unwrap();
        let denied = read_until(&mut c4, "</presence>").await;
        assert!(denied.contains("type='error'") && denied.contains("<forbidden"));

        // User 1 joins MUC room, sends groupchat message while User 3 is not yet in room.
        c1.write_all(format!("<presence to='{room_jid}/Cap'/>").as_bytes())
            .await
            .unwrap();
        let self_join = read_until(&mut c1, "</presence>").await;
        assert!(
            self_join.contains("status code='110'") && self_join.contains("affiliation='owner'")
        );

        c1.write_all(
            format!("<message type='groupchat' id='g1' to='{room_jid}'><body>welcome team</body></message>")
                .as_bytes(),
        )
        .await
        .unwrap();
        let reflected = read_until(&mut c1, "</message>").await;
        assert!(reflected.contains("type='groupchat'") && reflected.contains("welcome team"));

        // User 3 (NOT 1v1 friends with User 1, only guild member) joins and receives existing occupant + history replay!
        let mut c3 = connect_client(addr, &client_tls, 3).await;
        c3.write_all(format!("<presence to='{room_jid}/Scout'/>").as_bytes())
            .await
            .unwrap();
        let occ_pres = read_until(&mut c3, "</presence>").await;
        assert!(occ_pres.contains("from='") && occ_pres.contains("/Cap'"));
        let self_pres3 = read_until(&mut c3, "</presence>").await;
        assert!(self_pres3.contains("status code='110'"));
        let replayed = read_until(&mut c3, "</message>").await;
        assert!(replayed.contains("welcome team"));
        assert!(replayed.contains("xmlns='urn:xmpp:delay'"));
        assert!(read_until(&mut c1, "</presence>").await.contains("/Scout'"));

        // Live MUC fanout from User 3 -> User 1 (even without 1v1 friendship).
        c3.write_all(
            format!(
                "<message type='groupchat' id='g2' to='{room_jid}'><body>ready up</body></message>"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        assert!(read_until(&mut c3, "</message>").await.contains("ready up"));
        assert!(read_until(&mut c1, "</message>").await.contains("ready up"));

        // User 2 logs in and sends initial <presence/> -> receives offline 1v1 message with XEP-0203 <delay>!
        let mut c2 = connect_client(addr, &client_tls, 2).await;
        c2.write_all(b"<presence/>").await.unwrap();
        // Wait for c2 to receive the delayed offline message (and c1 presence in between).
        let delayed = read_until(&mut c2, "</message>").await;
        assert!(delayed.contains("miss you"));
        assert!(delayed.contains("xmlns='urn:xmpp:delay'"));
        assert!(delayed.contains("from='localhost'"));
        // Verify ack_offline_messages removed it from pending store.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(dir.fetch_offline_messages(&u2.to_string()).await.is_empty());

        // User 3 leaves the MUC room -> User 1 sees unavailable muc#user presence.
        c3.write_all(format!("<presence to='{room_jid}/Scout' type='unavailable'/>").as_bytes())
            .await
            .unwrap();
        assert!(
            read_until(&mut c3, "</presence>")
                .await
                .contains("status code='110'")
        );
        let left = read_until(&mut c1, "</presence>").await;
        assert!(left.contains("type='unavailable'") && left.contains("/Scout'"));

        // Nick conflict: User 2 cannot join with Cap while User 1 holds Cap.
        c2.write_all(format!("<presence to='{room_jid}/Cap'/>").as_bytes())
            .await
            .unwrap();
        let conflict = read_until(&mut c2, "</presence>").await;
        assert!(conflict.contains("type='error'") && conflict.contains("<conflict"));

        // User 2 joins with unique nick, checks room disco#info & disco#items, then disconnects.
        c2.write_all(format!("<presence to='{room_jid}/Two'/>").as_bytes())
            .await
            .unwrap();
        assert!(read_until(&mut c2, "</presence>").await.contains("/Cap'"));
        assert!(
            read_until(&mut c2, "</presence>")
                .await
                .contains("status code='110'")
        );
        let h1 = read_until(&mut c2, "</message>").await;
        assert!(h1.contains("welcome team") && h1.contains("xmlns='urn:xmpp:delay'"));
        let h2 = read_until(&mut c2, "</message>").await;
        assert!(h2.contains("ready up") && h2.contains("xmlns='urn:xmpp:delay'"));
        assert!(read_until(&mut c1, "</presence>").await.contains("/Two'"));

        c2.write_all(
            format!("<iq type='get' id='ri' to='{room_jid}'><query xmlns='http://jabber.org/protocol/disco#info'/></iq>")
                .as_bytes(),
        )
        .await
        .unwrap();
        let rinfo = read_until(&mut c2, "</iq>").await;
        assert!(rinfo.contains("muc_membersonly") && rinfo.contains("Vanguard"));

        c2.write_all(
            format!("<iq type='get' id='ro' to='{room_jid}'><query xmlns='http://jabber.org/protocol/disco#items'/></iq>")
                .as_bytes(),
        )
        .await
        .unwrap();
        let rocc = read_until(&mut c2, "</iq>").await;
        assert!(rocc.contains("/Cap'") && rocc.contains("/Two'"));

        // User 4 (not a member) gets <forbidden/> on groupchat and room disco#info.
        c4.write_all(
            format!(
                "<message type='groupchat' id='badg' to='{room_jid}'><body>hack</body></message>"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let badg = read_until(&mut c4, "</message>").await;
        assert!(badg.contains("type='error'") && badg.contains("<forbidden"));

        // User 2 disconnects -> User 1 receives MUC unavailable presence from /Two.
        drop(c2);
        let disc = read_until(&mut c1, "</presence>").await;
        assert!(disc.contains("type='unavailable'") && disc.contains("/Two'"));

        task.abort();
    }
}
