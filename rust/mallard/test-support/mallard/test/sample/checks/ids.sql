SELECT id FROM sample_calls GROUP BY id HAVING count(*) > 1
UNION ALL SELECT s.id FROM staged s JOIN batch_files b USING(source_uri)
LEFT JOIN receipts r ON r.uri = b.source_uri WHERE r.units IS DISTINCT FROM 8
