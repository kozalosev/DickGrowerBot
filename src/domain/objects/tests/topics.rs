use super::*;

#[test]
fn test_unrestricted_allows_everything() {
    let allowed = AllowedTopics::default();
    assert!(allowed.is_unrestricted());
    assert!(allowed.allows(TopicId::GENERAL));
    assert!(allowed.allows(TopicId::new(42)));
    assert_eq!(allowed.count(), 0);
    assert_eq!(allowed.primary(), None);
}

#[test]
fn test_restricted_allows_only_the_listed_topics() {
    let allowed = topics(&[42]);
    assert!(!allowed.is_unrestricted());
    assert!(allowed.allows(TopicId::new(42)));
    assert!(!allowed.allows(TopicId::GENERAL));
    assert!(!allowed.allows(TopicId::new(43)));
    assert_eq!(allowed.count(), 1);
}

#[test]
fn test_primary_is_the_lowest_id() {
    let allowed = topics(&[42, 7, 100]);
    assert_eq!(allowed.primary(), Some(TopicId::new(7)));
    assert_eq!(allowed.count(), 3);
}

fn topics(ids: &[u32]) -> AllowedTopics {
    AllowedTopics::new(ids.iter().map(|id| TopicId::new(*id)).collect())
}
