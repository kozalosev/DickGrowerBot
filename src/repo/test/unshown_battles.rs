use std::time::Duration;
use chrono::Utc;
use crate::config::MessageGroup;
use crate::domain::primitives::{LanguageCode, Limit};
use crate::domain::primitives::chat::InlineMessageId;
use crate::repo::{DeletionState, DeletionTarget, MessageKind, NewDeletion, ScheduledDeletions, UnshownBattleResult,
    UnshownBattleResults};
use crate::repo::test::{chat_message, far_future, fresh_db};

#[tokio::test]
async fn a_result_is_kept_until_it_is_forgotten() {
    let unshown = UnshownBattleResults::new(fresh_db().await);
    let targets = [
        chat_message(1),
        DeletionTarget::InlineMessage(InlineMessageId::new("BAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned())),
    ];

    for target in &targets {
        unshown.store(target, &result("first"))
            .await.expect("couldn't store the result");
        let stored = unshown.get(target)
            .await.expect("couldn't read the result");
        assert_eq!(stored, Some(result("first")), "{target:?}");

        unshown.forget(target)
            .await.expect("couldn't forget the result");
        let forgotten = unshown.get(target)
            .await.expect("couldn't read the result");
        assert_eq!(forgotten, None, "{target:?}");
    }
}

#[tokio::test]
async fn a_message_keeps_its_first_result() {
    let unshown = UnshownBattleResults::new(fresh_db().await);

    unshown.store(&chat_message(1), &result("first"))
        .await.expect("couldn't store the result");
    unshown.store(&chat_message(1), &result("second"))
        .await.expect("couldn't store the result again");

    let stored = unshown.get(&chat_message(1))
        .await.expect("couldn't read the result");
    assert_eq!(stored, Some(result("first")));
}

#[tokio::test]
async fn a_result_goes_with_its_removed_message() {
    let db = fresh_db().await;
    let unshown = UnshownBattleResults::new(db.clone());
    let deletions = ScheduledDeletions::new(db);
    let states = [
        (DeletionState::Removed, false),
        (DeletionState::RemovedBefore, false),
        (DeletionState::RemovedOnRetry, false),
        (DeletionState::Expired, true),
        (DeletionState::Failed, true),
    ];
    let scheduled: Vec<NewDeletion> = (1..=states.len())
        .map(|message_id| due(chat_message(message_id.try_into().expect("too many states"))))
        .collect();
    deletions.schedule(&scheduled)
        .await.expect("couldn't schedule the deletions");
    for deletion in &scheduled {
        unshown.store(&deletion.target, &result("fought"))
            .await.expect("couldn't store the result");
    }
    let claimed = deletions.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletions");

    for (deletion, (state, kept)) in claimed.iter().zip(states) {
        deletions.finish(deletion.id, state)
            .await.expect("couldn't finish the deletion");
        let stored = unshown.get(&deletion.target)
            .await.expect("couldn't read the result");
        assert_eq!(stored.is_some(), kept, "{state:?}");
    }
}

#[tokio::test]
async fn a_result_outlives_a_warning_and_a_cancelled_deletion() {
    let db = fresh_db().await;
    let unshown = UnshownBattleResults::new(db.clone());
    let deletions = ScheduledDeletions::new(db);
    deletions.schedule(&[due(chat_message(1)), due(chat_message(2))])
        .await.expect("couldn't schedule the deletions");
    unshown.store(&chat_message(1), &result("warned"))
        .await.expect("couldn't store the result");
    unshown.store(&chat_message(2), &result("cancelled"))
        .await.expect("couldn't store the result");
    let claimed = deletions.claim_due(Limit::new(10), far_future())
        .await.expect("couldn't claim the deletions");
    let warned = claimed.iter()
        .find(|deletion| deletion.target == chat_message(1))
        .expect("the first deletion wasn't claimed");

    deletions.mark_warned(warned.id, far_future())
        .await.expect("couldn't mark the deletion warned");
    deletions.cancel(&chat_message(2))
        .await.expect("couldn't cancel the deletion");

    let after_warning = unshown.get(&chat_message(1))
        .await.expect("couldn't read the result");
    assert_eq!(after_warning, Some(result("warned")));
    let after_cancel = unshown.get(&chat_message(2))
        .await.expect("couldn't read the result");
    assert_eq!(after_cancel, Some(result("cancelled")));
}

fn result(text: &str) -> UnshownBattleResult {
    UnshownBattleResult {
        text: text.to_owned(),
        alert: text.to_owned(),
    }
}

fn due(target: DeletionTarget) -> NewDeletion {
    NewDeletion {
        target,
        kind: MessageKind::Reply,
        group: MessageGroup::Application,
        lang_code: LanguageCode::new("en".to_owned()),
        fire_after: Utc::now() - Duration::from_secs(1),
    }
}
