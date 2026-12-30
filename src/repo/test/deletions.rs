use std::time::{Duration, Instant};
use domain_types::traits::SaturatingInto;
use chrono::Utc;
use sqlx::{Pool, Postgres};
use crate::config::{MessageGroup, MAX_DELAY};
use crate::domain::primitives::{LanguageCode, Limit};
use crate::domain::primitives::chat::{InlineMessageId, TelegramChatId, TelegramMessageId};
use crate::repo::{DeletionState, DeletionTarget, Keeping, MessageKind, NewDeletion, ScheduledDeletions, Unanswered};
use crate::repo::test::{chat_message, far_future, fresh_db, CHAT_ID};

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
        lang_code: LanguageCode::default(),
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
/// nothing here holds a lock long enough to do that on its own. A worker that dies mid-batch must
/// not take its messages down with it, though, so an expired lease gives the message back.
#[tokio::test]
async fn a_claimed_message_is_hidden_until_its_lease_expires() {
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

    let claimed_under_the_lease = repo.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletions");
    assert!(claimed_under_the_lease.is_empty());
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
async fn a_postponed_message_spends_an_attempt_and_a_deferred_one_does_not() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db);
    repo.schedule(&[due(chat_message(1), MessageKind::Reply), due(chat_message(2), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletions");
    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    let (postponed, deferred) = (claimed[0].id, claimed[1].id);

    let attempts = repo.postpone(postponed, Utc::now() - Duration::from_secs(1))
        .await.expect("couldn't postpone the deletion");
    assert_eq!(attempts, 1);
    let attempts = repo.postpone(postponed, Utc::now() - Duration::from_secs(1))
        .await.expect("couldn't postpone the deletion again");
    assert_eq!(attempts, 2);
    repo.defer(deferred, Utc::now() - Duration::from_secs(1), Unanswered::Unreached)
        .await.expect("couldn't defer the deletion");

    // The count the back-off is computed from has to survive the round trip, or every attempt
    // would rest as long as the first.
    let claimed_again = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    let state_of = |id| claimed_again.iter()
        .find(|deletion| deletion.id == id)
        .map(|deletion| (deletion.attempts.value(), deletion.timed_out));
    assert_eq!(state_of(postponed), Some((2, false)));
    assert_eq!(state_of(deferred), Some((0, false)));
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

/// A message marked as warned goes at the new moment. One already dealt with, or never
/// scheduled, isn't touched.
#[tokio::test]
async fn only_a_waiting_message_is_marked_warned() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db.clone());
    let inline = DeletionTarget::InlineMessage(InlineMessageId::new("AgAAAOEcAABzXwsRJ0Cs2A".to_owned()));
    let later = |target, kind| NewDeletion { fire_after: Utc::now() + Duration::from_mins(10), ..due(target, kind) };
    repo.schedule(&[
        later(chat_message(1), MessageKind::Reply),
        later(inline.clone(), MessageKind::Inline),
        later(chat_message(2), MessageKind::Reply),
        due(chat_message(3), MessageKind::Reply),
    ]).await.expect("couldn't schedule the deletions");
    let claimed = repo.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletion");
    repo.finish(claimed[0].id, DeletionState::Removed)
        .await.expect("couldn't finish the deletion");

    let mark = async |target| repo.mark_message_warned(&target, Utc::now() - Duration::from_secs(1))
        .await.expect("couldn't mark the message as warned");
    assert!(mark(chat_message(1)).await);
    assert!(mark(inline.clone()).await);
    assert!(!mark(chat_message(3)).await, "a finished row isn't waiting");
    assert!(!mark(chat_message(4)).await, "a message never scheduled is kept");

    let claimed = repo.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletions");
    assert_eq!(claimed.len(), 2, "{claimed:?}");
    for deletion in claimed {
        assert!([chat_message(1), inline.clone()].contains(&deletion.target), "{deletion:?}");
        assert_eq!(deletion.state, DeletionState::Warned);
    }
    assert_eq!(finished_states(&db).await, vec![("removed".to_owned(), 1)]);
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

/// A kept answer leaves the queue; a warned one, a command and a finished row stay as they were.
#[tokio::test]
async fn only_a_waiting_answer_is_kept() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db.clone());
    let later = |target, kind| NewDeletion { fire_after: Utc::now() + Duration::from_mins(10), ..due(target, kind) };
    repo.schedule(&[
        later(chat_message(1), MessageKind::Reply),
        later(chat_message(2), MessageKind::Command),
        due(chat_message(3), MessageKind::Reply),
        due(chat_message(4), MessageKind::Reply),
    ]).await.expect("couldn't schedule the deletions");
    let claimed = repo.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletions");
    let id_of = |message_id| claimed.iter()
        .find(|deletion| deletion.target == chat_message(message_id))
        .map(|deletion| deletion.id)
        .expect("the message wasn't claimed");
    repo.mark_warned(id_of(3), far_future())
        .await.expect("couldn't mark the deletion as warned");
    repo.finish(id_of(4), DeletionState::Removed)
        .await.expect("couldn't finish the deletion");

    let keep = async |message_id| repo.keep(TelegramChatId::new(CHAT_ID), TelegramMessageId::new(message_id))
        .await.expect("couldn't keep the message");
    assert_eq!(keep(1).await, Keeping::Kept);
    assert_eq!(keep(1).await, Keeping::NotFound, "nothing is left to keep");
    assert_eq!(keep(2).await, Keeping::NotFound, "a command is never kept");
    assert_eq!(keep(3).await, Keeping::TooLate);
    assert_eq!(keep(4).await, Keeping::NotFound, "a finished row isn't waiting");
    assert_eq!(keep(5).await, Keeping::NotFound, "a message never scheduled has nothing to keep");

    let pending = repo.count_pending().await.expect("couldn't count the pending deletions");
    assert_eq!(pending, 2, "the command and the warned answer still wait");
    assert_eq!(finished_states(&db).await, vec![("removed".to_owned(), 1)]);
}

/// A warning the worker writes while the message is being kept wins: the row stays, and `keep`
/// says it came too late instead of reporting a message kept that now carries the warning.
#[tokio::test]
async fn a_warning_given_meanwhile_is_not_kept_away() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db.clone());
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");

    let mut worker = db.begin().await.expect("couldn't start the worker's transaction");
    sqlx::query!("UPDATE Scheduled_Message_Deletions SET state = 'warned'")
        .execute(&mut *worker).await.expect("couldn't warn the message");
    let keeping = tokio::spawn({
        let repo = repo.clone();
        async move { repo.keep(TelegramChatId::new(CHAT_ID), TelegramMessageId::new(1)).await }
    });
    wait_for_a_lock(&db).await;
    worker.commit().await.expect("couldn't commit the warning");

    let keeping = keeping.await
        .expect("the keeping task failed")
        .expect("couldn't keep the message");
    assert_eq!(keeping, Keeping::TooLate);
    let pending = repo.count_pending().await.expect("couldn't count the pending deletions");
    assert_eq!(pending, 1, "the warned message was taken out of the queue");
}

/// A warning the worker writes while a page is being turned wins: the end of the grace period
/// stays where the warning put it, and the turn is told it came too late.
#[tokio::test]
async fn a_warning_given_meanwhile_is_not_extended() {
    let db = fresh_db().await;
    let repo = ScheduledDeletions::new(db.clone());
    repo.schedule(&[due(chat_message(1), MessageKind::Reply)])
        .await.expect("couldn't schedule the deletion");

    let mut worker = db.begin().await.expect("couldn't start the worker's transaction");
    sqlx::query!("UPDATE Scheduled_Message_Deletions SET state = 'warned'")
        .execute(&mut *worker).await.expect("couldn't warn the message");
    let extending = tokio::spawn({
        let repo = repo.clone();
        async move { repo.extend(&chat_message(1), Utc::now() + Duration::from_mins(10), MAX_DELAY).await }
    });
    wait_for_a_lock(&db).await;
    worker.commit().await.expect("couldn't commit the warning");

    let state = extending.await
        .expect("the extending task failed")
        .expect("couldn't extend the deletion");
    assert_eq!(state, Some(DeletionState::Warned));
    let claimed = repo.claim_due(Limit::new(10), far_future()).await.expect("couldn't claim the deletions");
    assert_eq!(claimed.len(), 1, "the grace period was put off");
}

/// Waits until a statement of another connection is blocked on a row lock.
async fn wait_for_a_lock(db: &Pool<Postgres>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let waiting = sqlx::query_scalar!(
                r#"SELECT count(*) AS "count!" FROM pg_stat_activity
                    WHERE datname = current_database() AND wait_event_type = 'Lock'"#)
            .fetch_one(db).await.expect("couldn't read the activity");
        if waiting > 0 {
            return
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("nothing waited for the lock");
}
