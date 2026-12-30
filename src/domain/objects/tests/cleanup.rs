use super::*;

#[test]
fn test_an_untouched_chat_chose_nothing() {
    let settings = ChatCleanupSettings::default();
    assert!(settings.is_default());
    assert_eq!(settings.get(MessageGroup::Notice), None);
    assert_eq!(settings.compresses_inline(), None);
}

#[test]
fn test_a_choice_is_kept_apart_from_the_absence_of_one() {
    let settings = settings([(MessageGroup::Notice, 5), (MessageGroup::Report, 0)]);
    assert!(!settings.is_default());
    assert_eq!(settings.get(MessageGroup::Notice), Some(DelayMinutes::new(5)));
    assert_eq!(settings.get(MessageGroup::Report), Some(DelayMinutes::new(0)));
    assert_eq!(settings.get(MessageGroup::Event), None);
}

/// The inline flag alone is a choice too — a chat that only touched it no longer follows the
/// bot in everything, and must keep its "restore the defaults" button.
#[test]
fn test_the_inline_flag_counts_as_a_choice_of_its_own() {
    let settings = ChatCleanupSettings::new(BTreeMap::new(), Some(false));
    assert!(!settings.is_default());
    assert_eq!(settings.compresses_inline(), Some(false));
    assert_eq!(settings.get(MessageGroup::Notice), None);
}

fn settings(choices: [(MessageGroup, u32); 2]) -> ChatCleanupSettings {
    let delays = choices.map(|(group, minutes)| (group, DelayMinutes::new(minutes)));
    ChatCleanupSettings::new(BTreeMap::from(delays), None)
}
