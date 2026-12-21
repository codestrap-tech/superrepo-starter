-- Service tables. DuckLake's own catalog lives in the `ducklake` schema and is created
-- by the loader's first ATTACH. Logins and grants are in deploy/postgres-init.sql.

CREATE TABLE pipeline_versions (
  pipeline      text        NOT NULL,              -- 'shop/invoices'
  version       text        NOT NULL,              -- hash of the bundle
  bundle        bytea       NOT NULL,              -- the published tar
  published_by  text        NOT NULL,
  published_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (pipeline, version)
);

CREATE TABLE jobs (
  id             uuid        PRIMARY KEY DEFAULT gen_random_uuid(),
  pipeline       text        NOT NULL,
  bundle_version text        NOT NULL,
  state          text        NOT NULL DEFAULT 'queued'
                 CHECK (state IN ('queued', 'running', 'succeeded', 'failed')),
  requested_by   text        NOT NULL,             -- 'tailnet:<login>' or 'token:<name>'
  reason         text        NOT NULL,             -- 'schedule', 'ops', 'manual'
  traceparent    text,
  queued_at      timestamptz NOT NULL DEFAULT now(),
  started_at     timestamptz,
  finished_at    timestamptz,
  snapshot_id    bigint,
  error          text,
  FOREIGN KEY (pipeline, bundle_version) REFERENCES pipeline_versions
);
CREATE UNIQUE INDEX jobs_one_queued_per_pipeline ON jobs (pipeline) WHERE state = 'queued';
CREATE UNIQUE INDEX jobs_one_running_per_pipeline ON jobs (pipeline) WHERE state = 'running';
CREATE INDEX jobs_by_pipeline ON jobs (pipeline, queued_at DESC);

CREATE TABLE job_steps (
  job_id      uuid        NOT NULL REFERENCES jobs,
  step        text        NOT NULL,                -- 'list_r2', 'batch 0', 'copy basin'
  started_at  timestamptz NOT NULL,
  ms          bigint      NOT NULL,
  files       bigint,
  rows        bigint,
  detail      jsonb       NOT NULL DEFAULT '{}',
  PRIMARY KEY (job_id, step)
);

CREATE TABLE loaded_files (
  pipeline         text        NOT NULL,
  source_uri       text        NOT NULL,
  etag             text        NOT NULL,
  source_bytes     bigint      NOT NULL,
  loaded_at        timestamptz NOT NULL DEFAULT now(),
  snapshot_id      bigint,                         -- null when rejected
  rejected_reason  text,
  PRIMARY KEY (pipeline, source_uri)
);

CREATE TABLE copy_progress (
  pipeline     text        NOT NULL,
  target       text        NOT NULL,               -- 'basin:invoices', 'glue:shop_invoices'
  snapshot_id  bigint      NOT NULL,
  copied_at    timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (pipeline, target)
);

CREATE TABLE query_log (
  at           timestamptz NOT NULL DEFAULT now(),
  caller       text        NOT NULL,
  label        text,
  sql_hash     text        NOT NULL,
  snapshot_id  bigint      NOT NULL,
  rows         bigint      NOT NULL,
  ms           bigint      NOT NULL,
  cached       boolean     NOT NULL,
  trace_id     text
);
CREATE INDEX query_log_by_time ON query_log (at DESC);

-- The query process's API login (see deploy/postgres-init.sql) queues jobs, publishes
-- pipelines and logs reads. The UPDATE is the upsert that moves an already queued job to
-- the latest published version.
GRANT INSERT ON jobs, pipeline_versions, query_log TO analytics_api;
GRANT UPDATE (bundle_version) ON jobs TO analytics_api;
-- Republishing a version makes it the latest again.
GRANT UPDATE (published_at, published_by) ON pipeline_versions TO analytics_api;
