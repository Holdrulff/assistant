use std::error::Error;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use qrcode::QrCode;
use qrcode::render::unicode::Dense1x2;
use tokio::sync::{Notify, mpsc};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::types::message::MessageSource;
use whatsapp_rust::{InboundDurabilityHook, Jid, PresencePolicy};

use crate::harness::Harness;
use crate::inbox::{Inbox, Incoming};
use crate::llm::Model;
use crate::pacer::Pacer;
use crate::worker::{Channel, Worker};

/// Connects to WhatsApp and answers the owner until told to stop.
pub async fn run(
    harness: Harness<impl Model>,
    owner: Owner,
    db_path: &str,
    session_path: &str,
    (per_hour, per_day): (NonZeroU32, NonZeroU32),
) -> Result<()> {
    let wake = Arc::new(Notify::new());
    let receiver = Receiver {
        owner,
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
        .on_connected(|_| async { println!("WhatsApp connected.") })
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
        failures: 0,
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

    async fn send(&self, chat: &str, text: &str) -> Result<()> {
        let chat: Jid = chat.parse().context("invalid chat address")?;
        self.0.send_text(&chat, text).await?;
        Ok(())
    }
}

/// Saves accepted messages before WhatsApp is told they arrived, so a crash loses nothing.
struct Receiver {
    owner: Owner,
    inbox: Mutex<Inbox>,
    wake: Arc<Notify>,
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
            let accepted = phone.and_then(|phone| accept(item, &phone, &self.owner));
            if let Some(message) = accepted {
                self.inbox
                    .lock()
                    .map_err(|_| "inbox lock poisoned")?
                    .add(&message)?;
                self.wake.notify_one();
            } else if is_direct(source) {
                eprintln!("Direct message ignored: not text, or not from the allowed number.");
            }
        }
        Ok(())
    }
}

/// The only phone number the bot listens to.
pub struct Owner(String);

impl Owner {
    pub fn parse(number: &str) -> Result<Self> {
        let digits: String = number.chars().filter(char::is_ascii_digit).collect();
        if !(10..=15).contains(&digits.len()) {
            bail!(
                "ALLOWED_WHATSAPP_NUMBER needs the full number, with country and area code (e.g. 5511987654321)"
            );
        }
        Ok(Self(without_ninth_digit(&digits)))
    }

    fn is(&self, phone: &str) -> bool {
        self.0 == without_ninth_digit(phone)
    }
}

/// WhatsApp still knows many Brazilian mobiles by the old number, without the extra 9.
fn without_ninth_digit(phone: &str) -> String {
    match phone.strip_prefix("55") {
        Some(rest) if rest.len() == 11 && rest.as_bytes()[2] == b'9' => {
            format!("55{}{}", &rest[..2], &rest[3..])
        }
        _ => phone.into(),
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

/// Decides whether a message enters the inbox. `phone` is the sender's number.
fn accept(item: &InboundMessage, phone: &str, owner: &Owner) -> Option<Incoming> {
    let source = &item.info.source;
    let text = item.message.text_content()?;
    if !is_direct(source) || !owner.is(phone) || text.trim().is_empty() {
        return None;
    }
    Some(Incoming {
        id: item.info.id.to_string(),
        chat: source.chat.to_non_ad_string(),
        text: text.into(),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use whatsapp_rust::wacore::types::events::{
        ClientOutdated, ConnectFailure, ConnectFailureReason, LoggedOut, ReachoutTimelock,
        ReachoutTimelockUpdate, ServerAck, StreamReplaced, TempBanReason, TemporaryBan,
    };
    use whatsapp_rust::wacore::types::message::MessageInfo;
    use whatsapp_rust::waproto::whatsapp::Message;

    use super::*;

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
        accept(&item, &phone, &Owner::parse(OWNER).unwrap())
    }

    fn receive_text(source: MessageSource) -> Option<Incoming> {
        receive(source, Message::text("hi"))
    }

    #[test]
    fn accepts_the_owner_from_any_device() {
        let expected = Incoming {
            id: "id1".into(),
            chat: format!("{OWNER}@s.whatsapp.net"),
            text: "hi".into(),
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
    fn rejects_everyone_else() {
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
