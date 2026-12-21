CREATE TABLE transform_outputs (
    output text PRIMARY KEY,
    transform text NOT NULL REFERENCES transforms
);

INSERT INTO transform_outputs (output, transform) SELECT output, id FROM transforms;

UPDATE transform_versions
SET definition = (definition - 'output') || jsonb_build_object('outputs', jsonb_build_array(definition->'output'))
WHERE definition ? 'output';

ALTER TABLE transforms DROP COLUMN output;
GRANT INSERT ON transform_outputs TO analytics_api;
