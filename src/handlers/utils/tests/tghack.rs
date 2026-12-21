use crate::domain::primitives::chat::TelegramChatId;
use super::{fix_chat_id, inline_message_id_of, try_resolve_chat_id, InvalidIDFormat};

#[test]
fn test_fix_chat_id() {
    // a ten-digit peer id
    assert_eq!(fix_chat_id(-1100294568).ok(), Some(Some(-1001100294568)));
    // supergroups registered earlier have shorter peer ids and keep the leading zeros
    assert_eq!(fix_chat_id(-599075523).ok(), Some(Some(-1000599075523)));
    assert_eq!(fix_chat_id(-1234567).ok(), Some(Some(-1000001234567)));
    // the last peer id a channel can have
    assert_eq!(fix_chat_id(-997852516352).ok(), Some(Some(-1997852516352)));
    // the direct-messages chats of channels, the first and the last peer id included
    assert_eq!(fix_chat_id(-1072721738834).ok(), Some(Some(-2072721738834)));
    assert_eq!(fix_chat_id(-1_002_147_483_649).ok(), Some(Some(-2_002_147_483_649)));
    assert_eq!(fix_chat_id(-2_999_999_999_999).ok(), Some(Some(-3_999_999_999_999)));
    // a legacy group decodes to something positive, which is never a chat we can trust
    assert_eq!(fix_chat_id(68761694).ok(), Some(None));
    assert_eq!(fix_chat_id(0).ok(), Some(None));
}

#[test]
fn peers_out_of_channel_range_are_refused() {
    // between channels and direct-messages chats, and past the latter
    let peers = [-997852516353, -1_002_147_483_648, -3_000_000_000_000, -5_000_000_000_000, i64::MIN];
    for peer in peers {
        let fixed = fix_chat_id(peer);
        assert!(matches!(fixed, Err(InvalidIDFormat::PeerOutOfRange(p)) if p == peer), "{peer}: {fixed:?}");
    }
}

#[test]
fn an_id_with_a_peer_out_of_range_doesnt_resolve() {
    let resolved = try_resolve_chat_id(&inline_message_id_of(-6_000_000_000_000));
    assert_eq!(resolved, None);
}

/// The test fixture has to agree with the decoder it feeds.
#[test]
fn test_inline_message_id_round_trip() {
    for chat_id in [-1001100294568, -2072721738834] {
        let resolved = try_resolve_chat_id(&inline_message_id_of(chat_id));
        assert_eq!(resolved, Some(TelegramChatId::new(chat_id)));
    }
}
