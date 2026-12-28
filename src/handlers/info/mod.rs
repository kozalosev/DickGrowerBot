#[cfg(test)]
#[path = "tests/info.rs"]
mod tests;

use anyhow::anyhow;
use reqwest::Url;
use rust_i18n::t;
use teloxide::macros::BotCommands;
use teloxide::prelude::Message;
use teloxide::types::ReplyMarkup;
use crate::errors::unreachable::is_failure;
use crate::commands::{CommandToggles, MenuScope, PublishedCommands};
use crate::config::{AppConfig, ThrottledBot};
use crate::config::MessageGroup::Notice;
use crate::domain::primitives::LanguageCode;
use crate::domain::primitives::SupportedLanguage::{EN, RU, IT, FA, ZH};
use crate::handlers::{checks, HandlerDeps, HandlerImplResult, HandlerResult, LinkButton, reply_html};
use crate::handlers::utils::is_chat_admin;
use crate::metrics::RejectionReason;
use crate::{metrics, reply_html_ephemeral};
use crate::instrumentation::{autometrics, span};

static VOUCHER: Embedded = Embedded {
    en: include_str!("voucher/en.html"),
    ru: include_str!("voucher/ru.html"),
    it: include_str!("voucher/it.html"),
    fa: include_str!("voucher/fa.html"),
    zh: include_str!("voucher/zh.html"),
};

static RESET: Embedded = Embedded {
    en: include_str!("reset/en.html"),
    ru: include_str!("reset/ru.html"),
    it: include_str!("reset/it.html"),
    fa: include_str!("reset/fa.html"),
    zh: include_str!("reset/zh.html"),
};

/// Commands that answer with a fixed text and, optionally, a link button. The variants without a
/// description are aliases: they stay out of the menu and are commands like any other everywhere else.
#[derive(BotCommands, Clone, Copy, Debug, PartialEq)]
#[command(rename_rule = "lowercase")]
pub enum InfoCommands {
    #[command(description = "voucher")]
    Voucher,
    Send,
    Transfer,
    Giveaway,
    #[command(description = "reset")]
    Reset,
    #[command(description = "buy")]
    Buy,
    Auctions,
    #[command(description = "donate")]
    Donate,
}

impl InfoCommands {
    /// The name of the main command, which its aliases share: the translation keys, the
    /// `DISABLE_CMD_*` switch and the counter go by it.
    pub fn key(self) -> &'static str {
        match self {
            Self::Voucher | Self::Send | Self::Transfer | Self::Giveaway => "voucher",
            Self::Reset => "reset",
            Self::Buy | Self::Auctions => "buy",
            Self::Donate => "donate",
        }
    }

    /// Whether the command is about a chat's leaderboard, and so means something in a group only.
    pub fn is_for_groups(self) -> bool {
        self.allowed() != Allowed::Everywhere
    }

    fn allowed(self) -> Allowed {
        match self {
            Self::Voucher | Self::Send | Self::Transfer | Self::Giveaway => Allowed::InGroups,
            Self::Reset => Allowed::ByGroupAdmins,
            Self::Buy | Self::Auctions | Self::Donate => Allowed::Everywhere,
        }
    }

    /// Whether what the command points to exists: `/buy` needs an auction bot, `/donate` a page.
    fn is_configured(self, toggles: &CommandToggles) -> bool {
        match self {
            Self::Buy | Self::Auctions => toggles.auction_enabled,
            Self::Donate => toggles.donate_enabled,
            _ => true,
        }
    }
}

impl PublishedCommands for InfoCommands {
    /// The administrators' menu adds to the group one, so a command for everybody isn't repeated
    /// there.
    fn is_published(&self, scope: MenuScope, toggles: &CommandToggles) -> bool {
        match self.allowed() {
            Allowed::Everywhere => scope != MenuScope::Admins && self.is_configured(toggles),
            Allowed::InGroups => scope == MenuScope::Group,
            Allowed::ByGroupAdmins => scope == MenuScope::Admins,
        }
    }
}

/// Where a command means something.
#[derive(Clone, Copy, PartialEq)]
enum Allowed {
    /// Private chats and groups alike.
    Everywhere,
    /// Groups only, for every member.
    InGroups,
    /// Groups only, for their administrators.
    ByGroupAdmins,
}

pub fn is_enabled(cmd: InfoCommands, config: AppConfig) -> bool {
    config.command_toggles.enabled(cmd.key())
}

pub fn is_answerable_here(cmd: InfoCommands, msg: Message) -> bool {
    !cmd.is_for_groups() || checks::is_group_chat(msg)
}

#[autometrics(error_if = is_failure)]
#[span(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn info_cmd_handler(
    bot: ThrottledBot,
    msg: Message,
    cmd: InfoCommands,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { config, self_destruction, lang_resolver, .. } = deps;
    let lang_code = lang_resolver.execute().await;
    if cmd.allowed() == Allowed::ByGroupAdmins {
        let from_id = msg.from.as_ref().map(|user| user.id)
            .ok_or(anyhow!("unexpected absence of a FROM field"))?;
        if !is_chat_admin(&bot, &msg, from_id).await? {
            count(cmd);
            metrics::CMD_RESET_REJECTED.rejected(RejectionReason::AdminsOnly);
            let key = format!("commands.{}.errors.admins_only", cmd.key());
            reply_html_ephemeral!(bot, msg, t!(&key, locale = &lang_code), self_destruction, Notice, lang_code);
            return Ok(());
        }
    }
    let response = info_impl(cmd, &config, &lang_code);
    let keyboard = response.keyboard().map(ReplyMarkup::InlineKeyboard);
    reply_html_ephemeral!(bot, msg, response.text(), self_destruction, Notice, lang_code,
        reply_markup = keyboard);
    Ok(())
}

/// Counts the invocation and builds the answer to it, for a chat and for inline mode alike.
pub(crate) fn info_impl(cmd: InfoCommands, config: &AppConfig, lang_code: &LanguageCode) -> HandlerImplResult {
    count(cmd);
    build(cmd, config, lang_code)
}

struct Embedded {
    en: &'static str,
    ru: &'static str,
    it: &'static str,
    fa: &'static str,
    zh: &'static str,
}

impl Embedded {
    fn get(&self, lang_code: &LanguageCode) -> &'static str {
        match lang_code.to_supported_language() {
            RU => self.ru,
            EN => self.en,
            IT => self.it,
            FA => self.fa,
            ZH => self.zh,
        }
    }
}

fn count(cmd: InfoCommands) {
    let counter = match cmd {
        InfoCommands::Voucher | InfoCommands::Send | InfoCommands::Transfer | InfoCommands::Giveaway => &metrics::CMD_VOUCHER_COUNTER,
        InfoCommands::Reset => &metrics::CMD_RESET_COUNTER,
        InfoCommands::Buy | InfoCommands::Auctions => &metrics::CMD_BUY_COUNTER,
        InfoCommands::Donate => &metrics::CMD_DONATE_COUNTER,
    };
    counter.inc();
}

/// A link that isn't configured leaves its command without a button.
fn build(cmd: InfoCommands, config: &AppConfig, lang_code: &LanguageCode) -> HandlerImplResult {
    let key = cmd.key();
    match cmd {
        InfoCommands::Voucher | InfoCommands::Send | InfoCommands::Transfer | InfoCommands::Giveaway =>
            HandlerImplResult::OnlyText(VOUCHER.get(lang_code).to_owned()),
        InfoCommands::Reset =>
            HandlerImplResult::OnlyText(RESET.get(lang_code).to_owned()),
        InfoCommands::Buy | InfoCommands::Auctions => match &config.auction {
            Some(auction) => HandlerImplResult::WithLink {
                text: t!("commands.buy.text", bot = auction.bot(), locale = lang_code).into_owned(),
                button: link_button(key, auction.url().clone(), lang_code),
            },
            None => feature_disabled(lang_code),
        },
        InfoCommands::Donate => match &config.donate_url {
            Some(donate_url) => HandlerImplResult::WithLink {
                text: t!("commands.donate.text", locale = lang_code).into_owned(),
                button: link_button(key, donate_url.clone(), lang_code),
            },
            None => feature_disabled(lang_code),
        },
    }
}

fn feature_disabled(lang_code: &LanguageCode) -> HandlerImplResult {
    HandlerImplResult::OnlyText(t!("errors.feature_disabled", locale = lang_code).into_owned())
}

fn link_button(key: &str, url: Url, lang_code: &LanguageCode) -> LinkButton {
    let label_key = format!("commands.{key}.button");
    let label = t!(&label_key, locale = lang_code).into_owned();
    LinkButton::new(label, url)
}
