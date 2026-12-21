CREATE TABLE journeys (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    question text NOT NULL CHECK (char_length(question) BETWEEN 1 AND 4096),
    started_by jsonb NOT NULL,
    agent text CHECK (char_length(agent) BETWEEN 1 AND 128),
    started_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    answer text CHECK (char_length(answer) BETWEEN 1 AND 16384),
    step_ids uuid[] NOT NULL DEFAULT '{}',
    CHECK ((answer IS NULL) = (finished_at IS NULL))
);
CREATE INDEX journeys_by_time ON journeys (started_at DESC, id DESC);
CREATE INDEX journeys_by_owner ON journeys USING hash (started_by);

-- Only journey reads retain their inputs and a preview. query_log continues to
-- describe successful reads, including callers that only log a hash.
CREATE TABLE journey_steps (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    journey_id uuid NOT NULL REFERENCES journeys,
    step integer NOT NULL CHECK (step > 0),
    sql text NOT NULL,
    params json NOT NULL,
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at timestamptz,
    first_rows json CHECK (json_array_length(first_rows) <= 10 AND octet_length(first_rows::text) <= 16384),
    error text,
    UNIQUE (journey_id, step),
    CHECK (
        (finished_at IS NULL AND first_rows IS NULL AND error IS NULL) OR
        (finished_at IS NOT NULL AND ((first_rows IS NULL) <> (error IS NULL)))
    )
);

ALTER TABLE query_log
    ADD COLUMN journey_id uuid,
    ADD COLUMN step integer,
    ADD FOREIGN KEY (journey_id, step) REFERENCES journey_steps (journey_id, step) MATCH FULL;
CREATE UNIQUE INDEX query_log_by_step ON query_log (journey_id, step) WHERE journey_id IS NOT NULL;

GRANT INSERT ON journeys, journey_steps TO analytics_api;
GRANT UPDATE (answer, step_ids, finished_at) ON journeys TO analytics_api;
GRANT UPDATE (first_rows, error, finished_at) ON journey_steps TO analytics_api;
