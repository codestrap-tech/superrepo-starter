CREATE TABLE transform_sources (
    bucket text PRIMARY KEY,
    kind text NOT NULL CHECK (kind IN ('r2', 'local'))
);
