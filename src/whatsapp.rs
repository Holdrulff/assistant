use std::error::Error;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use qrcode::QrCode;
use qrcode::render::unicode::Dense1x2;
use tokio::sync::{Notify, mpsc};
use whatsapp_rust::download::{DownloadLimits, Downloadable, MediaType};
use whatsapp_rust::media::{self, DocumentOptions, ImageOptions};
use whatsapp_rust::prelude::*;
use whatsapp_rust::upload::UploadOptions;
use whatsapp_rust::wacore::types::events::{EventHandler, EventInterest, EventKind};
use whatsapp_rust::wacore::types::message::MessageSource;
use whatsapp_rust::waproto::whatsapp::Message;
use whatsapp_rust::{AppStateResyncMode, InboundDurabilityHook, Jid, PresencePolicy, WAPatchName};

use crate::contacts::{Contacts, Person, full_number, without_ninth_digit};
use crate::desk::Report;
use crate::documents::Document;
use crate::files::{self, Kind, Reference};
use crate::harness::{Harness, has_secret};
use crate::inbox::{Inbox, Incoming};
use crate::instinct;
use crate::llm::Model;
use crate::maker::Made;
use crate::pacer::Pacer;
use crate::worker::{Channel, Worker};

/// Most messages accepted from one contact in an hour. Ends a loop with another bot.
const MAX_PER_CONTACT: u32 = 20;

const DOWNLOAD_WAIT: Duration = Duration::from_secs(90);

/// Connects to WhatsApp and answers the owner and saved contacts until told to stop.
pub async fn run(
    harness: Harness<impl Model>,
    (reports, made): (
        mpsc::UnboundedReceiver<Report>,
        mpsc::UnboundedReceiver<Made>,
    ),
    owner: Owner,
    instinct: Option<String>,
    db_path: &str,
    session_path: &str,
    (per_hour, per_day): (NonZeroU32, NonZeroU32),
) -> Result<()> {
    let wake = Arc::new(Notify::new());
    let contacts = harness.contacts.clone();
    contacts.set_instinct(instinct.as_deref())?;
    let receiver = Receiver {
        owner,
        contacts: contacts.clone(),
        inbox: Mutex::new(Inbox::open(db_path)?),
        wake: wake.clone(),
    };
    let (trouble, mut troubles) = mpsc::unbounded_channel();
    let mut bot = Bot::builder()
        .with_backend(SqliteStore::open(session_path).await?)
        .with_inbound_durability_hook(receiver)
        .skip_history_sync()
        // Do not show the number as online all day long.
        .with_presence_policy(PresencePolicy::Manual)
        .on_qr_code(|code, _| async move { show_qr(&code) })
        .with_event_handler(AddressBook(contacts.clone()))
        .on_connected(|_| async { println!("WhatsApp connected.") })
        .on_event_for(&[EventKind::Connected], {
            let contacts = contacts.clone();
            let asked = Arc::new(AtomicBool::new(false));
            move |_, client| {
                let contacts = contacts.clone();
                let first_time = !asked.swap(true, Ordering::Relaxed);
                async move {
                    if first_time && let Err(error) = load_contacts(&client, &contacts).await {
                        eprintln!("could not load the saved contacts: {error:#}");
                    }
                }
            }
        })
        .on_event(move |event, _| {
            if let Some(reason) = alarm(&event) {
                // Fails only when the bot is already stopping.
                let _ = trouble.send(reason);
            }
            async {}
        })
        .build()
        .await?
        .spawn();
    let worker = Worker {
        harness,
        inbox: Inbox::open(db_path)?,
        channel: WhatsApp(bot.client()),
        pacer: Pacer::open(db_path, per_hour, per_day)?,
        reports,
        made,
        cut: Vec::new(),
        failures: 0,
        secret_in_log: false,
    };

    tokio::select! {
        // In order: the reason for a stop is more useful than "connection ended".
        biased;
        Some(reason) = troubles.recv() => {
            if let Err(error) = bot.shutdown().await.into_result() {
                eprintln!("failed to shut down: {error}");
            }
            bail!("stopped to protect the number: {reason}")
        }
        outcome = &mut bot => bail!("the WhatsApp connection ended: {outcome:?}"),
        result = worker.run(wake) => result,
        result = stop_signal() => {
            result?;
            println!("Shutting down.");
            bot.shutdown().await.into_result()?;
            Ok(())
        }
    }
}

/// Asks for the whole address book when we have no copy. Later changes arrive by themselves.
async fn load_contacts(client: &Client, contacts: &Contacts) -> Result<()> {
    if !contacts.is_empty()? {
        return Ok(());
    }
    let report = client
        .resync_app_state(
            [WAPatchName::CriticalUnblockLow],
            AppStateResyncMode::Snapshot,
        )
        .await?;
    if !report.all_synced() {
        bail!("WhatsApp did not send them, restart the bot to try again");
    }
    Ok(())
}

/// Copies address book changes to the database. Runs inside the event bus, so none is dropped.
struct AddressBook(Arc<Contacts>);

impl EventHandler for AddressBook {
    fn handle_event(&self, event: Arc<Event>) {
        if let Err(error) = update_contacts(&self.0, &event) {
            eprintln!("could not update a contact: {error:#}");
        }
    }

    fn interest(&self) -> EventInterest {
        EventInterest::of(&[EventKind::ContactUpdate, EventKind::ContactRemoved])
    }
}

fn update_contacts(contacts: &Contacts, event: &Event) -> Result<()> {
    match event {
        Event::ContactUpdate(update) => {
            let id = update.jid.to_string();
            let action = &update.action;
            let name = [&action.full_name, &action.first_name]
                .into_iter()
                .flatten()
                .find(|name| !name.trim().is_empty());
            let linked = action.pn_jid.as_deref().and_then(|jid| jid.parse().ok());
            let phone: Option<Jid> = if update.jid.server.is_pn_family() {
                Some(update.jid.clone())
            } else {
                linked
            };
            match (phone, name) {
                (Some(phone), Some(name)) => contacts.save(&id, phone.user_base(), name),
                // Some updates leave the phone out. Without a known one we could not recognize them.
                (None, Some(name)) => contacts.rename(&id, name),
                // No name means it is not saved.
                (_, None) => contacts.remove(&id),
            }
        }
        Event::ContactRemoved(removed) => contacts.remove(&removed.jid.to_string()),
        _ => Ok(()),
    }
}

fn show_qr(code: &str) {
    match QrCode::new(code) {
        Ok(qr) => {
            // Swapped colors: terminals are usually dark.
            let image = qr
                .render::<Dense1x2>()
                .dark_color(Dense1x2::Light)
                .light_color(Dense1x2::Dark)
                .build();
            println!("\nIn WhatsApp on the BOT's phone: Linked devices > Link a device\n{image}");
        }
        Err(error) => eprintln!("could not draw the QR code: {error}"),
    }
}

/// Ctrl+C, or the signal "docker stop" sends.
async fn stop_signal() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            _ = terminate.recv() => Ok(()),
            result = tokio::signal::ctrl_c() => Ok(result?),
        }
    }
    #[cfg(not(unix))]
    Ok(tokio::signal::ctrl_c().await?)
}

struct WhatsApp(Arc<Client>);

impl Channel for WhatsApp {
    async fn ready(&self) {
        while self
            .0
            .wait_for_session_ready(Duration::from_secs(60))
            .await
            .is_err()
        {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn typing(&self, chat: &str) {
        if let Ok(chat) = chat.parse::<Jid>() {
            // The answer still goes out without it.
            let _ = self.0.chatstate().send_composing(&chat).await;
        }
    }

    async fn send(&self, chat: &str, text: &str) -> Result<()> {
        let chat: Jid = chat.parse().context("invalid chat address")?;
        self.0.send_text(&chat, text).await?;
        Ok(())
    }

    async fn send_picture(&self, chat: &str, jpeg: &[u8], caption: &str) -> Result<()> {
        let chat: Jid = chat.parse().context("invalid chat address")?;
        let options = UploadOptions::default();
        let upload = self
            .0
            .upload(jpeg.into(), MediaType::Image, options)
            .await?;
        let options = ImageOptions::default().with_caption(caption);
        let message = media::image_message(upload, options);
        self.0.send_message(&chat, message).await?;
        Ok(())
    }

    async fn download(&self, file: &Reference) -> Result<Vec<u8>> {
        // Encrypting adds a few bytes.
        let limits = DownloadLimits::new(file.limit() + 1024, file.limit());
        let download = self.0.download(file, limits);
        Ok(tokio::time::timeout(DOWNLOAD_WAIT, download).await??)
    }

    async fn send_document(&self, chat: &str, document: Document) -> Result<()> {
        let chat: Jid = chat.parse().context("invalid chat address")?;
        let options = UploadOptions::default();
        let upload = self
            .0
            .upload(document.bytes, MediaType::Document, options)
            .await?;
        let options = DocumentOptions::default()
            .with_file_name(document.name)
            .with_mimetype(document.mime);
        let message = media::document_message(upload, options);
        self.0.send_message(&chat, message).await?;
        Ok(())
    }
}

impl Downloadable for Reference {
    fn direct_path(&self) -> Option<&str> {
        Some(&self.path)
    }

    fn media_key(&self) -> Option<&[u8]> {
        Some(&self.key)
    }

    fn file_enc_sha256(&self) -> Option<&[u8]> {
        Some(&self.sent_hash)
    }

    fn file_sha256(&self) -> Option<&[u8]> {
        Some(&self.hash)
    }

    fn file_length(&self) -> Option<u64> {
        Some(self.size)
    }

    fn app_info(&self) -> MediaType {
        match self.kind {
            _ if self.as_document => MediaType::Document,
            Kind::Voice => MediaType::Audio,
            _ => MediaType::Image,
        }
    }
}

/// Saves accepted messages before WhatsApp is told they arrived, so a crash loses nothing.
struct Receiver {
    owner: Owner,
    contacts: Arc<Contacts>,
    inbox: Mutex<Inbox>,
    wake: Arc<Notify>,
}

impl Receiver {
    /// Saves a message worth answering. Returns whether there is one.
    fn receive(&self, item: &InboundMessage, phone: &str) -> Result<bool> {
        let Some(person) = identify(phone, &self.owner, &self.contacts)? else {
            return Ok(false);
        };
        let Some(message) = accept(item, person) else {
            return Ok(false);
        };
        let inbox = self
            .inbox
            .lock()
            .map_err(|_| anyhow!("inbox lock poisoned"))?;
        let person = &message.person;
        let limited = *person != Person::Owner && !person.is_instinct();
        if limited && inbox.received_last_hour(person)? >= MAX_PER_CONTACT {
            eprintln!("Message ignored: this contact wrote too much in the last hour.");
            return Ok(true);
        }
        inbox.add(&message)?;
        Ok(true)
    }
}

#[async_trait]
impl InboundDurabilityHook for Receiver {
    async fn on_messages(
        &self,
        client: Arc<Client>,
        batch: &[InboundMessage],
    ) -> Result<(), Box<dyn Error + Send + Sync>> {
        for item in batch {
            let source = &item.info.source;
            let phone = match sender_phone(source) {
                Some(phone) => Some(phone.user_base().to_string()),
                None => {
                    let known = client.get_lid_pn_entry(&source.sender).await?;
                    known.map(|entry| entry.phone_number.to_string())
                }
            };
            let accepted = match phone {
                Some(phone) => self.receive(item, &phone)?,
                None => false,
            };
            if accepted {
                self.wake.notify_one();
            } else if is_direct(source) {
                eprintln!(
                    "Direct message ignored: nothing to answer, or not from a saved contact."
                );
            }
        }
        Ok(())
    }
}

/// The phone number of the person the bot works for.
pub struct Owner(String);

impl Owner {
    pub fn parse(number: &str) -> Result<Self> {
        let digits = full_number(number).context(
            "ALLOWED_WHATSAPP_NUMBER needs the full number, with country and area code (e.g. 5511987654321)",
        )?;
        Ok(Self(without_ninth_digit(&digits)))
    }

    fn is(&self, phone: &str) -> bool {
        self.0 == without_ninth_digit(phone)
    }
}

/// Why the bot must stop, when WhatsApp says the account is in trouble.
fn alarm(event: &Event) -> Option<String> {
    match event {
        Event::TemporaryBan(ban) => Some(format!(
            "temporary ban ({}). Do not start the bot for {} min",
            ban.code,
            ban.expire.as_secs().div_ceil(60)
        )),
        Event::ConnectFailure(failure) if !failure.reason.should_reconnect() => Some(format!(
            "WhatsApp refused the connection ({:?})",
            failure.reason
        )),
        Event::LoggedOut(logout) => Some(format!(
            "the device was unlinked ({:?}). Check WhatsApp on the bot's phone",
            logout.reason
        )),
        Event::ClientOutdated(_) => Some("WhatsApp requires a newer version of the library".into()),
        Event::StreamReplaced(_) => Some("the same session was opened somewhere else".into()),
        Event::ReachoutTimelockUpdate(update) if update.state.is_active == Some(true) => {
            Some("WhatsApp restricted the account. Check the notice on the bot's phone".into())
        }
        // 463: refused because the account is restricted. The send itself reports success.
        Event::ServerAck(ack)
            if ack.class.as_deref() == Some("message") && ack.error.as_deref() == Some("463") =>
        {
            Some("WhatsApp refused a message (463), a sign of a restriction".into())
        }
        _ => None,
    }
}

/// The sender's phone number, when the message itself carries it.
/// WhatsApp may identify people by an internal id (LID) instead.
fn sender_phone(source: &MessageSource) -> Option<&Jid> {
    [Some(&source.sender), source.sender_alt.as_ref()]
        .into_iter()
        .flatten()
        .find(|jid| jid.server.is_pn_family())
}

fn is_direct(source: &MessageSource) -> bool {
    let server = source.chat.server;
    !source.is_from_me && !source.is_group && (server.is_pn_family() || server.is_lid_family())
}

/// Strangers get `None`.
fn identify(phone: &str, owner: &Owner, contacts: &Contacts) -> Result<Option<Person>> {
    if owner.is(phone) {
        return Ok(Some(Person::Owner));
    }
    contacts.find(phone)
}

const MAX_QUOTE: usize = 2_000;

/// Decides whether a known person's message enters the inbox.
fn accept(item: &InboundMessage, person: Person) -> Option<Incoming> {
    let source = &item.info.source;
    if !is_direct(source) {
        return None;
    }
    let (text, file) = match person.is_instinct() {
        true => (instinct::describe(&item.message)?, None),
        false => content(&item.message),
    };
    if text.trim().is_empty() && file.is_none() {
        return None;
    }
    // The sender picks the id, so a contact must not be able to use up one of someone else's.
    let id = match &person {
        Person::Owner => item.info.id.to_string(),
        Person::Contact { phone, .. } => format!("{phone}/{}", item.info.id),
    };
    Some(Incoming {
        id,
        person,
        chat: source.chat.to_non_ad_string(),
        text,
        quote: quoted(&item.message).unwrap_or_default(),
        file,
    })
}

/// What was written, and the file that it came with.
fn content(message: &Message) -> (String, Option<Reference>) {
    let message = message.get_base_message();
    let text = message.text_content().or_else(|| message.get_caption());
    (text.unwrap_or_default().into(), attached(message))
}

fn attached(message: &Message) -> Option<Reference> {
    if let Some(image) = message.image_message.as_option() {
        let ending = files::ending("", image.mimetype.as_deref().unwrap_or("image/jpeg"));
        return Some(reference(image, Kind::Photo, ending));
    }
    if let Some(audio) = message.audio_message.as_option() {
        // The only format of WhatsApp's own voice messages. Songs come in others.
        let mime = audio.mimetype.as_deref().unwrap_or_default();
        let ending = mime.starts_with("audio/ogg").then_some("ogg");
        return Some(Reference {
            seconds: audio.seconds.unwrap_or_default(),
            ..reference(audio, Kind::Voice, ending)
        });
    }
    if let Some(document) = message.document_message.as_option() {
        let name = document.file_name.as_deref().unwrap_or_default();
        let ending = files::ending(name, document.mimetype.as_deref().unwrap_or_default());
        let kind = match ending.is_some_and(files::is_photo) {
            true => Kind::Photo,
            false => Kind::Document,
        };
        return Some(Reference {
            as_document: true,
            ..reference(document, kind, ending)
        });
    }
    let unknown = message.sticker_message.is_set()
        || message.video_message.is_set()
        || message.ptv_message.is_set()
        || message.location_message.is_set()
        || message.live_location_message.is_set()
        || message.contact_message.is_set();
    unknown.then(|| Reference {
        kind: Kind::Other,
        ..Reference::default()
    })
}

/// A file without a known type, or without the way to it, is one that we cannot open.
fn reference(file: &dyn Downloadable, kind: Kind, ending: Option<&str>) -> Reference {
    let bytes = |bytes: Option<&[u8]>| bytes.unwrap_or_default().to_vec();
    let complete = file.direct_path().is_some() && file.media_key().is_some();
    Reference {
        kind: if complete && ending.is_some() {
            kind
        } else {
            Kind::Other
        },
        ending: ending.unwrap_or_default().into(),
        size: file.file_length().unwrap_or_default(),
        seconds: 0,
        as_document: false,
        path: file.direct_path().unwrap_or_default().into(),
        key: bytes(file.media_key()),
        hash: bytes(file.file_sha256()),
        sent_hash: bytes(file.file_enc_sha256()),
    }
}

/// The message that this one answers, when a model may read it.
fn quoted(message: &Message) -> Option<String> {
    let answer = message
        .get_base_message()
        .extended_text_message
        .as_option()?;
    let quoted = answer
        .context_info
        .as_option()?
        .quoted_message
        .as_option()?;
    let quoted = quoted.get_base_message();
    let text = quoted.text_content().or_else(|| quoted.get_caption());
    let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
        return Some("[something without text, such as a picture]".into());
    };
    if has_secret(text) {
        return None;
    }
    Some(text.chars().take(MAX_QUOTE).collect())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use whatsapp_rust::wacore::proto_helpers::{MessageBuilderExt, build_quote_context};
    use whatsapp_rust::wacore::types::events::{
        ClientOutdated, ConnectFailure, ConnectFailureReason, ContactRemoved, ContactUpdate,
        LoggedOut, ReachoutTimelock, ReachoutTimelockUpdate, ServerAck, StreamReplaced,
        TempBanReason, TemporaryBan,
    };
    use whatsapp_rust::wacore::types::message::MessageInfo;
    use whatsapp_rust::waproto::protobuf::MessageField;
    use whatsapp_rust::waproto::whatsapp::message::{AudioMessage, DocumentMessage, ImageMessage};

    use super::*;
    use crate::contacts::tests::contact;

    const OWNER: &str = "5511987654321";

    fn direct(from: Jid) -> MessageSource {
        MessageSource {
            chat: from.to_non_ad(),
            sender: from,
            ..Default::default()
        }
    }

    /// Runs the same path as the real hook, minus the database lookup.
    fn receive(source: MessageSource, message: Message) -> Option<Incoming> {
        let info = MessageInfo {
            source,
            id: "id1".into(),
            ..Default::default()
        };
        let item = InboundMessage::builder()
            .message(Arc::new(message))
            .info(Arc::new(info))
            .build();
        let phone = sender_phone(&item.info.source)?.user_base().to_string();
        let contacts = Contacts::open(":memory:").unwrap();
        contacts.save("ana", "5521911112222", "Ana").unwrap();
        let owner = Owner::parse(OWNER).unwrap();
        accept(&item, identify(&phone, &owner, &contacts).unwrap()?)
    }

    fn contact_update(jid: Jid, name: Option<&str>, phone: Option<Jid>) -> Event {
        let mut action =
            whatsapp_rust::waproto::whatsapp::sync_action_value::ContactAction::default();
        action.full_name = name.map(String::from);
        action.pn_jid = phone.map(|jid| jid.to_string());
        let now = whatsapp_rust::wacore::time::now_utc();
        Event::ContactUpdate(
            ContactUpdate::builder()
                .jid(jid)
                .timestamp(now)
                .action(Box::new(action))
                .from_full_sync(false)
                .build(),
        )
    }

    #[test]
    fn address_book_follows_the_phone() {
        let book = Contacts::open(":memory:").unwrap();
        let (bob, ann) = (Jid::pn("14155550100"), Jid::lid("99887766554433"));
        update_contacts(&book, &contact_update(bob.clone(), Some("Bob"), None)).unwrap();
        let linked = Some(Jid::pn("14155550101"));
        update_contacts(&book, &contact_update(ann.clone(), Some("Ann"), linked)).unwrap();
        assert_eq!(book.find("14155550100").unwrap().unwrap().name(), "Bob");
        assert_eq!(book.find("14155550101").unwrap().unwrap().name(), "Ann");
        assert_eq!(book.find("99887766554433").unwrap(), None);

        let removed = ContactRemoved::builder()
            .jid(ann)
            .timestamp(whatsapp_rust::wacore::time::now_utc())
            .from_full_sync(false)
            .build();
        update_contacts(&book, &Event::ContactRemoved(removed)).unwrap();
        update_contacts(&book, &contact_update(bob, Some(" "), None)).unwrap();
        assert!(book.is_empty().unwrap());
    }

    #[test]
    fn rename_without_a_phone_keeps_the_contact() {
        let book = Contacts::open(":memory:").unwrap();
        let ann = Jid::lid("99887766554433");
        let rename = |name| contact_update(ann.clone(), Some(name), None);
        // Not known yet, and nothing to recognize them by.
        update_contacts(&book, &rename("Ann")).unwrap();
        assert!(book.is_empty().unwrap());

        let phone = Some(Jid::pn("14155550101"));
        update_contacts(&book, &contact_update(ann.clone(), Some("Ann"), phone)).unwrap();
        update_contacts(&book, &rename("Annie")).unwrap();
        let found = book.find("14155550101").unwrap().expect("still saved");
        assert_eq!(found.name(), "Annie");

        update_contacts(&book, &rename(" ")).unwrap();
        assert!(book.is_empty().unwrap());
    }

    #[test]
    fn what_instinct_sends_besides_text_is_told_and_not_opened() {
        let mut photo = whatsapp_rust::waproto::whatsapp::message::ImageMessage::default();
        photo.mimetype = Some("image/jpeg".into());
        let mut image = Message::default();
        image.image_message = whatsapp_rust::waproto::protobuf::MessageField::some(photo);
        let info = MessageInfo {
            source: direct(Jid::pn("14155550100")),
            ..Default::default()
        };
        let item = InboundMessage::builder()
            .message(Arc::new(image))
            .info(Arc::new(info))
            .build();
        let from = |name| accept(&item, contact("14155550100", name));
        let instinct = from("Instinct").unwrap();
        assert!(instinct.text.contains("[image") && instinct.file.is_none());
        let ana = from("Ana").unwrap();
        assert!(ana.text.is_empty() && ana.file.is_some());
    }

    #[test]
    fn accepts_a_saved_contact_under_their_own_name() {
        let got = receive_text(direct(Jid::pn("5521911112222"))).unwrap();
        assert_eq!(got.person, contact("5521911112222", "Ana"));
        assert_eq!(got.id, "5521911112222/id1");
    }

    #[test]
    fn contact_who_writes_too_much_is_ignored_but_the_owner_is_not() {
        let contacts = Arc::new(Contacts::open(":memory:").unwrap());
        contacts.save("ana", "5521911112222", "Ana").unwrap();
        let receiver = Receiver {
            owner: Owner::parse(OWNER).unwrap(),
            contacts,
            inbox: Mutex::new(Inbox::open(":memory:").unwrap()),
            wake: Arc::new(Notify::new()),
        };
        for phone in ["5521911112222", OWNER] {
            for n in 0..MAX_PER_CONTACT + 5 {
                let info = MessageInfo {
                    source: direct(Jid::pn(phone)),
                    id: n.to_string().into(),
                    ..Default::default()
                };
                let item = InboundMessage::builder()
                    .message(Arc::new(Message::text("hi")))
                    .info(Arc::new(info))
                    .build();
                receiver.receive(&item, phone).unwrap();
            }
        }
        let inbox = receiver.inbox.lock().unwrap();
        assert_eq!(inbox.count(), 2 * MAX_PER_CONTACT + 5);
    }

    /// What is kept of the message that the owner answers.
    fn quote_of(quoted: Message) -> String {
        let context = build_quote_context("x", "1@s.whatsapp.net", &quoted);
        let message = Message::text_with_context("translate this", context);
        let source = direct(Jid::pn_device(OWNER, 7));
        let received = receive(source, message).unwrap();
        assert_eq!(received.text, "translate this");
        received.quote
    }

    #[test]
    fn keeps_what_the_message_answers_but_no_secret() {
        assert_eq!(quote_of(Message::text("Good morning")), "Good morning");
        assert_eq!(quote_of(Message::text("a".repeat(9_000))).len(), MAX_QUOTE);
        let mut picture = Message::default();
        picture.image_message = MessageField::some(ImageMessage::default());
        assert!(quote_of(picture).contains("without text"));
        // Our own instructions have no password, only its place.
        let ours = "To sign in, send:\n\n/login user password\n\nThen erase it.";
        assert_eq!(quote_of(Message::text(ours)), ours);
        for secret in [
            "/login joe walrus",
            "here: /Login user walrus",
            "/login user password1",
            "482 913",
        ] {
            assert_eq!(quote_of(Message::text(secret)), "", "{secret}");
        }
    }

    fn voice(seconds: u32, mime: &str) -> Message {
        let mut audio = AudioMessage::default();
        audio.mimetype = Some(mime.into());
        audio.seconds = Some(seconds);
        audio.direct_path = Some("/v/voice".into());
        audio.media_key = Some(vec![1; 32]);
        audio.file_length = Some(900);
        let mut message = Message::default();
        message.audio_message = MessageField::some(audio);
        message
    }

    fn paper(name: &str) -> Message {
        let mut document = DocumentMessage::default();
        document.file_name = Some(name.into());
        document.direct_path = Some("/v/paper".into());
        document.media_key = Some(vec![1; 32]);
        document.caption = Some("read this".into());
        let mut message = Message::default();
        message.document_message = MessageField::some(document);
        message
    }

    #[test]
    fn files_enter_with_the_way_to_them_and_their_text() {
        let me = || direct(Jid::pn(OWNER));
        let got = receive(me(), voice(7, "audio/ogg; codecs=opus")).unwrap();
        let file = got.file.unwrap();
        assert_eq!(got.text, "");
        assert_eq!((file.kind, file.seconds, file.size), (Kind::Voice, 7, 900));
        assert_eq!(
            (file.path.as_str(), file.app_info()),
            ("/v/voice", MediaType::Audio)
        );

        let got = receive(me(), paper("Bill.pdf")).unwrap();
        let file = got.file.unwrap();
        assert_eq!(got.text, "read this");
        assert_eq!((file.kind, file.ending.as_str()), (Kind::Document, "pdf"));
        // A photo sent as a document is still encrypted as one.
        let file = receive(me(), paper("me.PNG")).unwrap().file.unwrap();
        assert_eq!(
            (file.kind, file.app_info()),
            (Kind::Photo, MediaType::Document)
        );
    }

    #[test]
    fn what_cannot_be_opened_is_known_before_any_download() {
        let (mut location, mut no_key) = (Message::default(), Message::default());
        location.location_message = MessageField::some(Default::default());
        no_key.image_message = MessageField::some(ImageMessage::default());
        for message in [voice(7, "audio/mpeg"), paper("a.exe"), location, no_key] {
            let got = receive(direct(Jid::pn(OWNER)), message).unwrap();
            assert_eq!(got.file.unwrap().kind, Kind::Other);
        }
    }

    #[test]
    fn a_file_from_a_stranger_or_a_group_is_never_kept() {
        let stranger = direct(Jid::pn("5531900000000"));
        assert!(receive(stranger, paper("a.pdf")).is_none());
        let mut group = direct(Jid::pn(OWNER));
        group.is_group = true;
        assert!(receive(group, paper("a.pdf")).is_none());
    }

    fn receive_text(source: MessageSource) -> Option<Incoming> {
        receive(source, Message::text("hi"))
    }

    #[test]
    fn accepts_the_owner_from_any_device() {
        let expected = Incoming {
            id: "id1".into(),
            person: Person::Owner,
            chat: format!("{OWNER}@s.whatsapp.net"),
            text: "hi".into(),
            quote: String::new(),
            file: None,
        };
        assert_eq!(
            receive_text(direct(Jid::pn_device(OWNER, 7))),
            Some(expected)
        );
    }

    #[test]
    fn accepts_the_owner_behind_an_internal_id() {
        let mut source = direct(Jid::lid("99887766554433"));
        source.sender_alt = Some(Jid::pn(OWNER));
        assert_eq!(receive_text(source).unwrap().chat, "99887766554433@lid");
    }

    #[test]
    fn brazilian_ninth_digit_does_not_matter() {
        assert!(receive_text(direct(Jid::pn("551187654321"))).is_some());
        assert!(Owner::parse("551187654321").unwrap().is(OWNER));
    }

    #[test]
    fn rejects_strangers() {
        for number in ["5511987654322", "5521987654321", "11987654321", ""] {
            assert_eq!(receive_text(direct(Jid::pn(number))), None, "{number}");
        }
    }

    #[test]
    fn internal_id_is_never_read_as_a_phone_number() {
        assert_eq!(receive_text(direct(Jid::lid(OWNER))), None);
        let mut source = direct(Jid::lid("99887766554433"));
        source.sender_alt = Some(Jid::lid(OWNER));
        assert_eq!(receive_text(source), None);
    }

    #[test]
    fn rejects_groups_status_and_own_messages_even_from_the_owner() {
        let mut group = direct(Jid::pn(OWNER));
        group.chat = Jid::group("123");
        assert_eq!(receive_text(group.clone()), None);
        group.is_group = true;
        assert_eq!(receive_text(group), None);

        let mut status = direct(Jid::pn(OWNER));
        status.chat = Jid::status_broadcast();
        assert_eq!(receive_text(status), None);

        let mut own = direct(Jid::pn(OWNER));
        own.is_from_me = true;
        assert_eq!(receive_text(own), None);
    }

    #[test]
    fn ignores_messages_without_text() {
        assert_eq!(receive(direct(Jid::pn(OWNER)), Message::default()), None);
        assert_eq!(receive(direct(Jid::pn(OWNER)), Message::text("  ")), None);
    }

    #[test]
    fn owner_number_ignores_punctuation_but_must_be_complete() {
        assert!(Owner::parse("+55 (11) 98765-4321").unwrap().is(OWNER));
        for bad in ["", "abc", "98765-4321", "1234567890123456"] {
            assert!(Owner::parse(bad).is_err(), "{bad} was accepted");
        }
    }

    fn nack(class: &str, error: Option<&str>) -> Event {
        Event::ServerAck(
            ServerAck::builder()
                .id("id1".into())
                .class(class.into())
                .maybe_error(error.map(String::from))
                .build(),
        )
    }

    fn timelock(active: bool) -> Event {
        let mut state = ReachoutTimelock::default();
        state.is_active = Some(active);
        Event::ReachoutTimelockUpdate(ReachoutTimelockUpdate::builder().state(state).build())
    }

    #[test]
    fn temporary_ban_stops_and_says_for_how_long() {
        let ban = TemporaryBan::builder()
            .code(TempBanReason::SentToTooManyPeople)
            .expire(Duration::from_secs(5_400))
            .build();
        let reason = alarm(&Event::TemporaryBan(Box::new(ban))).unwrap();
        assert!(reason.contains("90 min"), "{reason}");
    }

    #[test]
    fn stops_when_the_account_is_in_trouble() {
        let refused = ConnectFailure::builder()
            .reason(ConnectFailureReason::TempBanned)
            .build();
        let locked = LoggedOut::builder()
            .on_connect(true)
            .reason(ConnectFailureReason::AccountLocked)
            .build();
        for event in [
            Event::ClientOutdated(ClientOutdated::builder().build()),
            Event::ConnectFailure(refused),
            Event::LoggedOut(Box::new(locked)),
            Event::StreamReplaced(StreamReplaced::builder().build()),
            nack("message", Some("463")),
            timelock(true),
        ] {
            assert!(alarm(&event).is_some(), "{event:?}");
        }
    }

    #[test]
    fn keeps_running_on_harmless_events() {
        let busy = ConnectFailure::builder()
            .reason(ConnectFailureReason::ServiceUnavailable)
            .build();
        for event in [
            Event::ConnectFailure(busy),
            nack("message", None),
            nack("message", Some("503")),
            nack("receipt", Some("463")),
            timelock(false),
        ] {
            assert_eq!(alarm(&event), None, "{event:?}");
        }
    }
}
