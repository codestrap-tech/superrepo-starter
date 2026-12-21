-- The pipeline version a target was last copied with. A copy is skipped only when it would
-- copy the same tables by the same keys, so a version that changes either copies at once.
-- Null for copies made before this column, which then run once more.
ALTER TABLE copy_progress ADD COLUMN bundle_version text;
