use whatsapp_rust::prelude::*;
use whatsapp_rust::waproto::whatsapp::Message;

/// What the owner should read for anything Instinct sends. `None` is for WhatsApp's own
/// housekeeping, which no person ever sees.
pub fn describe(message: &Message) -> Option<String> {
    let base = message.get_base_message();
    if let Some(text) = base.text_content().filter(|text| !text.trim().is_empty()) {
        return Some(text.into());
    }
    if let Some(protocol) = base.protocol_message.as_option() {
        let edited = describe(protocol.edited_message.as_option()?)?;
        return Some(format!("(edited) {edited}"));
    }
    if is_housekeeping(base) {
        return None;
    }
    let (kind, text) = kind_and_text(base);
    let notice = format!("[{kind}: open the chat on the bot's phone to see it]");
    Some(match text.filter(|text| !text.trim().is_empty()) {
        Some(text) => format!("{text}\n{notice}"),
        None => notice,
    })
}

/// Encryption keys and metadata can travel in a message with nothing else inside.
fn is_housekeeping(message: &Message) -> bool {
    let mut rest = message.clone();
    rest.conversation = None;
    rest.sender_key_distribution_message = Default::default();
    rest.fast_ratchet_key_sender_key_distribution_message = Default::default();
    rest.message_context_info = Default::default();
    rest == Message::default()
}

/// Names what was sent, with the text that came along.
fn kind_and_text(message: &Message) -> (&'static str, Option<&str>) {
    if let Some(buttons) = message.buttons_message.as_option() {
        return ("buttons", buttons.content_text.as_deref());
    }
    if let Some(list) = message.list_message.as_option() {
        return ("list", list.description.as_deref());
    }
    if let Some(interactive) = message.interactive_message.as_option() {
        let body = interactive.body.as_option();
        return ("buttons", body.and_then(|body| body.text.as_deref()));
    }
    if let Some(template) = message.template_message.as_option() {
        let filled = template.hydrated_template.as_option();
        let text = filled.and_then(|filled| filled.hydrated_content_text.as_deref());
        return ("buttons", text);
    }
    if let Some(reaction) = message.reaction_message.as_option() {
        return ("reaction", reaction.text.as_deref());
    }
    let kind = if message.image_message.is_set() {
        "image"
    } else if message.video_message.is_set() {
        "video"
    } else if message.audio_message.is_set() {
        "audio"
    } else if message.document_message.is_set() {
        "file"
    } else {
        "something I cannot read"
    };
    (kind, message.get_caption())
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::waproto::protobuf::MessageField;
    use whatsapp_rust::waproto::whatsapp::message::{
        ButtonsMessage, ImageMessage, LocationMessage, ProtocolMessage,
        SenderKeyDistributionMessage,
    };

    use super::*;

    /// Generated types are `non_exhaustive`, so they are built by changing a default.
    fn with<T: Default>(change: impl FnOnce(&mut T)) -> T {
        let mut value = T::default();
        change(&mut value);
        value
    }

    fn image(caption: Option<&str>) -> Message {
        with(|m: &mut Message| {
            m.image_message = MessageField::some(with(|image: &mut ImageMessage| {
                image.mimetype = Some("image/jpeg".into());
                image.caption = caption.map(String::from);
            }));
        })
    }

    #[test]
    fn plain_text_is_not_changed() {
        assert_eq!(describe(&Message::text("hi")).unwrap(), "hi");
    }

    #[test]
    fn image_becomes_a_notice_and_keeps_its_caption() {
        assert_eq!(
            describe(&image(None)).unwrap(),
            "[image: open the chat on the bot's phone to see it]"
        );
        let text = describe(&image(Some("your ticket"))).unwrap();
        assert!(text.starts_with("your ticket\n[image"), "{text}");
    }

    #[test]
    fn buttons_keep_their_text() {
        let message = with(|m: &mut Message| {
            m.buttons_message = MessageField::some(with(|b: &mut ButtonsMessage| {
                b.content_text = Some("Confirm?".into());
            }));
        });
        let text = describe(&message).unwrap();
        assert!(text.starts_with("Confirm?\n[buttons"), "{text}");
    }

    #[test]
    fn edited_message_arrives_as_an_edit() {
        let message = with(|m: &mut Message| {
            m.protocol_message = MessageField::some(with(|p: &mut ProtocolMessage| {
                p.edited_message = MessageField::some(Message::text("done"));
            }));
        });
        assert_eq!(describe(&message).unwrap(), "(edited) done");
    }

    #[test]
    fn unknown_kind_still_warns() {
        let message = with(|m: &mut Message| {
            m.location_message = MessageField::some(with(|l: &mut LocationMessage| {
                l.degrees_latitude = Some(-23.5);
            }));
        });
        assert!(describe(&message).unwrap().contains("open the chat"));
    }

    #[test]
    fn housekeeping_is_silent() {
        let keys = with(|m: &mut Message| {
            m.sender_key_distribution_message =
                MessageField::some(SenderKeyDistributionMessage::default());
        });
        let protocol = with(|m: &mut Message| {
            m.protocol_message = MessageField::some(ProtocolMessage::default());
        });
        for message in [Message::default(), keys, protocol] {
            assert_eq!(describe(&message), None);
        }
    }
}
