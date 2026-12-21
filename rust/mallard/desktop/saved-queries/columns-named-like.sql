-- Columns whose name contains some text
-- $1: the text, as id
SELECT table_schema, table_name, column_name, data_type
FROM information_schema.columns
WHERE contains(lower(column_name), lower($1))
ORDER BY table_schema, table_name, ordinal_position
