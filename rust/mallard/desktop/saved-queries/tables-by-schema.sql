-- Tables in each schema
SELECT table_schema, count(*) AS tables
FROM information_schema.tables
GROUP BY table_schema
ORDER BY table_schema
