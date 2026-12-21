-- The signed-in operator behind a call from the Analytics API Worker: the `sub` of the access
-- token the Cloudflare listener checked. The caller is then `analytics-api`. Null for tailnet
-- callers, whose login is the caller, and for scheduled jobs.
ALTER TABLE query_log ADD COLUMN user_id text;
ALTER TABLE jobs ADD COLUMN requested_by_user text;
