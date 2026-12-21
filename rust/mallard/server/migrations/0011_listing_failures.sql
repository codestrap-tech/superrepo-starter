ALTER TABLE transforms ADD COLUMN listing_failures bigint NOT NULL DEFAULT 0
    CHECK (listing_failures BETWEEN 0 AND failures);

UPDATE transforms t SET listing_failures = (
    SELECT count(*) FROM (
        SELECT error FROM transform_runs
        WHERE transform = t.id AND state = 'failed'
        ORDER BY queued_at DESC, id DESC LIMIT t.failures
    ) recent WHERE error LIKE 'list prefix %'
) WHERE t.failures > 0;
