#[cfg(test)]
#[path = "tests/cleanup.rs"]
mod tests;

use std::time::Duration;
use std::vec as row;
use anyhow::anyhow;
use itertools::Itertools;
use rust_i18n::t;
use strum::IntoEnumIterator;
use teloxide::RequestError;
use teloxide::macros::BotCommands;
use teloxide::prelude::{CallbackQuery, Message, UserId};
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, ReplyMarkup};
use crate::errors::moot::IgnoreMoot;
use crate::errors::unreachable::is_failure;
use crate::commands::{CommandToggles, MenuScope, PublishedCommands};
use crate::metrics::RejectionReason;
use crate::{check_invoked_by_owner_and_get_answer_params, reply_html, reply_html_ephemeral};
use crate::cleanup::CleanupPolicy;
use crate::config::{DeletionMode, MessageGroup, SelfDestructionConfig, ThrottledBot};
use crate::domain::objects::ChatCleanupSettings;
use crate::domain::primitives::{DelayMinutes, LanguageCode};
use crate::domain::primitives::chat::ChatIdPartiality;
use crate::handlers::{reply_html, HandlerDeps, HandlerResult};
use crate::handlers::utils::{callbacks, is_chat_admin};
use crate::handlers::utils::callbacks::{CallbackDataWithPrefix, EditMessageReqParamsKind, InvalidCallbackData, InvalidCallbackDataBuilder};
use crate::localization::LocalizedText;
use crate::metrics;
use crate::instrumentation::{autometrics, span};

/// Three fit a row at every language's button widths; a fourth starts wrapping the labels.
const DELAYS_PER_ROW: usize = 3;

#[derive(BotCommands, Clone)]
#[command(rename_rule = "lowercase")]
pub enum CleanupCommands {
    #[command(description = "cleanup")]
    Cleanup,
}

impl PublishedCommands for CleanupCommands {
    fn is_published(&self, _scope: MenuScope, toggles: &CommandToggles) -> bool {
        toggles.cleanup_enabled
    }
}

#[autometrics(error_if = is_failure)]
#[span(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn cleanup_cmd_handler(
    bot: ThrottledBot,
    msg: Message,
    cleanup: CleanupPolicy,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { lang_resolver, config, self_destruction, .. } = deps;
    let lang_code = lang_resolver.execute().await;
    metrics::CMD_CLEANUP.invoked();

    let config = config.self_destruction;
    // Nothing self-destructs under this mode, so the refusal can't either.
    if !config.configurable() {
        metrics::CMD_CLEANUP_REJECTED.rejected(RejectionReason::FeatureDisabled);
        reply_html!(bot, msg, t!("errors.feature_disabled", locale = &lang_code));
        return Ok(());
    }
    let from_id = msg.from.as_ref().map(|user| user.id)
        .ok_or(anyhow!("unexpected absence of a FROM field"))?;
    if !is_chat_admin(&bot, &msg, from_id).await? {
        metrics::CMD_CLEANUP_REJECTED.rejected(RejectionReason::AdminsOnly);
        reply_html_ephemeral!(bot, msg, t!("commands.cleanup.errors.admins_only", locale = &lang_code),
            self_destruction, MessageGroup::Notice, lang_code);
        return Ok(());
    }

    let settings = cleanup.settings(&msg.chat.id.into()).await;
    let button = ButtonBuilder { uid: from_id, lang_code: &lang_code };
    let screen = overview(&config, &settings, &button);
    reply_html_ephemeral!(bot, msg, screen.text,
        self_destruction, MessageGroup::Application, lang_code,
        reply_markup = ReplyMarkup::InlineKeyboard(screen.keyboard));
    Ok(())
}

pub fn callback_filter(query: CallbackQuery) -> bool {
    CleanupCallbackData::check_prefix(query)
}

#[autometrics(error_if = is_failure)]
#[span(skip_all, fields(chat_id = ?crate::handlers::cq_chat_id(&query), uid = query.from.id.0, lang_code = tracing::field::Empty))]
pub async fn cleanup_callback_handler(
    bot: ThrottledBot,
    query: CallbackQuery,
    cleanup: CleanupPolicy,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { lang_resolver, config, self_destruction, .. } = deps;
    let lang_code = lang_resolver.execute().await;
    let data = CleanupCallbackData::parse(&query)?;
    let answer = check_invoked_by_owner_and_get_answer_params!(bot, query, data.uid,
        on_another_user = metrics::CMD_CLEANUP_REJECTED.rejected(RejectionReason::AnotherUser));
    let edit_msg_params = callbacks::get_params_for_message_edit(&query)?;

    let message = query.message.as_ref()
        .ok_or(anyhow!("a cleanup callback without an attached message"))?;
    let chat = message.chat().id;
    let chat_id: ChatIdPartiality = chat.into();
    let config = config.self_destruction;
    let button = ButtonBuilder { uid: data.uid, lang_code: &lang_code };

    // Opening the delay list changes nothing yet, so it never touches the database.
    if let CleanupAction::Pick(group) = data.action {
        delays(&config, group, &button).edit(&bot, edit_msg_params).await?;
        answer.await.ignore_moot()?;
        return Ok(());
    }

    // Asking for a group to be cleaned up where the commands can't go with the answers changes
    // what the chat gets rather than merely how soon, so it is shown and confirmed instead of
    // being done quietly. Keeping a group, or handing it back to the bot, takes nothing away.
    if let CleanupAction::Set(group, minutes) = data.action
        && !minutes.is_zero()
        && config.deletes_commands()
        && !self_destruction.may_delete_here(&bot, chat).await
    {
        warning(&config, group, minutes, &button).edit(&bot, edit_msg_params).await?;
        answer.await.ignore_moot()?;
        return Ok(());
    }

    let settings = match data.action {
        CleanupAction::Set(group, minutes) | CleanupAction::SetConfirmed(group, minutes) =>
            cleanup.set_group(&chat_id, group, minutes).await?,
        CleanupAction::Follow(group) => cleanup.follow_the_bot(&chat_id, group).await?,
        CleanupAction::Inline(compress) => cleanup.set_inline(&chat_id, compress).await?,
        CleanupAction::Reset => cleanup.reset(&chat_id).await?,
        CleanupAction::Pick(_) | CleanupAction::Back => cleanup.settings(&chat_id.kind()).await,
    };
    if !matches!(data.action, CleanupAction::Back) {
        metrics::CMD_CLEANUP.finished();
    }

    overview(&config, &settings, &button).edit(&bot, edit_msg_params).await?;
    answer.await.ignore_moot()?;
    Ok(())
}

/// What the picker shows: the text and the buttons under it. The two are built together so that a
/// keyboard can't end up under the text of another screen — nothing else would catch that.
struct Screen {
    text: String,
    keyboard: InlineKeyboardMarkup,
}

impl Screen {
    /// Puts the screen in place of the message a press came from.
    async fn edit(self, bot: &ThrottledBot, params: EditMessageReqParamsKind) -> Result<(), RequestError> {
        callbacks::edit_message_text_with_keyboard(bot, params, self.text, Some(self.keyboard)).await
    }
}

/// The first level: what happens to each kind of message in this chat and how soon, a button per
/// group opening its delay list, and a way back to the bot's own settings for a chat that changed
/// its mind about all of it.
fn overview(
    config: &SelfDestructionConfig,
    settings: &ChatCleanupSettings,
    button: &ButtonBuilder,
) -> Screen {
    let lang_code = button.lang();
    let (lines, rows): (Vec<String>, Vec<_>) = MessageGroup::iter()
        .map(|group| {
            let name = group_name(group, lang_code);
            let delay = config.delay_for_chat(group, settings);
            let label = group_label(&name, delay, lang_code);
            let button = button.with_label(label, CleanupAction::Pick(group));
            (state_line(&name, delay, lang_code), row![button])
        })
        .unzip();

    // An inline message can only be rewritten, never deleted, so it gets a switch of its own
    // instead of following the delays quietly.
    let compressed = config.compresses_inline_for_chat(settings);
    let inline = row![button.of(
        if compressed { ButtonKind::InlineOff } else { ButtonKind::InlineOn },
        CleanupAction::Inline(!compressed))];

    // Only a chat that decided something of its own can be offered to take it back.
    let take_back = (!settings.is_default())
        .then(|| row![button.of(ButtonKind::Reset, CleanupAction::Reset)]);

    let header = t!("commands.cleanup.state.header", locale = lang_code);
    let inline_line = t!(if compressed { "commands.cleanup.state.inline_compressed" }
        else { "commands.cleanup.state.inline_kept" }, locale = lang_code);
    let lines = lines.join("\n");
    Screen {
        text: format!("{header}\n\n{lines}\n\n{inline_line}"),
        keyboard: InlineKeyboardMarkup::new(rows.into_iter().chain([inline]).chain(take_back)),
    }
}

/// The second level: the delays the bot suggests for one group, three to a row, and the two answers
/// it always takes — keep them, or let the bot decide again.
fn delays(config: &SelfDestructionConfig, group: MessageGroup, button: &ButtonBuilder) -> Screen {
    let lang_code = button.lang();
    let suggested = config.delay_options.iter()
        .map(|minutes| button.with_label(
            format_delay(Duration::from_mins(minutes.value().into()), lang_code),
            CleanupAction::Set(group, minutes)))
        .chunks(DELAYS_PER_ROW);
    let always = [
        row![button.of(ButtonKind::Keep, CleanupAction::Set(group, DelayMinutes::new(0)))],
        row![button.of(ButtonKind::Follow, CleanupAction::Follow(group))],
        row![button.of(ButtonKind::Back, CleanupAction::Back)],
    ];

    let rows: Vec<Vec<InlineKeyboardButton>> = suggested.into_iter()
        .map(Iterator::collect)
        .chain(always)
        .collect();
    Screen {
        text: t!("commands.cleanup.pick.prompt", locale = lang_code,
            group = group_name(group, lang_code)).into_owned(),
        keyboard: InlineKeyboardMarkup::new(rows),
    }
}

/// What an admin sees instead of the change when the bot may not delete the members' commands: the
/// answers would go and the commands stay behind, which is worse than a busy chat for some. The
/// delay that was picked travels through the detour on the confirming button.
fn warning(
    config: &SelfDestructionConfig,
    group: MessageGroup,
    minutes: DelayMinutes,
    button: &ButtonBuilder,
) -> Screen {
    let lang_code = button.lang();
    let key = if let DeletionMode::OnlyWithCommand = config.mode {
        "commands.cleanup.warning.no_rights_strict"
    } else {
        "commands.cleanup.warning.no_rights"
    };
    Screen {
        text: t!(key, locale = lang_code, group = group_name(group, lang_code)).into_owned(),
        keyboard: InlineKeyboardMarkup::new([
            row![button.of(ButtonKind::Confirm, CleanupAction::SetConfirmed(group, minutes))],
            row![button.of(ButtonKind::Back, CleanupAction::Back)],
        ]),
    }
}

/// A line of the overview: what becomes of one group's messages in this chat.
fn state_line(name: &str, delay: Option<Duration>, lang_code: &LanguageCode) -> String {
    match delay {
        Some(delay) => t!("commands.cleanup.state.cleaned", locale = lang_code,
            group = name, delay = format_delay(delay, lang_code)),
        None => t!("commands.cleanup.state.kept", locale = lang_code, group = name),
    }.into_owned()
}

/// The label of the button that opens a group's delay list: the group and what it has now.
fn group_label(name: &str, delay: Option<Duration>, lang_code: &LanguageCode) -> String {
    let delay = match delay {
        Some(delay) => format_delay(delay, lang_code),
        None => t!("commands.cleanup.delays.kept", locale = lang_code),
    };
    t!("commands.cleanup.buttons.group", locale = lang_code, group = name, delay = delay).into_owned()
}

/// A delay as an admin reads it: whole hours where it divides, minutes otherwise. The list is
/// written in minutes, so an hour would otherwise appear on a button as "60 min".
fn format_delay(delay: Duration, lang_code: &LanguageCode) -> LocalizedText {
    let minutes = delay.as_secs() / 60;
    if minutes >= 60 && minutes.is_multiple_of(60) {
        t!("commands.cleanup.delays.hours", locale = lang_code, count = minutes / 60)
    } else {
        t!("commands.cleanup.delays.minutes", locale = lang_code, count = minutes)
    }
}

fn group_name(group: MessageGroup, lang_code: &LanguageCode) -> String {
    let key = format!("commands.cleanup.groups.{group}");
    t!(&key, locale = lang_code).into_owned()
}

/// The buttons whose label is a fixed line of the locale file rather than something built from the
/// chat's settings. Each one is named after its key under `commands.cleanup.buttons`, so a label
/// that doesn't exist can't be asked for.
#[derive(Clone, Copy, strum_macros::Display, strum_macros::EnumIter)]
#[strum(serialize_all = "snake_case")]
enum ButtonKind {
    /// Keep this group for good.
    Keep,
    /// Hand this group back to the bot's own configuration.
    Follow,
    /// Return to the list of groups.
    Back,
    /// Start shrinking the inline messages to the placeholder.
    InlineOn,
    /// Stop touching the inline messages.
    InlineOff,
    /// Hand every group back at once.
    Reset,
    /// Set the delay after the warning about the commands the bot may not delete.
    Confirm,
}

/// Builds the buttons of one keyboard. The admin who opened the picker and the language it speaks
/// are the same for every button of it, so they are held here instead of being handed to each one.
struct ButtonBuilder<'a> {
    uid: UserId,
    lang_code: &'a LanguageCode,
}

impl ButtonBuilder<'_> {
    /// A button labeled by its kind.
    fn of(&self, kind: ButtonKind, action: CleanupAction) -> InlineKeyboardButton {
        let key = format!("commands.cleanup.buttons.{kind}");
        self.with_label(t!(&key, locale = self.lang_code), action)
    }

    /// The same for the two buttons whose text is built rather than looked up — a group with its
    /// current delay, and a delay on its own. Whatever it says, a button carries an action back
    /// together with the id of the admin, which is what the press is checked against.
    fn with_label(&self, label: impl Into<String>, action: CleanupAction) -> InlineKeyboardButton {
        let data = CleanupCallbackData { uid: self.uid, action };
        InlineKeyboardButton::callback(label, data.to_data_string())
    }

    /// The language the whole picker speaks — the texts of a screen come from the same place its
    /// labels do.
    fn lang(&self) -> &LanguageCode {
        self.lang_code
    }
}

#[derive(Clone, Copy, PartialEq, Eq, derive_more::Display)]
#[cfg_attr(test, derive(Debug))]
enum CleanupAction {
    #[display("pick:{_0}")]
    Pick(MessageGroup),
    #[display("set:{_0}:{_1}")]
    Set(MessageGroup, DelayMinutes),
    #[display("setc:{_0}:{_1}")]
    SetConfirmed(MessageGroup, DelayMinutes),
    #[display("follow:{_0}")]
    Follow(MessageGroup),
    #[display("inline:{}", if *_0 { "on" } else { "off" })]
    Inline(bool),
    #[display("reset")]
    Reset,
    #[display("back")]
    Back,
}

/// Callback payload of the cleanup picker. The wire format is
/// `cleanup:<uid>:<pick|set|setc|follow|reset|back>[:<group>[:<minutes>]]`: `uid` is the invoker
/// (checked on press), and the rest is the action. `setc` is the press that has already seen the
/// warning about the commands the bot may not delete, and it carries the same delay the press
/// before it did.
#[derive(derive_more::Display)]
#[display("{uid}:{action}")]
pub struct CleanupCallbackData {
    uid: UserId,
    action: CleanupAction,
}

impl CallbackDataWithPrefix for CleanupCallbackData {
    fn prefix() -> &'static str {
        "cleanup"
    }
}

impl TryFrom<String> for CleanupCallbackData {
    type Error = InvalidCallbackData;

    fn try_from(data: String) -> Result<Self, Self::Error> {
        let err = InvalidCallbackDataBuilder(&data);
        let mut parts = data.as_str().split(':');
        let uid = callbacks::parse_part(&mut parts, &err, "uid").map(UserId)?;
        let action = match parts.next().ok_or_else(|| err.missing_part("action"))? {
            "pick" => CleanupAction::Pick(callbacks::parse_part(&mut parts, &err, "group")?),
            "set" => CleanupAction::Set(
                callbacks::parse_part(&mut parts, &err, "group")?,
                callbacks::parse_part(&mut parts, &err, "minutes")?),
            "setc" => CleanupAction::SetConfirmed(
                callbacks::parse_part(&mut parts, &err, "group")?,
                callbacks::parse_part(&mut parts, &err, "minutes")?),
            "follow" => CleanupAction::Follow(callbacks::parse_part(&mut parts, &err, "group")?),
            "inline" => match parts.next().ok_or_else(|| err.missing_part("state"))? {
                "on" => CleanupAction::Inline(true),
                "off" => CleanupAction::Inline(false),
                _ => return Err(err.split_err()),
            },
            "reset" => CleanupAction::Reset,
            "back" => CleanupAction::Back,
            _ => return Err(err.split_err()),
        };
        Ok(Self { uid, action })
    }
}
