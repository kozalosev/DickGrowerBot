mod users;
mod dicks;
mod chats;
mod import;
mod promo;
mod loans;
mod pvpstats;
mod stats;
mod shrinks;
mod announcements;
mod bans;
mod broadcasts;
mod deletions;
mod perks;
mod mentions;
mod unshown_battles;
mod fixtures;

use std::str::FromStr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::sync::OnceCell;
use reqwest::Url;
use sqlx::{Pool, Postgres};
use sqlx::postgres::PgPoolOptions;
use sqlx::AssertSqlSafe;
use crate::config::DatabaseConfig;
use crate::repo;
use crate::test_containers::{self, SharedContainer};

pub use fixtures::*;

const POSTGRES_USER: &str = "test";
const POSTGRES_PASSWORD: &str = "test_pw";
const POSTGRES_DB: &str = "test_db";
/// Migrated once per run and then copied for each test — see [`SharedPostgres::start`].
const TEMPLATE_DB: &str = "test_template";
/// Prefix of the per-test databases, so they can be told apart from the two above and dropped.
const TEST_DB_PREFIX: &str = "test_run";
const POSTGRES_PORT: u16 = 5432;

static CONTAINER: SharedContainer = SharedContainer::new(
        "postgres", "postgres", "latest", POSTGRES_PORT,
        // Postgres prints this while setting itself up and again when it is really up.
        &["PostgreSQL init process complete; ready for start up.",
          "PostgreSQL init process complete; ready for start up."])
    .with_settle_millis(300)
    // A throwaway database needs no durability, and Docker Desktop makes every flush to disk slow.
    .with_cmd(&["postgres", "-c", "fsync=off", "-c", "synchronous_commit=off", "-c", "full_page_writes=off"])
    .with_env(&[("POSTGRES_USER", POSTGRES_USER),
                ("POSTGRES_PASSWORD", POSTGRES_PASSWORD),
                ("POSTGRES_DB", POSTGRES_DB)]);

static POSTGRES: OnceCell<SharedPostgres> = OnceCell::const_new();

/// A migrated database of this test's own, inside the container shared by the whole binary.
///
/// The pool is built on the caller's runtime, so it dies with the test that made it; everything
/// shared stays on [`RUNTIME`].
pub async fn fresh_db() -> Pool<Postgres> {
    let url = test_containers::spawn(
        async { POSTGRES.get_or_init(SharedPostgres::start).await.create_database().await })
        .await
        .expect("the shared Postgres task failed");
    connect(url).await
}

/// One Postgres for the whole binary, reused across runs, with a database per test.
struct SharedPostgres {
    port: u16,
    pool: Pool<Postgres>,
    /// Distinguishes this run's databases from those of an earlier one in the reused container.
    run: u32,
    databases_created: AtomicU32,
}

impl SharedPostgres {
    async fn start() -> Self {
        let port = CONTAINER.port().await;
        let pool = PgPoolOptions::new()
            // Every test asks for its database through this one pool, and they all start at once,
            // so a single connection would make them queue up until one times out.
            .max_connections(10)
            .acquire_timeout(Duration::from_mins(1))
            .connect(db_url(port, POSTGRES_DB).as_str())
            .await.expect("couldn't connect to the maintenance database");

        drop_databases_of_earlier_runs(&pool).await;

        // The migrations run once, here — and are rebuilt every run, since they may have changed
        // since the reused container last saw them. Every test's database is then a copy of this
        // template, which is far cheaper than replaying every migration for every test.
        for stmt in [format!("DROP DATABASE IF EXISTS {TEMPLATE_DB} WITH (FORCE)"),
                     format!("CREATE DATABASE {TEMPLATE_DB}")] {
            sqlx::query(AssertSqlSafe(stmt.clone()))
                .execute(&pool)
                .await.unwrap_or_else(|e| panic!("couldn't run `{stmt}`: {e}"));
        }
        let template = repo::establish_database_connection(&test_config(db_url(port, TEMPLATE_DB)))
            .await.expect("couldn't migrate the template database");
        // `CREATE DATABASE ... TEMPLATE` refuses to run while anyone is connected to the template.
        template.close().await;

        Self { port, pool, run: std::process::id(), databases_created: AtomicU32::new(0) }
    }

    async fn create_database(&self) -> Url {
        let n = self.databases_created.fetch_add(1, Ordering::Relaxed);
        let name = format!("{TEST_DB_PREFIX}{}_{n}", self.run);

        sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {name} TEMPLATE {TEMPLATE_DB}")))
            .execute(&self.pool)
            .await.unwrap_or_else(|e| panic!("couldn't create the database {name}: {e}"));

        db_url(self.port, &name)
    }
}

/// The container survives the run, so the databases of previous runs are still in it. This assumes
/// one test binary at a time, which is how `cargo test` runs them.
async fn drop_databases_of_earlier_runs(pool: &Pool<Postgres>) {
    let leftovers: Vec<String> = sqlx::query_scalar(
        "SELECT datname FROM pg_database WHERE datname LIKE $1")
        .bind(format!("{TEST_DB_PREFIX}%"))
        .fetch_all(pool)
        .await.expect("couldn't list the leftover databases");

    for name in leftovers {
        sqlx::query(AssertSqlSafe(format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)")))
            .execute(pool)
            .await.unwrap_or_else(|e| panic!("couldn't drop the leftover database {name}: {e}"));
    }
}

fn db_url(port: u16, database: &str) -> Url {
    Url::from_str(&format!("postgres://{POSTGRES_USER}:{POSTGRES_PASSWORD}@localhost:{port}/{database}"))
        .expect("invalid database URL")
}

/// A copy of the template is migrated already, so a test only connects to it.
async fn connect(url: Url) -> Pool<Postgres> {
    repo::connect(&test_config(url))
        .await.expect("couldn't establish a database connection")
}

fn test_config(url: Url) -> DatabaseConfig {
    // A test of a race holds a transaction open, has a statement blocked on it and polls the
    // database meanwhile, so the cap leaves room for that and one more. A pool opens only the
    // connections it is asked for, so the cap costs the other tests nothing; it matters only
    // because every test in the binary holds a pool of its own at the same time.
    // A generous wait for a connection, unlike production's: the whole suite connects to the one
    // Postgres at the same moment, while the other containers are still starting, and a connection
    // that takes seconds then is load, not a failure.
    DatabaseConfig {
        url,
        max_connections: 4,
        min_connections: 1,
        acquire_timeout: Duration::from_mins(1),
    }
}
