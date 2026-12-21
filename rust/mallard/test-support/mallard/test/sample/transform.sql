CREATE TABLE IF NOT EXISTS sample_calls (id VARCHAR, model VARCHAR, source_uri VARCHAR);

CREATE TABLE IF NOT EXISTS receipts (uri VARCHAR, units INTEGER);
CREATE VIEW IF NOT EXISTS issued AS SELECT * FROM receipts WHERE units > 0;
CREATE OR REPLACE TEMP TABLE staged AS
SELECT id, model, filename AS source_uri
FROM read_json(getvariable('batch_paths'), filename = true, format = 'newline_delimited',
               columns = {id: 'VARCHAR', model: 'VARCHAR'});

SELECT CASE WHEN count(*) FILTER (WHERE id IS NULL) > 0
            THEN error('source:missing_id') END
FROM staged;

DELETE FROM sample_calls WHERE source_uri IN (SELECT source_uri FROM batch_files);
INSERT INTO sample_calls SELECT id, model, source_uri FROM staged;

CREATE OR REPLACE TEMP MACRO double_units(x) AS x * 2;
DELETE FROM receipts AS r USING batch_files AS b WHERE r.uri = b.source_uri;
INSERT INTO receipts
SELECT source_uri, double_units(j.value::INTEGER) FROM staged CROSS JOIN json_each('[4]') j;
