use super::{Chat, merge_chat_objects};
use crate::domain::primitives::chat::{InternalChatId, TelegramChatId, TelegramChatInstanceId};

#[test]
fn merge_valid_chats() {
    let id = 123;
    let inst = "one".to_owned();
    let chat1 = chat(1, Some(id), None);
    let chat2 = chat(2, None, Some(&inst));
    let chats = [&chat1, &chat2];
    let res = merge_chat_objects(&chats)
        .expect("merge_chat_objects failed");

    assert_eq!(res.main.internal_id, InternalChatId::new(1));
    assert_eq!(res.main.chat_id, TelegramChatId::new(id));
    assert_eq!(res.main.chat_instance, &TelegramChatInstanceId::new(inst.clone()));
    assert_eq!(res.deleted.0, InternalChatId::new(2));
    assert_eq!(res.deleted.1, &TelegramChatInstanceId::new(inst));
}

#[test]
fn merge_both_filled_chats() {
    let chat1 = chat(1, Some(123), Some("one"));
    let chat2 = chat(2, Some(123), Some("one"));
    let chats = [&chat1, &chat2];
    let res = merge_chat_objects(&chats);

    assert!(res.is_err())
}

#[test]
fn merge_chats_with_same_id() {
    let chat1 = chat(1, Some(123), None);
    let chat2 = chat(1, None, Some("one"));
    let chats = [&chat1, &chat2];
    let res = merge_chat_objects(&chats);

    assert!(res.is_err())
}

fn chat(internal_id: u64, chat_id: Option<i64>, chat_instance: Option<&str>) -> Chat {
    Chat {
        internal_id: InternalChatId::new(internal_id),
        chat_id: chat_id.map(TelegramChatId::new),
        chat_instance: chat_instance.map(|instance| TelegramChatInstanceId::new(instance.to_owned())),
        is_unreachable: false,
    }
}
