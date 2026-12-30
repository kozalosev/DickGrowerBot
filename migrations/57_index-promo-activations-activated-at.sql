-- For the queries that select activations by time. Old rows have no activated_at, and a time range never
-- matches them.
CREATE INDEX IF NOT EXISTS promo_code_activations_idx_activated_at
    ON Promo_Code_Activations (activated_at) WHERE activated_at IS NOT NULL;
