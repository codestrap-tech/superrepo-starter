-- Tables in one schema
-- $1: the schema, as main
SELECT table_name, table_type
FROM information_schema.tables
WHERE table_schema = $1
ORDER BY table_name
