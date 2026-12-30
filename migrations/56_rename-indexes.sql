-- An index is named <table>_idx_<columns>, in lower case.
ALTER INDEX IF EXISTS idx_loans_chat_id_uid RENAME TO loans_idx_chat_id_uid;
ALTER INDEX IF EXISTS idx_users_banned_until RENAME TO users_idx_banned_until;

ALTER INDEX IF EXISTS scheduled_message_deletions_chat_message_idx
    RENAME TO scheduled_message_deletions_idx_chat_message;
ALTER INDEX IF EXISTS scheduled_message_deletions_inline_message_idx
    RENAME TO scheduled_message_deletions_idx_inline_message;
ALTER INDEX IF EXISTS scheduled_message_deletions_finished_at_idx
    RENAME TO scheduled_message_deletions_idx_finished_at;

ALTER INDEX IF EXISTS scheduled_shrink_broadcasts_chat_date_idx
    RENAME TO scheduled_shrink_broadcasts_idx_chat_date;
ALTER INDEX IF EXISTS scheduled_shrink_broadcasts_fire_after_idx
    RENAME TO scheduled_shrink_broadcasts_idx_fire_after;
ALTER INDEX IF EXISTS scheduled_shrink_broadcasts_finished_at_idx
    RENAME TO scheduled_shrink_broadcasts_idx_finished_at;
