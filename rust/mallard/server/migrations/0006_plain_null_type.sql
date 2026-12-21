-- Keep the original JSON rows, including duplicate keys and exact numbers. As in
-- 0005, temporarily escape NUL so PostgreSQL can inspect the enclosing object.
WITH previews AS (
    SELECT id, replace(replace(first_rows::text, '\u0001', '\u00011'), '\u0000', '\u00010')::json AS preview
    FROM journey_steps WHERE strpos(first_rows::text, '\"NULL\"') > 0
), changed AS (
    SELECT id, preview -> 'rows' AS rows, columns
    FROM previews
    CROSS JOIN LATERAL (
        SELECT json_agg(json_build_object('name', col -> 'name', 'type', plain) ORDER BY pos) AS columns
        FROM json_array_elements(preview -> 'columns') WITH ORDINALITY AS c(col, pos)
        -- Only the type token loses its quotes. Copy a quoted field name or enum label intact.
        CROSS JOIN LATERAL (SELECT regexp_replace(col ->> 'type',
            $re$"(NULL)"($|\[|,|\))|('(?:''|[^'])*'|"(?:""|[^"])*")$re$, '\1\2\3', 'g') AS plain) AS t
        HAVING bool_or(plain <> (col ->> 'type'))
    ) AS fields
)
UPDATE journey_steps AS step
SET first_rows = replace(replace(json_build_object('columns', columns, 'rows', rows)::text,
                                 '\u00010', '\u0000'), '\u00011', '\u0001')::json
FROM changed WHERE step.id = changed.id;
