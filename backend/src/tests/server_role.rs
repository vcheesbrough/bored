//! The read/write role the server connects as (card #642,
//! `backend/migrations/20261128120000_server_role.sql`).
//!
//! `db::connect_test` hands every test a pool that already acts as this role
//! (`SET ROLE`, see `db_support`), so the rest of the suite is the evidence
//! that its grants are *enough*: every route runs under it. The tests here
//! hold the other side — what the role must **not** be able to do — and pin
//! the few grants a route test could stop exercising without anyone noticing.
//!
//! `SET ROLE` applies exactly the role's privileges, but the session still
//! belongs to the login that opened it, which could `RESET ROLE`. What a
//! *real* login as the role can and cannot do — the password, and that there
//! is no way back to the owner — is `migrate/tests.rs`'s
//! `migrate_gives_the_server_role_a_login_that_cannot_change_the_schema`.

use super::*;
use crate::tests::db_support::{as_owner, connect_test_as_owner};

/// The SQLSTATE of a failed statement.
fn sqlstate(error: &sqlx::Error) -> Option<String> {
    match error {
        sqlx::Error::Database(database) => database.code().map(|code| code.into_owned()),
        _ => None,
    }
}

/// `42501`, `insufficient_privilege`: Postgres's answer to a statement the
/// role may not run.
const INSUFFICIENT_PRIVILEGE: &str = "42501";

/// The premise of this file and of the suite's coverage claim: the default
/// test pool really is the server's role, on every connection it opens.
#[tokio::test]
async fn the_test_pool_acts_as_the_server_role() {
    let db = db::connect_test().await.expect("test db");
    // Hold several connections at once so the pool has to open more than one.
    let mut held = Vec::new();
    for _ in 0..3 {
        let mut connection = db.acquire().await.expect("connection");
        let user: String = sqlx::query_scalar("SELECT current_user::text")
            .fetch_one(&mut *connection)
            .await
            .expect("current_user");
        // Spelled out rather than `SERVER_ROLE`: the name the migration
        // creates is the oracle, not the constant under test.
        assert_eq!(user, "bored_app");
        held.push(connection);
    }

    // Control: the owner's pool is somebody else, so the assertion above is
    // not simply what every connection to this server says.
    let owner = connect_test_as_owner().await.expect("owner db");
    let user: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&owner)
        .await
        .expect("current_user");
    assert_ne!(user, "bored_app");
}

/// The constant the server defaults to and the role the migration creates are
/// one name — and the migration gives it neither a login nor a password.
#[test]
fn the_migration_creates_the_role_the_server_defaults_to() {
    let migration = include_str!("../../migrations/20261128120000_server_role.sql");
    assert_eq!(crate::migrate::SERVER_ROLE, "bored_app");
    assert_eq!(crate::config::SERVER_DATABASE_USER, "bored_app");
    assert!(
        migration.contains("CREATE ROLE bored_app NOLOGIN;"),
        "the role is created without a login"
    );
    // Comments aside, the file never sets a password: that is `migrate`'s
    // `roles` step, from config, so no password is ever in git.
    let statements: String = migration
        .lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !statements.to_uppercase().contains("PASSWORD"),
        "{statements}"
    );
    assert!(
        !statements.to_uppercase().contains(" LOGIN"),
        "{statements}"
    );
}

/// Not a superuser, and none of the attributes that would let it become one
/// or step around the grants.
#[tokio::test]
async fn the_server_role_has_no_special_attributes() {
    let owner = connect_test_as_owner().await.expect("owner db");
    let attributes: (bool, bool, bool, bool, bool) = sqlx::query_as(
        "SELECT rolsuper, rolcreaterole, rolcreatedb, rolreplication, rolbypassrls \
         FROM pg_roles WHERE rolname = 'bored_app'",
    )
    .fetch_one(&owner)
    .await
    .expect("the role exists");
    assert_eq!(attributes, (false, false, false, false, false));

    // It is a member of no other role, so it inherits nothing either.
    let memberships: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_auth_members m \
         JOIN pg_roles r ON r.oid = m.member WHERE r.rolname = 'bored_app'",
    )
    .fetch_one(&owner)
    .await
    .expect("memberships");
    assert_eq!(memberships, 0);
}

/// The acceptance line: the server's role cannot CREATE or DROP — nor alter,
/// truncate, make roles, read host files, or touch the migration records.
#[tokio::test]
async fn the_server_role_cannot_change_the_schema() {
    let db = db::connect_test().await.expect("test db");
    sqlx::query("INSERT INTO boards (id, name) VALUES ('b1', 'kept')")
        .execute(&db)
        .await
        .expect("rows are the role's to write");

    for statement in [
        // The schema.
        "CREATE TABLE sneaky (id int)",
        "DROP TABLE cards",
        "DROP TABLE boards CASCADE",
        "ALTER TABLE cards ADD COLUMN extra text",
        "ALTER TABLE cards DISABLE TRIGGER cards_touch_updated_at",
        "CREATE INDEX sneaky_index ON cards (body)",
        "DROP INDEX cards_column_position",
        "DROP SEQUENCE card_number_seq CASCADE",
        "CREATE FUNCTION sneaky() RETURNS int LANGUAGE sql AS 'SELECT 1'",
        "DROP FUNCTION touch_updated_at() CASCADE",
        "CREATE SCHEMA sneaky",
        "DROP SCHEMA public CASCADE",
        // More than a row at a time.
        "TRUNCATE audit_log",
        // The cluster.
        "CREATE ROLE sneaky_role",
        "ALTER ROLE bored_app SUPERUSER",
        "ALTER ROLE bored_app CREATEROLE",
        "CREATE DATABASE sneaky_db",
        // The host (what a superuser login could do).
        "SELECT pg_read_file('PG_VERSION', 0, 10)",
        "COPY boards TO PROGRAM 'true'",
        // The server log's settings (what `migrate` itself changes).
        "SET log_statement = 'none'",
        // sqlx's records: the server's startup check reads them and only
        // `migrate` writes them.
        "INSERT INTO _sqlx_migrations \
         (version, description, success, checksum, execution_time) \
         VALUES (1, 'forged', TRUE, '\\x00', 0)",
        "UPDATE _sqlx_migrations SET success = FALSE",
        "DELETE FROM _sqlx_migrations",
    ] {
        let error = sqlx::query(statement)
            .execute(&db)
            .await
            .expect_err(statement);
        assert_eq!(
            sqlstate(&error).as_deref(),
            Some(INSUFFICIENT_PRIVILEGE),
            "{statement}"
        );
    }

    // Nothing changed underneath…
    let name: String = sqlx::query_scalar("SELECT name FROM boards WHERE id = 'b1'")
        .fetch_one(&db)
        .await
        .expect("the table and its row are still there");
    assert_eq!(name, "kept");

    // …and the control: the same kind of statement is fine for the owner, in
    // this very database — so each refusal above was about the role, not
    // about the statement.
    let mut owner = as_owner(&db).await;
    for statement in [
        "CREATE TABLE allowed (id int)",
        "DROP TABLE allowed",
        "SELECT pg_read_file('PG_VERSION', 0, 10)",
        "UPDATE _sqlx_migrations SET success = success",
    ] {
        sqlx::query(statement)
            .execute(&mut owner)
            .await
            .expect(statement);
    }
}

/// The server's startup check works under the role: it can read sqlx's
/// records (and only read them — see above).
#[tokio::test]
async fn the_startup_check_passes_as_the_server_role() {
    let db = db::connect_test().await.expect("test db");
    crate::migrate::verify(&db)
        .await
        .expect("the role can read _sqlx_migrations");

    // Control: `verify` is really reading the table under this role — take
    // the grant away and the same call fails, as a database error.
    let mut owner = as_owner(&db).await;
    sqlx::query("REVOKE SELECT ON _sqlx_migrations FROM bored_app")
        .execute(&mut owner)
        .await
        .expect("revoke");
    assert!(matches!(
        crate::migrate::verify(&db).await,
        Err(crate::migrate::SchemaError::Database(_))
    ));
}

/// The sequence grants, each by the statement that needs it: `nextval`
/// (USAGE) for a new card's number, `last_value` (SELECT) and `setval`
/// (UPDATE) for the restore that moves the sequence past a kept number
/// (`audit.rs`). A route test covers the restore end to end; this names the
/// privilege if one is ever dropped.
#[tokio::test]
async fn the_server_role_can_use_and_move_the_card_number_sequence() {
    let db = db::connect_test().await.expect("test db");
    let first: i64 = sqlx::query_scalar("SELECT nextval('card_number_seq')")
        .fetch_one(&db)
        .await
        .expect("USAGE: nextval");
    sqlx::query("SELECT setval('card_number_seq', $1)")
        .bind(first + 100)
        .execute(&db)
        .await
        .expect("UPDATE: setval");
    let last: i64 = sqlx::query_scalar("SELECT last_value FROM card_number_seq")
        .fetch_one(&db)
        .await
        .expect("SELECT: last_value");
    assert_eq!(last, first + 100);
}

/// Default privileges cover what a *later* migration creates, so no future
/// migration has to remember a GRANT for the server.
#[tokio::test]
async fn tables_and_sequences_created_later_are_the_servers_to_use() {
    let db = db::connect_test().await.expect("test db");
    let mut owner = as_owner(&db).await;
    // As a later migration would: run by the owner, after this one.
    for statement in [
        "CREATE SEQUENCE added_later_seq",
        "CREATE TABLE added_later (id bigint PRIMARY KEY DEFAULT nextval('added_later_seq'), note text)",
    ] {
        sqlx::query(statement)
            .execute(&mut owner)
            .await
            .expect(statement);
    }

    let id: i64 = sqlx::query_scalar("INSERT INTO added_later (note) VALUES ('a') RETURNING id")
        .fetch_one(&db)
        .await
        .expect("INSERT, and nextval through the default");
    sqlx::query("UPDATE added_later SET note = 'b' WHERE id = $1")
        .bind(id)
        .execute(&db)
        .await
        .expect("UPDATE");
    let note: String = sqlx::query_scalar("SELECT note FROM added_later WHERE id = $1")
        .bind(id)
        .fetch_one(&db)
        .await
        .expect("SELECT");
    assert_eq!(note, "b");
    sqlx::query("DELETE FROM added_later WHERE id = $1")
        .bind(id)
        .execute(&db)
        .await
        .expect("DELETE");

    // Still rows only: the new table is no more the role's to drop than the
    // old ones.
    let error = sqlx::query("DROP TABLE added_later")
        .execute(&db)
        .await
        .expect_err("not the owner");
    assert_eq!(sqlstate(&error).as_deref(), Some(INSUFFICIENT_PRIVILEGE));
}
