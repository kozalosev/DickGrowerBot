//! Where a half-finished `/promo` or `/support` waits for its next message.
//!
//! This is teloxide's [`Storage`] over our own store, rather than its `RedisStorage`, for four
//! reasons: that one is built on a second Redis client with a connection pool of its own, it keys
//! by the bare chat id, it sets no lifetime at all — so an abandoned dialogue would be kept for
//! ever — and it could not fall back to this process when there is no server to talk to.
//!
//! A dialogue is not a cache: a miss doesn't cost work, it loses a conversation. So the store is
//! asked for one that can't be disabled, and the only thing an operator's choice changes is whether
//! the state survives a restart.
//!
//! Only a private chat can hold one. In a group, the updates that would advance a dialogue aren't
//! handled in the order they came, so its state is refused rather than left to race.

#[cfg(test)]
#[path = "tests/dialogue.rs"]
mod tests;

use std::marker::PhantomData;
use std::sync::Arc;
use std::time::Duration;
use futures::future::BoxFuture;
use serde::Serialize;
use serde::de::DeserializeOwned;
use teloxide::dispatching::dialogue::Storage;
use teloxide::types::ChatId;
use crate::cache::{Cache, CacheKey};

/// Keyed by the chat the dialogue is held in, and by the command it belongs to: a user may be
/// halfway through one command while starting another.
#[derive(derive_more::Display)]
#[display("dialogue:{name}:{}", chat_id.0)]
struct DialogueKey {
    name: &'static str,
    chat_id: ChatId,
}

impl CacheKey for DialogueKey {}

/// The dialogue states of one command, kept apart from every other command's by `name`.
pub struct CachedDialogueStorage<D> {
    cache: Cache,
    name: &'static str,
    ttl: Duration,
    /// `fn() -> D` rather than `D`, so that what the storage holds says nothing about whether the
    /// storage itself may be shared between threads.
    dialogue: PhantomData<fn() -> D>,
}

impl<D> CachedDialogueStorage<D> {
    pub fn new(cache: &Cache, name: &'static str, ttl: Duration) -> Arc<Self> {
        Arc::new(Self { cache: cache.or_local(), name, ttl, dialogue: PhantomData })
    }

    fn key(&self, chat_id: ChatId) -> DialogueKey {
        DialogueKey { name: self.name, chat_id }
    }
}

impl<D> Storage<D> for CachedDialogueStorage<D>
where D: Default + PartialEq + Send + Serialize + DeserializeOwned + 'static
{
    type Error = DialogueStorageError;

    /// Ends the dialogue, and says nothing when there was none: a conversation that never started
    /// is already over, and `Dialogue::exit` is called on both.
    fn remove_dialogue(self: Arc<Self>, chat_id: ChatId) -> BoxFuture<'static, Result<(), Self::Error>> {
        Box::pin(async move {
            self.cache.remove(self.key(chat_id)).await;
            Ok(())
        })
    }

    /// Writes the state and starts its lifetime again, so a dialogue is only forgotten after the
    /// user has stopped answering.
    ///
    /// **The starting state is stored by forgetting it**, because absent and default mean the same
    /// thing to a reader — `Dialogue::get_or_default` turns one into the other. Without that, every
    /// message in every chat writes a key: `enter_dialogue` calls `get_or_default`, which *writes*
    /// the default when it finds nothing, and one of the two branches it sits behind matches every
    /// message there is.
    fn update_dialogue(
        self: Arc<Self>,
        chat_id: ChatId,
        dialogue: D,
    ) -> BoxFuture<'static, Result<(), Self::Error>> {
        Box::pin(async move {
            if dialogue == D::default() {
                self.cache.remove(self.key(chat_id)).await;
                return Ok(())
            }
            if !chat_id.is_user() {
                return Err(DialogueStorageError::NotPrivate)
            }
            let bytes = serde_json::to_vec(&dialogue)?;
            self.cache.set_bytes(self.key(chat_id), bytes, self.ttl).await;
            Ok(())
        })
    }

    fn get_dialogue(self: Arc<Self>, chat_id: ChatId) -> BoxFuture<'static, Result<Option<D>, Self::Error>> {
        Box::pin(async move {
            self.cache.get_bytes(self.key(chat_id)).await
                .map(|bytes| serde_json::from_slice(&bytes))
                .transpose()
                .map_err(Into::into)
        })
    }
}

/// Reaching the store never fails — it swallows what goes wrong there and answers "nothing known",
/// which for a dialogue reads as one that hasn't started.
#[derive(Debug, derive_more::Display, derive_more::Error, derive_more::From)]
pub enum DialogueStorageError {
    #[display("couldn't read or write the dialogue: {_0}")]
    Serde(serde_json::Error),
    #[display("a dialogue can only be held in a private chat")]
    #[from(skip)]
    NotPrivate,
}
