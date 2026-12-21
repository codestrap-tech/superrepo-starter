ALTER TABLE journey_steps DROP CONSTRAINT journey_steps_first_rows_check;

-- json retains stored key order and supports escaped NULs. PostgreSQL's key lookup
-- decodes strings, though, and its text type cannot hold a NUL. Escape U+0001 as
-- U+0001 followed by '1' and NUL as U+0001 followed by '0' while looking up keys.
UPDATE journey_steps AS step
SET first_rows = (
    WITH old_rows AS (
        SELECT item, idx FROM json_array_elements(
            replace(replace(step.first_rows::text, '\u0001', '\u00011'), '\u0000', '\u00010')::json
        ) WITH ORDINALITY AS r(item, idx)
    ), keys AS (
        SELECT DISTINCT ON (key) key, idx, pos
        FROM old_rows, LATERAL json_object_keys(item) WITH ORDINALITY AS k(key, pos)
        ORDER BY key, idx, pos
    ), cells AS (
        SELECT old_rows.idx, '[' || coalesce((
            SELECT string_agg(coalesce((item -> key)::text, 'null'), ',' ORDER BY keys.idx, pos)
            FROM keys
        ), '') || ']' AS row_text
        FROM old_rows
    ), preview AS (
        SELECT json_build_object(
            'columns', coalesce((SELECT json_agg(json_build_object('name', key, 'type', NULL)
                                                 ORDER BY idx, pos) FROM keys), '[]'::json),
            'rows', (SELECT ('[' || coalesce(string_agg(row_text, ',' ORDER BY idx), '') || ']')::json
                     FROM cells)
        ) AS value
    )
    SELECT replace(replace(value::text, '\u00010', '\u0000'), '\u00011', '\u0001')::json FROM preview
)
WHERE first_rows IS NOT NULL;

-- Measure the compact row array. A same-length substitution lets the check inspect
-- the fixed keys even when a cell contains an escaped NUL.
CREATE FUNCTION valid_journey_preview(preview json) RETURNS boolean
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT json_typeof(p) = 'object'
        AND p -> 'columns' IS NOT NULL AND json_typeof(p -> 'columns') = 'array'
        AND p -> 'rows' IS NOT NULL AND json_typeof(p -> 'rows') = 'array'
        AND json_array_length(p -> 'rows') <= 10 AND octet_length((p -> 'rows')::text) <= 16384
    FROM (SELECT replace(preview::text, '\u0000', '\u0001')::json AS p) AS normalized
$$;
ALTER TABLE journey_steps ADD CHECK (valid_journey_preview(first_rows));
