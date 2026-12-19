use axum::routing::get;
use axum_prometheus::PrometheusMetricLayer;
use prometheus::{Encoder, IntCounter, IntCounterVec, Opts, TextEncoder};
use strum::IntoEnumIterator;
use std::sync::LazyLock;
use std::time::Duration;
use teloxide::adaptors::throttle::ThrottledChatKind;
use teloxide::types::UpdateKind;
use tokio_metrics_collector::TaskMonitor;
use domain_types::traits::SaturatingInto;
use crate::config::MessageGroup;
use crate::domain::objects::CompetitorBotKind;
use crate::domain::primitives::{SupportedLanguage, Username};
use crate::errors::flood::FloodWaitAnswer;
use crate::errors::moot::Moot;
use crate::repo::{BroadcastState, ChatMigrationOutcome, DeletionState, MessageKind};

/// Additional metrics of our own are registered into this registry by the constructors below.
static REGISTRY: LazyLock<prometheus::Registry> = LazyLock::new(prometheus::Registry::new);

// Export special preconstructed counters for Teloxide's handlers.
pub static INLINE_COUNTER: LazyLock<ComplexCommandCounters> = LazyLock::new(||
    ComplexCommandCounters::new("inline_usage_total", "count of inline queries processed by the bot", ["query", "chosen"]));
pub static CMD_START_COUNTER: LazyLock<Counter> = LazyLock::new(||
    Counter::new("command_start_usage_total", "count of /start invocations"));
pub static CMD_HELP_COUNTER: LazyLock<Counter> = LazyLock::new(||
    Counter::new("command_help_usage_total", "count of /help invocations"));
pub static CMD_PRIVACY_COUNTER: LazyLock<Counter> = LazyLock::new(||
    Counter::new("command_privacy_usage_total", "count of /privacy invocations"));
pub static CMD_SUPPORT_COUNTER: LazyLock<Counter> = LazyLock::new(||
    Counter::new("command_support_usage_total", "count of /support invocations"));
pub static CMD_VOUCHER_COUNTER: LazyLock<Counter> = LazyLock::new(||
    Counter::new("command_voucher_usage_total", "count of /voucher invocations, its aliases included"));
pub static CMD_RESET_COUNTER: LazyLock<Counter> = LazyLock::new(||
    Counter::new("command_reset_usage_total", "count of /reset invocations"));
pub static CMD_BUY_COUNTER: LazyLock<Counter> = LazyLock::new(||
    Counter::new("command_buy_usage_total", "count of /buy invocations, its aliases included"));
pub static CMD_DONATE_COUNTER: LazyLock<Counter> = LazyLock::new(||
    Counter::new("command_donate_usage_total", "count of /donate invocations"));
pub static BANNED_UPDATES_BLOCKED: LazyLock<Counter> = LazyLock::new(||
    Counter::new("banned_updates_blocked_total", "count of updates rejected because their sender is banned"));
pub static RATE_LIMITED_UPDATES: LazyLock<Counter> = LazyLock::new(||
    Counter::new("rate_limited_updates_total", "count of updates dropped because their sender or their chat went over RATE_LIMIT_USER_REQUESTS or RATE_LIMIT_CHAT_REQUESTS; only the first RATE_LIMIT_WARNINGS of them in a window are answered"));
pub static STALE_COMMANDS: LazyLock<Counter> = LazyLock::new(||
    Counter::new("stale_commands_total", "count of commands dropped without an answer because they reached the bot more than COMMAND_MAX_AGE after they were sent"));
pub static START_SPAM_LIMITED: LazyLock<Counter> = LazyLock::new(||
    Counter::new("start_spam_limited_total", "count of bare /start commands dropped without an answer because their chat went over SPAM_LIMIT_START_REQUESTS in SPAM_LIMIT_START_WINDOW"));
pub static RATE_LIMIT_USER_WINDOWS: LazyLock<ThresholdCurve> = LazyLock::new(||
    ThresholdCurve::new("rate_limit_user_windows_total", "count of windows in which a user's counted requests reached this many. reached=\"1\" is every window with a request in it; the share of it at a higher threshold is the share of active windows that busy. Nothing is counted while RATE_LIMIT_USER_REQUESTS is 0",
        &[1, 2, 3, 5, 8, 10, 15, 20, 25, 30, 50, 100, 200]));
pub static RATE_LIMIT_CHAT_WINDOWS: LazyLock<ThresholdCurve> = LazyLock::new(||
    ThresholdCurve::new("rate_limit_chat_windows_total", "count of windows in which a chat's counted requests reached this many. reached=\"1\" is every window with a request in it; the share of it at a higher threshold is the share of active windows that busy. Nothing is counted while RATE_LIMIT_CHAT_REQUESTS is 0",
        &[1, 2, 5, 10, 20, 30, 40, 50, 60, 80, 100, 150, 200, 500]));
pub static CMD_GROW_COUNTER: LazyLock<BothModesCounters> = LazyLock::new(||
    BothModesCounters::new("command_grow_usage_total", "count of /grow invocations"));
pub static CMD_TOP_COUNTER: LazyLock<BothModesCounters> = LazyLock::new(||
    BothModesCounters::new("command_top_usage_total", "count of /top invocations"));
pub static CMD_LOAN_COUNTER: LazyLock<BothModesComplexCommandCounters> = LazyLock::new(||
    BothModesComplexCommandCounters::new("command_loan_usage_total", "count of /loan invocations"));
pub static CMD_DOD_COUNTER: LazyLock<BothModesCounters> = LazyLock::new(||
    BothModesCounters::new("command_dick_of_day_usage_total", "count of /dick_of_day invocations"));
pub static CMD_PVP_COUNTER: LazyLock<BothModesCounters> = LazyLock::new(||
    BothModesCounters::new("command_pvp_usage_total", "count of /pvp invocations"));
pub static PVP_DOUBLE_ATTACKS_BLOCKED: LazyLock<Counter> = LazyLock::new(||
    Counter::new("pvp_double_attacks_blocked_total", "count of answers to a battle offer that were refused because another answer to the same offer was still being resolved. A user tapping twice is the ordinary cause; read it against command_pvp_usage_total{mode=\"inline\"}, which counts the answers that went through"));
pub static FLOOD_WAIT_ANSWERS: LazyLock<FloodWaitAnswerCounter> = LazyLock::new(||
    FloodWaitAnswerCounter::new("flood_wait_answers_total", "count of answers to a button press given in place of an edit Telegram refused with a flood wait: result_alert when an outcome was told in an alert, result_notification when a later press on an unshown battle result was refused again and told it in a notification, result_shown_later when a later press put that result on its message, apology when errors.flood_wait was answered instead of an outcome"));
pub static CMD_STATS: LazyLock<BothModesCounters> = LazyLock::new(||
    BothModesCounters::new("command_stats_usage_total", "count of /stats invocations"));
pub static CMD_SHRINKS: LazyLock<Counter> = LazyLock::new(||
    Counter::new("command_shrinks_usage_total", "count of the inline shrinks command invocations"));
pub static CMD_IMPORT: LazyLock<ImportCommandCounters> = LazyLock::new(|| ImportCommandCounters::new(ImportReasons {
    any_source: &[RejectionReason::LegacyGroup, RejectionReason::AdminsOnly, RejectionReason::BotNotAdmin,
        RejectionReason::TooManyMembers],
    without_source: &[RejectionReason::NotReply],
    with_source: &[RejectionReason::NothingFound, RejectionReason::AmbiguousNames, RejectionReason::InvalidLines],
}));
static COMMAND_REJECTIONS: LazyLock<CounterVec> = LazyLock::new(||
    CounterVec::new("command_rejected_total", "count of command invocations answered with why nothing was done, by command and reason",
        &["command", "reason"]));
pub static CMD_GROW_REJECTED: LazyLock<RejectionCounter> = LazyLock::new(||
    RejectionCounter::new("grow", &[RejectionReason::DoneToday, RejectionReason::Banned]));
pub static CMD_TOP_REJECTED: LazyLock<RejectionCounter> = LazyLock::new(||
    RejectionCounter::new("top", &[RejectionReason::FeatureDisabled]));
pub static CMD_LOAN_REJECTED: LazyLock<RejectionCounter> = LazyLock::new(||
    RejectionCounter::new("loan", &[
        RejectionReason::FeatureDisabled, RejectionReason::Debt, RejectionReason::PositiveLength,
        RejectionReason::PayoutRatioChanged, RejectionReason::AnotherUser,
    ]));
pub static CMD_DOD_REJECTED: LazyLock<RejectionCounter> = LazyLock::new(||
    RejectionCounter::new("dick_of_day", &[RejectionReason::DoneToday, RejectionReason::NoCandidates]));
pub static CMD_PVP_REJECTED: LazyLock<RejectionCounter> = LazyLock::new(||
    RejectionCounter::new("pvp", &[
        RejectionReason::MissingArgument, RejectionReason::SamePerson, RejectionReason::NotEnoughInitiator,
        RejectionReason::NotEnoughAcceptor, RejectionReason::AlreadyInProgress, RejectionReason::InvalidArgument,
        RejectionReason::NotFound, RejectionReason::AnotherUser,
    ]));
pub static CMD_PROMO_REJECTED: LazyLock<RejectionCounter> = LazyLock::new(||
    RejectionCounter::new("promo", &[
        RejectionReason::InvalidArgument, RejectionReason::NotFound, RejectionReason::NotStarted,
        RejectionReason::Expired, RejectionReason::Exhausted, RejectionReason::NotPlaying,
        RejectionReason::AlreadyActivated, RejectionReason::TooOften,
    ]));
pub static CMD_LANGUAGE_REJECTED: LazyLock<RejectionCounter> = LazyLock::new(||
    RejectionCounter::new("language", &[
        RejectionReason::FeatureDisabled, RejectionReason::InvalidArgument, RejectionReason::AdminsOnly,
        RejectionReason::AnotherUser, RejectionReason::NotRegistered,
    ]));
pub static CMD_TOPICS_REJECTED: LazyLock<RejectionCounter> = LazyLock::new(||
    RejectionCounter::new("topics", &[
        RejectionReason::NotAForum, RejectionReason::AdminsOnly, RejectionReason::AnotherUser,
    ]));
pub static CMD_RESET_REJECTED: LazyLock<RejectionCounter> = LazyLock::new(||
    RejectionCounter::new("reset", &[RejectionReason::AdminsOnly]));
pub static CMD_CLEANUP_REJECTED: LazyLock<RejectionCounter> = LazyLock::new(||
    RejectionCounter::new("cleanup", &[
        RejectionReason::FeatureDisabled, RejectionReason::AdminsOnly, RejectionReason::AnotherUser,
    ]));
pub static CMD_MENTIONS_REJECTED: LazyLock<RejectionCounter> = LazyLock::new(||
    RejectionCounter::new("mentions", &[RejectionReason::GroupHint, RejectionReason::NotPlaying]));
pub static CMD_SUPPORT_REJECTED: LazyLock<RejectionCounter> = LazyLock::new(||
    RejectionCounter::new("support", &[RejectionReason::FeatureDisabled, RejectionReason::TooOften]));
pub static CMD_PROMO: LazyLock<DeepLinkedCommandsCounters> = LazyLock::new(||
    DeepLinkedCommandsCounters::new("command_promo_usage_total", "count of /promo invocations and successes"));
pub static PROMO_ATTEMPTS: LazyLock<CounterVec> = LazyLock::new(||
    CounterVec::new("promo_activation_attempts_total", "count of promo code activation attempts typed or followed by a user, by what became of them: success, confirmation (asked to confirm a code that shrinks), invalid_format, or the reason the code was refused", &["outcome"]));
pub static PROMO_ATTEMPT_USERS: LazyLock<ThresholdCurve> = LazyLock::new(||
    ThresholdCurve::new("promo_attempt_users_total", "count of users who reached this many promo code attempts within SPAM_LIMIT_PROMO_WINDOW. reached=\"1\" is everyone who tried; the share of it at a higher threshold is the share who needed that many attempts or more. Nothing is counted while SPAM_LIMIT_PROMO_REQUESTS is 0",
        &[1, 2, 3, 4, 5, 7, 10, 15, 20, 30, 50, 100]));
pub static USER_SERVICE: LazyLock<UserServiceCounters> = LazyLock::new(||
    UserServiceCounters::new("user_service_get_total", "count of user-service get() resolutions, split by whether they were served from cache or sent over gRPC"));
pub static CMD_LANGUAGE: LazyLock<LanguageCommandCounters> = LazyLock::new(||
    LanguageCommandCounters::new("command_language_usage_total", "count of /language usage, by scope (personal/chat) and state (invoked when the command is used, finished when a language is actually changed)"));
pub static CHAT_LANGUAGE: LazyLock<CacheSourceCounters> = LazyLock::new(||
    CacheSourceCounters::new("chat_language_get_total", "count of chat-wide language resolutions, split by whether they were served from cache or read from the database"));
pub static CMD_TOPICS: LazyLock<ComplexCommandCounters> = LazyLock::new(||
    ComplexCommandCounters::new("command_topics_usage_total", "count of /topics invocations and changes of the setting", ["invoked", "finished"]));
pub static BROADCAST_LANGUAGE_TALLY: LazyLock<CacheSourceCounters> = LazyLock::new(||
    CacheSourceCounters::new("broadcast_language_tally_get_total", "count of the language tallies the shrink broadcast needed for chats with no language of their own, split by whether they were served from cache or worked out afresh from the chat's players and the user-service"));
pub static CHAT_TOPICS: LazyLock<CacheSourceCounters> = LazyLock::new(||
    CacheSourceCounters::new("chat_topics_get_total", "count of allowed-topics lookups, split by whether they were served from cache or read from the database"));
pub static CMD_CLEANUP: LazyLock<ComplexCommandCounters> = LazyLock::new(||
    ComplexCommandCounters::new("command_cleanup_usage_total", "count of /cleanup invocations and changes of the setting", ["invoked", "finished"]));
pub static CMD_MENTIONS: LazyLock<ComplexCommandCounters> = LazyLock::new(||
    ComplexCommandCounters::new("command_mentions_usage_total", "count of /mentions invocations and changes of the setting, the button under a shrink summary included", ["invoked", "finished"]));
pub static CHAT_CLEANUP: LazyLock<CacheSourceCounters> = LazyLock::new(||
    CacheSourceCounters::new("chat_cleanup_get_total", "count of per-chat cleanup-setting lookups, split by whether they were served from cache or read from the database"));
pub static PANICS_TOTAL: LazyLock<CounterVec> = LazyLock::new(||
    CounterVec::new("panics_total", "count of panics caught by the process-wide hook installed in observability.rs, by the source location (file:line) that panicked. A hook, rather than catch_unwind at every call site, is what makes this cover every panic in the process, including ones in code that isn't wrapped for it. Any nonzero rate is worth paging on: a panic inside a fire-and-forget background task (the schedulers) kills that task for good with no other signal until its own heartbeat goes stale", &["location"]));
pub static CACHE_LOCAL_ENTRIES: LazyLock<Gauge> = LazyLock::new(||
    Gauge::new("cache_local_entries", "number of values the cache is holding in this process, as of the last sweep. Zero when the values are shared through Redis and it is answering; non-zero there too, for as long as cache_fallback_active reports an outage, since that is when a Redis backend starts holding its own values here instead. A number to watch rather than to alert on: keeping the values here is a setting, and the only one a single instance of the bot needs"));
pub static CACHE_FALLBACK_ACTIVE: LazyLock<Gauge> = LazyLock::new(||
    Gauge::new("cache_fallback_active", "1 when the bot was told to share its cached values through Redis and isn't: either it fell back to its own process as it started, or the most recent call to Redis failed. 0 once a call succeeds again. cache_local_entries says whether the values are kept here, this says only whether Redis is presently answering"));
pub static STARTUP_VERIFICATION_ERROR: LazyLock<StartupVerificationGauge> = LazyLock::new(||
    StartupVerificationGauge::new("startup_verification_error", "1 for each check made at startup that failed, 0 for one that passed, by kind. The feature behind a failed check is off until the next restart, which is the only time the value changes. A check that didn't run, because its feature isn't configured, has no series"));
pub static BOT_ADMIN_LOOKUP: LazyLock<CacheLookupCounters> = LazyLock::new(||
    CacheLookupCounters::new("bot_admin_lookup_total", "count of lookups of the bot's right to delete messages in a chat, split by whether the cache knew the answer"));
pub static BROADCAST_LANGUAGE: LazyLock<BroadcastLanguageCounter> = LazyLock::new(||
    BroadcastLanguageCounter::new("broadcast_language_total", "count of proactive broadcasts by where their language came from: chat when the chat has one of its own, tally when the players' own languages decided it, default when neither did and English was used. A tally share of nearly zero means the round trip it costs is buying nothing"));
pub static USER_SERVICE_LANGUAGES_BATCH_SIZE: LazyLock<Histogram> = LazyLock::new(||
    Histogram::new("user_service_languages_batch_size",
        "how many users one batch language lookup asked about — the size of the chat, as the tally sees it. Kept apart from user_service_get_total, which counts resolutions of a single user and would otherwise mix one user with forty",
        &[0.0, 1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0]));
pub static TOPIC_RESTRICTED: LazyLock<Counter> = LazyLock::new(||
    Counter::new("topic_restricted_total", "count of updates dropped because they came from a forum topic the chat doesn't let the bot work in"));
pub static USED_LANGUAGE: LazyLock<SpokenLanguageCounter> = LazyLock::new(||
    SpokenLanguageCounter::new("used_language_total", "count of updates by the sender's Telegram (client) language_code, region suffix kept — an anonymous proxy for the languages the audience speaks"));
pub static UPDATE_KIND: LazyLock<UpdateKindCounter> = LazyLock::new(||
    UpdateKindCounter::new("update_kind_total", "count of all updates received from Telegram, by update kind — the total is the bot's real update rate, and the breakdown shows how much of it is traffic no handler acts on"));
pub static SELF_DESTRUCTION: LazyLock<SelfDestructionCounters> = LazyLock::new(||
    SelfDestructionCounters::new("self_destruction_total", "count of the messages the self-destruction feature has finished with, by message group, kind (reply/command/inline) and the state the message ended in. How many rows currently sit in each state is a question for Scheduled_Message_Deletions itself, through Grafana's Postgres datasource"));
pub static SELF_DESTRUCTION_RETRIES: LazyLock<SelfDestructionRetryCounters> = LazyLock::new(||
    SelfDestructionRetryCounters::new("self_destruction_retries_total", "count of the attempts that failed but were worth trying again, by message group and kind. Kept out of self_destruction_total because a message can be retried many times and still end as removed"));
pub static SELF_DESTRUCTION_PENDING: LazyLock<Gauge> = LazyLock::new(||
    Gauge::new("self_destruction_pending", "number of messages waiting for their self-destruction; a number that only grows means the worker stopped draining the queue"));
pub static SELF_DESTRUCTION_BATCH_SIZE: LazyLock<Histogram> = LazyLock::new(||
    Histogram::new("self_destruction_batch_size",
        "how many messages one run of the worker took. Read it together with the duration of that run: short batches and long runs mean Telegram is slow, while batches that reach self_destruction_batch_limit mean the queue is full. The two need opposite changes to MSG_SELFDESTRUCT_POLL",
        &[0.0, 1.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0]));
pub static SELF_DESTRUCTION_BATCH_LIMIT: LazyLock<Gauge> = LazyLock::new(||
    Gauge::new("self_destruction_batch_limit", "the value of MSG_SELFDESTRUCT_BATCH_SIZE, so that a graph can tell a full batch from a small one without knowing the setting"));
pub static SELF_DESTRUCTION_LEASE_STRETCHED: LazyLock<Gauge> = LazyLock::new(||
    Gauge::new("self_destruction_lease_stretched", "1 when MSG_SELFDESTRUCT_LEASE is too short for a batch of MSG_SELFDESTRUCT_BATCH_SIZE at the pace of MSG_SELFDESTRUCT_REQUESTS_PER_SEC, so the worker leases its batches for longer than configured; 0 otherwise. The settings disagree with each other: raise the lease or the rate, or lower the batch size"));
pub static SELF_DESTRUCTION_PAUSED: LazyLock<Gauge> = LazyLock::new(||
    Gauge::new("self_destruction_paused", "1 while the deletion worker rests because Telegram refused MSG_SELFDESTRUCT_PAUSE_THRESHOLD requests in a minute with a rate limit, 0 otherwise. The messages are still scheduled and are taken away once it is back to 0"));
pub static SELF_DESTRUCTION_LAST_TICK_TIMESTAMP: LazyLock<Gauge> = LazyLock::new(||
    Gauge::new("self_destruction_last_tick_timestamp_seconds", "when the worker's loop last came back around to ticker.tick(), as a Unix timestamp. Set at the very top of every iteration, before a message is claimed or acted on, so a tick stuck inside one request (or inside claim_due) is visible within a poll interval or two. self_destruction_pending cannot stand in for it: that gauge is published by the queue reporter, a task of its own, so it keeps updating while this worker is dead. Alert when time() minus this passes a few times MSG_SELFDESTRUCT_POLL"));
pub static ANNOUNCEMENT_SHOWN: LazyLock<AnnouncementCounter> = LazyLock::new(||
    AnnouncementCounter::new("announcement_shown_total", "count of announcements shown at the end of the Dick of the Day message, split by the recipient's language"));
pub static CHAT_MIGRATION: LazyLock<ChatMigrationCounter> = LazyLock::new(||
    ChatMigrationCounter::new("chat_migration_total", "count of group to supergroup migrations the bot witnessed, by outcome: migrated when the chat came across whole, migrated_unanchored when it came across but left its inline half behind, untraceable when it wasn't known by its old id at all, conflict when both ids already had a row of their own"));
pub static REGULAR_SHRINK: LazyLock<RegularShrinkCounters> = LazyLock::new(RegularShrinkCounters::new);
pub static REGULAR_SHRINK_LAST_RUN_TIMESTAMP: LazyLock<Gauge> = LazyLock::new(||
    Gauge::new("regular_shrink_last_run_timestamp_seconds", "the moment the last logged shrink was scheduled for (its date at REGULAR_SHRINK_TIME, UTC), as a Unix timestamp. Read from the database rather than counted in this process, so it survives a restart: alert when time() minus this passes regular_shrink_period_seconds plus two hours"));
pub static REGULAR_SHRINK_PERIOD: LazyLock<Gauge> = LazyLock::new(||
    Gauge::new("regular_shrink_period_seconds", "the value of REGULAR_SHRINK_PERIOD_DAYS in seconds, so that the alert on regular_shrink_last_run_timestamp_seconds can allow for the days without a run"));
pub static REGULAR_SHRINK_BROADCAST_PENDING: LazyLock<Gauge> = LazyLock::new(||
    Gauge::new("regular_shrink_broadcast_pending", "number of shrink summaries the chats are still owed; a number that only grows means the worker stopped draining the queue"));
pub static REGULAR_SHRINK_BROADCAST_LAST_TICK_TIMESTAMP: LazyLock<Gauge> = LazyLock::new(||
    Gauge::new("regular_shrink_broadcast_last_tick_timestamp_seconds", "when the worker's loop last came back around to ticker.tick(), as a Unix timestamp. Set at the very top of every iteration, before a summary is claimed or sent, so a tick stuck inside one send (or inside claim_due) is visible within a poll interval or two — far sooner than regular_shrink_broadcast_pending crossing the six-hour alert threshold. Alert when time() minus this passes a few times REGULAR_SHRINK_BROADCAST_POLL"));
pub static REGULAR_SHRINK_BROADCAST_BATCH_SIZE: LazyLock<Histogram> = LazyLock::new(||
    Histogram::new("regular_shrink_broadcast_batch_size",
        "how many summaries one run of the worker took. Read it together with the duration of that run: short batches and long runs mean Telegram is slow, while batches that reach regular_shrink_broadcast_batch_limit mean the queue is full",
        &[0.0, 1.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0]));
pub static REGULAR_SHRINK_BROADCAST_BATCH_LIMIT: LazyLock<Gauge> = LazyLock::new(||
    Gauge::new("regular_shrink_broadcast_batch_limit", "the value of REGULAR_SHRINK_BROADCAST_BATCH_SIZE, so that a graph can tell a full batch from a small one without knowing the setting"));
pub static TELEGRAM_REQUEST_ERRORS: LazyLock<TelegramRequestErrorCounters> = LazyLock::new(||
    TelegramRequestErrorCounters::new("telegram_request_errors_total", "count of failed requests to the Telegram Bot API, split by kind (connect/timeout/network/api/rate_limited/too_long/stale_query/not_modified/message_gone/other). A spike of connect/timeout is the DPI-stalling signal; rate_limited means Telegram asked the bot to slow down, so the THROTTLE_* limits are set too high; too_long means a text went over Telegram's 4096 characters"));
pub static TELEGRAM_REQUEST_DURATION: LazyLock<TelegramRequestDuration> = LazyLock::new(||
    TelegramRequestDuration::new("telegram_request_duration_seconds",
        "how long a request to the Telegram Bot API took, by method and outcome — the failed ones are measured too, so that a timeout (the slowest case there is) is not missing from the histogram"));
pub static DISPATCHER_BACKLOGS: LazyLock<Counter> = LazyLock::new(||
    Counter::new("dispatcher_backlogs_total", "how many times a queue of updates (a chat's messages, a user's button presses in groups, the bot's membership in a chat) grew to a minute of answers at THROTTLE_MESSAGES_PER_MIN_SUPERGROUP. Its rate shows how often it happens, including backlogs that cleared between two scrapes of dispatcher_backlogged_queues"));
pub static DISPATCHER_BACKLOGGED_QUEUES: LazyLock<Gauge> = LazyLock::new(||
    Gauge::new("dispatcher_backlogged_queues", "number of queues of updates that grew to a minute of answers and haven't emptied since. Each one is a chat whose updates wait behind its replies held by the throttle; the log line 'a queue of updates is backlogged' names it"));
pub static TELEGRAM_THROTTLE_QUEUE_FULL: LazyLock<Counter> = LazyLock::new(||
    Counter::new("telegram_throttle_queue_full_total", "how many times requests that their chats' limits allowed were still waiting because THROTTLE_MESSAGES_PER_SEC_OVERALL was used up, which means the bot asks for more than the overall limit allows. Teloxide reports this at most once every 4 seconds, so this counts moments, not requests"));
pub static TELEGRAM_THROTTLE_WAIT: LazyLock<TelegramThrottleWait> = LazyLock::new(||
    TelegramThrottleWait::new("telegram_throttle_wait_seconds",
        "how long a request waited in the throttle before it was let through to Telegram, by the kind of its chat (private/group/supergroup, or malformed for an id outside every range Telegram assigns)"));
pub static UNEXPECTED_TELEGRAM_IDS: LazyLock<UnexpectedTelegramIds> = LazyLock::new(||
    UnexpectedTelegramIds::new("unexpected_telegram_ids_total", "count of ids that don't have the shape the bot expects, by source: inline_message_id (an id that doesn't decode) or outgoing_chat_id (a request to a chat id outside every range Telegram assigns). Either may mean Telegram changed a format; the logs carry the id itself"));

pub static DB_POOL_CONNECTIONS_OPENED: LazyLock<Counter> = LazyLock::new(||
    Counter::new("db_pool_connections_opened_total", "count of new physical connections opened by the sqlx pool"));
pub static DB_POOL_IDLE_SECONDS: LazyLock<Histogram> = LazyLock::new(||
    Histogram::new("db_pool_connection_idle_seconds",
        "how long a connection sat idle in the pool before being handed out to a caller",
        &[0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 10.0, 30.0, 60.0, 300.0, 600.0, 1800.0]));
pub static DB_POOL_ACQUIRE_SECONDS: LazyLock<Histogram> = LazyLock::new(||
    Histogram::new("db_pool_acquire_seconds",
        "how long a query waited for a connection from the sqlx pool. A wait means the pool was empty; an acquire that ran out DATABASE_ACQUIRE_TIMEOUT failed and is not here",
        &[0.001, 0.005, 0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0]));
pub static DB_POOL_CONNECTION_AGE_SECONDS: LazyLock<Histogram> = LazyLock::new(||
    Histogram::new("db_pool_connection_age_seconds",
        "how old a connection was (time since it was first opened) when it was returned to the pool",
        &[1.0, 5.0, 10.0, 30.0, 60.0, 300.0, 600.0, 1800.0, 3600.0]));

pub static TASK_WEBHOOK_SERVER: LazyLock<TaskMonitor> = LazyLock::new(|| task_monitor("webhook_http_server"));
pub static TASK_POLLING_DISPATCHER: LazyLock<TaskMonitor> = LazyLock::new(|| task_monitor("polling_dispatcher"));
pub static TASK_METRICS_SERVER: LazyLock<TaskMonitor> = LazyLock::new(|| task_monitor("metrics_http_server"));
pub static TASK_REGULAR_SHRINK: LazyLock<TaskMonitor> = LazyLock::new(|| task_monitor("regular_shrink"));
pub static TASK_REGULAR_SHRINK_BROADCAST: LazyLock<TaskMonitor> = LazyLock::new(|| task_monitor("regular_shrink_broadcast"));
pub static TASK_REGULAR_SHRINK_BROADCAST_CLEANING: LazyLock<TaskMonitor> = LazyLock::new(|| task_monitor("regular_shrink_broadcast_cleaning"));
pub static TASK_SELF_DESTRUCTION: LazyLock<TaskMonitor> = LazyLock::new(|| task_monitor("self_destruction"));
pub static TASK_SELF_DESTRUCTION_CLEANING: LazyLock<TaskMonitor> = LazyLock::new(|| task_monitor("self_destruction_cleaning"));
pub static TASK_CACHE_SWEEPER: LazyLock<TaskMonitor> = LazyLock::new(|| task_monitor("cache_sweeper"));
pub static TASK_CACHE_REDIS_HEALTH_CHECK: LazyLock<TaskMonitor> = LazyLock::new(|| task_monitor("cache_redis_health_check"));
pub static TASK_BAN_LIST_LISTENER: LazyLock<TaskMonitor> = LazyLock::new(|| task_monitor("ban_list_listener"));

pub fn init() -> (axum::Router, PrometheusMetricLayer<'static>) {
    force_registration();

    let (prometheus_layer, metric_handle) = PrometheusMetricLayer::pair();
    let registry = REGISTRY.clone();
    let router = axum::Router::new()
        .route("/metrics", get(|| async move {
            let mut buffer = vec![];
            TextEncoder::new().encode(&registry.gather(), &mut buffer)
                .expect("unable to encode custom metrics");
            let custom_metrics = String::from_utf8(buffer)
                .expect("metrics buffer is not valid UTF-8");
            let auto_metrics = autometrics::prometheus_exporter::encode_to_string()
                .expect("unable to encode autometrics");

            metric_handle.render() + custom_metrics.as_str() + auto_metrics.as_str()
        }));
    (router, prometheus_layer)
}

/// Registers the live sqlx pool gauges (`db_pool_size`, `db_pool_idle_connections`), read directly
/// from `pool` at scrape time rather than polled on an interval. Call once `db_conn` is available.
pub fn register_db_pool_collector(pool: sqlx::Pool<sqlx::Postgres>) {
    REGISTRY.register(Box::new(DbPoolCollector::new(pool)))
        .unwrap_or_else(|e| panic!("unable to register the db pool collector: {e}"));
}

/// The counters are registered on the first dereference of their `LazyLock` statics, so all of them
/// must be forced here to make even never incremented counters appear in the `/metrics` output.
///
/// The `TASK_*` monitors are the exception: each of them registers itself when its task is first
/// spawned, so `/metrics` lists only the tasks this process actually runs. The webhook server and
/// the polling dispatcher are never both in use, and the cache sweeper runs only when the values
/// are kept in this process.
fn force_registration() {
    LazyLock::force(&INLINE_COUNTER);
    LazyLock::force(&CMD_START_COUNTER);
    LazyLock::force(&CMD_HELP_COUNTER);
    LazyLock::force(&CMD_PRIVACY_COUNTER);
    LazyLock::force(&CMD_SUPPORT_COUNTER);
    LazyLock::force(&CMD_VOUCHER_COUNTER);
    LazyLock::force(&CMD_RESET_COUNTER);
    LazyLock::force(&CMD_BUY_COUNTER);
    LazyLock::force(&CMD_DONATE_COUNTER);
    LazyLock::force(&BANNED_UPDATES_BLOCKED);
    LazyLock::force(&RATE_LIMITED_UPDATES);
    LazyLock::force(&STALE_COMMANDS);
    LazyLock::force(&START_SPAM_LIMITED);
    LazyLock::force(&RATE_LIMIT_USER_WINDOWS);
    LazyLock::force(&RATE_LIMIT_CHAT_WINDOWS);
    LazyLock::force(&CMD_GROW_COUNTER);
    LazyLock::force(&CMD_TOP_COUNTER);
    LazyLock::force(&CMD_LOAN_COUNTER);
    LazyLock::force(&CMD_DOD_COUNTER);
    LazyLock::force(&CMD_PVP_COUNTER);
    LazyLock::force(&PVP_DOUBLE_ATTACKS_BLOCKED);
    LazyLock::force(&FLOOD_WAIT_ANSWERS);
    LazyLock::force(&CMD_STATS);
    LazyLock::force(&CMD_SHRINKS);
    LazyLock::force(&CMD_IMPORT);
    LazyLock::force(&CMD_GROW_REJECTED);
    LazyLock::force(&CMD_TOP_REJECTED);
    LazyLock::force(&CMD_LOAN_REJECTED);
    LazyLock::force(&CMD_DOD_REJECTED);
    LazyLock::force(&CMD_PVP_REJECTED);
    LazyLock::force(&CMD_PROMO_REJECTED);
    LazyLock::force(&CMD_LANGUAGE_REJECTED);
    LazyLock::force(&CMD_TOPICS_REJECTED);
    LazyLock::force(&CMD_RESET_REJECTED);
    LazyLock::force(&CMD_CLEANUP_REJECTED);
    LazyLock::force(&CMD_MENTIONS_REJECTED);
    LazyLock::force(&CMD_SUPPORT_REJECTED);
    LazyLock::force(&CMD_PROMO);
    LazyLock::force(&PROMO_ATTEMPTS);
    LazyLock::force(&PROMO_ATTEMPT_USERS);
    LazyLock::force(&USER_SERVICE);
    LazyLock::force(&CMD_LANGUAGE);
    LazyLock::force(&CHAT_LANGUAGE);
    LazyLock::force(&CMD_TOPICS);
    LazyLock::force(&CHAT_TOPICS);
    LazyLock::force(&CMD_CLEANUP);
    LazyLock::force(&CMD_MENTIONS);
    LazyLock::force(&CHAT_CLEANUP);
    LazyLock::force(&CACHE_LOCAL_ENTRIES);
    LazyLock::force(&CACHE_FALLBACK_ACTIVE);
    LazyLock::force(&BOT_ADMIN_LOOKUP);
    LazyLock::force(&BROADCAST_LANGUAGE);
    LazyLock::force(&USER_SERVICE_LANGUAGES_BATCH_SIZE);
    LazyLock::force(&TOPIC_RESTRICTED);
    LazyLock::force(&SELF_DESTRUCTION_PAUSED);
    LazyLock::force(&SELF_DESTRUCTION_LEASE_STRETCHED);
    LazyLock::force(&USED_LANGUAGE);
    LazyLock::force(&UPDATE_KIND);
    LazyLock::force(&SELF_DESTRUCTION);
    LazyLock::force(&SELF_DESTRUCTION_RETRIES);
    LazyLock::force(&ANNOUNCEMENT_SHOWN);
    LazyLock::force(&CHAT_MIGRATION);
    LazyLock::force(&REGULAR_SHRINK);
    LazyLock::force(&TELEGRAM_REQUEST_ERRORS);
    LazyLock::force(&TELEGRAM_REQUEST_DURATION);
    LazyLock::force(&TELEGRAM_THROTTLE_QUEUE_FULL);
    LazyLock::force(&TELEGRAM_THROTTLE_WAIT);
    LazyLock::force(&UNEXPECTED_TELEGRAM_IDS);

    LazyLock::force(&DB_POOL_CONNECTIONS_OPENED);
    LazyLock::force(&DB_POOL_IDLE_SECONDS);
    LazyLock::force(&DB_POOL_ACQUIRE_SECONDS);
    LazyLock::force(&DB_POOL_CONNECTION_AGE_SECONDS);
    LazyLock::force(&BUILD_INFO);
}

static BUILD_INFO: LazyLock<prometheus::IntGauge> = LazyLock::new(|| {
    let opts = Opts::new("build_info", "always 1; its version label is the release of the running binary")
        .const_label("version", crate::VERSION);
    let gauge = prometheus::IntGauge::with_opts(opts)
        .unwrap_or_else(|e| panic!("unable to create the build_info gauge: {e}"));
    REGISTRY.register(Box::new(gauge.clone()))
        .unwrap_or_else(|e| panic!("unable to register the build_info gauge: {e}"));
    gauge.set(1);
    gauge
});

static TASK_COLLECTOR_REGISTERED: LazyLock<()> = LazyLock::new(|| {
    REGISTRY.register(Box::new(tokio_metrics_collector::default_task_collector()))
        .unwrap_or_else(|e| panic!("unable to register the tokio task collector: {e}"));
});

fn task_monitor(label: &'static str) -> TaskMonitor {
    LazyLock::force(&TASK_COLLECTOR_REGISTERED);
    let monitor = TaskMonitor::new();
    tokio_metrics_collector::default_task_collector()
        .add(label, monitor.clone())
        .unwrap_or_else(|e| panic!("unable to register the {label} task monitor: {e}"));
    monitor
}

/// Reads `pool.size()`/`pool.num_idle()` live at scrape time — no persistent metric state of its
/// own, so its `Desc`s are built once and its `MetricFamily`s are rebuilt on every `collect()`.
struct DbPoolCollector {
    pool: sqlx::Pool<sqlx::Postgres>,
    size_desc: prometheus::core::Desc,
    idle_desc: prometheus::core::Desc,
}

impl DbPoolCollector {
    #[allow(clippy::disallowed_types, reason = "prometheus takes a std map")]
    fn new(pool: sqlx::Pool<sqlx::Postgres>) -> Self {
        let size_desc = prometheus::core::Desc::new(
            "db_pool_size".to_owned(),
            "current number of connections in the sqlx pool (in use + idle)".to_owned(),
            vec![], std::collections::HashMap::new())
            .expect("invalid db_pool_size desc");
        let idle_desc = prometheus::core::Desc::new(
            "db_pool_idle_connections".to_owned(),
            "current number of idle connections in the sqlx pool".to_owned(),
            vec![], std::collections::HashMap::new())
            .expect("invalid db_pool_idle_connections desc");
        Self { pool, size_desc, idle_desc }
    }
}

impl prometheus::core::Collector for DbPoolCollector {
    fn desc(&self) -> Vec<&prometheus::core::Desc> {
        vec![&self.size_desc, &self.idle_desc]
    }

    fn collect(&self) -> Vec<prometheus::proto::MetricFamily> {
        let size = prometheus::IntGauge::new("db_pool_size", "current number of connections in the sqlx pool (in use + idle)")
            .expect("invalid db_pool_size gauge");
        size.set(i64::from(self.pool.size()));
        let idle = prometheus::IntGauge::new("db_pool_idle_connections", "current number of idle connections in the sqlx pool")
            .expect("invalid db_pool_idle_connections gauge");
        idle.set(self.pool.num_idle().saturating_into());

        let mut out = size.collect();
        out.extend(idle.collect());
        out
    }
}

pub struct Counter(IntCounter);
pub struct Gauge(prometheus::IntGauge);
pub struct CounterVec(IntCounterVec);
pub struct Histogram(prometheus::Histogram);
pub struct HistogramVec(prometheus::HistogramVec);

pub struct ComplexCommandCounters {
    invoked: Counter,
    finished: Counter,
}
/// Phases of `/import` by the bot it imports from, and its rejections by the same.
pub struct ImportCommandCounters {
    usage: CounterVec,
    rejected: CounterVec,
    reasons: ImportReasons,
}

/// The reasons of `/import`, by whether the source bot can be known when they are given.
struct ImportReasons {
    any_source: &'static [RejectionReason],
    without_source: &'static [RejectionReason],
    with_source: &'static [RejectionReason],
}

/// The rejections of one command by reason: the user was told what to change, and nothing was done.
/// Every command counts into the same `command_rejected_total`, under its own `command` label.
pub struct RejectionCounter {
    command: &'static str,
    reasons: &'static [RejectionReason],
}

/// An outcome of a command that may be a refusal.
pub trait RejectableOutcome {
    fn rejection(&self) -> Option<RejectionReason>;
}

/// Why a command was refused. The values of the `reason` label of the rejection counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, strum_macros::Display)]
#[strum(serialize_all = "snake_case")]
pub enum RejectionReason {
    FeatureDisabled,
    AdminsOnly,
    AnotherUser,
    Banned,
    NotPlaying,
    MissingArgument,
    InvalidArgument,
    DoneToday,
    NoCandidates,
    Debt,
    PositiveLength,
    PayoutRatioChanged,
    SamePerson,
    NotEnoughInitiator,
    NotEnoughAcceptor,
    AlreadyInProgress,
    NotFound,
    NotStarted,
    Expired,
    Exhausted,
    AlreadyActivated,
    NotRegistered,
    NotAForum,
    GroupHint,
    TooOften,
    BotNotAdmin,
    NotReply,
    LegacyGroup,
    TooManyMembers,
    NothingFound,
    AmbiguousNames,
    InvalidLines,
}
pub struct BothModesCounters {
    pub chat: Counter,
    pub inline: Counter,
}
pub struct BothModesComplexCommandCounters {
    pub invoked: BothModesCounters,
    pub finished: Counter,
}
pub struct DeepLinkedCommandsCounters {
    pub invoked_by_command: Counter,
    pub invoked_by_deeplink: Counter,
    pub finished: Counter,
}
pub struct UserServiceCounters {
    cache: Counter,
    sent: Counter,
}
pub struct LanguageCommandCounters {
    personal: CommandProgress,
    chat: CommandProgress,
}
pub struct CommandProgress {
    invoked: Counter,
    finished: Counter,
}
/// A pair of counters for a read-through cache: where each lookup was answered from.
pub struct CacheSourceCounters {
    cache: Counter,
    db: Counter,
}
/// Whether a cache knew the answer. A miss is not a failure — it means the caller fell back to
/// doing the work itself, which is what every cache here is allowed to assume.
pub struct CacheLookupCounters {
    cache: Counter,
    miss: Counter,
}

impl Counter {
    fn new(name: &str, help: &str) -> Self {
        let inner = IntCounter::with_opts(Opts::new(name, help))
            .unwrap_or_else(|e| panic!("unable to create the {name} counter: {e}"));
        REGISTRY.register(Box::new(inner.clone()))
            .unwrap_or_else(|e| panic!("unable to register the {name} counter: {e}"));
        Self(inner)
    }

    pub fn inc(&self) {
        self.0.inc()
    }

    pub fn inc_by(&self, count: u64) {
        self.0.inc_by(count)
    }
}

/// What a startup check found, by the kind of check.
pub struct StartupVerificationGauge(prometheus::IntGaugeVec);

/// A check made once at startup, named by what its failure means.
#[derive(Clone, Copy, derive_more::Display)]
pub enum StartupCheck {
    #[display("support_chat_unusable")]
    SupportChat,
}

impl StartupVerificationGauge {
    fn new(name: &str, help: &str) -> Self {
        let inner = prometheus::IntGaugeVec::new(Opts::new(name, help), &["kind"])
            .unwrap_or_else(|e| panic!("unable to create the {name} gauge vec: {e}"));
        REGISTRY.register(Box::new(inner.clone()))
            .unwrap_or_else(|e| panic!("unable to register the {name} gauge vec: {e}"));
        Self(inner)
    }

    pub fn report(&self, check: StartupCheck, failed: bool) {
        self.0.with_label_values(&[&check.to_string()]).set(failed.into())
    }
}

impl Gauge {
    fn new(name: &str, help: &str) -> Self {
        let inner = prometheus::IntGauge::with_opts(Opts::new(name, help))
            .unwrap_or_else(|e| panic!("unable to create the {name} gauge: {e}"));
        REGISTRY.register(Box::new(inner.clone()))
            .unwrap_or_else(|e| panic!("unable to register the {name} gauge: {e}"));
        Self(inner)
    }

    /// A gauge is a `float64` on the wire whatever is put in it; `IntGauge` holds an `i64` only
    /// to keep the arithmetic exact in the process.
    ///
    /// Takes a bare `i64` rather than a conversion: `domain_types` implements `SaturatingInto`
    /// only for the pairs that can lose something, so a caller already holding an `i64` — a Unix
    /// timestamp, say — could not satisfy such a bound at all. The narrowing is named where it
    /// happens instead.
    pub fn set(&self, value: i64) {
        self.0.set(value)
    }

    pub fn inc(&self) {
        self.0.inc()
    }

    pub fn dec(&self) {
        self.0.dec()
    }
}

impl Histogram {
    fn new(name: &str, help: &str, buckets: &[f64]) -> Self {
        let inner = prometheus::Histogram::with_opts(
            prometheus::HistogramOpts::new(name, help).buckets(buckets.to_vec()))
            .unwrap_or_else(|e| panic!("unable to create the {name} histogram: {e}"));
        REGISTRY.register(Box::new(inner.clone()))
            .unwrap_or_else(|e| panic!("unable to register the {name} histogram: {e}"));
        Self(inner)
    }

    pub fn observe(&self, value: f64) {
        self.0.observe(value)
    }

    #[cfg(test)]
    pub fn sample_count(&self) -> u64 {
        self.0.get_sample_count()
    }
}

impl HistogramVec {
    fn new(name: &str, help: &str, labels: &[&str], buckets: &[f64]) -> Self {
        let inner = prometheus::HistogramVec::new(
            prometheus::HistogramOpts::new(name, help).buckets(buckets.to_vec()), labels)
            .unwrap_or_else(|e| panic!("unable to create the {name} histogram vec: {e}"));
        REGISTRY.register(Box::new(inner.clone()))
            .unwrap_or_else(|e| panic!("unable to register the {name} histogram vec: {e}"));
        Self(inner)
    }

    /// Records an observation on the child histogram identified by these label values, given in
    /// the same order as the labels passed to [`HistogramVec::new`].
    fn observe(&self, label_values: &[&str], value: f64) {
        self.0.with_label_values(label_values).observe(value)
    }
}

impl CounterVec {
    fn new(name: &str, help: &str, labels: &[&str]) -> Self {
        let inner = IntCounterVec::new(Opts::new(name, help), labels)
            .unwrap_or_else(|e| panic!("unable to create the {name} counter vec: {e}"));
        REGISTRY.register(Box::new(inner.clone()))
            .unwrap_or_else(|e| panic!("unable to register the {name} counter vec: {e}"));
        Self(inner)
    }

    /// Increments the child counter identified by these label values, given in the same order as
    /// the labels passed to [`CounterVec::new`]. Public, unlike [`CounterVec::counter`]: a vec
    /// whose labels come from the call site itself (a panic's location, say) has no fixed set of
    /// variants to wrap in a dedicated struct.
    pub fn inc(&self, label_values: &[&str]) {
        self.counter(label_values).inc()
    }

    /// Returns the child counter identified by these label values, given in the
    /// same order as the labels passed to [`CounterVec::new`].
    fn counter(&self, label_values: &[&str]) -> Counter {
        Counter(self.0.with_label_values(label_values))
    }
}

impl ComplexCommandCounters {
    fn new(name: &str, help: &str, [invoked, finished]: [&str; 2]) -> Self {
        let vec = CounterVec::new(name, help, &["state"]);
        Self {
            invoked: vec.counter(&[invoked]),
            finished: vec.counter(&[finished]),
        }
    }

    pub fn invoked(&self) {
        self.invoked.inc()
    }

    pub fn finished(&self) {
        self.finished.inc()
    }
}

impl ImportCommandCounters {
    fn new(reasons: ImportReasons) -> Self {
        let usage = CounterVec::new(
            "command_import_usage_total",
            "count of /import invocations and the imports that finished, by source bot",
            &["state", "bot"],
        );
        let rejected = CounterVec::new(
            "command_import_rejected_total",
            "count of /import invocations answered with what the user has to change, by reason and source bot",
            &["reason", "bot"],
        );
        for bot in CompetitorBotKind::iter().map(Some).chain([None]) {
            let label = import_source_label(bot);
            usage.counter(&["invoked", &label]);
            if bot.is_some() {
                usage.counter(&["finished", &label]);
            }
            for reason in reasons.possible(bot) {
                rejected.counter(&[&reason.to_string(), &label]);
            }
        }
        Self { usage, rejected, reasons }
    }

    pub fn invoked(&self, bot: Option<CompetitorBotKind>) {
        self.usage.inc(&["invoked", &import_source_label(bot)])
    }

    pub fn finished(&self, bot: Option<CompetitorBotKind>) {
        debug_assert!(bot.is_some(), "an import finished without a source bot");
        self.usage.inc(&["finished", &import_source_label(bot)])
    }

    pub fn rejected(&self, reason: RejectionReason, bot: Option<CompetitorBotKind>) {
        debug_assert!(self.reasons.possible(bot).any(|r| r == reason), "{reason} is not a reason of /import here");
        self.rejected.inc(&[&reason.to_string(), &import_source_label(bot)])
    }
}

impl ImportReasons {
    fn possible(&self, bot: Option<CompetitorBotKind>) -> impl Iterator<Item = RejectionReason> + '_ {
        let by_source = if bot.is_some() { self.with_source } else { self.without_source };
        self.any_source.iter().chain(by_source).copied()
    }
}

impl RejectionCounter {
    fn new(command: &'static str, reasons: &'static [RejectionReason]) -> Self {
        for reason in reasons {
            COMMAND_REJECTIONS.counter(&[command, &reason.to_string()]);
        }
        Self { command, reasons }
    }

    pub fn rejected(&self, reason: RejectionReason) {
        debug_assert!(self.reasons.contains(&reason), "{reason} is not a reason of /{}", self.command);
        COMMAND_REJECTIONS.inc(&[self.command, &reason.to_string()])
    }

    /// Counts the outcome if it is a refusal.
    pub fn count(&self, outcome: &impl RejectableOutcome) {
        if let Some(reason) = outcome.rejection() {
            self.rejected(reason);
        }
    }
}

impl BothModesCounters {
    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["mode"]);
        Self {
            chat: vec.counter(&["chat"]),
            inline: vec.counter(&["inline"]),
        }
    }
}

impl BothModesComplexCommandCounters {
    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["state", "mode"]);
        Self {
            invoked: BothModesCounters {
                chat: vec.counter(&["invoked", "chat"]),
                inline: vec.counter(&["invoked", "inline"]),
            },
            finished: vec.counter(&["finished", "unknown"]),
        }
    }
}

impl DeepLinkedCommandsCounters {
    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["state"]);
        Self {
            invoked_by_command: vec.counter(&["invoked_by_command"]),
            invoked_by_deeplink: vec.counter(&["invoked_by_deeplink"]),
            finished: vec.counter(&["finished"]),
        }
    }
}

impl UserServiceCounters {
    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["source"]);
        Self {
            cache: vec.counter(&["cache"]),
            sent: vec.counter(&["sent"]),
        }
    }

    /// A `get()` resolution served from the local TTL cache.
    pub fn cache_hit(&self) {
        self.cache.inc()
    }

    /// A `get()` resolution that hit the network (an actual gRPC request).
    pub fn request_sent(&self) {
        self.sent.inc()
    }
}

impl LanguageCommandCounters {
    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["scope", "state"]);
        let progress = |scope: &str| CommandProgress {
            invoked: vec.counter(&[scope, "invoked"]),
            finished: vec.counter(&[scope, "finished"]),
        };
        Self {
            personal: progress("personal"),
            chat: progress("chat"),
        }
    }

    /// Counters for the personal `/language` (a private chat).
    pub fn personal(&self) -> &CommandProgress {
        &self.personal
    }

    /// Counters for the chat-wide `/language` (a group chat).
    pub fn chat(&self) -> &CommandProgress {
        &self.chat
    }
}

impl CommandProgress {
    pub fn invoked(&self) {
        self.invoked.inc()
    }

    pub fn finished(&self) {
        self.finished.inc()
    }
}

impl CacheSourceCounters {
    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["source"]);
        Self {
            cache: vec.counter(&["cache"]),
            db: vec.counter(&["db"]),
        }
    }

    /// A lookup served from the local TTL cache.
    pub fn cache_hit(&self) {
        self.cache.inc()
    }

    /// A lookup that hit the database.
    pub fn db_query(&self) {
        self.db.inc()
    }
}

impl CacheLookupCounters {
    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["source"]);
        Self {
            cache: vec.counter(&["cache"]),
            miss: vec.counter(&["miss"]),
        }
    }

    /// The cache knew the answer.
    pub fn cache_hit(&self) {
        self.cache.inc()
    }

    /// It didn't, so the caller did the work instead.
    pub fn miss(&self) {
        self.miss.inc()
    }
}

/// Where a proactive broadcast got its language.
pub struct BroadcastLanguageCounter(CounterVec);

impl BroadcastLanguageCounter {
    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["source"]);
        // All three from the start: the interesting reading is the ratio between them, and a
        // share that is missing entirely looks the same as one that is zero.
        for source in ["chat", "tally", "default"] {
            vec.counter(&[source]);
        }
        Self(vec)
    }

    /// The chat has a language of its own.
    pub fn decided_by_chat(&self) {
        self.0.counter(&["chat"]).inc()
    }

    /// The players' own languages decided it.
    pub fn decided_by_tally(&self) {
        self.0.counter(&["tally"]).inc()
    }

    /// Neither did, so English was used.
    pub fn defaulted(&self) {
        self.0.counter(&["default"]).inc()
    }
}

/// Counts updates by the sender's Telegram `language_code` (see [`language_label`]).
pub struct SpokenLanguageCounter(CounterVec);

impl SpokenLanguageCounter {
    fn new(name: &str, help: &str) -> Self {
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
    fn new(name: &str, help: &str) -> Self {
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

/// Every label [`update_kind_label`] can return.
const UPDATE_KIND_LABELS: [&str; 24] = [
    "message", "edited_message", "channel_post", "edited_channel_post",
    "business_connection", "business_message", "edited_business_message", "deleted_business_messages",
    "message_reaction", "message_reaction_count",
    "inline_query", "chosen_inline_result", "callback_query",
    "shipping_query", "pre_checkout_query", "purchased_paid_media",
    "poll", "poll_answer",
    "my_chat_member", "chat_member", "chat_join_request",
    "chat_boost", "removed_chat_boost",
    "error",
];

/// The metric label of an update kind: the Telegram field name it came in under. `error` means
/// teloxide couldn't parse the update — usually a Bot API addition we don't know yet.
fn update_kind_label(kind: &UpdateKind) -> &'static str {
    match kind {
        UpdateKind::Message(_) => "message",
        UpdateKind::EditedMessage(_) => "edited_message",
        UpdateKind::ChannelPost(_) => "channel_post",
        UpdateKind::EditedChannelPost(_) => "edited_channel_post",
        UpdateKind::BusinessConnection(_) => "business_connection",
        UpdateKind::BusinessMessage(_) => "business_message",
        UpdateKind::EditedBusinessMessage(_) => "edited_business_message",
        UpdateKind::DeletedBusinessMessages(_) => "deleted_business_messages",
        UpdateKind::MessageReaction(_) => "message_reaction",
        UpdateKind::MessageReactionCount(_) => "message_reaction_count",
        UpdateKind::InlineQuery(_) => "inline_query",
        UpdateKind::ChosenInlineResult(_) => "chosen_inline_result",
        UpdateKind::CallbackQuery(_) => "callback_query",
        UpdateKind::ShippingQuery(_) => "shipping_query",
        UpdateKind::PreCheckoutQuery(_) => "pre_checkout_query",
        UpdateKind::PurchasedPaidMedia(_) => "purchased_paid_media",
        UpdateKind::Poll(_) => "poll",
        UpdateKind::PollAnswer(_) => "poll_answer",
        UpdateKind::MyChatMember(_) => "my_chat_member",
        UpdateKind::ChatMember(_) => "chat_member",
        UpdateKind::ChatJoinRequest(_) => "chat_join_request",
        UpdateKind::ChatBoost(_) => "chat_boost",
        UpdateKind::RemovedChatBoost(_) => "removed_chat_boost",
        UpdateKind::Error(_) => "error",
    }
}

/// Counts the messages the self-destruction feature took care of, labeled by message group and
/// kind (the lowercase `MessageGroup` and `MessageKind` Display strings) and by outcome. An
/// inline message is never deleted, only replaced, so its `removed` means "the placeholder is up".
pub struct SelfDestructionCounters(CounterVec);

impl SelfDestructionCounters {
    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["group", "kind", "outcome"]);
        for group in MessageGroup::iter() {
            for kind in MessageKind::iter() {
                for state in DeletionState::TERMINAL {
                    vec.counter(&[&group.to_string(), &kind.to_string(), &state.to_string()]);
                }
            }
        }
        Self(vec)
    }

    /// Records how one message ended. Called once per message, with the state its row is left in.
    /// So the sum of all outcomes is the number of messages the worker finished with, and the
    /// share of each outcome means something on its own.
    pub fn record(&self, group: MessageGroup, kind: MessageKind, state: DeletionState) {
        self.record_many(group, kind, state, 1)
    }

    /// `count` messages of one group and kind ended in `state` at once.
    pub fn record_many(&self, group: MessageGroup, kind: MessageKind, state: DeletionState, count: u64) {
        self.0.counter(&[&group.to_string(), &kind.to_string(), &state.to_string()]).inc_by(count)
    }
}

/// The attempts that failed but were worth making again. The outcome above says nothing about
/// them, so they are counted here.
pub struct SelfDestructionRetryCounters(CounterVec);

impl SelfDestructionRetryCounters {
    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["group", "kind"]);
        for group in MessageGroup::iter() {
            for kind in MessageKind::iter() {
                vec.counter(&[&group.to_string(), &kind.to_string()]);
            }
        }
        Self(vec)
    }

    pub fn record(&self, group: MessageGroup, kind: MessageKind) {
        self.0.counter(&[&group.to_string(), &kind.to_string()]).inc()
    }
}

/// Counts announcements actually shown at the end of the Dick of the Day message, labeled by the
/// recipient's resolved [`SupportedLanguage`] (with fallback, the audience's language — not
/// necessarily the language the borrowed text is written in).
pub struct AnnouncementCounter(CounterVec);

impl AnnouncementCounter {
    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["language"]);
        for lang in SupportedLanguage::ALL {
            vec.counter(&[&lang.to_string()]);
        }
        Self(vec)
    }

    /// Record one announcement shown to a recipient of the given language.
    pub fn record(&self, lang: SupportedLanguage) {
        self.0.counter(&[&lang.to_string()]).inc()
    }
}

/// Counts the group to supergroup migrations the bot witnessed, labeled by what became of the
/// chat. A migration is announced in both chats at once; only the announcement that lands in the
/// new supergroup is counted, so one migration is one sample.
pub struct ChatMigrationCounter(CounterVec);

impl ChatMigrationCounter {
    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["outcome"]);
        for outcome in ChatMigrationOutcome::iter() {
            vec.counter(&[&outcome.to_string()]);
        }
        Self(vec)
    }

    /// Record what became of one migrated chat.
    pub fn record(&self, outcome: ChatMigrationOutcome) {
        self.0.counter(&[&outcome.to_string()]).inc()
    }
}

/// Counts the answers given in place of an edit Telegram refused with a flood wait, by what was
/// answered.
pub struct FloodWaitAnswerCounter(CounterVec);

impl FloodWaitAnswerCounter {
    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["answer"]);
        for answer in FloodWaitAnswer::iter() {
            vec.counter(&[&answer.to_string()]);
        }
        Self(vec)
    }

    pub fn record(&self, answer: FloodWaitAnswer) {
        self.0.counter(&[&answer.to_string()]).inc()
    }

    #[cfg(test)]
    pub fn count(&self, answer: FloodWaitAnswer) -> u64 {
        self.0.counter(&[&answer.to_string()]).0.get()
    }
}

/// How far each subject gets within a window, counted as the thresholds it reaches.
///
/// A count per subject can't be a label, so whoever keeps the count reports each new value, and
/// only the ones on a short, fixed list are counted. The series form a survival curve: the first is
/// everyone, and each later one is how many got that far.
pub struct ThresholdCurve {
    vec: CounterVec,
    thresholds: &'static [u64],
}

/// Counters of the regular shrink job: the runs, the shrunk dicks, and the summaries the chats are
/// owed. Without them the job is visible in the logs only.
///
/// Whether the scheduler is alive is answered by `regular_shrink_last_run_timestamp_seconds` rather than by
/// any of these: a counter that moves once a day reads zero both when nothing happened and when
/// nobody scraped it before the process restarted, and nothing afterward tells the two apart.
pub struct RegularShrinkCounters {
    runs: CounterVec,
    victims: CounterVec,
    broadcasts: CounterVec,
    retries: Counter,
}

impl ThresholdCurve {
    fn new(name: &str, help: &str, thresholds: &'static [u64]) -> Self {
        let vec = CounterVec::new(name, help, &["reached"]);
        for threshold in thresholds {
            vec.counter(&[&threshold.to_string()]);
        }
        Self { vec, thresholds }
    }

    /// Reports that a subject's count has just become `count`.
    pub fn observe(&self, count: u64) {
        if self.thresholds.contains(&count) {
            self.vec.counter(&[&count.to_string()]).inc()
        }
    }
}

impl RegularShrinkCounters {
    fn new() -> Self {
        let runs = CounterVec::new("regular_shrink_run_total",
            "count of regular shrink runs by outcome: succeeded when dicks were shrunk, empty when there was nothing to shrink today, failed when at least one batch of the run errored", &["outcome"]);
        let victims = CounterVec::new("regular_shrink_victims_total",
            "count of dicks shrunk, by how their owners get to hear about it: broadcast when their chat can be messaged, inline_only when it can't and the shrinks command is the only way to see it, unreachable when the bot can't post to their chat anymore", &["delivery"]);
        let broadcasts = CounterVec::new("regular_shrink_broadcast_total",
            "count of per-chat shrink summaries by outcome, one sample per chat and not per victim: sent, unreachable when Telegram rejected it because the bot can't post to that chat at all (which marks the chat), expired when it waited until it stopped being worth sending, failed when every attempt failed, and skipped for chats already marked and never queued", &["outcome"]);
        let retries = Counter::new("regular_shrink_broadcast_retries_total",
            "count of failed attempts to send a summary that were worth another one; not an outcome, so the outcomes above still add up to the number of summaries");
        for outcome in ["succeeded", "empty", "failed"] {
            runs.counter(&[outcome]);
        }
        for delivery in ["broadcast", "inline_only", "unreachable"] {
            victims.counter(&[delivery]);
        }
        // The four terminal states, spelled the way the table spells them, plus the one ending that
        // never reaches the queue at all.
        for state in BroadcastState::TERMINAL {
            broadcasts.counter(&[&state.to_string()]);
        }
        broadcasts.counter(&["skipped"]);
        Self { runs, victims, broadcasts, retries }
    }

    /// A run that shrank at least one dick.
    pub fn run_succeeded(&self) {
        self.runs.counter(&["succeeded"]).inc()
    }

    /// A run that found nothing to shrink. A normal day, not a problem.
    pub fn run_empty(&self) {
        self.runs.counter(&["empty"]).inc()
    }

    /// A run where the SQL statement failed. Nothing was shrunk and nothing was announced.
    pub fn run_failed(&self) {
        self.runs.counter(&["failed"]).inc()
    }

    /// `count` dicks shrunk in chats the bot can post to.
    pub fn victims_to_broadcast(&self, count: u64) {
        self.victims.counter(&["broadcast"]).inc_by(count)
    }

    /// `count` dicks shrunk in inline-only chats. Such chats get no summary message.
    pub fn victims_inline_only(&self, count: u64) {
        self.victims.counter(&["inline_only"]).inc_by(count)
    }

    /// `count` dicks shrunk in chats the bot can't post to anymore. They get no summary message
    /// either, until someone brings the bot back and runs a command there.
    pub fn victims_unreachable(&self, count: u64) {
        self.victims.counter(&["unreachable"]).inc_by(count)
    }

    /// One summary reached a state it never leaves. Counted where the row is written, so the table
    /// and this counter can't say different things.
    pub fn broadcast_finished(&self, state: BroadcastState) {
        self.broadcasts_finished(state, 1)
    }

    /// `count` summaries ended in `state` at once.
    pub fn broadcasts_finished(&self, state: BroadcastState, count: u64) {
        self.broadcasts.counter(&[&state.to_string()]).inc_by(count)
    }

    /// One attempt failed for a reason worth another attempt. Not an ending: the summary is counted
    /// again later, under whatever it does end as.
    pub fn broadcast_retried(&self) {
        self.retries.inc()
    }

    /// `count` chats were never queued: they had already been marked unreachable.
    pub fn broadcast_skipped(&self, count: u64) {
        self.broadcasts.counter(&["skipped"]).inc_by(count)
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
    fn new(name: &str, help: &str) -> Self {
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
    fn new(name: &str, help: &str) -> Self {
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
    fn new(name: &str, help: &str) -> Self {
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

/// Ids from Telegram that don't have the shape the bot expects, by where they were found:
/// an `inline_message_id` that doesn't decode, or a chat id outside every range Telegram assigns
/// on its way out through the throttle. Either is a sign that Telegram changed a format.
pub struct UnexpectedTelegramIds(CounterVec);

impl UnexpectedTelegramIds {
    const INLINE_MESSAGE_ID: &str = "inline_message_id";
    const OUTGOING_CHAT_ID: &str = "outgoing_chat_id";

    fn new(name: &str, help: &str) -> Self {
        let vec = CounterVec::new(name, help, &["source"]);
        for source in [Self::INLINE_MESSAGE_ID, Self::OUTGOING_CHAT_ID] {
            vec.counter(&[source]);
        }
        Self(vec)
    }

    pub fn inline_message_id(&self) {
        self.0.counter(&[Self::INLINE_MESSAGE_ID]).inc()
    }

    pub fn outgoing_chat_id(&self) {
        self.0.counter(&[Self::OUTGOING_CHAT_ID]).inc()
    }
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

/// The `/metrics` body, as the endpoint would render our own registry. Shared with the tests of
/// the modules that record into it.
#[cfg(test)]
pub(crate) fn render_metrics() -> String {
    let mut buffer = vec![];
    TextEncoder::new().encode(&REGISTRY.gather(), &mut buffer)
        .expect("couldn't encode the metrics");
    String::from_utf8(buffer)
        .expect("the metrics buffer is not valid UTF-8")
}

fn import_source_label(bot: Option<CompetitorBotKind>) -> String {
    bot.map_or_else(|| "none".to_owned(), |kind| Username::from(kind).into())
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;
    use strum::IntoEnumIterator;
    use crate::config::MessageGroup;
    use crate::domain::objects::CompetitorBotKind;
    use crate::repo::{ChatMigrationOutcome, DeletionState, MessageKind};
    use super::{CHAT_MIGRATION, REGULAR_SHRINK, DB_POOL_CONNECTIONS_OPENED, DB_POOL_IDLE_SECONDS,
                BROADCAST_LANGUAGE, CMD_IMPORT, import_source_label, DB_POOL_CONNECTION_AGE_SECONDS, SELF_DESTRUCTION, SELF_DESTRUCTION_BATCH_SIZE,
                SELF_DESTRUCTION_RETRIES, TASK_REGULAR_SHRINK, language_label, render_metrics,
                PROMO_ATTEMPT_USERS, RATE_LIMIT_CHAT_WINDOWS, RATE_LIMIT_USER_WINDOWS, ThresholdCurve, RejectionCounter, RejectionReason, CMD_GROW_REJECTED, CMD_TOP_REJECTED, CMD_LOAN_REJECTED,
                CMD_DOD_REJECTED, CMD_PVP_REJECTED, CMD_PROMO_REJECTED, CMD_LANGUAGE_REJECTED,
                CMD_TOPICS_REJECTED, CMD_CLEANUP_REJECTED, CMD_MENTIONS_REJECTED, CMD_SUPPORT_REJECTED};

    /// The outcomes worth alerting on are the ones that should never be incremented, so they have
    /// to be exported at zero rather than spring into existence the first time a chat is lost.
    #[test]
    fn every_chat_migration_outcome_is_exported() {
        LazyLock::force(&CHAT_MIGRATION);
        let rendered = render_metrics();

        for outcome in ChatMigrationOutcome::iter() {
            let series = format!("chat_migration_total{{outcome=\"{outcome}\"}}");
            assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
        }
    }

    /// `state` holds the phases only; a refusal is a reason of the rejection counter. A series that
    /// can never move is not exported.
    #[test]
    fn import_counters_export_only_the_possible_combinations() {
        LazyLock::force(&CMD_IMPORT);
        let rendered = render_metrics();
        let reasons = &CMD_IMPORT.reasons;
        let every_reason: Vec<_> = [reasons.any_source, reasons.without_source, reasons.with_source].concat();
        for bot in CompetitorBotKind::iter().map(Some).chain([None]) {
            let label = import_source_label(bot);
            for (state, possible) in [("invoked", true), ("finished", bot.is_some())] {
                let series = format!("command_import_usage_total{{bot=\"{label}\",state=\"{state}\"}}");
                assert_eq!(rendered.contains(&series), possible, "{series} in:\n{rendered}");
            }
            for &reason in &every_reason {
                let possible = reasons.possible(bot).any(|r| r == reason);
                let series = format!("command_import_rejected_total{{bot=\"{label}\",reason=\"{reason}\"}}");
                assert_eq!(rendered.contains(&series), possible, "{series} in:\n{rendered}");
            }
        }
        assert!(!rendered.contains("state=\"rejected\""), "a rejection is still a state:\n{rendered}");
        assert!(!rendered.contains("state=\"failed\""), "a failure is still a state:\n{rendered}");
    }

    /// An alert's `increase()` needs a series before its first sample, so every reason is exported
    /// at zero from the start.
    #[test]
    fn every_rejection_reason_is_exported() {
        assert_exported(&CMD_GROW_REJECTED);
        assert_exported(&CMD_TOP_REJECTED);
        assert_exported(&CMD_LOAN_REJECTED);
        assert_exported(&CMD_DOD_REJECTED);
        assert_exported(&CMD_PVP_REJECTED);
        assert_exported(&CMD_PROMO_REJECTED);
        assert_exported(&CMD_LANGUAGE_REJECTED);
        assert_exported(&CMD_TOPICS_REJECTED);
        assert_exported(&CMD_CLEANUP_REJECTED);
        assert_exported(&CMD_MENTIONS_REJECTED);
        assert_exported(&CMD_SUPPORT_REJECTED);
    }

    #[test]
    fn a_reason_is_written_in_snake_case() {
        assert_eq!(RejectionReason::PayoutRatioChanged.to_string(), "payout_ratio_changed");
        assert_eq!(RejectionReason::BotNotAdmin.to_string(), "bot_not_admin");
        assert_eq!(RejectionReason::NotAForum.to_string(), "not_a_forum");
    }

    /// The dashboard watches the failure rate here, and a ratio needs all of its series from the
    /// start. If the `failed` one appeared only with the first refused deletion, there would be
    /// nothing to compare it against before that.
    ///
    /// The outcomes are the terminal states, so this also keeps the two metrics on the same words:
    /// what `self_destruction_finished` shows as a current number, this one counts as a rate.
    #[test]
    fn every_self_destruction_series_is_exported() {
        LazyLock::force(&SELF_DESTRUCTION);
        LazyLock::force(&SELF_DESTRUCTION_RETRIES);
        let rendered = render_metrics();

        for group in MessageGroup::iter() {
            for kind in MessageKind::iter() {
                for state in DeletionState::TERMINAL {
                    let series = format!("self_destruction_total{{group=\"{group}\",kind=\"{kind}\",outcome=\"{state}\"}}");
                    assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
                }
                let series = format!("self_destruction_retries_total{{group=\"{group}\",kind=\"{kind}\"}}");
                assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
            }
        }
    }

    /// A retry is an attempt, not an ending, so it must not land in the same counter: a message
    /// retried twice and then removed is one `removed` plus two retries.
    #[test]
    fn a_retry_is_counted_apart_from_the_outcomes() {
        LazyLock::force(&SELF_DESTRUCTION);
        LazyLock::force(&SELF_DESTRUCTION_RETRIES);
        let group = MessageGroup::Notice;
        let kind = MessageKind::Reply;

        SELF_DESTRUCTION_RETRIES.record(group, kind);
        SELF_DESTRUCTION_RETRIES.record(group, kind);
        SELF_DESTRUCTION.record(group, kind, DeletionState::Removed);
        let rendered = render_metrics();

        assert!(rendered.contains("self_destruction_retries_total{group=\"notice\",kind=\"reply\"} 2"),
            "the retries are miscounted in:\n{rendered}");
        assert!(rendered.contains("self_destruction_total{group=\"notice\",kind=\"reply\",outcome=\"removed\"} 1"),
            "the outcome is miscounted in:\n{rendered}");
    }

    /// The buckets have to cover every batch size the setting allows, not only the default one.
    /// A run that lands in `+Inf` says nothing about how full the batch was.
    #[test]
    fn the_batch_size_is_bucketed_around_its_limit() {
        LazyLock::force(&SELF_DESTRUCTION_BATCH_SIZE);
        let rendered = render_metrics();

        for le in ["0", "1", "5", "10", "25", "50", "100", "250", "500", "+Inf"] {
            let series = format!("self_destruction_batch_size_bucket{{le=\"{le}\"}}");
            assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
        }
    }

    /// The reading is the ratio between the three, and a share that is missing entirely looks the
    /// same as one that is zero — which is exactly the answer worth seeing for the tally.
    #[test]
    fn every_source_of_a_broadcast_language_is_exported() {
        LazyLock::force(&BROADCAST_LANGUAGE);
        let rendered = render_metrics();

        for source in ["chat", "tally", "default"] {
            let series = format!("broadcast_language_total{{source=\"{source}\"}}");
            assert!(rendered.contains(&series), "{series} is missing from:
{rendered}");
        }
    }

    /// We alert on counters that stop growing, so every series must exist from the start.
    /// A `failed` series that appears only after the first failure gives no data at all
    /// before it, and an alert can't tell that from a healthy day.
    #[test]
    fn every_regular_shrink_series_is_exported() {
        LazyLock::force(&REGULAR_SHRINK);
        let rendered = render_metrics();

        let expected = [
            ("regular_shrink_run_total", "outcome", ["succeeded", "empty", "failed"].as_slice()),
            ("regular_shrink_victims_total", "delivery", ["broadcast", "inline_only", "unreachable"].as_slice()),
            ("regular_shrink_broadcast_total", "outcome", ["sent", "unreachable", "expired", "failed", "skipped"].as_slice()),
        ];
        for (metric, label, values) in expected {
            for value in values {
                let series = format!("{metric}{{{label}=\"{value}\"}}");
                assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
            }
        }
    }

    /// The sqlx pool hook metrics and the tokio task monitors are both registered lazily; this
    /// just confirms they actually make it into the `/metrics` output once forced, same as every
    /// other metric in this file.
    #[test]
    fn sqlx_and_tokio_task_metrics_are_exported() {
        LazyLock::force(&DB_POOL_CONNECTIONS_OPENED);
        LazyLock::force(&DB_POOL_IDLE_SECONDS);
        LazyLock::force(&DB_POOL_CONNECTION_AGE_SECONDS);
        LazyLock::force(&TASK_REGULAR_SHRINK);
        let rendered = render_metrics();

        for series in [
            "db_pool_connections_opened_total",
            "db_pool_connection_idle_seconds_bucket",
            "db_pool_connection_age_seconds_bucket",
            "tokio_task_instrumented_count{task=\"regular_shrink\"}",
        ] {
            assert!(rendered.contains(series), "{series} is missing from:\n{rendered}");
        }
    }

    /// A task monitor belongs to `/metrics` only when its task runs in this process. The dashboards
    /// would otherwise show flat lines for the half of the pair that is never used: the polling
    /// dispatcher under a webhook, or the webhook server while polling.
    #[test]
    fn a_task_that_was_never_spawned_is_not_exported() {
        LazyLock::force(&TASK_REGULAR_SHRINK);
        let rendered = render_metrics();

        assert!(rendered.contains("task=\"regular_shrink\""), "the collector is not registered at all:\n{rendered}");
        assert!(!rendered.contains("task=\"polling_dispatcher\""), "an unused task is exported:\n{rendered}");
    }

    #[test]
    fn language_label_normalization() {
        assert_eq!(language_label(Some("ru")), "ru");
        assert_eq!(language_label(Some("zh-TW")), "zh-tw");
        assert_eq!(language_label(Some("EN-us")), "en-us");
        assert_eq!(language_label(Some("pt-BR")), "pt-br");
        assert_eq!(language_label(Some("es-419")), "es-419");
        assert_eq!(language_label(Some("  ")), "unknown");
        assert_eq!(language_label(Some("")), "unknown");
        assert_eq!(language_label(Some("x")), "unknown");
        assert_eq!(language_label(Some("123")), "unknown");
        assert_eq!(language_label(None), "unknown");
    }

    /// A subject's count that is already known is reported straight to the curve, and the counts
    /// between two thresholds are not counted.
    #[test]
    fn a_curve_counts_the_thresholds_a_count_passes_through() {
        let curve = ThresholdCurve::new("test_curve_observed_total", "test", &[1, 3]);

        for count in 1..=4 {
            curve.observe(count);
        }

        let rendered = render_metrics();
        assert!(rendered.contains("test_curve_observed_total{reached=\"1\"} 1"));
        assert!(rendered.contains("test_curve_observed_total{reached=\"3\"} 1"));
    }

    #[test]
    fn every_threshold_is_exported_at_zero() {
        let curves = [
            ("promo_attempt_users_total", &*PROMO_ATTEMPT_USERS),
            ("rate_limit_user_windows_total", &*RATE_LIMIT_USER_WINDOWS),
            ("rate_limit_chat_windows_total", &*RATE_LIMIT_CHAT_WINDOWS),
        ];
        let rendered = render_metrics();
        for (name, curve) in curves {
            for threshold in curve.thresholds {
                let series = format!("{name}{{reached=\"{threshold}\"}}");
                assert!(rendered.contains(&series), "{series} is not exported");
            }
        }
    }

    fn assert_exported(counter: &LazyLock<RejectionCounter>) {
        let rendered = {
            LazyLock::force(counter);
            render_metrics()
        };
        for reason in counter.reasons {
            let command = counter.command;
            let series = format!("command_rejected_total{{command=\"{command}\",reason=\"{reason}\"}}");
            assert!(rendered.contains(&series), "{series} is missing from:\n{rendered}");
        }
    }
}
