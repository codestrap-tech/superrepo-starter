CREATE TABLE transforms (
    id text PRIMARY KEY,
    output text UNIQUE NOT NULL,
    version bigint NOT NULL,
    next_run_at timestamptz,
    listed_at timestamptz,
    last_success_at timestamptz,
    last_failure_at timestamptz,
    failures bigint NOT NULL DEFAULT 0,
    warning boolean NOT NULL DEFAULT false,
    attempted jsonb,
    successful jsonb,
    snapshot_id bigint
);

CREATE TABLE transform_versions (
    transform text NOT NULL REFERENCES transforms,
    version bigint NOT NULL,
    definition jsonb NOT NULL,
    updated_by text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (transform, version)
);

CREATE TABLE transform_runs (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    transform text NOT NULL,
    version bigint NOT NULL,
    state text NOT NULL DEFAULT 'queued' CHECK (state IN ('queued','running','succeeded','failed','skipped')),
    trigger text NOT NULL CHECK (trigger IN ('manual','upstream','schedule','edit')),
    requested_by text NOT NULL,
    upstream text[] NOT NULL DEFAULT '{}',
    inputs jsonb,
    queued_at timestamptz NOT NULL DEFAULT now(),
    started_at timestamptz,
    finished_at timestamptz,
    files_loaded bigint,
    rows_out bigint,
    snapshot_id bigint,
    warning boolean NOT NULL DEFAULT false,
    error text,
    FOREIGN KEY (transform, version) REFERENCES transform_versions
);
CREATE UNIQUE INDEX transform_active ON transform_runs (transform, state) WHERE state IN ('queued','running');
CREATE INDEX transform_history ON transform_runs (transform, queued_at DESC, id DESC);

CREATE TABLE transform_steps (
    run_id uuid NOT NULL REFERENCES transform_runs,
    ordinal bigint GENERATED ALWAYS AS IDENTITY,
    step jsonb NOT NULL,
    PRIMARY KEY (run_id, ordinal)
);

CREATE TABLE transform_files (
    transform text NOT NULL REFERENCES transforms,
    source_uri text NOT NULL,
    etag text NOT NULL,
    source_bytes bigint NOT NULL,
    loaded_at timestamptz NOT NULL DEFAULT now(),
    snapshot_id bigint,
    rejected_reason text,
    run_id uuid REFERENCES transform_runs,
    PRIMARY KEY (transform, source_uri)
);

CREATE TABLE transform_pending (
    run_id uuid PRIMARY KEY REFERENCES transform_runs,
    token uuid UNIQUE NOT NULL,
    files jsonb NOT NULL,
    warning boolean NOT NULL
);

CREATE TABLE transform_copies (
    id text PRIMARY KEY,
    config jsonb NOT NULL,
    members text[] NOT NULL,
    snapshot_id bigint,
    copied_at timestamptz,
    last_error text,
    attempted_at timestamptz
);

CREATE TABLE transform_import (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    completed_at timestamptz NOT NULL DEFAULT now()
);

GRANT INSERT ON transforms, transform_versions, transform_runs TO analytics_api;
GRANT UPDATE (version, next_run_at) ON transforms TO analytics_api;
GRANT UPDATE (version) ON transform_runs TO analytics_api;
