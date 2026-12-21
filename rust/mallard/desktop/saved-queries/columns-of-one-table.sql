-- Columns of one table
-- $1: the table, as sightings
SELECT table_schema, column_name, data_type, is_nullable
FROM information_schema.columns
WHERE table_name = $1
ORDER BY table_schema, ordinal_position
