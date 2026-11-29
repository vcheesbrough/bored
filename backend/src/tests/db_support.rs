//! The per-test Postgres database (card #471). Test-only, and in the test
//! tree so the "every database call is traced" scan (which covers product
//! code) does not read it.

use crate::config::{DatabaseConfig, ServerRoleConfig};
use crate::db::{Db, pool_options, quiet, with_session_limits};
use crate::migrate::{SERVER_ROLE, migrator};

/// The password every test gives the server's database role (card #642).
///
/// One value for the whole suite, on purpose: the role is cluster-global and
/// the tests share one Postgres server, so every `migrate::run` in every test
/// sets the *same* role's password. With one value they all set the same
/// thing and the order they run in cannot matter; a test that used its own
/// would lock every other test's login out mid-run.
///
/// It also means a test run changes something outside its own `bored_test_*`
/// databases: `bored_app`'s password on whichever server `DATABASE_URL`
/// names. On the throwaway server from `scripts/with-test-postgres.sh` that
/// is nothing. On a development Postgres whose backend logs in as
/// `bored_app`, re-run `bored-backend migrate` afterwards to put that
/// environment's own password back.
pub(crate) const TEST_SERVER_ROLE_PASSWORD: &str = "bored-test-server-role";

/// The `server-role` config group a test hands `migrate::run`.
pub(crate) fn test_server_role() -> ServerRoleConfig {
    ServerRoleConfig {
        password: TEST_SERVER_ROLE_PASSWORD.to_string(),
    }
}

/// A fresh, fully migrated database of its own for one test, on a pool that
/// acts as **the server's role** — so every test that drives the API through
/// this pool also proves the role's grants are enough for it (card #642).
///
/// Tests may apply migrations directly (the `migrations` skill allows it);
/// only the server is barred from it. This uses the same [`migrator`] the
/// `migrate` step runs, so tests see the schema production does. The
/// migrations run as the owner (the `DATABASE_URL` login), on a pool that is
/// then closed; what is returned connects as that same login and at once
/// drops to [`SERVER_ROLE`] with `SET ROLE`, which applies exactly the role's
/// privileges without needing its password. (A real login as the role is
/// what `migrate/tests.rs` and e2e cover.)
///
/// A test that has to do something the server may not — create a table,
/// write `_sqlx_migrations` — says so by taking [`as_owner`] on one
/// connection, or by using [`empty_test_database`]'s owner pool.
pub(crate) async fn connect_test() -> Result<Db, sqlx::Error> {
    let (owner, config) = empty_test_database().await?;
    migrator().run(&owner).await?;
    owner.close().await;

    let url = std::env::var("DATABASE_URL").expect("checked by empty_test_database");
    let options: sqlx::postgres::PgConnectOptions = url.parse()?;
    let pool = pool_options(TEST_POOL_CONNECTIONS)
        // Runs once on each new connection, before the pool hands it out.
        .after_connect(|connection, _meta| {
            Box::pin(async move {
                // The role name is a constant of this crate, not input.
                sqlx::query(sqlx::AssertSqlSafe(format!("SET ROLE {SERVER_ROLE}")))
                    .execute(connection)
                    .await
                    .map(|_| ())
            })
        })
        .connect_lazy_with(with_session_limits(quiet(options)).database(&config.name));
    // As `connect` does, so the pool gauge has something to report in tests.
    crate::observability::metrics::watch_pool(pool.clone());
    Ok(pool)
}

/// As [`connect_test`] — a fresh, fully migrated database — but on a pool
/// that stays the **owner** (the `DATABASE_URL` login, a superuser). For
/// tests that are about the database itself rather than the server: role
/// catalogues, grants, what another role may do.
pub(crate) async fn connect_test_as_owner() -> Result<Db, sqlx::Error> {
    let (owner, _) = empty_test_database().await?;
    migrator().run(&owner).await?;
    Ok(owner)
}

/// One connection from a [`connect_test`] pool, switched back to the owner
/// (the session's own login) for the rest of its life — for the setup a test
/// needs that the server's role is not allowed. Detached from the pool, so
/// the switch can never leak into a connection another query borrows.
pub(crate) async fn as_owner(db: &Db) -> sqlx::PgConnection {
    let mut connection = db.acquire().await.expect("connection").detach();
    sqlx::query("RESET ROLE")
        .execute(&mut connection)
        .await
        .expect("RESET ROLE");
    connection
}

/// Three connections per test: enough for the concurrency tests, and small
/// enough that a parallel suite stays well under the server's limit.
const TEST_POOL_CONNECTIONS: u32 = 3;

/// A fresh database of its own for one test, with **nothing** applied — what
/// a deploy that skipped `migrate` would hand the server (card #640) — and
/// the `database` config group that names it, for tests that go through the
/// production connect path (`db::connect`, `migrate::run`). Both the pool
/// and the config are the **owner's** login (`DATABASE_URL`'s).
///
/// Tests run in parallel, so each gets a new database
/// (`bored_test_<ulid>`) created on the server `DATABASE_URL` names, rather
/// than sharing one and cleaning up between tests. The databases are left
/// behind: CI's Postgres is a throwaway container (`scripts/with-test-postgres.sh`),
/// and a local one can be dropped wholesale.
///
/// A missing `DATABASE_URL` is a panic with instructions rather than a skip:
/// nearly every backend test needs the database, so silently skipping them
/// would turn the suite green by testing nothing.
pub(crate) async fn empty_test_database() -> Result<(Db, DatabaseConfig), sqlx::Error> {
    use sqlx::{ConnectOptions as _, Connection as _};

    let url = std::env::var("DATABASE_URL").expect(
        "backend tests need Postgres: run them through `scripts/with-test-postgres.sh`, \
         or set DATABASE_URL to a server this user may CREATE DATABASE on",
    );
    let admin = with_session_limits(quiet(url.parse()?));
    let name = format!(
        "bored_test_{}",
        ulid::Ulid::new().to_string().to_lowercase()
    );

    let mut connection = admin.connect().await?;
    // Identifiers cannot be bound as parameters; `name` is built above from a
    // ULID (`[0-9a-z]` only), so formatting it in is safe.
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&mut connection)
        .await?;
    connection.close().await?;

    // The same server and login, as the `database` config group would name
    // them, so a test can hand it to the production connect path.
    let parsed = url::Url::parse(&url).expect("DATABASE_URL is a URL");
    let config = DatabaseConfig {
        host: parsed
            .host_str()
            .expect("DATABASE_URL names a host")
            .to_string(),
        port: parsed.port().unwrap_or(5432),
        name: name.clone(),
        user: parsed.username().to_string(),
        password: parsed.password().unwrap_or_default().to_string(),
    };

    let pool = pool_options(TEST_POOL_CONNECTIONS).connect_lazy_with(admin.database(&name));
    Ok((pool, config))
}
