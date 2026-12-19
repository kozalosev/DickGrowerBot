-- A battle fought while Telegram refused to put its result on the message. The offer and its
-- button stay there, so the next press must show this result instead of fighting again.
CREATE TABLE IF NOT EXISTS Unshown_Battle_Results (
    id bigserial PRIMARY KEY,
    chat_id bigint,
    message_id int,
    inline_message_id text,
    text text NOT NULL,
    alert text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT current_timestamp,

    CHECK ( (chat_id IS NOT NULL AND message_id IS NOT NULL) <> (inline_message_id IS NOT NULL) )
);

CREATE UNIQUE INDEX IF NOT EXISTS unshown_battle_results_idx_chat_message
    ON Unshown_Battle_Results (chat_id, message_id)
    WHERE chat_id IS NOT NULL AND message_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS unshown_battle_results_idx_inline_message
    ON Unshown_Battle_Results (inline_message_id) WHERE inline_message_id IS NOT NULL;

-- Once self-destruction has removed the message, there is no button left to press. A trigger
-- keeps the worker unaware of battles, and keeps this table's cleanup next to the table.
CREATE OR REPLACE FUNCTION forget_unshown_battle_result()
    RETURNS trigger
    LANGUAGE PLPGSQL
AS $$
BEGIN
    IF NEW.inline_message_id IS NOT NULL THEN
        DELETE FROM Unshown_Battle_Results WHERE inline_message_id = NEW.inline_message_id;
    ELSE
        DELETE FROM Unshown_Battle_Results WHERE chat_id = NEW.chat_id AND message_id = NEW.message_id;
    END IF;
    RETURN NULL;
END
$$;

CREATE OR REPLACE TRIGGER scheduled_deletion_removed
    AFTER UPDATE OF state ON Scheduled_Message_Deletions
    FOR EACH ROW
    WHEN (NEW.state IN ('removed', 'removed_before', 'removed_on_retry'))
    EXECUTE FUNCTION forget_unshown_battle_result();
