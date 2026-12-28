#[cfg(test)]
#[path = "tests/stats.rs"]
mod tests;

use anyhow::anyhow;
use rust_i18n::t;
use teloxide::macros::BotCommands;
use teloxide::prelude::Message;
use crate::errors::unreachable::is_failure;
use crate::config::MessageGroup::Report;
use crate::handlers::{FromRefs, HandlerDeps, HandlerResult, reply_html};
use crate::{metrics, reply_html_ephemeral, repo};
use crate::config::{BattlesFeatureToggles, ThrottledBot};
use crate::domain::primitives::{LanguageCode, UserId};
use crate::domain::objects::WinRateAware;
use crate::handlers::utils::{DickId, Incrementor};
use crate::instrumentation::{autometrics, span};

#[derive(BotCommands, Clone)]
#[command(rename_rule = "lowercase")]
pub enum StatsCommands {
    #[command(description = "stats")]
    Stats
}

#[autometrics(error_if = is_failure)]
#[span(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn stats_cmd_handler(
    bot: ThrottledBot,
    msg: Message,
    incr: Incrementor,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { repos, config: app_config, self_destruction, lang_resolver } = deps;
    let lang_code = lang_resolver.execute().await;
    metrics::CMD_STATS.chat.inc();

    let features = app_config.features.pvp;
    if features.show_stats {
        let from = msg.from.as_ref().ok_or(anyhow!("unexpected absence of a FROM field"))?;
        let chat_id = msg.chat.id.into();
        let from_refs = FromRefs(from, &chat_id);

        let answer = if msg.chat.is_private() {
            personal_stats_impl(&repos, from_refs, &lang_code).await?
        } else {
            chat_stats_impl(&repos, &incr, from_refs, features, &lang_code).await?
        };

        reply_html_ephemeral!(bot, msg, answer, self_destruction, Report, lang_code);
    } else {
        tracing::info!("ignoring the /stats command since it's disabled");
    }
    Ok(())
}

async fn personal_stats_impl(
    repos: &repo::Repositories,
    from_refs: FromRefs<'_>,
    lang_code: &LanguageCode,
) -> anyhow::Result<String> {
    repos.personal_stats.get_personal_stats(UserId::from(from_refs.0)).await
        .map(|stats| t!("commands.stats.personal", locale = lang_code,
            chats = stats.chats, max_length = stats.max_length, total_length = stats.total_length).into_owned())
}

pub(crate) async fn chat_stats_impl(
    repos: &repo::Repositories,
    incr: &Incrementor,
    from_refs: FromRefs<'_>,
    features: BattlesFeatureToggles,
    lang_code: &LanguageCode,
) -> anyhow::Result<String> {
    let uid = UserId::from(from_refs.0);
    let (length, position) = repos.dicks.fetch_dick(uid, &from_refs.1.kind()).await?
        .map(|dick| (dick.length, dick.position.unwrap_or_default()))
        .unwrap_or_default();
    let length_stats = t!("commands.stats.length", locale = lang_code,
        length = length, pos = position);
    let perks_lines = incr.perks_stats_lines(&DickId(uid, from_refs.1.kind()), lang_code).await;
    let length_stats = if perks_lines.is_empty() {
        length_stats.to_string()
    } else {
        format!("{length_stats}\n{}", perks_lines.join("\n"))
    };
    let pvp_stats = repos.pvp_stats.get_stats(&from_refs.1.kind(), uid).await
        .map(|stats| t!("commands.stats.pvp", locale = lang_code,
            win_rate = stats.win_rate_percentage(), win_streak = stats.win_streak_max,
            battles = stats.battles_total, wins = stats.battles_won,
            acquired = stats.acquired_length, lost = stats.lost_length))
        .map(|s| if features.show_stats_notice {
            let notice = t!("commands.stats.notice", locale = lang_code);
            format!("{}\n\n<i>{}</i>", s, notice)
        } else {
            s.to_string()
        })?;
    Ok(format!("{length_stats}\n\n{pvp_stats}"))
}
