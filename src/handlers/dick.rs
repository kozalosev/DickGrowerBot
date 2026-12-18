use autometrics::autometrics;

use anyhow::anyhow;
use chrono::{Datelike, Utc};
use domain_types::traits::SaturatingInto;
use num_traits::ToPrimitive;
use rust_i18n::t;
use teloxide::macros::BotCommands;
use teloxide::types::{CallbackQuery, InlineKeyboardButton, InlineKeyboardMarkup, Message, ReplyMarkup};
use teloxide::types::{User as TeloxideUser};
use crate::metrics::RejectionReason;
use crate::config::{AppConfig, MessageGroup, ThrottledBot};
use crate::{metrics, reply_html_ephemeral, repo};
use crate::domain::objects::GrowthResult;
use crate::domain::primitives::chat::{ChatIdKind, ChatIdPartiality};
use crate::domain::primitives::{CharCount, LanguageCode, DisplayName, Offset, Page, UserId, DaysCount, InvalidPage};
use crate::errors::details::Details;
use crate::errors::unreachable::is_failure;
use crate::handlers::{answer_callback_feature_disabled, banned_until_of, send_error_callback_answer, HandlerDeps, HandlerResult,
                      TaggedReply, reply_html, utils};
use crate::handlers::utils::{callbacks, days_word_ru, Incrementor, PageTurn};

const CALLBACK_PREFIX_TOP_PAGE: &str = "top:page:";

#[derive(BotCommands, Clone)]
#[command(rename_rule = "lowercase")]
pub enum DickCommands {
    #[command(description = "grow")]
    Grow,
    #[command(description = "top")]
    Top,
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn dick_cmd_handler(
    bot: ThrottledBot,
    msg: Message,
    cmd: DickCommands,
    incr: Incrementor,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { repos, config, self_destruction, lang_resolver } = deps;
    let lang_code = lang_resolver.execute().await;
    let from = msg.from.as_ref().ok_or(anyhow!("unexpected absence of a FROM field"))?;
    let chat_id = msg.chat.id.into();
    let from_refs = FromRefs(from, &chat_id);
    match cmd {
        DickCommands::Grow => {
            // A real growth is a permanent event; only the "come back tomorrow" status is
            // scheduled (as a Notice). `grow_impl` tells the two apart via the reply group.
            metrics::CMD_GROW_COUNTER.chat.inc();
            let reply = grow_impl(&repos, incr, from_refs, &lang_code).await?;
            reply_html_ephemeral!(bot, msg, reply.text, self_destruction, reply.group, lang_code);
        },
        DickCommands::Top => {
            metrics::CMD_TOP_COUNTER.chat.inc();
            let top = top_impl(&repos, &config, from_refs, &lang_code, Page::first()).await?;
            let keyboard = (top.has_more_pages && config.features.top_unlimited)
                .then(|| ReplyMarkup::InlineKeyboard(
                    build_pagination_keyboard(Page::first(), top.has_more_pages)));
            reply_html_ephemeral!(bot, msg, top.lines, self_destruction, MessageGroup::Report, lang_code,
                reply_markup = keyboard);
        }
    };
    Ok(())
}

pub struct FromRefs<'a>(pub &'a TeloxideUser, pub &'a ChatIdPartiality);

pub(crate) async fn grow_impl(
    repos: &repo::Repositories,
    incr: Incrementor,
    from_refs: FromRefs<'_>,
    lang_code: &LanguageCode,
) -> anyhow::Result<TaggedReply> {
    let (from, chat_id) = (from_refs.0, from_refs.1);
    let uid = UserId::from(from);
    let name = utils::get_full_name(from);
    let username = utils::get_username(from);
    let user = match repos.users.create_or_update(uid, &name, username.as_ref()).await {
        Ok(user) => user,
        Err(e) if let Some(date) = banned_until_of(&e) => {
            metrics::CMD_GROW_REJECTED.rejected(RejectionReason::Banned);
            let text = t!("errors.banned", locale = lang_code, date = date).into_owned();
            return Ok(TaggedReply { text, group: MessageGroup::Notice })
        },
        Err(e) => return Err(e)
    };
    let days_since_registration = Utc::now() - user.created_at;
    let days_since_registration = days_since_registration.num_days().to_u32()
        .map(DaysCount::new)
        .ok_or_else(|| Details::new("couldn't count the days since the registration")
            .registered_at(user.created_at))?;
    let mut growth_tx = repos.dicks.begin_growth(uid, chat_id).await?;
    let increment = incr.growth_increment(&mut growth_tx, days_since_registration, lang_code).await;
    let grow_result = growth_tx.commit_growth(increment.total).await?;

    let (main_part, group) = match grow_result {
        Some(GrowthResult { new_length, pos_in_top }) => {
            let event_key = if increment.total.value().is_negative() { "shrunk" } else { "grown" };
            let event_template = format!("commands.grow.direction.{event_key}");
            let event = t!(&event_template, locale = lang_code);
            let answer = t!("commands.grow.result", locale = lang_code,
                event = event, incr = increment.total.value().abs(), length = new_length);
            let perks_part = increment.perks_part_of_answer(lang_code);
            let text = if let Some(pos) = pos_in_top {
                let position = t!("commands.grow.position", locale = lang_code, pos = pos);
                format!("{answer}\n{position}{perks_part}")
            } else {
                format!("{answer}{perks_part}")
            };
            (text, MessageGroup::Event)
        },
        None => {
            metrics::CMD_GROW_REJECTED.rejected(RejectionReason::DoneToday);
            (t!("commands.grow.tomorrow", locale = lang_code).into_owned(), MessageGroup::Notice)
        },
    };
    let time_left_part = utils::date::get_time_till_next_day_string(lang_code);
    Ok(TaggedReply { text: format!("{main_part}{time_left_part}"), group })
}

pub(crate) struct Top {
    pub lines: String,
    pub(crate) has_more_pages: bool,
}

impl Top {
    fn from(s: impl ToString) -> Self {
        Self {
            lines: s.to_string(),
            has_more_pages: false,
        }
    }

    fn with_more_pages(s: impl ToString) -> Self {
        Self {
            lines: s.to_string(),
            has_more_pages: true,
        }
    }
}

pub(crate) async fn top_impl(
    repos: &repo::Repositories,
    config: &AppConfig,
    from_refs: FromRefs<'_>,
    lang_code: &LanguageCode,
    page: Page,
) -> anyhow::Result<Top> {
    let (from, chat_id) = (from_refs.0, from_refs.1.kind());
    let offset = Offset::calculate(page, config.top_limit);
    let query_limit = config.top_limit + 1; // fetch +1 row to know whether more rows exist or not
    let dicks = repos.dicks.get_top(&chat_id, offset, query_limit, config.inactivity_days).await?;
    let has_more_pages = dicks.len() > usize::from(config.top_limit);
    let mut any_inactive = false;
    let lines = dicks.into_iter()
        .take(usize::from(config.top_limit))
        .enumerate()
        .map(|(i, d)| {
            let escaped_name = DisplayName::new(d.owner_name).escaped();
            let name = if d.owner_uid == from.id {
                format!("<u>{escaped_name}</u>")
            } else {
                escaped_name
            };
            let now = Utc::now();
            let inactive = (now - d.grown_at).num_days() > i64::from(config.inactivity_days);
            let can_grow = now.num_days_from_ce() > d.grown_at.num_days_from_ce();
            let pos: i64 = d.position.map(|p| p.saturating_into())
                .unwrap_or_else(|| (i + 1).saturating_into());
            let mut line = t!("commands.top.line", locale = &lang_code,
                n = pos, name = name, length = d.length).into_owned();
            if inactive {
                any_inactive = true;
                line.push_str(" [~]")
            } else if can_grow {
                line.push_str(" [+]")
            };
            line
        })
        .collect::<Vec<String>>();

    let res = if lines.is_empty() {
        Top::from(t!("commands.top.empty", locale = &lang_code))
    } else {
        let title = t!("commands.top.title", locale = &lang_code);
        let ending = t!("commands.top.ending", locale = &lang_code);
        let inactive_hint = if any_inactive {
            format!("\n{}", t!("commands.top.ending_inactive", locale = &lang_code,
                days = config.inactivity_days, word_days = days_word_ru(config.inactivity_days)))
        } else {
            String::new()
        };
        let text = format!("{}\n\n{}\n\n{}{}", title, lines.join("\n"), ending, inactive_hint);
        if has_more_pages {
            Top::with_more_pages(text)
        } else {
            Top::from(text)
        }
    };
    Ok(res)
}

pub fn page_callback_filter(query: CallbackQuery) -> bool {
    query.data
        .filter(|d| d.starts_with(CALLBACK_PREFIX_TOP_PAGE))
        .is_some()
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = ?crate::handlers::cq_chat_id(&q), uid = q.from.id.0, lang_code = tracing::field::Empty))]
pub async fn page_callback_handler(
    bot: ThrottledBot,
    q: CallbackQuery,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { repos, config, self_destruction, lang_resolver } = deps;
    let lang_code = lang_resolver.execute().await;
    let edit_msg_req_params = callbacks::get_params_for_message_edit(&q)?;
    let edit_flood_wait_budget = config.edit_flood_wait_budget;
    if !config.features.top_unlimited {
        metrics::CMD_TOP_REJECTED.rejected(RejectionReason::FeatureDisabled);
        return answer_callback_feature_disabled(bot, &q, edit_msg_req_params, lang_code, edit_flood_wait_budget).await
    }

    let page = q.data.as_ref()
        .ok_or(InvalidPage::message("no data"))
        .and_then(|d| d.strip_prefix(CALLBACK_PREFIX_TOP_PAGE)
            .ok_or(InvalidPage::message("invalid prefix")))
        .and_then(|r| r.parse::<u16>()
            .map(Page::new)
            .map_err(|_| InvalidPage::message("not a page number")))?;
    let chat_id_kind: ChatIdKind = edit_msg_req_params.clone().into();
    let chat_id_partiality = ChatIdPartiality::Specific(chat_id_kind.clone());
    let from_refs = FromRefs(&q.from, &chat_id_partiality);
    let top = top_impl(&repos, &config, from_refs, &lang_code, page).await?;

    let keyboard = build_pagination_keyboard(page, top.has_more_pages);
    let char_count = CharCount::of(&top.lines);
    let turn = self_destruction.extend_page(&q, &chat_id_kind, MessageGroup::Report, char_count).await;
    if turn == PageTurn::TooLate {
        return send_error_callback_answer(bot, q, "self_destruction.too_late").await
    }
    callbacks::answer_and_edit_page(&bot, edit_flood_wait_budget, &q, &edit_msg_req_params, top.lines, keyboard).await?;
    Ok(())
}

pub(crate) fn build_pagination_keyboard(page: Page, has_more_pages: bool) -> InlineKeyboardMarkup {
    let mut buttons = Vec::new();
    if page > 0 {
        let prev_page = page - 1;
        buttons.push(InlineKeyboardButton::callback("⬅️", format!("{CALLBACK_PREFIX_TOP_PAGE}{prev_page}")))
    }
    if has_more_pages {
        let next_page = page + 1;
        buttons.push(InlineKeyboardButton::callback("➡️", format!("{CALLBACK_PREFIX_TOP_PAGE}{next_page}")))
    }
    InlineKeyboardMarkup::new([buttons])
}
