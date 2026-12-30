-- The user's Telegram username, without the @, as last seen by the bot; NULL for a user without one
-- or not seen since the column appeared. Telegram's rule: 4 to 32 Latin letters, digits or
-- underscores, starting with a letter, not ending with an underscore and never with two in a row.
ALTER TABLE Users ADD COLUMN IF NOT EXISTS username varchar(32)
    CONSTRAINT users_username_format
        CHECK (char_length(username) >= 4 AND username ~ '^[A-Za-z](_?[A-Za-z0-9])*$');

-- Telegram compares usernames ignoring case, and one belongs to one account at a time. A username
-- seen on a new account is taken off the one that held it before, in the same transaction.
CREATE UNIQUE INDEX IF NOT EXISTS users_idx_username ON Users (lower(username));

-- Deletes every row the user owns and blocks them for p_ban_days.
--
-- The name, the username and the settings are cleared and created_at is moved to now: nothing is
-- left to tell who the person was, and a user who comes back after the ban starts with a fresh grace
-- period.
CREATE OR REPLACE FUNCTION erase_user(p_uid bigint, p_ban_days int DEFAULT 90)
    RETURNS void
    LANGUAGE PLPGSQL
AS $$
DECLARE
    deleted int := 0;
    affected int;
BEGIN
    IF p_ban_days < 0 THEN
        RAISE EXCEPTION 'the ban length must not be negative, got %', p_ban_days;
    END IF;

    IF NOT EXISTS (SELECT 1 FROM Users WHERE uid = p_uid) THEN
        RAISE EXCEPTION 'there is no user with uid = %', p_uid;
    END IF;

    -- Every table that keeps rows owned by a user. A new one must be added here as well;
    -- the test `erase_user_covers_every_table_with_a_uid` fails when it isn't.
    DELETE FROM Dicks                  WHERE uid = p_uid;
    GET DIAGNOSTICS affected = ROW_COUNT; deleted := deleted + affected;
    DELETE FROM Battle_Stats           WHERE uid = p_uid;
    GET DIAGNOSTICS affected = ROW_COUNT; deleted := deleted + affected;
    DELETE FROM Loans                  WHERE uid = p_uid;
    GET DIAGNOSTICS affected = ROW_COUNT; deleted := deleted + affected;
    DELETE FROM Promo_Code_Activations WHERE uid = p_uid;
    GET DIAGNOSTICS affected = ROW_COUNT; deleted := deleted + affected;
    DELETE FROM Stale_Dick_Shrinks     WHERE uid = p_uid;
    GET DIAGNOSTICS affected = ROW_COUNT; deleted := deleted + affected;
    DELETE FROM Imports                WHERE uid = p_uid;
    GET DIAGNOSTICS affected = ROW_COUNT; deleted := deleted + affected;
    DELETE FROM Perk_States            WHERE uid = p_uid;
    GET DIAGNOSTICS affected = ROW_COUNT; deleted := deleted + affected;
    DELETE FROM Player_Settings        WHERE uid = p_uid;
    GET DIAGNOSTICS affected = ROW_COUNT; deleted := deleted + affected;
    DELETE FROM Dick_of_Day            WHERE winner_uid = p_uid;
    GET DIAGNOSTICS affected = ROW_COUNT; deleted := deleted + affected;

    UPDATE Users
       SET name         = '',
           username     = NULL,
           settings     = '{}'::jsonb,
           created_at   = current_timestamp,
           banned_until = current_timestamp + make_interval(days => p_ban_days)
     WHERE uid = p_uid;

    RAISE NOTICE 'erased the user %: % rows deleted, banned for % days', p_uid, deleted, p_ban_days;
END
$$;

CREATE OR REPLACE FUNCTION forbid_updates_of_banned_users()
    RETURNS TRIGGER
    LANGUAGE PLPGSQL
AS $$
BEGIN
    -- A statement that changes banned_until is erase_user, ban_user or unban_user doing their job.
    -- One that only takes the username away is another account having been seen with it. Anything
    -- else touching a banned user's row is the bot trying to take them back.
    IF OLD.banned_until > current_timestamp
        AND NEW.banned_until IS NOT DISTINCT FROM OLD.banned_until
        AND NOT (OLD.username IS NOT NULL AND NEW.username IS NULL
                 AND to_jsonb(NEW) - 'username' = to_jsonb(OLD) - 'username')
    THEN
        RAISE EXCEPTION '%', to_char(OLD.banned_until AT TIME ZONE 'UTC', 'DD.MM.YYYY')
            USING ERRCODE = 'GD3E1';
    END IF;
    RETURN NEW;
END
$$;
