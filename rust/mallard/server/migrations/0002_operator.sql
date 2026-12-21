-- The signed-in user behind a call through the Cloudflare listener: the `sub` of the access
-- token it checked. The caller is then `mallard-api`. Null for tailnet callers, whose login is
-- the caller, and for scheduled jobs.
ALTER TABLE query_log ADD COLUMN user_id text;
ALTER TABLE jobs ADD COLUMN requested_by_user text;
