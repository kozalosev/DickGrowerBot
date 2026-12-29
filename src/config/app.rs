use std::time::Duration;
use reqwest::Url;
use crate::config::caches::CachesConfig;
use crate::config::env::*;
use crate::config::toggles::*;
use crate::config::self_destruction::*;
use crate::config::shrink::{BroadcastConfig, RegularShrinkConfig};
use crate::config::incrementor::IncrementorConfig;
use crate::config::rate_limit::RateLimitConfig;
use crate::domain::objects::AuctionLink;
use crate::domain::primitives::{AttemptsCount, Bet, BonusPercent, DaysCount, Limit, PayoutRatio, RateLimit, Ratio};
use crate::domain::primitives::chat::TelegramChatId;

#[derive(Clone)]
#[cfg_attr(test, derive(Default))]
pub struct AppConfig {
    pub features: FeatureToggles,
    pub top_limit: Limit,
    pub inactivity_days: DaysCount,
    pub loan_payout_ratio: PayoutRatio,
    pub dod_rich_exclusion_ratio: Option<Ratio>,
    pub dod_poorest_bonus: BonusPercent,
    pub dod_recent_wins_days: DaysCount,
    pub pvp_default_bet: Bet,
    pub incrementor: IncrementorConfig,
    pub regular_shrink: RegularShrinkConfig,
    pub self_destruction: SelfDestructionConfig,
    pub command_toggles: CachedEnvToggles,
    pub support_chat_id: Option<TelegramChatId>,
    /// `None` when there is no auction to point to.
    pub auction: Option<AuctionLink>,
    /// Where `/donate` leads; `None` when donations aren't accepted.
    pub donate_url: Option<Url>,
    pub caches: CachesConfig,
    pub rate_limit: RateLimitConfig,
    /// How long a command may wait to reach the bot before it is dropped unanswered; zero keeps
    /// every one.
    pub command_max_age: Duration,
}

#[derive(Clone)]
pub struct DatabaseConfig {
    pub url: Url,
    pub max_connections: u32,
    pub min_connections: u32,
    /// How long a query waits for a free connection before giving up. sqlx's own default, so that
    /// reading it from the environment changes nothing by itself — but queueing means the pool is
    /// empty, and waiting longer creates no connections, so `.env.example` suggests less.
    pub acquire_timeout: Duration,
}

impl AppConfig {
    pub fn from_env() -> Self {
        let top_limit = env_value!("TOP_LIMIT": Limit, or = 10);
        let inactivity_days = env_value!("INACTIVITY_DAYS": DaysCount, or = 7);
        let loan_payout_ratio = env_value!("LOAN_PAYOUT_COEF": PayoutRatio);
        let dod_selection_mode = get_optional_env_value("DOD_SELECTION_MODE");
        let dod_rich_exclusion_ratio = get_optional_env_ratio("DOD_RICH_EXCLUSION_RATIO");
        let dod_poorest_bonus = env_value!("DOD_POOREST_BONUS_PERCENT": BonusPercent, or = 100);
        let dod_recent_wins_days = env_value!("DOD_RECENT_WINS_DAYS": DaysCount, or = 5);
        let chats_merging = get_env_value_or_default("CHATS_MERGING_ENABLED", false);
        let top_unlimited = get_env_value_or_default("TOP_UNLIMITED_ENABLED", false);
        let multiple_loans = get_env_value_or_default("MULTIPLE_LOANS_ENABLED", false);
        let pvp_default_bet = env_value!("PVP_DEFAULT_BET": Bet, or = 1);
        let check_acceptor_length = get_env_value_or_default("PVP_CHECK_ACCEPTOR_LENGTH", false);
        let check_inline_offer = get_env_value_or_default("PVP_CHECK_INLINE_OFFER", true);
        let show_stats = get_env_value_or_default("PVP_STATS_SHOW", true);
        let show_stats_notice = get_env_value_or_default("PVP_STATS_SHOW_NOTICE", true);
        let most_popular_language_enabled = get_env_value_or_default("MOST_POPULAR_LANGUAGE_ENABLED", true);
        let hide_inactive_zero_length_from_top = get_env_value_or_default("HIDE_INACTIVE_ZERO_LENGTH_FROM_TOP", true);
        let regular_shrink = RegularShrinkConfig {
            ratio: env_value!("REGULAR_SHRINK_RATIO": Ratio),
            inactivity_days: env_value!("REGULAR_SHRINK_INACTIVITY_DAYS": DaysCount, or = 7),
            ramp_up_days: env_value!("REGULAR_SHRINK_RAMP_UP_DAYS": DaysCount, or = 7),
            period_days: env_value!("REGULAR_SHRINK_PERIOD_DAYS": DaysCount, or = 1, at_least = 1),
            start_time: get_optional_env_value("REGULAR_SHRINK_TIME"),
            batch_size: env_value!("REGULAR_SHRINK_BATCH_SIZE": Limit, or = 100, at_least = 1),
            batch_delay: env_duration!("REGULAR_SHRINK_BATCH_DELAY"),
            expiry_batch_size: env_value!("REGULAR_SHRINK_EXPIRY_BATCH_SIZE": Limit, or = 5000, at_least = 1),
            run_on_startup: get_env_value_or_default("REGULAR_SHRINK_RUN_ON_STARTUP", false),
            broadcast: BroadcastConfig {
                poll_interval: env_duration!("REGULAR_SHRINK_BROADCAST_POLL", or = secs(5), at_least = secs(1)),
                batch_size: env_value!("REGULAR_SHRINK_BROADCAST_BATCH_SIZE": Limit, or = 200, at_least = 1),
                concurrency: env_value!("REGULAR_SHRINK_BROADCAST_CONCURRENCY": Limit, or = 16, at_least = 1),
                requests_per_sec: env_value!("REGULAR_SHRINK_BROADCAST_REQUESTS_PER_SEC": RateLimit, or = 20),
                lease: env_duration!("REGULAR_SHRINK_BROADCAST_LEASE", or = mins(5), at_least = secs(1)),
                send_timeout: env_duration!("REGULAR_SHRINK_BROADCAST_SEND_TIMEOUT", or = secs(30), at_least = secs(1)),
                retry_delay: env_duration!("REGULAR_SHRINK_BROADCAST_RETRY_DELAY", or = mins(1), at_least = secs(1)),
                max_retry_delay: env_duration!("REGULAR_SHRINK_BROADCAST_MAX_RETRY_DELAY", or = hours(1), at_least = secs(1)),
                max_attempts: env_value!("REGULAR_SHRINK_BROADCAST_MAX_ATTEMPTS": AttemptsCount, or = 3, at_least = 1),
                retention: env_duration!("REGULAR_SHRINK_BROADCAST_TABLE_CLEANING_DELAY", or = days(3)),
                language_sample: env_value!("MOST_POPULAR_LANGUAGE_SAMPLE_SIZE": Limit, or = 100, at_least = 1),
            },
        };
        let self_destruction = SelfDestructionConfig {
            notice: env_duration!("MSG_SELFDESTRUCT_DELAY_NOTICE"),
            report: env_duration!("MSG_SELFDESTRUCT_DELAY_REPORT"),
            event: env_duration!("MSG_SELFDESTRUCT_DELAY_EVENT"),
            application: env_duration!("MSG_SELFDESTRUCT_DELAY_APPLICATION"),
            delay_options: get_optional_env_value("MSG_SELFDESTRUCT_DELAY_OPTIONS_MINUTES"),
            reading_speed_cpm: get_env_value_or_default("MSG_SELFDESTRUCT_READING_SPEED_CPM", 500),
            warning: env_duration!("MSG_SELFDESTRUCT_WARNING"),
            mode: get_optional_env_value("MSG_SELFDESTRUCT_MODE"),
            poll_interval: env_duration!("MSG_SELFDESTRUCT_POLL", or = secs(5), at_least = secs(1)),
            batch_size: env_value!("MSG_SELFDESTRUCT_BATCH_SIZE": Limit, or = 50, at_least = 1),
            expiry_batch_size: env_value!("MSG_SELFDESTRUCT_EXPIRY_BATCH_SIZE": Limit, or = 5000, at_least = 1),
            concurrency: env_value!("MSG_SELFDESTRUCT_CONCURRENCY": Limit, or = 8, at_least = 1),
            requests_per_sec: env_value!("MSG_SELFDESTRUCT_REQUESTS_PER_SEC": RateLimit, or = 5),
            lease: env_duration!("MSG_SELFDESTRUCT_LEASE", or = mins(5), at_least = secs(1)),
            inline_groups: get_optional_env_value("MSG_SELFDESTRUCT_INLINE_GROUPS"),
            retry_delay: env_duration!("MSG_SELFDESTRUCT_RETRY_DELAY", or = mins(1), at_least = secs(1)),
            max_retry_delay: env_duration!("MSG_SELFDESTRUCT_MAX_RETRY_DELAY", or = hours(1), at_least = secs(1)),
            max_attempts: env_value!("MSG_SELFDESTRUCT_MAX_ATTEMPTS": AttemptsCount, or = 3, at_least = 1),
            retention: env_duration!("MSG_SELFDESTRUCT_TABLE_CLEANING_DELAY", or = days(1)),
            pause_threshold: env_value!("MSG_SELFDESTRUCT_PAUSE_THRESHOLD": RateLimit, or = 30),
            pause_for: env_duration!("MSG_SELFDESTRUCT_PAUSE_FOR", or = mins(10), at_least = secs(1)),
        };
        let support_chat_id = get_optional_chat_id("SUPPORT_CHAT_ID");
        Self {
            features: FeatureToggles {
                chats_merging,
                top_unlimited,
                multiple_loans,
                dod_selection_mode,
                pvp: BattlesFeatureToggles {
                    check_acceptor_length,
                    check_inline_offer,
                    show_stats,
                    show_stats_notice,
                },
                most_popular_language_enabled,
                hide_inactive_zero_length_from_top,
            },
            top_limit,
            inactivity_days,
            loan_payout_ratio,
            dod_rich_exclusion_ratio,
            dod_poorest_bonus,
            dod_recent_wins_days,
            pvp_default_bet,
            incrementor: IncrementorConfig::from_env(),
            regular_shrink,
            self_destruction,
            command_toggles: Default::default(),
            support_chat_id,
            auction: get_optional_env("HELP_AUCTION_BOT")
                .map(|bot| AuctionLink::new(bot, get_optional_env("HELP_AUCTION_START_PARAMETER"))),
            donate_url: get_optional_env("DONATE_URL"),
            caches: CachesConfig::from_env(),
            rate_limit: RateLimitConfig::from_env(),
            command_max_age: env_duration!("COMMAND_MAX_AGE", or = mins(10)),
        }
    }
}

impl DatabaseConfig {
    pub fn from_env() -> anyhow::Result<Self> {
        Ok(Self {
            url: get_env_mandatory_value("DATABASE_URL")?,
            max_connections: get_env_value_or_default("DATABASE_MAX_CONNECTIONS", 10),
            min_connections: get_env_value_or_default("DATABASE_MIN_CONNECTIONS", 5),
            acquire_timeout: env_duration!("DATABASE_ACQUIRE_TIMEOUT", or = secs(30), at_least = secs(1)),
        })
    }
}
