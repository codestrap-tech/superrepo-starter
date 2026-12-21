-- Runs once, when the Postgres volume is created. The passwords come from postgres.env,
-- which the deploy script renders:
--
--   analytics_owner  owns the service tables; the loader takes this role to migrate
--   lake_writer      loader: DuckLake catalog read-write, service tables read-write
--   lake_reader      query process's DuckDB: SELECT on the DuckLake catalog only
--   analytics_api    query process's HTTP API: queue jobs, publish pipelines, log reads

\set ON_ERROR_STOP on
\getenv writer_password MALLARD_WRITER_PASSWORD
\getenv reader_password MALLARD_READER_PASSWORD
\getenv api_password MALLARD_API_PASSWORD

BEGIN;
\if :{?lake_database}
-- Parallel test databases share these fixed roles. Lock their cluster-wide catalog
-- until all four creations commit, even if the initial connections use different databases.
LOCK TABLE pg_catalog.pg_authid IN SHARE ROW EXCLUSIVE MODE;
SELECT NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'analytics_owner') AS create_roles \gset
\else
\set lake_database lake
\set create_roles true
\endif

\if :create_roles
CREATE ROLE analytics_owner NOLOGIN;
CREATE ROLE lake_writer     LOGIN PASSWORD :'writer_password' IN ROLE analytics_owner;
CREATE ROLE lake_reader     LOGIN PASSWORD :'reader_password';
CREATE ROLE analytics_api   LOGIN PASSWORD :'api_password';
\endif
COMMIT;

CREATE DATABASE :"lake_database" OWNER analytics_owner;
REVOKE ALL ON DATABASE :"lake_database" FROM PUBLIC;
GRANT CONNECT ON DATABASE :"lake_database" TO lake_writer, lake_reader, analytics_api;
\connect :lake_database

-- DuckLake creates its catalog tables here on the loader's first ATTACH.
CREATE SCHEMA ducklake AUTHORIZATION lake_writer;
GRANT USAGE ON SCHEMA ducklake TO lake_reader;
ALTER DEFAULT PRIVILEGES FOR ROLE lake_writer IN SCHEMA ducklake GRANT SELECT ON TABLES TO lake_reader;

-- Service tables are created by migrations as analytics_owner. The API reads them all;
-- migrations grant it the few writes it needs.
GRANT USAGE ON SCHEMA public TO analytics_api;
ALTER DEFAULT PRIVILEGES FOR ROLE analytics_owner IN SCHEMA public
  GRANT SELECT ON TABLES TO analytics_api;
