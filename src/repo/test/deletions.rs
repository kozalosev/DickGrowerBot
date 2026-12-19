use std::time::Duration;
use domain_types::traits::SaturatingInto;
use chrono::Utc;
use sqlx::{Pool, Postgres};
use crate::config::{MessageGroup, MAX_DELAY};
use crate::domain::primitives::{LanguageCode, Limit};
use crate::domain::primitives::chat::InlineMessageId;
use crate::repo::{DeletionState, DeletionTarget, MessageKind, NewDeletion, ScheduledDeletions, Unanswered};
use crate::repo::test::{chat_message, far_future, fresh_db};

/// What the table says became of each message. The repository no longer counts this — the queue's
/// history is read by a dashboard panel, not by a gauge — so the tests read it the same way.
async fn finished_states(db: &Pool<Postgres>) -> Vec<(String, i64)> {
    sqlx::query!(r#"SELECT state::text AS "state!", count(*) AS "count!" FROM Scheduled_Message_Deletions
            WHERE finished_at IS NOT NULL GROUP BY state ORDER BY 1"#)
        .fetch_all(db).await.expect("couldn't count the finished deletions")
        .into_iter().map(|row| (row.state, row.count)).collect()
}

fn due(target: DeletionTarget, kind: MessageKind) -> NewDeletion {
    NewDeletion {
        target,
        kind,
        group: MessageGroup::Notice,
        lang_code: LanguageCode::new("en".to_owned()),
        fire_after: Utc::now() - Duration::from_secs(1),
    }
}

#[tokio::test]
async fn only_the_due_messages_are_claimed() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);

    let later = NewDeletion { fire_after: Utc::now() + Duration::from_mins(10), ..due(chat_message(2), MessageKind::Reply) };
    repo.schedule(&[due(chat_message(1), MessageKind::Reply), later])
        .await.expect("couldn't schedule the deletions");

    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].target, chat_message(1));
    assert_eq!(claimed[0].kind, MessageKind::Reply);
    assert_eq!(claimed[0].state, DeletionState::Created);

    let pending = repo.count_pending().await.expect("couldn't count the pending deletions");
    assert_eq!(pending, 2);
}

/// The whole point of the lease: a message being worked on is invisible to everyone else, and
/// nothing here holds a lock long enough to do that on its own.
#[tokio::test]
async fn a_claimed_message_is_not_claimed_again() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");

    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert_eq!(claimed.len(), 1);
    let claimed_again = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert!(claimed_again.is_empty());
}

/// A worker that dies mid-batch must not take its messages down with it.
#[tokio::test]
async fn a_message_of_an_expired_lease_comes_back() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");

    let expired = Utc::now() - Duration::from_secs(1);
    let claimed = repo.claim_due(Limit::new(10), expired).await.expect("couldn't claim the deletions");
    assert_eq!(claimed.len(), 1);
    let claimed_again = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert_eq!(claimed_again.len(), 1);
    assert_eq!(claimed_again[0].id, claimed[0].id);
}

#[tokio::test]
async fn an_inline_message_survives_the_round_trip() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    let target = DeletionTarget::InlineMessage(InlineMessageId::new("AgAAAOEcAABzXwsRJ0Cs2A".to_owned()));

    repo.schedule(&[due(target.clone(), MessageKind::Inline)])
        .await.expect("couldn't schedule the deletion");

    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].target, target);
    assert_eq!(claimed[0].kind, MessageKind::Inline);
}

#[tokio::test]
async fn the_same_message_is_scheduled_once() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);

    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion again");

    let pending = repo.count_pending().await.expect("couldn't count the pending deletions");
    assert_eq!(pending, 1);
}

#[tokio::test]
async fn a_warned_message_comes_back_at_the_end_of_the_grace_period() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");
    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");

    repo.mark_warned(claimed[0].id, Utc::now() + Duration::from_mins(10))
        .await.expect("couldn't mark the deletion as warned");
    let claimed_again = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert!(claimed_again.is_empty());

    repo.mark_warned(claimed[0].id, Utc::now() - Duration::from_secs(1))
        .await.expect("couldn't mark the deletion as warned");
    let claimed_again = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert_eq!(claimed_again.len(), 1);
    assert_eq!(claimed_again[0].state, DeletionState::Warned);
}

#[tokio::test]
async fn a_postponed_message_counts_its_attempts() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");
    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");

    let attempts = repo.postpone(claimed[0].id, Utc::now() - Duration::from_secs(1))
        .await.expect("couldn't postpone the deletion");
    assert_eq!(attempts, 1);
    let attempts = repo.postpone(claimed[0].id, Utc::now() - Duration::from_secs(1))
        .await.expect("couldn't postpone the deletion again");
    assert_eq!(attempts, 2);

    // The count the back-off is computed from has to survive the round trip, or every attempt
    // would rest as long as the first.
    let claimed_again = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert_eq!(claimed_again.len(), 1);
    assert_eq!(claimed_again[0].attempts, 2);
}

#[tokio::test]
async fn a_deferred_message_keeps_its_attempts() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");
    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");

    repo.defer(claimed[0].id, Utc::now() - Duration::from_secs(1), Unanswered::Unreached)
        .await.expect("couldn't defer the deletion");

    let claimed_again = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert_eq!(claimed_again.len(), 1);
    assert_eq!(claimed_again[0].attempts, 0);
    assert!(!claimed_again[0].timed_out);
}

/// A flood wait says nothing about the message: no attempt is spent, and an earlier timeout is
/// still remembered.
#[tokio::test]
async fn a_rate_limited_message_keeps_its_attempts_and_its_timeout() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");
    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    let id = claimed[0].id;

    repo.defer(id, Utc::now() - Duration::from_secs(1), Unanswered::TimedOut)
        .await.expect("couldn't defer the deletion");
    repo.defer(id, Utc::now() - Duration::from_secs(1), Unanswered::RateLimited)
        .await.expect("couldn't defer the deletion again");

    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].attempts, 0);
    assert!(claimed[0].timed_out);
}

/// A timeout is remembered across a failed connection after it, since the timed-out request may
/// still have been carried out, and forgotten once the message is warned.
#[tokio::test]
async fn a_timeout_is_remembered_until_the_warning() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");
    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    let id = claimed[0].id;

    repo.defer(id, Utc::now() - Duration::from_secs(1), Unanswered::TimedOut)
        .await.expect("couldn't defer the deletion");
    repo.defer(id, Utc::now() - Duration::from_secs(1), Unanswered::Unreached)
        .await.expect("couldn't defer the deletion again");
    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert!(claimed[0].timed_out);

    repo.mark_warned(id, Utc::now() - Duration::from_secs(1))
        .await.expect("couldn't mark the deletion as warned");
    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert!(!claimed[0].timed_out);
}

/// A finished row stays in the table as the account of what happened, but is out of the
/// worker's way and out of the gauge that says how much work is left.
#[tokio::test]
async fn a_finished_message_is_kept_but_never_claimed() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db.clone());
    repo.schedule(&[due(chat_message(1), MessageKind::Reply), due(chat_message(2), MessageKind::Command)])
        .await.expect("couldn't schedule the deletions");
    let claimed = repo.claim_due(Limit::new(10), Utc::now() - Duration::from_secs(1))
        .await.expect("couldn't claim the deletions");
    assert_eq!(claimed.len(), 2);

    repo.finish(claimed[0].id, DeletionState::Removed).await.expect("couldn't finish the deletion");
    repo.finish(claimed[1].id, DeletionState::Failed).await.expect("couldn't fail the deletion");

    let claimed_again = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert!(claimed_again.is_empty());
    let pending = repo.count_pending().await.expect("couldn't count the pending deletions");
    assert_eq!(pending, 0);

    assert_eq!(finished_states(&db).await,
        vec![("failed".to_owned(), 1), ("removed".to_owned(), 1)]);
}

/// Every terminal state has to survive the trip to the database and back, or a row would end up
/// counted under the wrong ending — the two-word one especially, as it is the only place the
/// snake_case spelling of the enum matters.
#[tokio::test]
async fn every_terminal_state_survives_the_round_trip() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db.clone());
    let messages: Vec<_> = (1..=DeletionState::TERMINAL.len())
        .map(|i| due(chat_message(i.saturating_into()), MessageKind::Reply))
        .collect();
    repo.schedule(&messages).await.expect("couldn't schedule the deletions");
    let claimed = repo.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletions");

    for (deletion, state) in claimed.iter().zip(DeletionState::TERMINAL) {
        repo.finish(deletion.id, state).await.expect("couldn't finish the deletion");
    }

    let finished = finished_states(&db).await;
    for state in DeletionState::TERMINAL {
        assert!(finished.contains(&(state.to_string(), 1)), "{state} is missing from {finished:?}");
    }
}

#[tokio::test]
async fn only_the_finished_rows_are_cleaned_up() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    repo.schedule(&[due(chat_message(1), MessageKind::Reply), due(chat_message(2), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletions");
    let claimed = repo.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletions");
    repo.finish(claimed[0].id, DeletionState::Failed)
        .await.expect("couldn't fail the deletion");

    // Nothing has been finished for long enough yet.
    let removed = repo.delete_finished(Utc::now() - Duration::from_mins(10))
        .await.expect("couldn't clean the deletions up");
    assert_eq!(removed, 0);

    let removed = repo.delete_finished(Utc::now() + Duration::from_mins(10))
        .await.expect("couldn't clean the deletions up");
    assert_eq!(removed, 1);
    let pending = repo.count_pending()
        .await.expect("couldn't count the pending deletions");
    assert_eq!(pending, 1);
}

/// A row addressing no message can only be made by hand, around the CHECK constraint that
/// forbids it. It must not be handed to the worker as some empty id it would then spend three
/// attempts on — and it must not keep coming back with every tick either.
#[tokio::test]
async fn a_row_that_addresses_no_message_is_given_up_on() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db.clone());
    sqlx::query!("ALTER TABLE Scheduled_Message_Deletions DROP CONSTRAINT scheduled_message_deletions_check")
        .execute(&db).await.expect("couldn't drop the check constraint");
    sqlx::query!("INSERT INTO Scheduled_Message_Deletions (message_kind, message_group, lang_code, fire_after)
            VALUES ('reply', 'notice', 'en', current_timestamp - interval '1 minute')")
        .execute(&db).await.expect("couldn't insert the malformed row");

    let claimed = repo.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletions");
    assert!(claimed.is_empty());

    assert_eq!(finished_states(&db).await, vec![("failed".to_owned(), 1)]);
    let claimed_again = repo.claim_due(Limit::new(10), Utc::now())
        .await.expect("couldn't claim the deletions");
    assert!(claimed_again.is_empty());
}

/// A removed message is history like any other ending, so its row waits for the cleaning
/// process rather than disappearing with it.
#[tokio::test]
async fn a_removed_message_stays_until_it_is_cleaned_up() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db.clone());
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");
    let claimed = repo.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletions");

    repo.finish(claimed[0].id, DeletionState::Removed)
        .await.expect("couldn't finish the deletion");

    let pending = repo.count_pending().await.expect("couldn't count the pending deletions");
    assert_eq!(pending, 0);
    assert_eq!(finished_states(&db).await, vec![("removed".to_owned(), 1)]);

    let removed = repo.delete_finished(Utc::now() + Duration::from_mins(10))
        .await.expect("couldn't clean the deletions up");
    assert_eq!(removed, 1);
}

/// Only the chat messages past Telegram's limit are expired, counted by group and kind; an inline
/// message has no such limit, and a fresh one is left for the worker.
#[tokio::test]
async fn only_the_stale_chat_messages_are_expired() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db.clone());
    let inline = DeletionTarget::InlineMessage(InlineMessageId::new("AgAAAOEcAABzXwsRJ0Cs2A".to_owned()));
    repo.schedule(&[
        due(chat_message(1), MessageKind::Reply),
        due(chat_message(2), MessageKind::Command),
        due(chat_message(3), MessageKind::Command),
        due(inline, MessageKind::Inline),
    ]).await.expect("couldn't schedule the deletions");
    sqlx::query!("UPDATE Scheduled_Message_Deletions SET created_at = current_timestamp - interval '49 hours'")
        .execute(&db).await.expect("couldn't age the deletions");
    repo.schedule(&[due(chat_message(4), MessageKind::Reply)])
        .await.expect("couldn't schedule the fresh deletion");

    let expired = repo.expire_stale(Utc::now() - Duration::from_hours(48), Limit::new(10))
        .await.expect("couldn't expire the stale deletions");
    let mut counts: Vec<_> = expired.iter()
        .map(|batch| (batch.group, batch.kind.to_string(), batch.count.value()))
        .collect();
    counts.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(counts, vec![
        (MessageGroup::Notice, "command".to_owned(), 2),
        (MessageGroup::Notice, "reply".to_owned(), 1),
    ]);

    let claimed = repo.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletions");
    assert_eq!(claimed.len(), 2, "the inline message and the fresh one are left: {claimed:?}");
    assert_eq!(finished_states(&db).await, vec![("expired".to_owned(), 3)]);
}

#[tokio::test]
async fn a_cancelled_message_is_kept() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    let inline = DeletionTarget::InlineMessage(InlineMessageId::new("AgAAAOEcAABzXwsRJ0Cs2A".to_owned()));
    repo.schedule(&[due(chat_message(1), MessageKind::Reply), due(inline.clone(), MessageKind::Inline)])
        .await.expect("couldn't schedule the deletions");

    repo.cancel(&chat_message(1)).await.expect("couldn't cancel the deletion");
    repo.cancel(&inline).await.expect("couldn't cancel the deletion");

    let pending = repo.count_pending().await.expect("couldn't count the pending deletions");
    assert_eq!(pending, 0);
}

/// A page turned is somebody reading: the deletion moves away.
#[tokio::test]
async fn an_extended_message_goes_later() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    let inline = DeletionTarget::InlineMessage(InlineMessageId::new("AgAAAOEcAABzXwsRJ0Cs2A".to_owned()));
    repo.schedule(&[due(chat_message(1), MessageKind::Reply), due(inline.clone(), MessageKind::Inline)])
        .await.expect("couldn't schedule the deletions");

    let later = Utc::now() + Duration::from_mins(10);
    for target in [chat_message(1), inline] {
        let state = repo.extend(&target, later, MAX_DELAY)
            .await.expect("couldn't extend the deletion");
        assert_eq!(state, Some(DeletionState::Created));
    }

    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert!(claimed.is_empty(), "nothing is due before the new moment: {claimed:?}");
}

/// A warned message is on its way out, and says so.
#[tokio::test]
async fn a_warned_message_is_not_extended() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");
    let claimed = repo.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletion");
    repo.mark_warned(claimed[0].id, Utc::now() - Duration::from_secs(1))
        .await.expect("couldn't mark the deletion as warned");

    let state = repo.extend(&chat_message(1), Utc::now() + Duration::from_mins(10), MAX_DELAY)
        .await.expect("couldn't extend the deletion");
    assert_eq!(state, Some(DeletionState::Warned));

    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert_eq!(claimed.len(), 1, "the grace period still ends when it did");
}

/// `extend` never moves a deletion earlier: a lease or a longer delay already stored is kept.
#[tokio::test]
async fn an_extension_never_brings_the_deletion_forward() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");
    repo.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletion");

    repo.extend(&chat_message(1), Utc::now() - Duration::from_secs(1), MAX_DELAY)
        .await.expect("couldn't extend the deletion");

    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert!(claimed.is_empty(), "the lease still holds: {claimed:?}");
}

/// However long the paging goes on, the message goes while Telegram still lets the bot delete it.
#[tokio::test]
async fn an_extension_stops_at_47_hours() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db.clone());
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");
    sqlx::query!("UPDATE Scheduled_Message_Deletions SET created_at = current_timestamp - interval '47 hours'")
        .execute(&db).await.expect("couldn't age the deletion");

    repo.extend(&chat_message(1), Utc::now() + Duration::from_hours(1), MAX_DELAY)
        .await.expect("couldn't extend the deletion");

    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert_eq!(claimed.len(), 1, "the cap is already behind");
}

#[tokio::test]
async fn a_finished_message_is_not_extended() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db.clone());
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");
    let claimed = repo.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletion");
    repo.finish(claimed[0].id, DeletionState::Removed)
        .await.expect("couldn't finish the deletion");

    let state = repo.extend(&chat_message(1), Utc::now() + Duration::from_mins(10), MAX_DELAY)
        .await.expect("couldn't extend the deletion");
    assert_eq!(state, None);
    let state = repo.extend(&chat_message(2), Utc::now() + Duration::from_mins(10), MAX_DELAY)
        .await.expect("couldn't extend the deletion");
    assert_eq!(state, None, "a message never scheduled has nothing to extend");
    assert_eq!(finished_states(&db).await, vec![("removed".to_owned(), 1)]);
}
