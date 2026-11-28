//! Tests for the migrate step and the server's check of it (card #640).
//!
//! The database tests go through the production entry points — `db::connect`
//! (what the server runs at startup) and `migrate::run` (what
//! `bored-backend migrate` runs) — against a database of their own from
//! `db_support::empty_test_database`. Expected counts come from the
//! migration files on disk, not from the migrator under test.

use super::*;
use crate::tests::db_support::{empty_test_database, test_server_role};

/// How many up migrations ship in `backend/migrations/`, counted from the
/// directory itself — an oracle independent of `sqlx::migrate!`.
fn migration_files() -> usize {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let count = std::fs::read_dir(dir)
        .expect("read migrations dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("utf-8")
        })
        .filter(|name| name.ends_with(".sql") && !name.ends_with(".down.sql"))
        .count();
    // Non-degenerate: a test that expects 0 pending proves nothing.
    assert!(count >= 2, "only {count} migration files found");
    count
}

/// The first migration's version, from its file name (`<version>_<name>.sql`).
fn first_version() -> i64 {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut versions: Vec<i64> = std::fs::read_dir(dir)
        .expect("read migrations dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("utf-8")
        })
        .filter_map(|name| name.split('_').next()?.parse().ok())
        .collect();
    versions.sort_unstable();
    versions[0]
}

/// Every applied row, in a form two runs can be compared by: `installed_on`
/// changes if a migration is ever re-applied, so equal snapshots mean the
/// second run touched nothing.
async fn applied_snapshot(db: &Db) -> Vec<(i64, String, Vec<u8>, bool)> {
    sqlx::query_as(
        "SELECT version, installed_on::text, checksum, success \
         FROM _sqlx_migrations ORDER BY version",
    )
    .fetch_all(db)
    .await
    .expect("read _sqlx_migrations")
}

/// Whether sqlx's bookkeeping table exists at all — i.e. whether anything has
/// ever migrated this database.
async fn migrations_table_exists(db: &Db) -> bool {
    sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
        .fetch_one(db)
        .await
        .expect("to_regclass")
}

// ── The comparison rules, without a database ─────────────────────────────────

/// The applied rows a fully migrated database has: every embedded migration,
/// with its own checksum, finished.
fn all_applied() -> Vec<Applied> {
    migrator()
        .iter()
        .map(|migration| Applied {
            version: migration.version,
            checksum: migration.checksum.to_vec(),
            success: true,
        })
        .collect()
}

#[test]
fn a_fully_migrated_database_is_current() {
    let status = compare(&migrator(), &all_applied());
    assert_eq!(status, SchemaStatus::default());
    assert_eq!(status.verdict(), Ok(()));
}

#[test]
fn nothing_applied_is_every_migration_pending() {
    let status = compare(&migrator(), &[]);
    assert_eq!(status.pending, migration_files());
    assert_eq!(
        status.verdict(),
        Err(SchemaError::Pending(migration_files()))
    );
}

#[test]
fn an_unknown_applied_migration_is_tolerated() {
    // What a newer release's `migrate` leaves behind, seen by this (older)
    // binary: a rollback, not an error.
    let mut applied = all_applied();
    applied.push(Applied {
        version: 99_991_231_000_000,
        checksum: vec![0],
        success: true,
    });
    assert_eq!(compare(&migrator(), &applied).verdict(), Ok(()));
}

#[test]
fn a_changed_checksum_is_refused() {
    let mut applied = all_applied();
    applied[0].checksum = vec![0];
    assert_eq!(
        compare(&migrator(), &applied).verdict(),
        Err(SchemaError::Changed(1))
    );
}

#[test]
fn a_failed_migration_is_refused_and_outranks_pending() {
    // One migration left failed, the rest never applied: re-running
    // `migrate` cannot fix that, so the verdict names the failure.
    let applied = vec![Applied {
        success: false,
        ..all_applied().remove(0)
    }];
    let status = compare(&migrator(), &applied);
    assert_eq!(status.dirty, 1);
    assert_eq!(status.pending, migration_files() - 1);
    assert_eq!(status.verdict(), Err(SchemaError::Dirty(1)));
}

#[test]
fn the_pending_refusal_names_migrate() {
    let message = SchemaError::Pending(2).to_string();
    assert!(message.contains("bored-backend migrate"), "{message}");
    assert_eq!(SchemaError::Pending(2).error_type(), "migration_pending");
}

// ── Against Postgres ─────────────────────────────────────────────────────────

/// The server refuses a database `migrate` has not run on, naming `migrate`,
/// and changes nothing while refusing. Then the same for a database that is
/// only part of the way there. The control at the end: once `migrate` has
/// run, the same connect succeeds.
#[tokio::test]
async fn the_server_refuses_a_database_with_pending_migrations() {
    let (pool, config) = empty_test_database().await.expect("test database");

    let refused = crate::db::connect(&config).await.err();
    assert_eq!(refused, Some(SchemaError::Pending(migration_files())));
    assert!(
        !migrations_table_exists(&pool).await,
        "the server's check must not create sqlx's table, let alone migrate"
    );

    // Part-way: only the first migration applied.
    migrator()
        .run_to(first_version(), &pool)
        .await
        .expect("apply the first migration");
    let refused = crate::db::connect(&config).await.err();
    assert_eq!(refused, Some(SchemaError::Pending(migration_files() - 1)));

    // Control: the check passes once `migrate` has done its job.
    run(&config, &test_server_role()).await.expect("migrate");
    crate::db::connect(&config)
        .await
        .expect("the server starts on a migrated database");
}

/// `migrate` applies everything the first time, and nothing the second: the
/// applied rows — `installed_on` included — are identical after the second
/// run. Every redeploy of the same image is that second run.
#[tokio::test]
async fn migrate_run_twice_is_a_no_op() {
    let (pool, config) = empty_test_database().await.expect("test database");

    run(&config, &test_server_role())
        .await
        .expect("first migrate");
    let first = applied_snapshot(&pool).await;
    // Control: the first run really did apply every migration, so the
    // equality below is not two empty lists.
    assert_eq!(first.len(), migration_files());
    assert!(first.iter().all(|(_, _, _, success)| *success));

    run(&config, &test_server_role())
        .await
        .expect("second migrate");
    assert_eq!(applied_snapshot(&pool).await, first);
}

/// A rollback: an older image's `migrate` — and then its server — run
/// against a database a newer release migrated. Both accept it. The control
/// is sqlx's default migrator, which refuses the very same state, so the
/// test is really exercising `set_ignore_missing`.
#[tokio::test]
async fn an_older_release_tolerates_newer_state() {
    let (pool, config) = empty_test_database().await.expect("test database");
    run(&config, &test_server_role()).await.expect("migrate");
    // What a newer release's `migrate` leaves behind.
    sqlx::query(
        "INSERT INTO _sqlx_migrations \
         (version, description, success, checksum, execution_time) \
         VALUES (99991231000000, 'from a newer release', TRUE, '\\x00', 0)",
    )
    .execute(&pool)
    .await
    .expect("record a newer migration");

    run(&config, &test_server_role())
        .await
        .expect("an older migrate tolerates a newer applied migration");
    crate::db::connect(&config)
        .await
        .expect("an older server tolerates a newer applied migration");

    // Control: without `set_ignore_missing`, sqlx refuses this database.
    let strict = sqlx::migrate!("./migrations");
    assert!(matches!(
        strict.run(&pool).await,
        Err(MigrateError::VersionMissing(99_991_231_000_000))
    ));
}

/// An applied migration whose recorded checksum differs from the file's:
/// both the server and `migrate` refuse it, with the class that says so.
#[tokio::test]
async fn a_changed_migration_stops_both_migrate_and_the_server() {
    let (pool, config) = empty_test_database().await.expect("test database");
    run(&config, &test_server_role()).await.expect("migrate");
    sqlx::query("UPDATE _sqlx_migrations SET checksum = '\\x00' WHERE version = $1")
        .bind(first_version())
        .execute(&pool)
        .await
        .expect("corrupt a checksum");

    assert_eq!(
        crate::db::connect(&config).await.err(),
        Some(SchemaError::Changed(1))
    );
    // Under a capturing subscriber, as every test that reaches the step's
    // failure line must be: with exactly one scoped subscriber alive,
    // tracing-core caches a callsite's interest from whichever thread
    // registers it first, so a run here with no subscriber could leave that
    // line switched off for `migrate_logs_why_it_failed` running alongside.
    let (outcome, logs) = crate::tests::capture_logs_async(run(&config, &test_server_role())).await;
    assert_eq!(outcome, Err(SchemaError::Changed(1)));
    assert!(logs.contains("error.type=\"migration_changed\""), "{logs}");
}

/// A migration left failed (`success = false`) by an earlier `migrate`.
#[tokio::test]
async fn a_dirty_migration_stops_the_server() {
    let (pool, config) = empty_test_database().await.expect("test database");
    run(&config, &test_server_role()).await.expect("migrate");
    sqlx::query("UPDATE _sqlx_migrations SET success = FALSE WHERE version = $1")
        .bind(first_version())
        .execute(&pool)
        .await
        .expect("mark a migration failed");

    assert_eq!(
        crate::db::connect(&config).await.err(),
        Some(SchemaError::Dirty(1))
    );
}

/// An unreachable database fails `migrate` with the database's class, and
/// the failure is logged with its `error.type` — the line an operator reads
/// in `docker logs` of the exited container.
#[tokio::test]
async fn migrate_logs_why_it_failed() {
    let (_pool, mut config) = empty_test_database().await.expect("test database");
    // Nothing listens on port 1.
    config.host = "127.0.0.1".to_string();
    config.port = 1;

    let (outcome, logs) = crate::tests::capture_logs_async(run(&config, &test_server_role())).await;
    assert_eq!(
        outcome,
        Err(SchemaError::Database(ErrorType::DbUnavailable))
    );
    assert!(logs.contains("migrate step failed"), "{logs}");
    assert!(logs.contains("error.type=\"db_unavailable\""), "{logs}");
    assert!(!logs.contains("migrations complete"), "{logs}");
}

// ── The server's role and its login (card #642) ──────────────────────────────

/// The `database` config group the server would be given for the database
/// `owner` names: the same server and database, the read/write role, and
/// `password`.
fn server_login(owner: &DatabaseConfig, password: &str) -> DatabaseConfig {
    DatabaseConfig {
        // Spelled out: the role the migration creates, not the constant.
        user: "bored_app".to_string(),
        password: password.to_string(),
        ..owner.clone()
    }
}

/// The SQLSTATE of a failed statement.
fn sqlstate(error: &sqlx::Error) -> Option<String> {
    match error {
        sqlx::Error::Database(database) => database.code().map(|code| code.into_owned()),
        _ => None,
    }
}

/// `migrate` end to end, then the server's own startup path with the
/// server's own login: it connects (so the password `migrate` set is the one
/// config named), passes the schema check, reads and writes rows — and can
/// neither change the schema nor get back to the owner. A second `migrate`
/// leaves the login working: every redeploy is that second run.
#[tokio::test]
async fn migrate_gives_the_server_role_a_login_that_cannot_change_the_schema() {
    use crate::tests::db_support::TEST_SERVER_ROLE_PASSWORD;

    let (_owner_pool, owner) = empty_test_database().await.expect("test database");
    let (outcome, logs) = crate::tests::capture_logs_async(run(&owner, &test_server_role())).await;
    outcome.expect("migrate");
    assert!(
        logs.contains("the server's database role can log in"),
        "{logs}"
    );
    // Neither password is ever a log field.
    assert!(!logs.contains(TEST_SERVER_ROLE_PASSWORD), "{logs}");
    assert!(!logs.contains(owner.password.as_str()), "{logs}");

    for round in ["after the first migrate", "after a second migrate"] {
        // `db::connect` is what the server runs at startup: a real login as
        // the role, then `migrate::verify`.
        let db = crate::db::connect(&server_login(&owner, TEST_SERVER_ROLE_PASSWORD))
            .await
            .unwrap_or_else(|error| panic!("the server connects {round}: {error}"));
        // A login, not a `SET ROLE`: the session itself is the role's.
        let (current, session): (String, String) =
            sqlx::query_as("SELECT current_user::text, session_user::text")
                .fetch_one(&db)
                .await
                .expect("who am I");
        assert_eq!(
            (current.as_str(), session.as_str()),
            ("bored_app", "bored_app")
        );

        // Rows are its to read and write…
        let id = format!("b-{}", ulid::Ulid::new().to_string().to_lowercase());
        sqlx::query("INSERT INTO boards (id, name) VALUES ($1, $1)")
            .bind(&id)
            .execute(&db)
            .await
            .expect("the role writes rows");

        // …the schema is not, and there is no way back to the owner.
        for statement in [
            "CREATE TABLE sneaky (id int)".to_string(),
            "DROP TABLE cards".to_string(),
            "SELECT pg_read_file('PG_VERSION', 0, 10)".to_string(),
            // The owner's name comes from `DATABASE_URL`, the test's own
            // configuration, so formatting it in is safe.
            format!("SET ROLE {}", owner.user),
            format!("SET SESSION AUTHORIZATION {}", owner.user),
        ] {
            let error = sqlx::query(sqlx::AssertSqlSafe(statement.clone()))
                .execute(&db)
                .await
                .expect_err(&statement);
            assert_eq!(sqlstate(&error).as_deref(), Some("42501"), "{statement}");
        }
        db.close().await;

        run(&owner, &test_server_role())
            .await
            .expect("migrate again");
    }

    // Control: the password is really checked — a wrong one is refused, so
    // the connects above prove `migrate` set the configured password.
    let refused = crate::db::connect(&server_login(&owner, "not-the-password")).await;
    assert!(
        matches!(refused, Err(SchemaError::Database(_))),
        "a wrong password must not connect"
    );
}

/// One role for the test below, created without a login as the migration
/// creates the server's, and dropped by the caller.
async fn probe_role(owner: &Db) -> String {
    // A ULID is `[0-9a-z]` only, so formatting the name in is safe.
    let role = format!(
        "role_probe_{}",
        ulid::Ulid::new().to_string().to_lowercase()
    );
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE ROLE {role} NOLOGIN")))
        .execute(owner)
        .await
        .expect("create the probe role");
    role
}

/// Whether `role` can log in to `owner`'s database with `password`.
async fn can_log_in(owner: &DatabaseConfig, role: &str, password: &str) -> bool {
    let login = DatabaseConfig {
        user: role.to_string(),
        password: password.to_string(),
        ..owner.clone()
    };
    let pool = crate::db::open(&login, 1);
    let answer = sqlx::query("SELECT 1").execute(&pool).await.is_ok();
    pool.close().await;
    answer
}

/// Rotation, and quoting, on a throwaway role — the real one is shared by
/// every test on the server, so its password cannot be changed here. The
/// same function `migrate` runs, aimed at the probe:
///
/// * a role that could not log in can, with exactly the password given;
/// * a second call with another password **replaces** the first (the old
///   one stops working — that is what makes a rotation real);
/// * a password made of the characters that break hand-built SQL is set
///   verbatim, and never reaches a log line.
#[tokio::test]
async fn setting_a_role_login_replaces_the_password_and_quotes_it() {
    let (owner_pool, owner) = empty_test_database().await.expect("test database");
    let role = probe_role(&owner_pool).await;
    assert!(
        !can_log_in(&owner, &role, "first").await,
        "NOLOGIN to begin with"
    );

    set_role_login(&owner_pool, &role, "first")
        .await
        .expect("set");
    assert!(can_log_in(&owner, &role, "first").await);
    assert!(!can_log_in(&owner, &role, "second").await);

    set_role_login(&owner_pool, &role, "second")
        .await
        .expect("rotate");
    assert!(can_log_in(&owner, &role, "second").await);
    assert!(
        !can_log_in(&owner, &role, "first").await,
        "the old password is gone"
    );

    // Quotes, a backslash, a dollar-quote, a statement terminator and a
    // comment: everything a hand-quoted literal would trip over.
    let awkward = r#"it's "q" \ $$ $1 ; DROP ROLE x; -- é"#;
    let (outcome, logs) =
        crate::tests::capture_logs_async(set_role_login(&owner_pool, &role, awkward)).await;
    outcome.expect("an awkward password is set, not interpreted");
    assert!(can_log_in(&owner, &role, awkward).await);
    assert!(!can_log_in(&owner, &role, "it").await);
    assert!(!logs.contains("DROP ROLE"), "{logs}");

    // The transaction's `SET LOCAL`s ended with it: the pooled connections
    // are back to the server's own logging settings.
    let default: String =
        sqlx::query_scalar("SELECT reset_val FROM pg_settings WHERE name = 'log_statement'")
            .fetch_one(&owner_pool)
            .await
            .expect("default");
    for _ in 0..MIGRATE_CONNECTIONS {
        let current: String = sqlx::query_scalar("SHOW log_statement")
            .fetch_one(&owner_pool)
            .await
            .expect("SHOW");
        assert_eq!(current, default);
    }

    sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {role}")))
        .execute(&owner_pool)
        .await
        .expect("drop the probe role");
}

/// A role is one row for the whole cluster and `ALTER ROLE` does not lock
/// it, so without the catalogue lock in `set_role_login` concurrent calls
/// fail with `tuple concurrently updated`. Eight at once, on separate
/// connections, all succeed. (Control, run by hand when this was written:
/// with the `LOCK TABLE` removed this test fails.)
#[tokio::test]
async fn concurrent_role_logins_do_not_collide() {
    let (owner_pool, owner) = empty_test_database().await.expect("test database");
    let role = probe_role(&owner_pool).await;
    // A pool wide enough that the eight really run side by side.
    let wide = crate::db::open(&owner, 8);

    let results =
        futures_util::future::join_all((0..8).map(|_| set_role_login(&wide, &role, "same"))).await;
    for result in results {
        result.expect("every concurrent run succeeds");
    }
    assert!(can_log_in(&owner, &role, "same").await);

    wide.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {role}")))
        .execute(&owner_pool)
        .await
        .expect("drop the probe role");
}

/// The `roles` step failing — here because the role does not exist, as it
/// would not if the migration that creates it had been removed. What an
/// operator reads when a deploy stops at this step:
///
/// * the steps return `Err`, which is `migrate`'s non-zero exit — and the
///   `schema` step before it had succeeded, so it is this step's failure;
/// * the failure line names the step and the error's class, and neither it
///   nor anything else logged carries the password;
/// * "migrations complete" is not claimed.
#[tokio::test]
async fn a_failed_roles_step_fails_migrate_and_logs_its_class_only() {
    let (pool, _owner) = empty_test_database().await.expect("test database");
    let password = "never-print-this-9c41";

    let (outcome, logs) =
        crate::tests::capture_logs_async(steps(&pool, "no_such_role_for_bored_tests", password))
            .await;
    // A role that is not there is Postgres's `42704`: a database error.
    assert_eq!(outcome, Err(SchemaError::Database(ErrorType::DbEngine)));
    assert!(
        logs.contains("migrate step complete: schema is current"),
        "{logs}"
    );
    assert!(logs.contains("migrate step failed"), "{logs}");
    assert!(logs.contains("bored.migrate.step=\"roles\""), "{logs}");
    assert!(logs.contains("error.type=\"db_engine\""), "{logs}");
    assert!(
        !logs.contains("the server's database role can log in"),
        "{logs}"
    );
    assert!(!logs.contains(password), "{logs}");

    // Control: the same steps, same database, with the role the migration
    // really creates — so the failure above was the missing role.
    steps(
        &pool,
        SERVER_ROLE,
        crate::tests::db_support::TEST_SERVER_ROLE_PASSWORD,
    )
    .await
    .expect("the steps succeed for the real role");
}

/// A failed `schema` step stops `migrate` there: the `roles` step does not
/// run, so a database whose schema is in doubt is not handed a login.
#[tokio::test]
async fn the_roles_step_does_not_run_after_a_failed_schema_step() {
    let (pool, _owner) = empty_test_database().await.expect("test database");
    // A throwaway role, so "did the step run" can be read from the catalogue
    // without touching the role every other test shares.
    let role = probe_role(&pool).await;
    steps(&pool, &role, "first").await.expect("migrate");
    sqlx::query("UPDATE _sqlx_migrations SET checksum = '\\x00' WHERE version = $1")
        .bind(first_version())
        .execute(&pool)
        .await
        .expect("corrupt a checksum");
    let password_before: String =
        sqlx::query_scalar("SELECT rolpassword FROM pg_authid WHERE rolname = $1")
            .bind(&role)
            .fetch_one(&pool)
            .await
            .expect("stored verifier");

    let (outcome, logs) = crate::tests::capture_logs_async(steps(&pool, &role, "second")).await;
    assert_eq!(outcome, Err(SchemaError::Changed(1)));
    assert!(!logs.contains("bored.migrate.step=\"roles\""), "{logs}");
    let password_after: String =
        sqlx::query_scalar("SELECT rolpassword FROM pg_authid WHERE rolname = $1")
            .bind(&role)
            .fetch_one(&pool)
            .await
            .expect("stored verifier");
    assert_eq!(password_after, password_before, "the role was not touched");

    // Control: had the step run, the stored verifier would have changed (a
    // new salt every time), so the equality above could have failed.
    set_role_login(&pool, &role, "second").await.expect("set");
    let password_set: String =
        sqlx::query_scalar("SELECT rolpassword FROM pg_authid WHERE rolname = $1")
            .bind(&role)
            .fetch_one(&pool)
            .await
            .expect("stored verifier");
    assert_ne!(password_set, password_before);

    sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {role}")))
        .execute(&pool)
        .await
        .expect("drop the probe role");
}
