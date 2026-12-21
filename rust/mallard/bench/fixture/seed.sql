BEGIN;
CREATE TABLE depots AS SELECT i AS id, 'Depot ' || i AS name FROM range(8) t(i);
CREATE TABLE tickets AS
SELECT i AS id, i % 8 AS depot_id, (i * 13) % 60 + 1 AS minutes, i % 7 = 0 AS overdue
FROM range(120000) t(i);
COMMIT;
