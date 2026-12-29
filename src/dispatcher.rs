//! The tree every update goes through, and the services its handlers are handed.

#[cfg(test)]
#[path = "tests/dispatcher.rs"]
mod tests;

use std::sync::Arc;
use teloxide::dispatching::{DpHandlerDescription, UpdateHandler};
use teloxide::prelude::*;
use teloxide::types::Me;
use teloxide::dptree::{deps, di::DependencyMap, HandlerDescription};
use crate::bans::BanList;
use crate::cache::Cache;
use crate::cleanup::CleanupPolicy;
use crate::config::AppConfig;
use crate::dialogue::CachedDialogueStorage;
use crate::domain::objects::BotNames;
use crate::errors;
use crate::errors::handler::HandlerError;
use crate::handlers;
use crate::handlers::{checks, HandlerDeps, HelpCommands, InfoCommands, LanguageCommands, LoanCommands, PrivacyCommands, PromoCommandState, StartCommands, SupportCommandState, SupportCommands};
use crate::handlers::{CleanupCommands, DickCommands, DickOfDayCommands, ImportCommands, KeepCommands, MentionsCommands, PromoCommands, TopicsCommands};
use crate::handlers::SupportService;
use crate::handlers::pvp::{BattleCommands, BattleLocks};
use crate::handlers::stats::StatsCommands;
use crate::handlers::utils::callbacks::CallbackDataWithPrefix;
use crate::handlers::utils::{BotCommandFilterExt, Incrementor, SelfDestructionService};
use crate::help::HelpContainer;
use crate::rate_limit::RateLimiter;
use crate::repo::Repositories;
use crate::topics::TopicPolicy;
use crate::users::LanguageService;

/// Everything the handlers are handed besides the update and the bot. A field left out doesn't
/// compile, so the tree can't be built with a service missing.
pub struct Dependencies {
    pub me: Me,
    pub bot_names: BotNames,
    pub repos: Repositories,
    pub incrementor: Incrementor,
    pub app_config: AppConfig,
    pub help_container: HelpContainer,
    pub battle_locker: BattleLocks,
    pub language_service: LanguageService,
    pub self_destruction: SelfDestructionService,
    pub support_service: SupportService,
    pub ban_list: BanList,
    pub topic_policy: TopicPolicy,
    pub cleanup_policy: CleanupPolicy,
    pub rate_limiter: RateLimiter,
    pub cache: Cache,
    pub promo_dialogues: Arc<CachedDialogueStorage<PromoCommandState>>,
    pub support_dialogues: Arc<CachedDialogueStorage<SupportCommandState>>,
}

impl Dependencies {
    pub fn into_map(self) -> DependencyMap {
        let Self {
            me,
            bot_names,
            repos,
            incrementor,
            app_config,
            help_container,
            battle_locker,
            language_service,
            self_destruction,
            support_service,
            ban_list,
            topic_policy,
            cleanup_policy,
            rate_limiter,
            cache,
            promo_dialogues,
            support_dialogues,
        } = self;
        deps![
            me,
            bot_names,
            repos,
            incrementor,
            app_config,
            help_container,
            battle_locker,
            language_service,
            self_destruction,
            support_service,
            ban_list,
            topic_policy,
            cleanup_policy,
            rate_limiter,
            cache,
            promo_dialogues,
            support_dialogues
        ]
    }
}

/// The tree every update goes through, in the order the branches are tried.
pub fn schema() -> UpdateHandler<HandlerError> {
    let handler = dptree::map_with_description(
        DpHandlerDescription::entry(),
        |upd: Update, ls: LanguageService, repos: Repositories, config: AppConfig, self_destruction: SelfDestructionService| {
            let lang_resolver = ls.defer(upd);
            HandlerDeps { repos, config, self_destruction, lang_resolver }
        })
        // A command that waited out an outage costs nothing, and isn't counted against any limit.
        .branch(Update::filter_message().filter(checks::is_stale_command).endpoint(checks::drop_stale_command))
        // A flood must be stopped before it costs anything, and this writes nothing.
        .branch(dptree::filter_map_async(checks::rate_limit_exceeded).endpoint(checks::handle_rate_limited))
        // No endpoint: the message goes on to the branches below. It writes only the chat's row,
        // never a user's, so it may sit above the ban gate.
        .branch(Update::filter_message().filter_map(handlers::titles::title_to_remember)
            .chain(errors::handler::open_update_span())
            .inspect_async(handlers::titles::remember_chat_title))
        .branch(Update::filter_message().filter_map(handlers::setup::migration_of)
            .chain(errors::handler::open_update_span())
            .endpoint(handlers::setup::migration_handler))
        .branch(Update::filter_message().filter_map(handlers::support_reply_recipient)
            .chain(errors::handler::open_update_span())
            .endpoint(handlers::support_reply_handler))
        // /topics goes above the gate it configures, or a chat could lock itself out of its own
        // setting. Being a branch of its own, it needs no exemption inside the gate: this one
        // matches first, and only what falls through reaches the gate below.
        .branch(Update::filter_message().filter_bot_command::<TopicsCommands>().endpoint(handlers::topics::topics_cmd_handler))
        // Above everything a forum chat may have been told to keep out of its other topics, and
        // safe to put there for the same reason the ban gate is where it is: it writes nothing.
        .branch(Update::filter_message().filter(checks::is_gated_by_topic).filter_async(checks::is_forbidden_topic).endpoint(checks::handle_forbidden_topic))
        .branch(Update::filter_message().filter_bot_command::<HelpCommands>().endpoint(handlers::help_cmd_handler))
        .branch(Update::filter_message().filter_bot_command::<PrivacyCommands>().endpoint(handlers::privacy_cmd_handler))
        .branch(Update::filter_message().filter_bot_command::<InfoCommands>().filter(handlers::info::is_enabled).filter(handlers::info::is_answerable_here).endpoint(handlers::info::info_cmd_handler))
        .branch(Update::filter_message().filter_bot_command::<SupportCommands>().filter(checks::is_not_group_chat).enter_dialogue::<Message, CachedDialogueStorage<SupportCommandState>, SupportCommandState>()
            .branch(dptree::case![SupportCommandState::Start].endpoint(handlers::support_cmd_handler)))
        .branch(Update::filter_message().filter_map(handlers::support_answered_ticket).enter_dialogue::<Message, CachedDialogueStorage<SupportCommandState>, SupportCommandState>()
            .endpoint(handlers::support_follow_up_handler))
        .branch(Update::filter_message().enter_dialogue::<Message, CachedDialogueStorage<SupportCommandState>, SupportCommandState>()
            .branch(dptree::case![SupportCommandState::Requested].endpoint(handlers::support_requested_handler))
            .branch(dptree::case![SupportCommandState::Replying(ticket)].endpoint(handlers::support_follow_up_handler)))
        // Everything above the ban gate must not write a single row for the sender: a banned user
        // may still read the policy and reach the owner, but must not come back into the database.
        // /start writes too — it activates a promo code from a deeplink — so it goes below.
        .branch(dptree::filter_map(checks::banned_until).endpoint(checks::handle_banned))
        .branch(Update::filter_message().filter_bot_command::<StartCommands>().endpoint(handlers::start_cmd_handler))
        .branch(Update::filter_message().filter_bot_command::<LanguageCommands>().endpoint(handlers::language::language_cmd_handler))
        .branch(Update::filter_message().filter_bot_command::<MentionsCommands>().endpoint(handlers::mentions::mentions_cmd_handler))
        .branch(checks::group_command::<DickCommands>().endpoint(handlers::dick_cmd_handler))
        .branch(checks::group_command::<DickOfDayCommands>().endpoint(handlers::dod_cmd_handler))
        .branch(checks::group_command::<BattleCommands>().endpoint(handlers::pvp::pvp_cmd_handler))
        .branch(checks::group_command::<LoanCommands>().endpoint(handlers::loan::loan_cmd_handler))
        .branch(checks::group_command::<ImportCommands>().endpoint(handlers::import_cmd_handler))
        .branch(checks::group_command::<CleanupCommands>().endpoint(handlers::cleanup::cleanup_cmd_handler))
        .branch(checks::group_command::<KeepCommands>().endpoint(handlers::keep::keep_cmd_handler))
        .branch(Update::filter_message().filter_bot_command::<StatsCommands>().branch(checks::require_anchored_group()).endpoint(handlers::stats::stats_cmd_handler))
        .branch(Update::filter_message().filter_bot_command::<PromoCommands>().filter(checks::is_not_group_chat).enter_dialogue::<Message, CachedDialogueStorage<PromoCommandState>, PromoCommandState>()
            .branch(dptree::case![PromoCommandState::Start].endpoint(handlers::promo_cmd_handler)))
        .branch(Update::filter_message().enter_dialogue::<Message, CachedDialogueStorage<PromoCommandState>, PromoCommandState>()
            .branch(dptree::case![PromoCommandState::Requested].endpoint(handlers::promo_requested_handler)))
        .branch(Update::filter_message().filter(checks::is_not_group_chat).endpoint(checks::handle_not_group_chat))
        .branch(Update::filter_inline_query().filter(checks::inline::is_group_chat).filter_map(handlers::pvp::requested_offer).endpoint(handlers::pvp::pvp_inline_handler))
        .branch(Update::filter_inline_query().filter_map(handlers::promo_inline_code).endpoint(handlers::promo_inline_handler))
        .branch(Update::filter_inline_query().filter(checks::inline::is_group_chat).endpoint(handlers::inline_handler))
        .branch(Update::filter_inline_query().filter(checks::inline::is_not_group_chat).endpoint(checks::inline::handle_not_group_chat_inline))
        .branch(Update::filter_chosen_inline_result().filter(handlers::pvp::chosen_inline_result_filter).endpoint(handlers::pvp::pvp_inline_chosen_handler))
        .branch(Update::filter_chosen_inline_result().endpoint(handlers::inline_chosen_handler))
        // The rights are recorded before the branch, not by one, because the setup message consumes
        // the very update that adds the bot to a group — as an administrator too, in one step.
        .branch(Update::filter_my_chat_member()
            .inspect_async(handlers::rights::remember_bot_rights)
            .inspect_async(handlers::titles::remember_member_chat_title)
            .filter(handlers::setup::added_to_legacy_group_filter)
            .endpoint(handlers::setup::added_to_legacy_group_handler))
        // The buttons need the same gate as the commands: a keyboard outlives the message it came
        // with, and the restriction may well be younger than both.
        .branch(Update::filter_callback_query().filter_async(checks::is_forbidden_topic_callback).endpoint(checks::handle_forbidden_topic_callback))
        .branch(Update::filter_callback_query().filter_map(handlers::setup::SetupCallbackData::from_press).endpoint(handlers::setup::setup_callback_handler))
        .branch(Update::filter_callback_query().filter_map(handlers::requested_page).endpoint(handlers::page_callback_handler))
        .branch(Update::filter_callback_query().filter_map(handlers::shrink::ShrinkCallbackData::from_press).endpoint(handlers::shrink::shrink_callback_handler))
        .branch(Update::filter_callback_query().filter_map(handlers::pvp::BattleCallbackData::from_press).endpoint(handlers::pvp::pvp_callback_handler))
        .branch(Update::filter_callback_query().filter_map(handlers::loan::LoanCallbackData::from_press).endpoint(handlers::loan::loan_callback_handler))
        .branch(Update::filter_callback_query().filter_map(handlers::language::LanguageCallbackData::from_press).endpoint(handlers::language::language_callback_handler))
        .branch(Update::filter_callback_query().filter_map(handlers::topics::TopicsCallbackData::from_press).endpoint(handlers::topics::topics_callback_handler))
        .branch(Update::filter_callback_query().filter_map(handlers::cleanup::CleanupCallbackData::from_press).endpoint(handlers::cleanup::cleanup_callback_handler))
        .branch(Update::filter_callback_query().filter_map(handlers::mentions::MentionsCallbackData::from_press).endpoint(handlers::mentions::mentions_callback_handler))
        .branch(Update::filter_callback_query().filter_map(handlers::PromoCallbackData::from_press).endpoint(handlers::promo_callback_handler))
        .branch(Update::filter_callback_query().filter_map(handlers::SupportTicket::from_press).enter_dialogue::<CallbackQuery, CachedDialogueStorage<SupportCommandState>, SupportCommandState>()
            .endpoint(handlers::support_callback_handler))
        .branch(Update::filter_callback_query().endpoint(handlers::inline_callback_handler));
    errors::handler::trace_updates(handler)
}
