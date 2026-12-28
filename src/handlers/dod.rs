#[cfg(test)]
#[path = "tests/dod.rs"]
mod tests;

use anyhow::anyhow;
use rust_i18n::t;
use teloxide::macros::BotCommands;
use teloxide::types::Message;
use crate::metrics::RejectionReason;
use crate::{metrics, reply_html_ephemeral, repo};
use crate::config::{AppConfig, DickOfDaySelectionMode, MessageGroup, ThrottledBot};
use crate::domain::objects::{DickOfDayResult, GrowthResult, User};
use crate::repo::DickOfDayIntentStatus;
use crate::domain::primitives::{LanguageCode, DisplayName};
use crate::errors::flat::flat;
use crate::errors::unreachable::is_failure;
use crate::handlers::{FromRefs, HandlerDeps, HandlerResult, TaggedReply, reply_html, utils};
use crate::handlers::utils::{Increment, Incrementor};
use crate::handlers::utils::disabled_link_preview;
use crate::instrumentation::{autometrics, span};

#[derive(BotCommands, Clone)]
#[command(rename_rule = "snake_case")]
pub enum DickOfDayCommands {
    #[command(description = "dod")]
    DickOfDay,
    Dod,
}

#[autometrics(error_if = is_failure)]
#[span(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn dod_cmd_handler(
    bot: ThrottledBot,
    msg: Message,
    incr: Incrementor,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { repos, config: cfg, self_destruction, lang_resolver } = deps;
    let lang_code = lang_resolver.execute().await;
    metrics::CMD_DOD_COUNTER.chat.inc();
    let from = msg.from.as_ref().ok_or(anyhow!("unexpected absence of a FROM field"))?;
    let chat_id = msg.chat.id.into();
    let from_refs = FromRefs(from, &chat_id);
    // A real election is a permanent event; the "already chosen"/"no candidates" statuses
    // are scheduled (as a Notice). `dick_of_day_impl` tells them apart via the reply group.
    let reply = dick_of_day_impl(cfg, &repos, incr, from_refs, &lang_code).await?;
    reply_html_ephemeral!(bot, msg, reply.text, self_destruction, reply.group, lang_code,
        link_preview_options = disabled_link_preview());
    Ok(())
}

pub(crate) async fn dick_of_day_impl(
    cfg: AppConfig,
    repos: &repo::Repositories,
    incr: Incrementor,
    from_refs: FromRefs<'_>,
    lang_code: &LanguageCode,
) -> anyhow::Result<TaggedReply> {
    let chat_id = from_refs.1;
    let winner = match cfg.features.dod_selection_mode {
        DickOfDaySelectionMode::WEIGHTS => {
            repos.users.get_random_active_member_with_poor_in_priority(
                &chat_id.kind(),
                cfg.inactivity_days,
                cfg.dod_poorest_bonus,
                cfg.dod_recent_wins_days,
            ).await?
        },
        DickOfDaySelectionMode::EXCLUSION if cfg.dod_rich_exclusion_ratio.is_some() => {
            let rich_exclusion_ratio = cfg.dod_rich_exclusion_ratio.unwrap();
            repos.users.get_random_active_poor_member(&chat_id.kind(), rich_exclusion_ratio, cfg.inactivity_days).await?
        },
        _ => repos.users.get_random_active_member(&chat_id.kind(), cfg.inactivity_days).await?
    };
    let (answer, group) = match winner {
        Some(winner) => {
            let (main_part, group) = match repos.dicks.begin_dod(chat_id, winner.uid).await? {
                DickOfDayIntentStatus::AlreadyChosen(name) => already_chosen_answer(&name, lang_code),
                DickOfDayIntentStatus::Vacant(mut growth_tx) => {
                    let increment = incr.dod_increment(&mut growth_tx, lang_code).await;
                    match growth_tx.commit_dod(increment.total).await? {
                        DickOfDayResult::Chosen(result) => chosen_answer(&winner, result, &increment, lang_code),
                        DickOfDayResult::NoDick => {
                            tracing::error!(uid = %winner.uid, chat_id = %chat_id,
                                "there was an attempt to set a non-existent dick as a winner");
                            no_candidates_answer(lang_code)
                        },
                    }
                }
            };
            let time_left_part = utils::date::get_time_till_next_day_string(lang_code);
            (format!("{main_part}{time_left_part}"), group)
        },
        None => no_candidates_answer(lang_code),
    };
    let announcement = repos.announcements.get_new(&chat_id.kind(), lang_code)
        .await
        .inspect_err(|e| tracing::warn!(error = flat!(e), "couldn't get the announcement"))
        .unwrap_or_default()
        .inspect(|_| metrics::ANNOUNCEMENT_SHOWN.record(lang_code.to_supported_language()))
        .map(|announcement| format!("\n\n<i>{announcement}</i>"))
        .unwrap_or_default();
    Ok(TaggedReply { text: format!("{answer}{announcement}"), group })
}

fn chosen_answer(
    winner: &User,
    result: GrowthResult,
    increment: &Increment,
    lang_code: &LanguageCode,
) -> (String, MessageGroup) {
    let GrowthResult { new_length, pos_in_top } = result;
    let answer = t!("commands.dod.result", locale = lang_code,
        uid = winner.uid, name = winner.name.escaped(), growth = increment.total, length = new_length);
    let perks_part = increment.perks_part_of_answer(lang_code);
    let text = if let Some(pos) = pos_in_top {
        let position = t!("commands.dod.position", locale = lang_code, pos = pos);
        format!("{answer}\n{position}{perks_part}")
    } else {
        format!("{answer}{perks_part}")
    };
    (text, MessageGroup::Event)
}

fn already_chosen_answer(name: &DisplayName, lang_code: &LanguageCode) -> (String, MessageGroup) {
    metrics::CMD_DOD_REJECTED.rejected(RejectionReason::DoneToday);
    let text = t!("commands.dod.already_chosen", locale = lang_code, name = name.escaped()).into_owned();
    (text, MessageGroup::Notice)
}

fn no_candidates_answer(lang_code: &LanguageCode) -> (String, MessageGroup) {
    metrics::CMD_DOD_REJECTED.rejected(RejectionReason::NoCandidates);
    let text = t!("commands.dod.no_candidates", locale = lang_code).into_owned();
    (text, MessageGroup::Notice)
}
