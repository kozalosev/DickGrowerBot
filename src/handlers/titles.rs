//! Keeping the titles of the groups the bot plays in.
//!
//! A title is taken from our own commands and from the service message of a rename, so a group
//! where the bot reads every message costs nothing for the messages it ignores.

#[cfg(test)]
#[path = "tests/titles.rs"]
mod tests;

use teloxide::types::{Chat, ChatMemberUpdated, Message};
use crate::domain::primitives::chat::{ChatTitle, TelegramChatId};
use crate::errors::flat::flat;
use crate::handlers::checks::is_our_command;
use crate::domain::objects::BotNames;
use crate::repo::Repositories;
use crate::instrumentation::span;

/// The chat and its title, when the message is worth taking the title from.
pub fn title_to_remember(msg: Message, names: BotNames) -> Option<(TelegramChatId, ChatTitle)> {
    (msg.new_chat_title().is_some() || is_our_command(&msg, &names))
        .then(|| group_title(&msg.chat))
        .flatten()
}

pub async fn remember_chat_title(repos: Repositories, (chat_id, title): (TelegramChatId, ChatTitle)) {
    store(&repos, chat_id, title).await
}

pub async fn remember_member_chat_title(repos: Repositories, upd: ChatMemberUpdated) {
    if let Some((chat_id, title)) = group_title(&upd.chat) {
        store(&repos, chat_id, title).await
    }
}

#[span(skip_all, fields(chat_id = %chat_id))]
async fn store(repos: &Repositories, chat_id: TelegramChatId, title: ChatTitle) {
    match repos.chats.set_title(&chat_id, &title).await {
        Ok(true) => tracing::debug!("the chat's title changed"),
        Ok(false) => {},
        Err(e) => tracing::warn!(error = flat!(e), "couldn't store the chat's title"),
    }
}

fn group_title(chat: &Chat) -> Option<(TelegramChatId, ChatTitle)> {
    if chat.is_private() || chat.is_channel() {
        return None
    }
    chat.title()
        .map(|title| (chat.id.into(), ChatTitle::new(title.to_owned())))
}
