DO $$
BEGIN
    IF EXISTS (SELECT FROM pipeline_versions) AND NOT EXISTS (SELECT FROM transform_import) THEN
        RAISE EXCEPTION 'Import pipeline bundles with the previous Mallard release before upgrading';
    END IF;
END
$$;

DELETE FROM transform_sources;
ALTER TABLE transform_sources
    ADD COLUMN connection text NOT NULL UNIQUE,
    ADD COLUMN account_id text,
    ADD CONSTRAINT source_account CHECK (
        (kind = 'local' AND account_id IS NULL) OR
        (kind = 'r2' AND account_id IS NOT NULL AND account_id ~ '^[0-9a-fA-F]{32}$')
    );
