//! The list of users who are not allowed to play.
//!
//! A ban is written straight into the database by the owner (see the `erase_user`, `ban_user` and
//! `unban_user` functions in the migrations), and the check runs on every update, so the whole
//! list — a handful of rows at most — is kept in memory rather than asked for each time.
//!
//! The database says when it changes: a trigger on `Users` notifies the `bans` channel, and
//! [`BanList::spawn_listen_task`] reloads on it. The timer stays behind that as the backstop, for
//! the moments a listener is reconnecting and hears nothing.

#[cfg(test)]
#[path = "tests/bans.rs"]
mod tests;

use rustc_hash::FxHashMap;
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;
use chrono::{DateTime, Utc};
use sqlx::postgres::PgListener;
use sqlx::{Pool, Postgres};
use crate::domain::primitives::UserId;
use crate::errors::flat::flat;
use crate::metrics;
use crate::repo::Users;

/// The channel the trigger of migration 40 announces a changed ban on.
const CHANNEL: &str = "bans";

/// How long to wait before listening again after the connection was lost. The timer keeps the list
/// fresh meanwhile, so there is nothing to be gained by hurrying.
const RECONNECT_DELAY: Duration = Duration::from_mins(1);

type Bans = FxHashMap<UserId, DateTime<Utc>>;

#[derive(Clone)]
pub struct BanList {
    users: Users,
    bans: Arc<RwLock<Bans>>,
}

impl BanList {
    pub async fn load(users: Users) -> Self {
        let list = Self { users, bans: Arc::new(RwLock::new(Bans::default())) };
        list.refresh().await;
        list
    }

    pub fn banned_until(&self, uid: UserId) -> Option<DateTime<Utc>> {
        self.read()
            .get(&uid)
            .copied()
            .filter(|until| *until > Utc::now())
    }

    /// Reads the list from the database. A failure keeps the previous list
    pub async fn refresh(&self) {
        let banned = match self.users.get_banned().await {
            Ok(banned) => banned,
            Err(e) => {
                tracing::warn!(error = flat!(e), "couldn't refresh the ban list, keeping the previous one");
                return
            }
        };

        let count = banned.len();
        let bans = banned.into_iter()
            .map(|user| (user.uid, user.banned_until))
            .collect();
        *self.write() = bans;

        tracing::info!(count, "the ban list has been refreshed")
    }

    /// Re-reads the list whenever the database says a user's ban status has changed, which is what
    /// makes one apply at once — on every instance, and without anyone typing a command.
    pub fn spawn_listen_task(&self, pool: Pool<Postgres>) {
        let list = self.clone();
        tokio::spawn(metrics::TASK_BAN_LIST_LISTENER.instrument(async move {
            loop {
                match subscribe(&pool).await {
                    Ok(listener) => consume(&list, listener).await,
                    Err(e) => tracing::error!(error = flat!(e), "couldn't listen for changes to the ban list"),
                }
                tokio::time::sleep(RECONNECT_DELAY).await;
            }
        }));
    }

    /// Re-reads the list every `interval`. The backstop behind [`Self::spawn_listen_task`]: a
    /// notification sent while the listener was reconnecting is heard by nobody. The owner can also
    /// apply a ban at once by sending SIGHUP — see [`crate::reload::spawn_reload_on_sighup`].
    pub fn spawn_refresh_task(&self, interval: Duration) {
        let list = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.tick().await;  // the first tick fires immediately, and the list is already loaded
            loop {
                ticker.tick().await;
                list.refresh().await;
            }
        });
    }

    fn read(&self) -> RwLockReadGuard<'_, Bans> {
        self.bans.read().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, Bans> {
        self.bans.write().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Takes a connection and subscribes on it.
async fn subscribe(pool: &Pool<Postgres>) -> sqlx::Result<PgListener> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener.listen(CHANNEL).await?;
    tracing::info!(channel = CHANNEL, "listening for changes to the ban list");
    Ok(listener)
}

/// Refreshes the list on every notification, until the connection is lost.
async fn consume(list: &BanList, mut listener: PgListener) {
    loop {
        match listener.recv().await {
            Ok(notification) => {
                tracing::info!(uid = notification.payload(), "a user's ban status has changed");
                list.refresh().await;
            }
            Err(e) => return tracing::error!(error = flat!(e), "the ban listener has stopped"),
        }
    }
}
