use itertools::Itertools;
use strum::IntoEnumIterator;
use crate::commands::CommandToggles;
use crate::config::env::get_env_mandatory_value;
use crate::domain::objects::{AuctionLink, CompetitorBotKind};
use crate::domain::primitives::{Percentage, Username};
use crate::handlers::perks::{HelpPussiesPerk, StreakPerk};
use crate::handlers::utils::Incrementor;
use crate::help;
use domain_types::literal;

pub fn build_context_for_help_messages(
    incr: &Incrementor,
    toggles: &CommandToggles,
    auction: Option<&AuctionLink>,
) -> anyhow::Result<help::Context> {
    let competitor_bots = CompetitorBotKind::iter()
        .map(Username::from)
        .join(", ");
    let incr_cfg = incr.get_config();

    Ok(help::Context {
        grow_min: incr_cfg.growth_range_min().to_string(),
        grow_max: incr_cfg.growth_range_max().to_string(),
        competitor_bots,
        admin_channel_ru: get_env_mandatory_value("HELP_ADMIN_CHANNEL_RU")?,
        admin_channel_en: get_env_mandatory_value("HELP_ADMIN_CHANNEL_EN")?,
        admin_chat_ru: get_env_mandatory_value("HELP_ADMIN_CHAT_RU")?,
        admin_chat_en: get_env_mandatory_value("HELP_ADMIN_CHAT_EN")?,
        git_repo: get_env_mandatory_value("HELP_GIT_REPO")?,
        support_enabled: toggles.support_enabled,
        cleanup_enabled: toggles.cleanup_enabled,
        shrink_enabled: toggles.mentions_enabled,
        auction_bot: auction.map(AuctionLink::bot).cloned(),
        help_pussies_percentage: incr.find_perk_config::<HelpPussiesPerk>()
            .map(Percentage::from)
            .unwrap_or(literal!(Percentage = 0)),
        streak_bonus_grades: incr.find_perk_config::<StreakPerk>()
            .map(|grades| grades.to_string())
            .unwrap_or_default(),
    })
}
