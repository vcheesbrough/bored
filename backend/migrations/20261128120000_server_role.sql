-- Card #642: the read/write role the long-running server connects as.
--
-- Until now the server and the one-shot `migrate` step shared one login, the
-- `bored` role the postgres image creates as a **superuser** and which owns
-- the schema. The server therefore held, for its whole life, a login that can
-- DROP tables, create roles and read host files. From this release the owner
-- login reaches only `migrate` (a container that exits); the server logs in as
-- `bored_app`, which can read and write rows and nothing else.
--
-- Created NOLOGIN and with no password, as `bored_pgweb` is
-- (20261020000000_pgweb_readonly_role.sql). The `migrate` step's `roles` step
-- (backend/src/migrate.rs) sets LOGIN and the password after this file has
-- run, from a sovereign-config leaf, on every deploy — so the password never
-- enters git, and rotating it is a write to that leaf and a redeploy.
--
-- Compatibility (the `migrations` skill §2): this only adds a role and grants.
-- The release before this one keeps serving as `bored` while it runs, and an
-- older image deployed later (a rollback) is unaffected by it.
--
-- ⚠️ CONCURRENCY. A role is cluster-global but a migration is per-database;
-- see the pgweb migration's header for the full account. The same two
-- measures apply here: the CREATE catches the duplicate rather than checking
-- first, and nothing below writes a cluster-wide row for the role.

DO $$
BEGIN
  BEGIN
    CREATE ROLE bored_app NOLOGIN;
  EXCEPTION
    WHEN duplicate_object OR unique_violation THEN
      NULL;
  END;
END $$;

DO $$
DECLARE
  db text := quote_ident(current_database());
BEGIN
  -- The database name is compose input, not a constant, so it is read back.
  EXECUTE format('GRANT CONNECT ON DATABASE %s TO bored_app', db);
END $$;

-- USAGE only: the role can name the schema's objects but not create any in
-- it. (Postgres 15+ gives PUBLIC no CREATE on `public` either; the test
-- `the_server_role_cannot_change_the_schema` holds that line.)
GRANT USAGE ON SCHEMA public TO bored_app;

-- Rows: read and write, on every table bored has today. Not TRUNCATE,
-- REFERENCES or TRIGGER — the server issues none of them.
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO bored_app;

-- …except sqlx's own bookkeeping, which `ALL TABLES` just swept in. The
-- server's startup check (`migrate::verify`) reads it; only `migrate` may
-- write it. Without this the server could mark a migration applied, or
-- un-apply one, and so defeat the very check that reads the table.
REVOKE INSERT, UPDATE, DELETE ON _sqlx_migrations FROM bored_app;

-- Sequences. USAGE is `nextval` (a new card's number); SELECT reads
-- `last_value`, and UPDATE is `setval` — both used when history restores a
-- card whose kept number is above the sequence (backend/src/audit.rs moves
-- `card_number_seq` past it).
GRANT USAGE, SELECT, UPDATE ON ALL SEQUENCES IN SCHEMA public TO bored_app;

-- Tables and sequences that *later* migrations create, so no future migration
-- has to remember a GRANT. Per-database (pg_default_acl), so no
-- cross-database race.
--
-- `CURRENT_USER` rather than a literal `bored`, as in the pgweb migration:
-- default privileges attach to the role that creates the objects, and every
-- migration runs as exactly the role running this one.
ALTER DEFAULT PRIVILEGES FOR ROLE CURRENT_USER IN SCHEMA public
  GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO bored_app;
ALTER DEFAULT PRIVILEGES FOR ROLE CURRENT_USER IN SCHEMA public
  GRANT USAGE, SELECT, UPDATE ON SEQUENCES TO bored_app;

-- Nothing is needed for functions: the one bored has (`touch_updated_at`, a
-- trigger function) runs through the tables' triggers, and PUBLIC may execute
-- functions by default.
