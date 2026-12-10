pub mod callbacks;
pub mod locks;
mod command_filter;
mod tghack;
mod incrementor;
mod self_destruction;

pub use command_filter::*;
pub use tghack::*;
pub use incrementor::*;
pub use self_destruction::*;

use teloxide::prelude::{Requester, UserId};
use teloxide::types::{Chat, ChatKind, LinkPreviewOptions, Message, PublicChatKind, User};
use crate::config::ThrottledBot;
use crate::domain::primitives::{DaysCount, DisplayName, Username};
use crate::errors::flat::flat;

pub fn disabled_link_preview() -> LinkPreviewOptions {
    LinkPreviewOptions {
        is_disabled: true,

        url: None,
        prefer_small_media: false,
        prefer_large_media: false,
        show_above_text: false,
    }
}

/// Whether the chat is a forum, i.e. a supergroup with topics turned on.
///
/// Worth asking before reading a message's `thread_id`: an ordinary supergroup linked to a
/// channel puts one on the messages of a discussion thread too, and those aren't topics.
pub fn is_forum(chat: &Chat) -> bool {
    match &chat.kind {
        ChatKind::Public(public) => match &public.kind {
            PublicChatKind::Supergroup(supergroup) => supergroup.is_forum,
            _ => false,
        },
        ChatKind::Private(_) => false,
    }
}

/// Whether the user may change a chat-wide setting. Asked again on every button press: the
/// callback's owner check only proves who invoked the picker, and rights can be taken away
/// between the message and the tap.
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0, uid = user_id.0))]
pub async fn is_chat_admin(bot: &ThrottledBot, msg: &Message, user_id: UserId) -> anyhow::Result<bool> {
    let admins = bot.get_chat_administrators(msg.chat.id).await?;
    Ok(admins.into_iter().any(|member| member.user.id == user_id))
}

pub fn get_full_name(user: &User) -> DisplayName {
    let name = user.last_name.as_ref()
        .map(|last_name| format!("{} {}", user.first_name, last_name))
        .unwrap_or(user.first_name.clone());
    DisplayName::new(name)
}

/// The user's username; `None` without one, or if Telegram sent an invalid one.
pub fn get_username(user: &User) -> Option<Username> {
    user.username.clone()
        .and_then(|username| Username::new(username)
            .inspect_err(|e| tracing::warn!(error = flat!(e), "ignoring an invalid username of a user"))
            .ok())
}

/// The Russian declension of "day" a count governs: день for 1, дня for 2-4, дней for everything
/// else — 11-14 always take the last form, which the last-digit rule alone gets wrong (11 ends in
/// 1, but it's "11 дней", not "11 день"). `rust-i18n` has no CLDR plural support (issue #170), so
/// this is the same one-off `word_*` treatment `get_chats_in_russian` (`handlers/promo.rs`) gives
/// its own counted string, computed in Rust and interpolated as a plain argument.
pub fn days_word_ru(n: DaysCount) -> &'static str {
    if (11..=14).contains(&(n.value() % 100)) {
        return "дней"
    }
    match n.value() % 10 {
        1 => "день",
        2..=4 => "дня",
        _ => "дней",
    }
}

pub mod date {
    use std::borrow::Cow;
    use chrono::{DateTime, Duration, Timelike, Utc};
    use rust_i18n::t;
    use crate::domain::primitives::LanguageCode;

    fn now_utc() -> DateTime<Utc> {
        if cfg!(test) {
            DateTime::parse_from_rfc3339("2023-10-21T22:10:57+00:00")
                .expect("invalid datetime string")
                .into()
        } else {
            Utc::now()
        }
    }

    /// The gap till the upcoming UTC midnight, or `None` on the (practically impossible) failure to
    /// build it — which callers must not conflate with a legitimately zero duration.
    pub fn duration_till_next_day() -> Option<Duration> {
        let now = now_utc();
        Some(now + Duration::days(1))
            .and_then(|d| d.with_hour(0))
            .and_then(|d| d.with_minute(0))
            .and_then(|d| d.with_second(0))
            .map(|tomorrow| tomorrow - now)
    }

    pub fn get_time_till_next_day_string(lang_code: &LanguageCode) -> Cow<'_, str> {
        duration_till_next_day()
            .map(|time_left| {
                let hrs = time_left.num_hours();
                let mins = time_left.num_minutes() - hrs * 60;
                t!("titles.time_till_next_day.some", locale = lang_code,
                    hours = hrs, minutes = mins)
            })
            .unwrap_or(t!("titles.time_till_next_day.none", locale = lang_code))
    }
}

#[cfg(test)]
mod tests {
    use crate::domain::primitives::LanguageCode;
    use super::*;

    #[test]
    fn get_time_till_next_day_string() {
        let expected = "<b>1</b>h <b>49</b>m.";
        let lang_code = LanguageCode::of("en");
        let actual = date::get_time_till_next_day_string(&lang_code);
        let actual = &actual[actual.len()-expected.len()..];
        assert_eq!(expected, actual)
    }

    #[test]
    fn days_word_ru_declines_by_the_last_two_digits() {
        let cases = [
            (1, "день"), (21, "день"),
            (2, "дня"), (4, "дня"), (24, "дня"),
            (5, "дней"), (0, "дней"), (11, "дней"), (12, "дней"), (14, "дней"), (111, "дней"),
        ];
        for (n, expected) in cases {
            assert_eq!(days_word_ru(DaysCount::new(n)), expected, "n = {n}");
        }
    }
}
