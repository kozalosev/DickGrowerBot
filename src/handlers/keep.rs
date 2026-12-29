#[cfg(test)]
#[path = "tests/keep.rs"]
mod tests;

use anyhow::anyhow;
use rust_i18n::t;
use teloxide::macros::BotCommands;
use teloxide::payloads::SetMessageReactionSetters;
use teloxide::prelude::{Message, Requester};
use teloxide::types::ReactionType;
use crate::errors::flat::flat;
use crate::errors::moot::IgnoreMoot;
use crate::errors::unreachable::is_failure;
use crate::commands::{CommandToggles, MenuScope, PublishedCommands};
use crate::config::MessageGroup::Notice;
use crate::config::ThrottledBot;
use crate::domain::primitives::{LanguageCode, UserId};
use crate::handlers::{pvp, reply_html, HandlerDeps, HandlerResult};
use crate::localization::{LocalizedText, TrKey};
use crate::metrics::RejectionReason;
use crate::repo::Keeping;
use crate::{metrics, reply_html, reply_html_ephemeral};
use crate::instrumentation::{autometrics, span};

/// Allowed to bots by Telegram, unlike most emoji, and says that the message is set in stone.
const KEPT_REACTION: &str = "🗿";

#[derive(BotCommands, Clone)]
#[command(rename_rule = "lowercase")]
pub enum KeepCommands {
    #[command(description = "keep")]
    Keep,
}

impl PublishedCommands for KeepCommands {
    fn is_published(&self, _scope: MenuScope, toggles: &CommandToggles) -> bool {
        toggles.cleanup_enabled
    }
}

/// Saves the message the command replies to from its self-destruction, and marks it with a
/// reaction. The command itself goes like any other.
#[autometrics(error_if = is_failure)]
#[span(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn keep_cmd_handler(bot: ThrottledBot, msg: Message, deps: HandlerDeps) -> HandlerResult {
    let HandlerDeps { lang_resolver, config, self_destruction, .. } = deps;
    let lang_code = lang_resolver.execute().await;
    metrics::CMD_KEEP.invoked();

    let refusal = |reason, key| refusal(reason, key, &lang_code);
    if !config.self_destruction.enabled() {
        let text = refusal(RejectionReason::FeatureDisabled, "errors.feature_disabled");
        reply_html!(bot, msg, text);
        return Ok(())
    }
    let Some(replied) = msg.reply_to_message() else {
        let text = refusal(RejectionReason::NotReply, "commands.keep.errors.not_reply");
        reply_html_ephemeral!(bot, msg, text, self_destruction, Notice, lang_code);
        return Ok(())
    };
    let sender = msg.from.as_ref()
        .map(UserId::from)
        .ok_or(anyhow!("unexpected absence of a FROM field"))?;
    if !may_keep(replied, sender) {
        let text = refusal(RejectionReason::AnotherUser, "commands.keep.errors.not_initiator");
        reply_html_ephemeral!(bot, msg, text, self_destruction, Notice, lang_code);
        return Ok(())
    }

    let (reason, key) = match self_destruction.keep(replied).await? {
        Keeping::Kept => {
            metrics::CMD_KEEP.finished();
            let reaction = bot.set_message_reaction(replied.chat.id, replied.id)
                .reaction([ReactionType::Emoji { emoji: KEPT_REACTION.to_owned() }])
                .await.ignore_moot();
            if let Err(e) = reaction {
                tracing::debug!(error = flat!(e), "couldn't react to the kept message");
                let text = t!("commands.keep.kept", locale = &lang_code);
                reply_html_ephemeral!(bot, msg, text, self_destruction, Notice, lang_code);
                return Ok(())
            }
            self_destruction.schedule_command(&bot, &msg, Notice, &lang_code).await;
            return Ok(())
        },
        Keeping::TooLate => (RejectionReason::TooLate, "commands.keep.errors.too_late"),
        Keeping::NotFound => (RejectionReason::NotFound, "commands.keep.errors.not_found"),
    };
    let text = refusal(reason, key);
    reply_html_ephemeral!(bot, msg, text, self_destruction, Notice, lang_code);
    Ok(())
}

/// Whether the user may keep the message. Anyone may keep anything, except a battle offer, which is
/// its initiator's to keep.
fn may_keep(message: &Message, user: UserId) -> bool {
    pvp::offer_initiator(message)
        .is_none_or(|initiator| initiator == user)
}

/// Counts the refusal and gives its text.
fn refusal(reason: RejectionReason, key: TrKey, lang_code: &LanguageCode) -> LocalizedText {
    metrics::CMD_KEEP_REJECTED.rejected(reason);
    t!(key, locale = lang_code)
}
