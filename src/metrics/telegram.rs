#[cfg(test)]
#[path = "tests/telegram.rs"]
mod tests;

use std::time::Duration;
use teloxide::adaptors::throttle::ThrottledChatKind;
use teloxide::types::UpdateKind;
use crate::errors::moot::Moot;
use super::macros::counter_set;
use super::primitives::{CounterVec, HistogramVec};

/// Counts updates by the sender's Telegram `language_code` (see [`language_label`]).
pub struct SpokenLanguageCounter(CounterVec);

impl SpokenLanguageCounter {
    pub fn new(name: &str, help: &str) -> Self {
        Self(CounterVec::new(name, help, &["language"]))
    }

    /// Records one interaction from a person whose Telegram `language_code` is `code`
    /// (absent or unrecognized => `unknown`). Carries no user id — anonymous.
    pub fn record(&self, code: Option<&str>) {
        self.0.counter(&[&language_label(code)]).inc()
    }
}

/// Counts every update the bot receives, labeled by its [`UpdateKind`].
///
/// Unlike [`SpokenLanguageCounter`], this one also counts updates without a sender, so its sum is
/// the honest update rate. Compare it with the `command_*_usage_total` family: the difference is
/// the traffic no handler acts on (plain group messages, mostly).
pub struct UpdateKindCounter(CounterVec);

impl UpdateKindCounter {
    pub fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["kind"]);
        for kind in UPDATE_KIND_LABELS {
            vec.counter(&[kind]);
        }
        Self(vec)
    }

    /// Record one received update of the given kind.
    pub fn record(&self, kind: &UpdateKind) {
        self.0.counter(&[update_kind_label(kind)]).inc()
    }
}

/// Counts failed requests to the Telegram Bot API, labeled by `kind`:
/// * `connect` (the connection couldn't be established — includes connect timeouts, the DPI/ТСПУ signal),
/// * `timeout` (a read/total timeout after connecting),
/// * `network` (other network/IO errors),
/// * `api` (a legitimate Telegram API error — the network was fine),
/// * `rate_limited` (Telegram asked the bot to slow down),
/// * `too_long` (a text over Telegram's limit on a message's length),
/// * `stale_query`, `not_modified`, `message_gone` (Telegram answered, but there was nothing left to
///   do — see [`Moot`]),
/// * `other` (anything else).
pub struct TelegramRequestErrorCounters(CounterVec);

impl TelegramRequestErrorCounters {
    pub fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["kind"]);
        let moot = <Moot as strum::VariantArray>::VARIANTS.iter().map(|moot| moot.label());
        ["connect", "timeout", "network", "api", "rate_limited", "too_long", "other"].into_iter()
            .chain(moot)
            .for_each(|kind| { vec.counter(&[kind]); });
        Self(vec)
    }

    /// Records one failed Telegram API request of the given `kind` (see the type docs).
    pub fn record(&self, kind: &str) {
        self.0.counter(&[kind]).inc()
    }
}

/// The latency of the Telegram Bot API, labeled by the method called and by how the request ended
/// (`ok`, or the same kinds [`TelegramRequestErrorCounters`] uses for the failures).
///
/// The buckets go up to well past the bot's own request timeout: the interesting samples are the
/// slow ones, and a request that is about to time out has to land in a bucket of its own rather
/// than in `+Inf` together with everything else.
pub struct TelegramRequestDuration(HistogramVec);

impl TelegramRequestDuration {
    pub fn new(name: &str, help: &str) -> Self {
        Self(HistogramVec::new(name, help, &["method", "outcome"],
            &[0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 17.0, 30.0]))
    }

    /// Records one finished Telegram API request. `method` is the payload name teloxide reports
    /// (e.g. `SendMessage`), a set fixed by the library, so the label stays bounded.
    pub fn record(&self, method: &str, outcome: &str, seconds: f64) {
        self.0.observe(&[method, outcome], seconds)
    }
}

/// How long a request waited in the throttle, labeled by the kind of its chat.
///
/// The buckets tell no wait apart from a few hundred milliseconds, and those from seconds: a chat
/// held back by its per-minute limit waits for up to a minute.
pub struct TelegramThrottleWait(HistogramVec);

impl TelegramThrottleWait {
    pub fn new(name: &str, help: &str) -> Self {
        Self(HistogramVec::new(name, help, &["chat_kind"],
            &[0.01, 0.1, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0]))
    }

    pub fn record(&self, kind: ThrottledChatKind, waited: Duration) {
        let label = match kind {
            ThrottledChatKind::Private => "private",
            ThrottledChatKind::Group => "group",
            ThrottledChatKind::ChannelOrSupergroup => "supergroup",
            ThrottledChatKind::Malformed => "malformed",
            _ => "other",
        };
        self.0.observe(&[label], waited.as_secs_f64())
    }
}

counter_set! {
    /// Ids from Telegram that don't have the shape the bot expects, by where they were found. Either
    /// is a sign that Telegram changed a format.
    pub struct UnexpectedTelegramIds by "source" {
        /// An `inline_message_id` that doesn't decode.
        inline_message_id => "inline_message_id",
        /// A chat id outside every range Telegram assigns, on its way out through the throttle.
        outgoing_chat_id => "outgoing_chat_id",
    }
}

/// Generates `UPDATE_KIND_LABELS`, every label there is, and `update_kind_label`, which picks one.
macro_rules! update_kinds {
    ($($kind:ident => $label:literal,)+) => {
        const UPDATE_KIND_LABELS: &[&str] = &[$($label),+];

        fn update_kind_label(kind: &UpdateKind) -> &'static str {
            match kind {
                $(UpdateKind::$kind(_) => $label,)+
            }
        }
    };
}

// The label is the Telegram field name the update came in under. `error` means teloxide couldn't
// parse the update, usually because of a Bot API addition we don't know yet.
update_kinds! {
    Message => "message",
    EditedMessage => "edited_message",
    ChannelPost => "channel_post",
    EditedChannelPost => "edited_channel_post",
    BusinessConnection => "business_connection",
    BusinessMessage => "business_message",
    EditedBusinessMessage => "edited_business_message",
    DeletedBusinessMessages => "deleted_business_messages",
    MessageReaction => "message_reaction",
    MessageReactionCount => "message_reaction_count",
    InlineQuery => "inline_query",
    ChosenInlineResult => "chosen_inline_result",
    CallbackQuery => "callback_query",
    ShippingQuery => "shipping_query",
    PreCheckoutQuery => "pre_checkout_query",
    PurchasedPaidMedia => "purchased_paid_media",
    Poll => "poll",
    PollAnswer => "poll_answer",
    MyChatMember => "my_chat_member",
    ChatMember => "chat_member",
    ChatJoinRequest => "chat_join_request",
    ChatBoost => "chat_boost",
    RemovedChatBoost => "removed_chat_boost",
    Error => "error",
}

/// The sender's Telegram `language_code`, kept whole (region suffix included) and lowercased
/// (`"zh-TW"` → `"zh-tw"`, `"EN-us"` → `"en-us"`); anything absent or not shaped like a language
/// tag becomes `"unknown"` (keeps the metric's label cardinality bounded).
fn language_label(code: Option<&str>) -> String {
    code.map(|c| c.trim().to_ascii_lowercase())
        .filter(|c| (2..=12).contains(&c.len())
            && c.starts_with(|ch: char| ch.is_ascii_lowercase())
            && c.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
        .unwrap_or_else(|| "unknown".to_owned())
}
