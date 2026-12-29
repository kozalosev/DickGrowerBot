mod commands;
mod lookups;
mod macros;
mod primitives;
mod runtime;
mod telegram;
mod workers;

#[cfg(test)]
#[path = "tests/metrics.rs"]
mod tests;

pub use commands::{RejectableOutcome, RejectionReason};
pub use lookups::{CacheSourceCounters, StartupCheck};
pub use primitives::ThresholdCurve;
#[cfg(test)]
pub use primitives::render_metrics;
pub use runtime::register_db_pool_collector;

use axum::routing::get;
use axum_prometheus::PrometheusMetricLayer;
use prometheus::{Encoder, TextEncoder};
use strum::IntoEnumIterator;
use std::sync::LazyLock;
use tokio_metrics_collector::TaskMonitor;
use crate::domain::primitives::SupportedLanguage;
use crate::errors::flood::FloodWaitAnswer;
use crate::handlers::ActivationOutcome;
use crate::handlers::pvp::{Digits, OfferSide};
use crate::repo::ChatMigrationOutcome;
use commands::{
    BothModesComplexCommandCounters, BothModesCounters, ComplexCommandCounters, DeepLinkedCommandsCounters,
    ImportCommandCounters, ImportReasons, InlineCounters, LanguageCommandCounters, RejectionCounter,
};
use lookups::{BroadcastLanguageCounter, CacheLookupCounters, StartupVerificationGauge, UserServiceCounters};
use macros::{lazy_metrics, metrics, reasons};
use primitives::{Counter, CounterVec, Gauge, Histogram, LabeledCounter, REGISTRY};
use runtime::task_monitor;
use telegram::{
    SpokenLanguageCounter, TelegramRequestDuration, TelegramRequestErrorCounters, TelegramThrottleWait,
    UnexpectedTelegramIds, UpdateKindCounter,
};
use workers::{RegularShrinkCounters, SelfDestructionCounters, SelfDestructionRetryCounters};

// Exported from startup, so a counter that was never incremented is there at zero.
metrics! {
    pub static INLINE_COUNTER: InlineCounters = InlineCounters::new("inline_usage_total", "count of inline queries processed by the bot");
    pub static CMD_START_COUNTER: Counter = Counter::new("command_start_usage_total", "count of /start invocations");
    pub static CMD_HELP_COUNTER: Counter = Counter::new("command_help_usage_total", "count of /help invocations");
    pub static CMD_PRIVACY_COUNTER: Counter = Counter::new("command_privacy_usage_total", "count of /privacy invocations");
    pub static CMD_SUPPORT_COUNTER: Counter = Counter::new("command_support_usage_total", "count of /support invocations");
    pub static CMD_VOUCHER_COUNTER: Counter = Counter::new("command_voucher_usage_total", "count of /voucher invocations, its aliases included");
    pub static CMD_RESET_COUNTER: Counter = Counter::new("command_reset_usage_total", "count of /reset invocations");
    pub static CMD_BUY_COUNTER: Counter = Counter::new("command_buy_usage_total", "count of /buy invocations, its aliases included");
    pub static CMD_DONATE_COUNTER: Counter = Counter::new("command_donate_usage_total", "count of /donate invocations");
    pub static BANNED_UPDATES_BLOCKED: Counter = Counter::new("banned_updates_blocked_total", "count of updates rejected because their sender is banned");
    pub static RATE_LIMITED_UPDATES: Counter = Counter::new("rate_limited_updates_total", "count of updates dropped because their sender or their chat went over RATE_LIMIT_USER_REQUESTS or RATE_LIMIT_CHAT_REQUESTS; only the first RATE_LIMIT_WARNINGS of them in a window are answered");
    pub static STALE_COMMANDS: Counter = Counter::new("stale_commands_total", "count of commands dropped without an answer because they reached the bot more than COMMAND_MAX_AGE after they were sent");
    pub static START_SPAM_LIMITED: Counter = Counter::new("start_spam_limited_total", "count of bare /start commands dropped without an answer because their chat went over SPAM_LIMIT_START_REQUESTS in SPAM_LIMIT_START_WINDOW");
    pub static RATE_LIMIT_USER_WINDOWS: ThresholdCurve = ThresholdCurve::new("rate_limit_user_windows_total", "count of windows in which a user's counted requests reached this many. reached=\"1\" is every window with a request in it; the share of it at a higher threshold is the share of active windows that busy. Nothing is counted while RATE_LIMIT_USER_REQUESTS is 0",
        &[1, 2, 3, 5, 8, 10, 15, 20, 25, 30, 50, 100, 200]);
    pub static RATE_LIMIT_CHAT_WINDOWS: ThresholdCurve = ThresholdCurve::new("rate_limit_chat_windows_total", "count of windows in which a chat's counted requests reached this many. reached=\"1\" is every window with a request in it; the share of it at a higher threshold is the share of active windows that busy. Nothing is counted while RATE_LIMIT_CHAT_REQUESTS is 0",
        &[1, 2, 5, 10, 20, 30, 40, 50, 60, 80, 100, 150, 200, 500]);
    pub static CMD_GROW_COUNTER: BothModesCounters = BothModesCounters::new("command_grow_usage_total", "count of /grow invocations");
    pub static CMD_TOP_COUNTER: BothModesCounters = BothModesCounters::new("command_top_usage_total", "count of /top invocations");
    pub static CMD_LOAN_COUNTER: BothModesComplexCommandCounters = BothModesComplexCommandCounters::new("command_loan_usage_total", "count of /loan invocations");
    pub static CMD_DOD_COUNTER: BothModesCounters = BothModesCounters::new("command_dick_of_day_usage_total", "count of /dick_of_day invocations");
    pub static CMD_PVP_COUNTER: BothModesCounters = BothModesCounters::new("command_pvp_usage_total", "count of /pvp invocations");
    pub static PVP_DOUBLE_ATTACKS_BLOCKED: Counter = Counter::new("pvp_double_attacks_blocked_total", "count of answers to a battle offer that were refused because another answer to the same offer was still being resolved. A user tapping twice is the ordinary cause; read it against command_pvp_usage_total{mode=\"inline\"}, which counts the answers that went through");
    pub static PVP_TYPED_BETS: LabeledCounter<Digits> = LabeledCounter::new("pvp_typed_bets_total", "count of bets typed after /pvp or in a posted inline offer, by the digits they are written in",
        "digits", Digits::iter());
    pub static PVP_OFFERS_CALLED_OFF: LabeledCounter<OfferSide> = LabeledCounter::new("pvp_offers_called_off_total", "count of battle offers called off with their second button, by who did it: the initiator withdrew the offer, or the opponent declined it",
        "side", OfferSide::iter());
    pub static FLOOD_WAIT_ANSWERS: LabeledCounter<FloodWaitAnswer> = LabeledCounter::new("flood_wait_answers_total", "count of answers to a button press given in place of an edit Telegram refused with a flood wait: result_alert when an outcome was told in an alert, result_notification when a later press on an unshown battle result was refused again and told it in a notification, result_shown_later when a later press put that result on its message, apology when errors.flood_wait was answered instead of an outcome",
        "answer", FloodWaitAnswer::iter());
    pub static CMD_STATS: BothModesCounters = BothModesCounters::new("command_stats_usage_total", "count of /stats invocations");
    pub static CMD_SHRINKS: Counter = Counter::new("command_shrinks_usage_total", "count of the inline shrinks command invocations");
    pub static CMD_IMPORT: ImportCommandCounters = ImportCommandCounters::new(ImportReasons {
        any_source: reasons![LegacyGroup, AdminsOnly, BotNotAdmin, TooManyMembers],
        without_source: reasons![NotReply],
        with_source: reasons![NothingFound, AmbiguousNames, InvalidLines],
    });
    pub static CMD_GROW_REJECTED: RejectionCounter = RejectionCounter::new("grow",
        reasons![DoneToday, Banned]);
    pub static CMD_TOP_REJECTED: RejectionCounter = RejectionCounter::new("top",
        reasons![FeatureDisabled]);
    pub static CMD_LOAN_REJECTED: RejectionCounter = RejectionCounter::new("loan",
        reasons![FeatureDisabled, Debt, PositiveLength, PayoutRatioChanged, AnotherUser]);
    pub static CMD_DOD_REJECTED: RejectionCounter = RejectionCounter::new("dick_of_day",
        reasons![DoneToday, NoCandidates]);
    pub static CMD_PVP_REJECTED: RejectionCounter = RejectionCounter::new("pvp",
        reasons![MissingArgument, SamePerson, NotEnoughInitiator, NotEnoughAcceptor, AlreadyInProgress, InvalidArgument, NotFound, AnotherUser, Withdrawn]);
    pub static CMD_PROMO_REJECTED: RejectionCounter = RejectionCounter::new("promo",
        reasons![InvalidArgument, NotFound, NotStarted, Expired, Exhausted, NotPlaying, AlreadyActivated, TooOften]);
    pub static CMD_LANGUAGE_REJECTED: RejectionCounter = RejectionCounter::new("language",
        reasons![FeatureDisabled, InvalidArgument, AdminsOnly, AnotherUser, NotRegistered]);
    pub static CMD_TOPICS_REJECTED: RejectionCounter = RejectionCounter::new("topics",
        reasons![NotAForum, AdminsOnly, AnotherUser]);
    pub static CMD_RESET_REJECTED: RejectionCounter = RejectionCounter::new("reset",
        reasons![AdminsOnly]);
    pub static CMD_CLEANUP_REJECTED: RejectionCounter = RejectionCounter::new("cleanup",
        reasons![FeatureDisabled, AdminsOnly, AnotherUser]);
    pub static CMD_MENTIONS_REJECTED: RejectionCounter = RejectionCounter::new("mentions",
        reasons![GroupHint, NotPlaying]);
    pub static CMD_KEEP_REJECTED: RejectionCounter = RejectionCounter::new("keep",
        reasons![FeatureDisabled, NotReply, AnotherUser, NotFound, TooLate]);
    pub static CMD_SUPPORT_REJECTED: RejectionCounter = RejectionCounter::new("support",
        reasons![FeatureDisabled, TooOften]);
    pub static CMD_PROMO: DeepLinkedCommandsCounters = DeepLinkedCommandsCounters::new("command_promo_usage_total", "count of /promo invocations and successes");
    pub static PROMO_ATTEMPTS: LabeledCounter<ActivationOutcome> = LabeledCounter::new("promo_activation_attempts_total", "count of promo code activation attempts typed or followed by a user, by what became of them: success, confirmation (asked to confirm a code that shrinks), invalid_format, or the reason the code was refused",
        "outcome", ActivationOutcome::iter());
    pub static PROMO_ATTEMPT_USERS: ThresholdCurve = ThresholdCurve::new("promo_attempt_users_total", "count of users who reached this many promo code attempts within SPAM_LIMIT_PROMO_WINDOW. reached=\"1\" is everyone who tried; the share of it at a higher threshold is the share who needed that many attempts or more. Nothing is counted while SPAM_LIMIT_PROMO_REQUESTS is 0",
        &[1, 2, 3, 4, 5, 7, 10, 15, 20, 30, 50, 100]);
    pub static USER_SERVICE: UserServiceCounters = UserServiceCounters::new("user_service_get_total", "count of user-service get() resolutions, split by whether they were served from cache or sent over gRPC");
    pub static CMD_LANGUAGE: LanguageCommandCounters = LanguageCommandCounters::new("command_language_usage_total", "count of /language usage, by scope (personal/chat) and state (invoked when the command is used, finished when a language is actually changed)");
    pub static CHAT_LANGUAGE: CacheSourceCounters = CacheSourceCounters::new("chat_language_get_total", "count of chat-wide language resolutions, split by whether they were served from cache or read from the database");
    pub static CMD_TOPICS: ComplexCommandCounters = ComplexCommandCounters::new("command_topics_usage_total", "count of /topics invocations and changes of the setting");
    pub static BROADCAST_LANGUAGE_TALLY: CacheSourceCounters = CacheSourceCounters::new("broadcast_language_tally_get_total", "count of the language tallies the shrink broadcast needed for chats with no language of their own, split by whether they were served from cache or worked out afresh from the chat's players and the user-service");
    pub static CHAT_TOPICS: CacheSourceCounters = CacheSourceCounters::new("chat_topics_get_total", "count of allowed-topics lookups, split by whether they were served from cache or read from the database");
    pub static CMD_CLEANUP: ComplexCommandCounters = ComplexCommandCounters::new("command_cleanup_usage_total", "count of /cleanup invocations and changes of the setting");
    pub static CMD_MENTIONS: ComplexCommandCounters = ComplexCommandCounters::new("command_mentions_usage_total", "count of /mentions invocations and changes of the setting, the button under a shrink summary included");
    pub static CMD_KEEP: ComplexCommandCounters = ComplexCommandCounters::new("command_keep_usage_total", "count of /keep invocations and the messages it kept");
    pub static CHAT_CLEANUP: CacheSourceCounters = CacheSourceCounters::new("chat_cleanup_get_total", "count of per-chat cleanup-setting lookups, split by whether they were served from cache or read from the database");
    pub static CACHE_LOCAL_ENTRIES: Gauge = Gauge::new("cache_local_entries", "number of values the cache is holding in this process, as of the last sweep. Zero when the values are shared through Redis and it is answering; non-zero there too, for as long as cache_fallback_active reports an outage, since that is when a Redis backend starts holding its own values here instead. A number to watch rather than to alert on: keeping the values here is a setting, and the only one a single instance of the bot needs");
    pub static CACHE_FALLBACK_ACTIVE: Gauge = Gauge::new("cache_fallback_active", "1 when the bot was told to share its cached values through Redis and isn't: either it fell back to its own process as it started, or the most recent call to Redis failed. 0 once a call succeeds again. cache_local_entries says whether the values are kept here, this says only whether Redis is presently answering");
    pub static BOT_ADMIN_LOOKUP: CacheLookupCounters = CacheLookupCounters::new("bot_admin_lookup_total", "count of lookups of the bot's right to delete messages in a chat, split by whether the cache knew the answer");
    pub static BROADCAST_LANGUAGE: BroadcastLanguageCounter = BroadcastLanguageCounter::new("broadcast_language_total", "count of proactive broadcasts by where their language came from: chat when the chat has one of its own, tally when the players' own languages decided it, default when neither did and English was used. A tally share of nearly zero means the round trip it costs is buying nothing");
    pub static USER_SERVICE_LANGUAGES_BATCH_SIZE: Histogram = Histogram::new("user_service_languages_batch_size", "how many users one batch language lookup asked about — the size of the chat, as the tally sees it. Kept apart from user_service_get_total, which counts resolutions of a single user and would otherwise mix one user with forty",
        &[0.0, 1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0]);
    pub static TOPIC_RESTRICTED: Counter = Counter::new("topic_restricted_total", "count of updates dropped because they came from a forum topic the chat doesn't let the bot work in");
    pub static USED_LANGUAGE: SpokenLanguageCounter = SpokenLanguageCounter::new("used_language_total", "count of updates by the sender's Telegram (client) language_code, region suffix kept — an anonymous proxy for the languages the audience speaks");
    pub static UPDATE_KIND: UpdateKindCounter = UpdateKindCounter::new("update_kind_total", "count of all updates received from Telegram, by update kind — the total is the bot's real update rate, and the breakdown shows how much of it is traffic no handler acts on");
    pub static SELF_DESTRUCTION: SelfDestructionCounters = SelfDestructionCounters::new("self_destruction_total", "count of the messages the self-destruction feature has finished with, by message group, kind (reply/command/inline) and the state the message ended in. How many rows currently sit in each state is a question for Scheduled_Message_Deletions itself, through Grafana's Postgres datasource");
    pub static SELF_DESTRUCTION_RETRIES: SelfDestructionRetryCounters = SelfDestructionRetryCounters::new("self_destruction_retries_total", "count of the attempts that failed but were worth trying again, by message group and kind. Kept out of self_destruction_total because a message can be retried many times and still end as removed");
    pub static SELF_DESTRUCTION_LEASE_STRETCHED: Gauge = Gauge::new("self_destruction_lease_stretched", "1 when MSG_SELFDESTRUCT_LEASE is too short for a batch of MSG_SELFDESTRUCT_BATCH_SIZE at the pace of MSG_SELFDESTRUCT_REQUESTS_PER_SEC, so the worker leases its batches for longer than configured; 0 otherwise. The settings disagree with each other: raise the lease or the rate, or lower the batch size");
    pub static SELF_DESTRUCTION_PAUSED: Gauge = Gauge::new("self_destruction_paused", "1 while the deletion worker rests because Telegram refused MSG_SELFDESTRUCT_PAUSE_THRESHOLD requests in a minute with a rate limit, 0 otherwise. The messages are still scheduled and are taken away once it is back to 0");
    pub static ANNOUNCEMENT_SHOWN: LabeledCounter<SupportedLanguage> = LabeledCounter::new("announcement_shown_total", "count of announcements shown at the end of the Dick of the Day message, split by the recipient's language",
        "language", SupportedLanguage::ALL);
    pub static CHAT_MIGRATION: LabeledCounter<ChatMigrationOutcome> = LabeledCounter::new("chat_migration_total", "count of group to supergroup migrations the bot witnessed, by outcome: migrated when the chat came across whole, migrated_unanchored when it came across but left its inline half behind, untraceable when it wasn't known by its old id at all, conflict when both ids already had a row of their own",
        "outcome", ChatMigrationOutcome::iter());
    pub static REGULAR_SHRINK: RegularShrinkCounters = RegularShrinkCounters::new();
    pub static REGULAR_SHRINK_BROADCAST_LEASE_STRETCHED: Gauge = Gauge::new("regular_shrink_broadcast_lease_stretched", "1 when REGULAR_SHRINK_BROADCAST_LEASE is too short for a batch of REGULAR_SHRINK_BROADCAST_BATCH_SIZE at the pace of REGULAR_SHRINK_BROADCAST_REQUESTS_PER_SEC, so the worker leases its batches for longer than configured; 0 otherwise. The settings disagree with each other: raise the lease or the rate, or lower the batch size");
    pub static TELEGRAM_REQUEST_ERRORS: TelegramRequestErrorCounters = TelegramRequestErrorCounters::new("telegram_request_errors_total", "count of failed requests to the Telegram Bot API, split by kind (connect/timeout/network/api/rate_limited/too_long/stale_query/not_modified/message_gone/other). A spike of connect/timeout is the DPI-stalling signal; rate_limited means Telegram asked the bot to slow down, so the THROTTLE_* limits are set too high; too_long means a text went over Telegram's 4096 characters");
    pub static TELEGRAM_REQUEST_DURATION: TelegramRequestDuration = TelegramRequestDuration::new("telegram_request_duration_seconds", "how long a request to the Telegram Bot API took, by method and outcome — the failed ones are measured too, so that a timeout (the slowest case there is) is not missing from the histogram");
    pub static DISPATCHER_BACKLOGS: Counter = Counter::new("dispatcher_backlogs_total", "how many times a queue of updates (a chat's messages, a user's button presses in groups, the bot's membership in a chat) grew to a minute of answers at THROTTLE_MESSAGES_PER_MIN_SUPERGROUP. Its rate shows how often it happens, including backlogs that cleared between two scrapes of dispatcher_backlogged_queues");
    pub static DISPATCHER_BACKLOGGED_QUEUES: Gauge = Gauge::new("dispatcher_backlogged_queues", "number of queues of updates that grew to a minute of answers and haven't emptied since. Each one is a chat whose updates wait behind its replies held by the throttle; the log line 'a queue of updates is backlogged' names it");
    pub static TELEGRAM_THROTTLE_QUEUE_FULL: Counter = Counter::new("telegram_throttle_queue_full_total", "how many times requests that their chats' limits allowed were still waiting because THROTTLE_MESSAGES_PER_SEC_OVERALL was used up, which means the bot asks for more than the overall limit allows. Teloxide reports this at most once every 4 seconds, so this counts moments, not requests");
    pub static TELEGRAM_THROTTLE_WAIT: TelegramThrottleWait = TelegramThrottleWait::new("telegram_throttle_wait_seconds", "how long a request waited in the throttle before it was let through to Telegram, by the kind of its chat (private/group/supergroup, or malformed for an id outside every range Telegram assigns)");
    pub static UNEXPECTED_TELEGRAM_IDS: UnexpectedTelegramIds = UnexpectedTelegramIds::new("unexpected_telegram_ids_total", "count of ids that don't have the shape the bot expects, by source: inline_message_id (an id that doesn't decode) or outgoing_chat_id (a request to a chat id outside every range Telegram assigns). Either may mean Telegram changed a format; the logs carry the id itself");
    pub static DB_POOL_CONNECTIONS_OPENED: Counter = Counter::new("db_pool_connections_opened_total", "count of new physical connections opened by the sqlx pool");
    pub static DB_POOL_IDLE_SECONDS: Histogram = Histogram::new("db_pool_connection_idle_seconds", "how long a connection sat idle in the pool before being handed out to a caller",
        &[0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 10.0, 30.0, 60.0, 300.0, 600.0, 1800.0]);
    pub static DB_POOL_ACQUIRE_SECONDS: Histogram = Histogram::new("db_pool_acquire_seconds", "how long a query waited for a connection from the sqlx pool. A wait means the pool was empty; an acquire that ran out DATABASE_ACQUIRE_TIMEOUT failed and is not here",
        &[0.001, 0.005, 0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0]);
    pub static DB_POOL_CONNECTION_AGE_SECONDS: Histogram = Histogram::new("db_pool_connection_age_seconds", "how old a connection was (time since it was first opened) when it was returned to the pool",
        &[1.0, 5.0, 10.0, 30.0, 60.0, 300.0, 600.0, 1800.0, 3600.0]);
}

// Exported once their worker or check first uses them. A heartbeat at zero would read as a worker
// stuck since 1970 and fire its alert wherever the worker is off. A startup check that didn't run
// has no series either, and a panic's location isn't known in advance.
lazy_metrics! {
    pub static PANICS_TOTAL: CounterVec = CounterVec::new("panics_total", "count of panics caught by the process-wide hook installed in observability.rs, by the source location (file:line) that panicked. A hook, rather than catch_unwind at every call site, is what makes this cover every panic in the process, including ones in code that isn't wrapped for it. Any nonzero rate is worth paging on: a panic inside a fire-and-forget background task (the schedulers) kills that task for good with no other signal until its own heartbeat goes stale", &["location"]);
    pub static STARTUP_VERIFICATION_ERROR: StartupVerificationGauge = StartupVerificationGauge::new("startup_verification_error", "1 for each check made at startup that failed, 0 for one that passed, by kind. The feature behind a failed check is off until the next restart, which is the only time the value changes. A check that didn't run, because its feature isn't configured, has no series");
    pub static SELF_DESTRUCTION_PENDING: Gauge = Gauge::new("self_destruction_pending", "number of messages waiting for their self-destruction; a number that only grows means the worker stopped draining the queue");
    pub static SELF_DESTRUCTION_BATCH_SIZE: Histogram = Histogram::new("self_destruction_batch_size", "how many messages one run of the worker took. Read it together with the duration of that run: short batches and long runs mean Telegram is slow, while batches that reach self_destruction_batch_limit mean the queue is full. The two need opposite changes to MSG_SELFDESTRUCT_POLL",
        &[0.0, 1.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0]);
    pub static SELF_DESTRUCTION_BATCH_LIMIT: Gauge = Gauge::new("self_destruction_batch_limit", "the value of MSG_SELFDESTRUCT_BATCH_SIZE, so that a graph can tell a full batch from a small one without knowing the setting");
    pub static SELF_DESTRUCTION_LAST_TICK_TIMESTAMP: Gauge = Gauge::new("self_destruction_last_tick_timestamp_seconds", "when the worker's loop last came back around to ticker.tick(), as a Unix timestamp. Set at the very top of every iteration, before a message is claimed or acted on, so a tick stuck inside one request (or inside claim_due) is visible within a poll interval or two. self_destruction_pending cannot stand in for it: that gauge is published by the queue reporter, a task of its own, so it keeps updating while this worker is dead. Alert when time() minus this passes a few times MSG_SELFDESTRUCT_POLL");
    pub static REGULAR_SHRINK_LAST_RUN_TIMESTAMP: Gauge = Gauge::new("regular_shrink_last_run_timestamp_seconds", "the moment the last logged shrink was scheduled for (its date at REGULAR_SHRINK_TIME, UTC), as a Unix timestamp. Read from the database rather than counted in this process, so it survives a restart: alert when time() minus this passes regular_shrink_period_seconds plus two hours");
    pub static REGULAR_SHRINK_PERIOD: Gauge = Gauge::new("regular_shrink_period_seconds", "the value of REGULAR_SHRINK_PERIOD_DAYS in seconds, so that the alert on regular_shrink_last_run_timestamp_seconds can allow for the days without a run");
    pub static REGULAR_SHRINK_BROADCAST_PENDING: Gauge = Gauge::new("regular_shrink_broadcast_pending", "number of shrink summaries the chats are still owed; a number that only grows means the worker stopped draining the queue");
    pub static REGULAR_SHRINK_BROADCAST_LAST_TICK_TIMESTAMP: Gauge = Gauge::new("regular_shrink_broadcast_last_tick_timestamp_seconds", "when the worker's loop last came back around to ticker.tick(), as a Unix timestamp. Set at the very top of every iteration, before a summary is claimed or sent, so a tick stuck inside one send (or inside claim_due) is visible within a poll interval or two — far sooner than regular_shrink_broadcast_pending crossing the six-hour alert threshold. Alert when time() minus this passes a few times REGULAR_SHRINK_BROADCAST_POLL");
    pub static REGULAR_SHRINK_BROADCAST_BATCH_SIZE: Histogram = Histogram::new("regular_shrink_broadcast_batch_size", "how many summaries one run of the worker took. Read it together with the duration of that run: short batches and long runs mean Telegram is slow, while batches that reach regular_shrink_broadcast_batch_limit mean the queue is full",
        &[0.0, 1.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0]);
    pub static REGULAR_SHRINK_BROADCAST_BATCH_LIMIT: Gauge = Gauge::new("regular_shrink_broadcast_batch_limit", "the value of REGULAR_SHRINK_BROADCAST_BATCH_SIZE, so that a graph can tell a full batch from a small one without knowing the setting");
}

// Each registers itself when its task is spawned, so `/metrics` lists only the tasks this process
// runs.
lazy_metrics! {
    pub static TASK_WEBHOOK_SERVER: TaskMonitor = task_monitor("webhook_http_server");
    pub static TASK_POLLING_DISPATCHER: TaskMonitor = task_monitor("polling_dispatcher");
    pub static TASK_METRICS_SERVER: TaskMonitor = task_monitor("metrics_http_server");
    pub static TASK_REGULAR_SHRINK: TaskMonitor = task_monitor("regular_shrink");
    pub static TASK_REGULAR_SHRINK_BROADCAST: TaskMonitor = task_monitor("regular_shrink_broadcast");
    pub static TASK_REGULAR_SHRINK_BROADCAST_CLEANING: TaskMonitor = task_monitor("regular_shrink_broadcast_cleaning");
    pub static TASK_SELF_DESTRUCTION: TaskMonitor = task_monitor("self_destruction");
    pub static TASK_SELF_DESTRUCTION_CLEANING: TaskMonitor = task_monitor("self_destruction_cleaning");
    pub static TASK_CACHE_SWEEPER: TaskMonitor = task_monitor("cache_sweeper");
    pub static TASK_CACHE_REDIS_HEALTH_CHECK: TaskMonitor = task_monitor("cache_redis_health_check");
    pub static TASK_BAN_LIST_LISTENER: TaskMonitor = task_monitor("ban_list_listener");
}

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
