//! Per-DTO config tests.
//!
//! These drive the real layering (in-memory defaults + the `BORED__` environment
//! source) but inject the environment map explicitly rather than mutating the
//! process environment, so the tests stay deterministic under parallel execution.

use std::collections::HashMap;

use serial_test::serial;

use super::*;

/// Build a `config::Config` from the real defaults plus an injected env map,
/// exactly as `build_config` does minus the sovereign-config layer.
fn cfg(entries: &[(&str, &str)]) -> Config {
    let source: HashMap<String, String> = entries
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    apply_defaults(Config::builder(), SERVER_DATABASE_USER)
        .expect("defaults should apply")
        // Wrapped exactly as `build_config` wraps it, so tests exercise trimming.
        .add_source(Trimmed(env_source().source(Some(source))))
        .build()
        .expect("config should build")
}

/// As [`cfg`], but with a stand-in for the sovereign-config layer between the
/// defaults and the env source — the same order, and the same `Trimmed` wrapper,
/// that `build_config` uses when an access URL is present. Keys are the canonical
/// dotted paths the real source emits (`observability.log-level`).
fn cfg_with_sovereign(sovereign: &[(&str, &str)], env: &[(&str, &str)]) -> Config {
    let mut layer = Config::builder();
    for (key, value) in sovereign {
        layer = layer
            .set_override(*key, *value)
            .expect("sovereign fixture leaf should set");
    }
    let layer = layer.build().expect("sovereign fixture should build");

    let source: HashMap<String, String> = env
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    apply_defaults(Config::builder(), SERVER_DATABASE_USER)
        .expect("defaults should apply")
        .add_source(Trimmed(layer))
        .add_source(Trimmed(env_source().source(Some(source))))
        .build()
        .expect("config should build")
}

fn oidc_env() -> Vec<(&'static str, &'static str)> {
    vec![
        ("BORED__OIDC__ISSUER-URL", "https://auth.example/o/bored/"),
        ("BORED__OIDC__CLIENT-ID", "bored-browser"),
        ("BORED__OIDC__CLIENT-SECRET", "shhh"),
        (
            "BORED__OIDC__REDIRECT-URI",
            "https://bored.example/auth/callback",
        ),
        ("BORED__OIDC__REQUIRED-SCOPE", "bored:prod:access"),
    ]
}

/// 64 zero-padded bytes, base64-encoded — a structurally valid cookie key (the
/// same fixture value the e2e suite uses). `SessionConfig::validate` requires
/// exactly 64 decoded bytes, so tests that need a *loadable* key use this
/// rather than an arbitrary string.
const VALID_COOKIE_KEY: &str =
    "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWYwMTIzNDU2Nzg5YWJjZGVmMDEyMzQ1Njc4OWFiY2RlZg==";

fn session_env() -> Vec<(&'static str, &'static str)> {
    vec![("BORED__SESSION__COOKIE-KEY", VALID_COOKIE_KEY)]
}

fn with(
    base: Vec<(&'static str, &'static str)>,
    extra: &[(&'static str, &'static str)],
) -> Vec<(&'static str, &'static str)> {
    let mut all = base;
    all.extend_from_slice(extra);
    all
}

// ---------------------------------------------------------------------------
// oidc (required group)
// ---------------------------------------------------------------------------

#[test]
fn oidc_maps_kebab_keys_into_rich_types() {
    let config = cfg(&with(
        oidc_env(),
        &[
            (
                "BORED__OIDC__END-SESSION-URL",
                "https://auth.example/logout",
            ),
            (
                "BORED__OIDC__MCP__ISSUER-URL",
                "https://auth.example/o/mcp/",
            ),
            ("BORED__OIDC__MCP__CLIENT-ID", "bored-mcp"),
        ],
    ));
    let oidc: OidcConfig = load_group(&config, "oidc").expect("oidc group should load");

    assert_eq!(oidc.issuer_url, "https://auth.example/o/bored/");
    assert_eq!(oidc.client_id, "bored-browser");
    assert_eq!(oidc.client_secret, "shhh");
    assert_eq!(oidc.redirect_uri, "https://bored.example/auth/callback");
    assert_eq!(oidc.required_scope, "bored:prod:access");
    assert_eq!(
        oidc.end_session_url.as_deref(),
        Some("https://auth.example/logout")
    );
    assert_eq!(
        oidc.mcp.issuer_url.as_deref(),
        Some("https://auth.example/o/mcp/")
    );
    assert_eq!(oidc.mcp.client_id.as_deref(), Some("bored-mcp"));
}

#[test]
fn oidc_blank_optional_leaves_are_treated_as_absent() {
    let config = cfg(&oidc_env());
    let oidc: OidcConfig = load_group(&config, "oidc").expect("should load");

    assert!(oidc.end_session_url.is_none());
    assert!(oidc.mcp.issuer_url.is_none());
    assert!(oidc.mcp.client_id.is_none());
}

#[test]
fn oidc_missing_client_id_is_rejected() {
    let entries: Vec<_> = oidc_env()
        .into_iter()
        .filter(|(key, _)| *key != "BORED__OIDC__CLIENT-ID")
        .collect();
    let error = load_group::<OidcConfig>(&cfg(&entries), "oidc")
        .expect_err("missing client-id should be rejected");
    match error {
        ConfigError::Load { ref group, .. } => assert_eq!(group, "oidc"),
        other => panic!("expected Load, got: {other}"),
    }
}

#[test]
fn oidc_blank_client_secret_is_rejected_without_leaking_it() {
    let config = cfg(&with(oidc_env(), &[("BORED__OIDC__CLIENT-SECRET", "   ")]));
    let error =
        load_group::<OidcConfig>(&config, "oidc").expect_err("blank secret should be rejected");
    assert_eq!(
        error.to_string(),
        "invalid config `oidc.client-secret`: must not be empty"
    );
}

#[test]
fn oidc_blank_required_scope_is_rejected() {
    let config = cfg(&with(oidc_env(), &[("BORED__OIDC__REQUIRED-SCOPE", "   ")]));
    let error =
        load_group::<OidcConfig>(&config, "oidc").expect_err("blank scope should be rejected");
    assert_eq!(
        error.to_string(),
        "invalid config `oidc.required-scope`: must not be empty"
    );
}

// ---------------------------------------------------------------------------
// oidc (optional-group matrix — bored's auth-disabled dev mode)
// ---------------------------------------------------------------------------

#[test]
fn load_optional_oidc_returns_none_when_issuer_is_absent() {
    let config = cfg(&[]);
    assert!(
        load_optional_oidc(&config)
            .expect("should not error")
            .is_none()
    );
}

#[test]
fn load_optional_oidc_returns_none_when_issuer_is_blank() {
    // Mirrors `deploy/docker-compose.yml`'s `${OIDC_ISSUER_URL:-}` forwarding an
    // unset host var as an empty string rather than an absent one.
    let config = cfg(&[("BORED__OIDC__ISSUER-URL", "")]);
    assert!(
        load_optional_oidc(&config)
            .expect("should not error")
            .is_none()
    );
}

#[test]
fn load_optional_oidc_returns_some_when_issuer_is_present_and_complete() {
    let config = cfg(&oidc_env());
    let oidc = load_optional_oidc(&config)
        .expect("should not error")
        .expect("issuer present should yield Some");
    assert_eq!(oidc.client_id, "bored-browser");
}

#[test]
fn load_optional_oidc_names_the_missing_field_when_issuer_present_but_incomplete() {
    let entries: Vec<_> = oidc_env()
        .into_iter()
        .filter(|(key, _)| *key != "BORED__OIDC__REDIRECT-URI")
        .collect();
    let error = load_optional_oidc(&cfg(&entries))
        .expect_err("incomplete oidc with issuer present should be a hard error");
    match error {
        ConfigError::Load { ref group, .. } => assert_eq!(group, "oidc"),
        other => panic!("expected Load, got: {other}"),
    }
}

// ---------------------------------------------------------------------------
// session (required whenever oidc is enabled)
// ---------------------------------------------------------------------------

#[test]
fn session_maps_cookie_key() {
    let config = cfg(&session_env());
    let session: SessionConfig = load_group(&config, "session").expect("should load");
    assert_eq!(session.cookie_key, VALID_COOKIE_KEY);
}

#[test]
fn session_blank_cookie_key_is_rejected() {
    let config = cfg(&[("BORED__SESSION__COOKIE-KEY", "   ")]);
    let error = load_group::<SessionConfig>(&config, "session")
        .expect_err("blank cookie key should be rejected");
    assert_eq!(
        error.to_string(),
        "invalid config `session.cookie-key`: must not be empty"
    );
}

#[test]
fn session_cookie_key_that_is_not_valid_base64_is_rejected() {
    let config = cfg(&[("BORED__SESSION__COOKIE-KEY", "not-valid-base64!!!")]);
    let error = load_group::<SessionConfig>(&config, "session")
        .expect_err("non-base64 cookie key should be rejected");
    assert!(error.to_string().contains("session.cookie-key"));
}

#[test]
fn session_cookie_key_of_the_wrong_decoded_length_is_rejected() {
    let too_short = base64::engine::general_purpose::STANDARD.encode([9_u8; 32]);
    let config = cfg(&[("BORED__SESSION__COOKIE-KEY", too_short.as_str())]);
    let error = load_group::<SessionConfig>(&config, "session")
        .expect_err("32-byte key should be rejected");
    assert!(error.to_string().contains("64 bytes"));
}

// ---------------------------------------------------------------------------
// observability
// ---------------------------------------------------------------------------

#[test]
fn observability_defaults_apply_when_only_environment_is_set() {
    let config = cfg(&[("BORED__OBSERVABILITY__ENVIRONMENT", "dev")]);
    let observability: ObservabilityConfig =
        load_group(&config, "observability").expect("should load");

    assert_eq!(observability.environment, "dev");
    assert_eq!(observability.log_level, "info");
    // No branch unless a deploy supplies one — a local run and prod both leave
    // it unset.
    assert_eq!(observability.branch, None);
}

#[test]
fn observability_environment_overrides_defaults() {
    let config = cfg(&[
        ("BORED__OBSERVABILITY__ENVIRONMENT", "prod"),
        ("BORED__OBSERVABILITY__LOG-LEVEL", "warn"),
    ]);
    let observability: ObservabilityConfig =
        load_group(&config, "observability").expect("should load");

    assert_eq!(observability.environment, "prod");
    assert_eq!(observability.log_level, "warn");
}

#[test]
fn observability_branch_is_read_from_the_env_layer() {
    // `.woodpecker/build.yml` passes the branch only on a dev deploy, via
    // `APP_BRANCH` → `BORED__OBSERVABILITY__BRANCH`, so it arrives on this
    // layer rather than from sovereign-config (where a per-branch value would
    // have to be rewritten on every push).
    let config = cfg(&[(
        "BORED__OBSERVABILITY__BRANCH",
        "feat/iteration-61-loki-stdout-labels",
    )]);
    let observability: ObservabilityConfig =
        load_group(&config, "observability").expect("should load");
    assert_eq!(
        observability.branch.as_deref(),
        Some("feat/iteration-61-loki-stdout-labels")
    );
}

#[test]
fn observability_blank_branch_is_none() {
    // Compose passes `${APP_BRANCH:-}`, so a prod deploy — which sets no
    // branch — delivers the key as an empty string rather than omitting it.
    // That must read as "no branch", not as a branch named "".
    let config = cfg(&[("BORED__OBSERVABILITY__BRANCH", "")]);
    let observability: ObservabilityConfig =
        load_group(&config, "observability").expect("should load");
    assert_eq!(observability.branch, None);
}

#[test]
fn observability_blank_environment_override_is_rejected_by_validate() {
    let config = cfg(&[("BORED__OBSERVABILITY__ENVIRONMENT", "   ")]);
    let error = load_group::<ObservabilityConfig>(&config, "observability")
        .expect_err("blank environment should be rejected");
    assert_eq!(
        error.to_string(),
        "invalid config `observability.environment`: must not be empty"
    );
}

// ---------------------------------------------------------------------------
// blank_as_none over a fallible type
// ---------------------------------------------------------------------------

/// A stand-in group for the one thing no live config leaf exercises any more.
///
/// `blank_as_none` is generic over `T: FromStr` and maps a parse failure to a
/// serde error, but since card #412 removed `observability.loki-url` every real
/// caller is an `Option<String>` — and `String: FromStr` has `Err = Infallible`,
/// so none of them can reach that arm. The bound is kept deliberately (#415
/// brings typed optional leaves back for the OTLP endpoint), so the coercion
/// path is kept covered here rather than left to rot until then.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct TypedOptionalLeaf {
    #[serde(default, deserialize_with = "blank_as_none")]
    endpoint: Option<url::Url>,
}

#[test]
fn blank_as_none_coerces_a_fallible_type() {
    let config = cfg(&[("BORED__TYPED__ENDPOINT", "http://alloy:3100/")]);
    let group: TypedOptionalLeaf = config.get("typed").expect("should deserialize");
    assert_eq!(
        group.endpoint.as_ref().map(url::Url::as_str),
        Some("http://alloy:3100/")
    );
}

#[test]
fn blank_as_none_treats_a_blank_fallible_leaf_as_absent() {
    // The blank case short-circuits before `parse`, which is what lets a leaf be
    // "configured to nothing" without tripping the type's own parser.
    let config = cfg(&[("BORED__TYPED__ENDPOINT", "   ")]);
    let group: TypedOptionalLeaf = config.get("typed").expect("should deserialize");
    assert_eq!(group.endpoint, None);
}

#[test]
fn blank_as_none_rejects_a_malformed_fallible_leaf() {
    // The `map_err` arm: a present but unparseable value is a fail-closed
    // startup error, not a silent `None`.
    let config = cfg(&[("BORED__TYPED__ENDPOINT", "not a url")]);
    config
        .get::<TypedOptionalLeaf>("typed")
        .expect_err("a malformed value should be rejected, not dropped");
}

// ---------------------------------------------------------------------------
// database (card #471)
// ---------------------------------------------------------------------------

#[test]
fn database_loads_from_env_with_port_name_and_user_defaults() {
    let config = cfg(&[
        ("BORED__DATABASE__HOST", "bored-db"),
        ("BORED__DATABASE__PASSWORD", "s3cret"),
    ]);
    let database: DatabaseConfig = load_group(&config, "database").expect("should load");

    assert_eq!(database.host, "bored-db");
    assert_eq!(database.port, 5432);
    assert_eq!(database.name, "bored");
    // `cfg` builds the server's config: its default login is the read/write
    // role, not the schema owner (card #642). Spelled out, not the constant,
    // so the test also pins the name the migration creates.
    assert_eq!(database.user, "bored_app");
    assert_eq!(database.password, "s3cret");
}

/// The one default that differs by command (card #642): `migrate` defaults to
/// the schema owner, the server to the read/write role, and an explicit
/// `user` beats either.
#[test]
fn the_default_database_user_depends_on_the_command() {
    let env: HashMap<String, String> = [
        ("BORED__DATABASE__HOST", "bored-db"),
        ("BORED__DATABASE__PASSWORD", "s3cret"),
    ]
    .iter()
    .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
    .collect();
    let user_for = |default_user: &str, env: &HashMap<String, String>| {
        let config = apply_defaults(Config::builder(), default_user)
            .expect("defaults should apply")
            .add_source(Trimmed(env_source().source(Some(env.clone()))))
            .build()
            .expect("config should build");
        load_group::<DatabaseConfig>(&config, "database")
            .expect("should load")
            .user
    };
    assert_eq!(user_for(OWNER_DATABASE_USER, &env), "bored");
    assert_eq!(user_for(SERVER_DATABASE_USER, &env), "bored_app");

    let mut overridden = env.clone();
    overridden.insert("BORED__DATABASE__USER".to_string(), "someone".to_string());
    assert_eq!(user_for(OWNER_DATABASE_USER, &overridden), "someone");
    assert_eq!(user_for(SERVER_DATABASE_USER, &overridden), "someone");
}

// ---------------------------------------------------------------------------
// server-role (card #642) — read by `migrate` only
// ---------------------------------------------------------------------------

#[test]
fn server_role_loads_from_env_and_from_the_store() {
    // The snake_case spelling a shell (and compose) can actually set.
    let from_env = cfg(&[("BORED__SERVER_ROLE__PASSWORD", "from-env")]);
    let role: ServerRoleConfig = load_group(&from_env, "server-role").expect("should load");
    assert_eq!(role.password, "from-env");

    let from_store = cfg_with_sovereign(&[("server-role.password", "from-the-store")], &[]);
    let role: ServerRoleConfig = load_group(&from_store, "server-role").expect("should load");
    assert_eq!(role.password, "from-the-store");
}

/// No default and no "skip": a `migrate` without the password must fail,
/// not leave the server's role without a login (or with an old password).
#[test]
fn server_role_without_a_password_fails_to_load() {
    let absent = cfg(&[]);
    assert!(load_group::<ServerRoleConfig>(&absent, "server-role").is_err());

    let blank = cfg(&[("BORED__SERVER_ROLE__PASSWORD", "   ")]);
    assert!(load_group::<ServerRoleConfig>(&blank, "server-role").is_err());

    // The database password is not a fallback for it.
    let only_database = cfg(&[
        ("BORED__DATABASE__HOST", "bored-db"),
        ("BORED__DATABASE__PASSWORD", "s3cret"),
    ]);
    assert!(load_group::<ServerRoleConfig>(&only_database, "server-role").is_err());
}

#[test]
fn server_role_debug_redacts_the_password() {
    let config = cfg(&[("BORED__SERVER_ROLE__PASSWORD", "never-print-me")]);
    let role: ServerRoleConfig = load_group(&config, "server-role").expect("should load");
    let rendered = format!("{role:?}");
    assert!(!rendered.contains("never-print-me"), "{rendered}");
    assert!(rendered.contains("[REDACTED]"), "{rendered}");
}

#[test]
fn database_sovereign_leaves_load_and_coerce_the_port() {
    let config = cfg_with_sovereign(
        &[
            ("database.host", "db.internal"),
            ("database.port", "6543"),
            ("database.name", "bored_prod"),
            ("database.user", "bored_app"),
            ("database.password", "from-the-store"),
        ],
        &[],
    );
    let database: DatabaseConfig = load_group(&config, "database").expect("should load");

    assert_eq!(database.host, "db.internal");
    assert_eq!(database.port, 6543);
    assert_eq!(database.name, "bored_prod");
    assert_eq!(database.user, "bored_app");
    assert_eq!(database.password, "from-the-store");
}

#[test]
fn database_without_a_host_or_password_fails_to_load() {
    // No defaults for either: a backend that cannot say where its data lives
    // must not start.
    let no_host = cfg(&[("BORED__DATABASE__PASSWORD", "s3cret")]);
    assert!(load_group::<DatabaseConfig>(&no_host, "database").is_err());

    let no_password = cfg(&[("BORED__DATABASE__HOST", "bored-db")]);
    assert!(load_group::<DatabaseConfig>(&no_password, "database").is_err());

    // A blank value is as good as absent (it would fail at connect time
    // with a far less helpful message).
    let blank = cfg(&[
        ("BORED__DATABASE__HOST", "bored-db"),
        ("BORED__DATABASE__PASSWORD", "   "),
    ]);
    assert!(load_group::<DatabaseConfig>(&blank, "database").is_err());
}

#[test]
fn database_debug_redacts_the_password() {
    let config = cfg(&[
        ("BORED__DATABASE__HOST", "bored-db"),
        ("BORED__DATABASE__PASSWORD", "never-print-me"),
    ]);
    let database: DatabaseConfig = load_group(&config, "database").expect("should load");
    let rendered = format!("{database:?}");

    assert!(!rendered.contains("never-print-me"), "{rendered}");
    assert!(rendered.contains("[REDACTED]"), "{rendered}");
    // Control: the rest of the struct is still rendered.
    assert!(rendered.contains("bored-db"), "{rendered}");
}

// ---------------------------------------------------------------------------
// server
// ---------------------------------------------------------------------------

#[test]
fn server_defaults_to_http_3000_with_dist() {
    let config = cfg(&[]);
    let server: ServerConfig = load_group(&config, "server").expect("should load");

    assert_eq!(server.http_port, 3000);
    assert_eq!(server.static_dir, "./dist");
    assert!(server.tls_pair().is_none());
}

#[test]
fn server_maps_kebab_keys_and_coerces_port() {
    let config = cfg(&[
        ("BORED__SERVER__HTTP-PORT", "9001"),
        ("BORED__SERVER__TLS-CERT", "/app/cert.pem"),
        ("BORED__SERVER__TLS-KEY", "/app/key.pem"),
        ("BORED__SERVER__STATIC-DIR", "/app/dist"),
    ]);
    let server: ServerConfig = load_group(&config, "server").expect("should load");

    assert_eq!(server.http_port, 9001);
    assert_eq!(server.tls_pair(), Some(("/app/cert.pem", "/app/key.pem")));
    assert_eq!(server.static_dir, "/app/dist");
}

#[test]
fn server_non_numeric_port_fails_to_deserialize() {
    let config = cfg(&[("BORED__SERVER__HTTP-PORT", "not-a-port")]);
    load_group::<ServerConfig>(&config, "server").expect_err("non-numeric port should be rejected");
}

#[test]
fn server_tls_cert_without_key_is_rejected() {
    let config = cfg(&[("BORED__SERVER__TLS-CERT", "/app/cert.pem")]);
    let error = load_group::<ServerConfig>(&config, "server")
        .expect_err("lone tls-cert should be rejected");
    assert!(error.to_string().contains("server.tls-key"));
}

#[test]
fn server_tls_key_without_cert_is_rejected() {
    let config = cfg(&[("BORED__SERVER__TLS-KEY", "/app/key.pem")]);
    let error =
        load_group::<ServerConfig>(&config, "server").expect_err("lone tls-key should be rejected");
    assert!(error.to_string().contains("server.tls-cert"));
}

#[test]
fn server_blank_tls_is_treated_as_absent() {
    let config = cfg(&[
        ("BORED__SERVER__TLS-CERT", ""),
        ("BORED__SERVER__TLS-KEY", ""),
    ]);
    let server: ServerConfig = load_group(&config, "server").expect("should load");
    assert!(server.tls_pair().is_none());
}

// ---------------------------------------------------------------------------
// trimming
// ---------------------------------------------------------------------------

#[test]
fn required_scope_with_surrounding_whitespace_is_trimmed() {
    let config = cfg(&with(
        oidc_env(),
        &[("BORED__OIDC__REQUIRED-SCOPE", "  bored:dev:access\n")],
    ));
    let oidc: OidcConfig = load_group(&config, "oidc").expect("should load");

    assert_eq!(oidc.required_scope, "bored:dev:access");
    // The comparison auth.rs performs must now succeed.
    assert!(
        "openid profile bored:dev:access"
            .split_whitespace()
            .any(|value| value == oidc.required_scope)
    );
}

/// Trimming is applied to every string leaf, not a curated list — including
/// secrets, where surrounding whitespace is a paste artefact rather than intent.
#[test]
fn every_string_leaf_is_trimmed_including_secrets() {
    let config = cfg(&[
        (
            "BORED__OIDC__ISSUER-URL",
            "  https://auth.example/o/bored/  ",
        ),
        ("BORED__OIDC__CLIENT-ID", "\tbored-browser\n"),
        ("BORED__OIDC__CLIENT-SECRET", "  shhh\n"),
        (
            "BORED__OIDC__REDIRECT-URI",
            " https://bored.example/auth/callback ",
        ),
        ("BORED__OIDC__REQUIRED-SCOPE", "  bored:prod:access  "),
    ]);
    let oidc: OidcConfig = load_group(&config, "oidc").expect("should load");

    assert_eq!(oidc.issuer_url, "https://auth.example/o/bored/");
    assert_eq!(oidc.client_id, "bored-browser");
    assert_eq!(oidc.client_secret, "shhh");
    assert_eq!(oidc.redirect_uri, "https://bored.example/auth/callback");
    assert_eq!(oidc.required_scope, "bored:prod:access");
}

/// Trimming must not turn a whitespace-only value into a silently accepted one:
/// it becomes empty, which `validate` still rejects by field path.
#[test]
fn whitespace_only_value_is_still_rejected() {
    let config = cfg(&with(
        oidc_env(),
        &[("BORED__OIDC__CLIENT-SECRET", "   \n ")],
    ));
    let error = load_group::<OidcConfig>(&config, "oidc").expect_err("blank secret rejected");

    match error {
        ConfigError::Invalid { ref path, .. } => assert_eq!(path, "oidc.client-secret"),
        other => panic!("expected Invalid, got: {other}"),
    }
}

// ---------------------------------------------------------------------------
// shell-safe env names
// ---------------------------------------------------------------------------

/// Canonical leaf keys are kebab-case to match sovereign-config paths, but `-` is
/// not legal in a POSIX shell variable name — `BORED__OBSERVABILITY__LOG_LEVEL=x`
/// via kebab (`LOG-LEVEL`) is parsed as a command, not an assignment. Every
/// multi-word leaf must therefore also accept the snake_case spelling.
///
/// This exercises **every** multi-word leaf across all four groups, so a new
/// field added without snake_case support fails here rather than silently
/// breaking `cargo run` for local dev.
#[test]
fn every_multi_word_leaf_accepts_a_shell_safe_snake_case_name() {
    let oidc: OidcConfig = load_group(
        &cfg(&[
            ("BORED__OIDC__ISSUER_URL", "https://auth.example/o/bored/"),
            ("BORED__OIDC__CLIENT_ID", "browser"),
            ("BORED__OIDC__CLIENT_SECRET", "shhh"),
            (
                "BORED__OIDC__REDIRECT_URI",
                "https://bored.example/auth/callback",
            ),
            ("BORED__OIDC__REQUIRED_SCOPE", "bored:prod:access"),
            (
                "BORED__OIDC__END_SESSION_URL",
                "https://auth.example/logout",
            ),
            (
                "BORED__OIDC__MCP__ISSUER_URL",
                "https://auth.example/o/mcp/",
            ),
            ("BORED__OIDC__MCP__CLIENT_ID", "bored-mcp"),
        ]),
        "oidc",
    )
    .expect("snake_case oidc leaves should load");
    assert_eq!(oidc.client_id, "browser");
    assert_eq!(oidc.required_scope, "bored:prod:access");
    assert!(oidc.end_session_url.is_some());
    assert!(oidc.mcp.issuer_url.is_some());
    assert!(oidc.mcp.client_id.is_some());

    let session: SessionConfig = load_group(
        &cfg(&[("BORED__SESSION__COOKIE_KEY", VALID_COOKIE_KEY)]),
        "session",
    )
    .expect("snake_case session leaf should load");
    assert_eq!(session.cookie_key, VALID_COOKIE_KEY);

    let observability: ObservabilityConfig = load_group(
        &cfg(&[
            ("BORED__OBSERVABILITY__ENVIRONMENT", "dev"),
            ("BORED__OBSERVABILITY__LOG_LEVEL", "debug"),
        ]),
        "observability",
    )
    .expect("snake_case observability leaves should load");
    assert_eq!(observability.log_level, "debug");

    let server: ServerConfig = load_group(
        &cfg(&[
            ("BORED__SERVER__HTTP_PORT", "9001"),
            ("BORED__SERVER__TLS_CERT", "/app/cert.pem"),
            ("BORED__SERVER__TLS_KEY", "/app/key.pem"),
            ("BORED__SERVER__STATIC_DIR", "/app/dist"),
        ]),
        "server",
    )
    .expect("snake_case server leaves should load");
    assert_eq!(server.http_port, 9001);
    assert!(server.tls_pair().is_some());
    assert_eq!(server.static_dir, "/app/dist");
}

/// Both spellings must reach the same field — kebab for sovereign-config/compose
/// parity, snake for shell assignment.
#[test]
fn kebab_and_snake_names_are_interchangeable() {
    let kebab: ServerConfig =
        load_group(&cfg(&[("BORED__SERVER__HTTP-PORT", "9100")]), "server").expect("kebab loads");
    let snake: ServerConfig =
        load_group(&cfg(&[("BORED__SERVER__HTTP_PORT", "9100")]), "server").expect("snake loads");

    assert_eq!(kebab.http_port, snake.http_port);
    assert_eq!(kebab.http_port, 9100);
}

// ---------------------------------------------------------------------------
// secret redaction
// ---------------------------------------------------------------------------

/// `ConfigError::Load` forwards `config`'s own message, which embeds the offending
/// value on a type mismatch (`invalid type: string "…", expected an integer`). What
/// keeps a secret out of that message is that every secret leaf is `String`-typed,
/// and `String` cannot fail coercion.
///
/// That invariant is what this test pins: re-typing a secret leaf as anything
/// richer would put its value straight into the startup log.
#[test]
fn secret_leaves_never_leak_their_value_in_errors() {
    const SENTINEL: &str = "s3cr3t-sentinel-value-not-a-number";

    // oidc/client-secret: a value that would break any richer type still loads,
    // proving the leaf is String-typed and so cannot produce a coercion error...
    let config = cfg(&with(
        oidc_env(),
        &[("BORED__OIDC__CLIENT-SECRET", SENTINEL)],
    ));
    let oidc: OidcConfig = load_group(&config, "oidc").expect("a String secret accepts any value");
    assert_eq!(oidc.client_secret, SENTINEL);

    // ...and when a *different* field in the same group fails to coerce, the
    // resulting error must not carry the secret alongside it. `oidc` has no
    // non-String leaves to break coercion on, so this exercises `server`, which
    // has no secrets of its own — instead it pins the `Debug` output directly.
    let debug = format!("{oidc:?}");
    assert!(
        !debug.contains(SENTINEL),
        "OidcConfig's Debug impl leaked client_secret: {debug}"
    );

    // session/cookie-key: unlike client-secret, this leaf has real structural
    // validation (must decode to exactly 64 bytes), and the sentinel isn't
    // valid base64 — so it takes the `Invalid` path instead. That error must
    // still omit the value.
    let config = cfg(&[("BORED__SESSION__COOKIE-KEY", SENTINEL)]);
    let error = load_group::<SessionConfig>(&config, "session")
        .expect_err("non-base64 cookie key should be rejected");
    assert!(
        !error.to_string().contains(SENTINEL),
        "session/cookie-key leaked into an Invalid error: {error}"
    );

    // A structurally *valid* key still gets Debug-redacted.
    let session: SessionConfig = load_group(&cfg(&session_env()), "session").expect("should load");
    let debug = format!("{session:?}");
    assert!(
        !debug.contains(VALID_COOKIE_KEY),
        "SessionConfig's Debug impl leaked cookie_key: {debug}"
    );
}

/// The redaction guarantee that *is* unconditional: checks I perform myself never
/// echo the value, only the field path.
#[test]
fn validate_errors_name_the_field_but_never_the_value() {
    const SENTINEL: &str = "s3cr3t-sentinel-value";

    let config = cfg(&with(oidc_env(), &[("BORED__OIDC__REQUIRED-SCOPE", "   ")]));
    let error = load_group::<OidcConfig>(&config, "oidc").expect_err("blank scope rejected");
    assert!(error.to_string().contains("oidc.required-scope"));
    assert!(!error.to_string().contains("   "));

    let config = cfg(&with(oidc_env(), &[("BORED__OIDC__CLIENT-SECRET", " ")]));
    let error = load_group::<OidcConfig>(&config, "oidc").expect_err("blank secret rejected");
    assert_eq!(
        error.to_string(),
        "invalid config `oidc.client-secret`: must not be empty"
    );
    assert!(!error.to_string().contains(SENTINEL));
}

// ---------------------------------------------------------------------------
// layering
// ---------------------------------------------------------------------------

#[test]
fn env_layer_overrides_the_defaults_layer_on_the_same_kebab_key() {
    // Same leaf, supplied by both layers: the env override must win, which only
    // holds if both layers produce the identical kebab-case key.
    let config = cfg(&[
        ("BORED__OBSERVABILITY__ENVIRONMENT", "dev"),
        ("BORED__OBSERVABILITY__LOG-LEVEL", "warn"),
    ]);
    let observability: ObservabilityConfig = load_group(&config, "observability").expect("loads");

    // `warn` is not the built-in default (`info`), so this can only pass if the
    // env layer's key landed on the same leaf the defaults layer wrote.
    assert_eq!(observability.log_level, "warn");
}

#[test]
#[serial]
fn sovereign_source_is_disabled_without_an_access_url() {
    // Guards the local-dev / e2e path: no access URL in this test process, so the
    // sovereign layer must be skipped and config must come from defaults + env.
    // SAFETY: this file's tests never call `getenv` on the real process env —
    // `cfg()`/`cfg_with_sovereign()` inject env values via
    // `Environment::source(Some(..))` instead — so mutating real env vars here
    // doesn't race a concurrent reader. (`#[serial]` only excludes the other
    // `#[serial]` tests in this binary, not threads in general; it isn't what
    // makes this safe.)
    unsafe { std::env::remove_var("SOVEREIGN_CONFIG_ACCESS_URL_FILE") };
    unsafe { std::env::remove_var("SOVEREIGN_CONFIG_ACCESS_URL") };
    assert!(!sovereign_source_enabled());
}

#[test]
fn sovereign_layer_supplies_leaf_with_no_env_override() {
    let env = [("BORED__OBSERVABILITY__ENVIRONMENT", "dev")];

    let defaults_only: ObservabilityConfig =
        load_group(&cfg(&env), "observability").expect("loads");
    let with_sovereign: ObservabilityConfig = load_group(
        &cfg_with_sovereign(&[("observability.log-level", "trace")], &env),
        "observability",
    )
    .expect("loads");

    assert_eq!(
        with_sovereign.log_level, "trace",
        "the sovereign leaf must beat the built-in default"
    );
    assert_ne!(
        defaults_only.log_level, with_sovereign.log_level,
        "the fixture must differ from the default, or this proves nothing"
    );
}

/// The env layer is still the per-deploy escape hatch above sovereign-config —
/// nothing about supporting sovereign-config should quietly remove it.
#[test]
fn env_layer_still_overrides_the_sovereign_leaf() {
    let config = cfg_with_sovereign(
        &[("observability.log-level", "trace")],
        &[
            ("BORED__OBSERVABILITY__ENVIRONMENT", "dev"),
            ("BORED__OBSERVABILITY__LOG_LEVEL", "warn"),
        ],
    );
    let observability: ObservabilityConfig = load_group(&config, "observability").expect("loads");

    assert_eq!(observability.log_level, "warn");
}

// ---------------------------------------------------------------------------
// APP_VERSION override
// ---------------------------------------------------------------------------

#[test]
#[serial]
fn app_version_override_falls_back_to_none_when_unset_or_blank() {
    // SAFETY: see the safety note on `sovereign_source_is_disabled_without_an_access_url`
    // above — this file's tests don't read real process env, so mutating it here
    // doesn't race a concurrent reader.
    unsafe { std::env::remove_var("APP_VERSION") };
    assert_eq!(app_version_override(), None);

    unsafe { std::env::set_var("APP_VERSION", "") };
    assert_eq!(app_version_override(), None);

    unsafe { std::env::set_var("APP_VERSION", "1.2.3") };
    assert_eq!(app_version_override(), Some("1.2.3".to_string()));

    unsafe { std::env::remove_var("APP_VERSION") };
}

// ── client-telemetry (card #416) ───────────────────────────────────────────

#[test]
fn client_telemetry_is_off_when_the_group_is_absent() {
    // No key at all — local dev, unit tests, an environment without an ingest.
    let config = cfg(&[]);
    let telemetry = load_client_telemetry(&config).expect("absent group is not an error");
    assert_eq!(telemetry.endpoint, None);
}

#[test]
fn client_telemetry_blank_endpoint_is_off() {
    let config = cfg(&[("BORED__CLIENT_TELEMETRY__ENDPOINT", "  ")]);
    let telemetry = load_client_telemetry(&config).expect("blank is off, not an error");
    assert_eq!(telemetry.endpoint, None);
}

#[test]
fn client_telemetry_endpoint_is_read_from_env_and_sovereign() {
    let config = cfg(&[(
        "BORED__CLIENT_TELEMETRY__ENDPOINT",
        "https://bored-dev.example",
    )]);
    assert_eq!(
        load_client_telemetry(&config).unwrap().endpoint.as_deref(),
        Some("https://bored-dev.example")
    );
    // The canonical dotted path the sovereign-config source emits.
    let config = cfg_with_sovereign(
        &[("client-telemetry.endpoint", "https://bored.example")],
        &[],
    );
    assert_eq!(
        load_client_telemetry(&config).unwrap().endpoint.as_deref(),
        Some("https://bored.example")
    );
}

#[test]
fn client_telemetry_rejects_an_endpoint_the_spa_could_not_use() {
    for bad in [
        "bored.example",
        "/v1",
        "ftp://bored.example",
        "https://bored.example/?x=1",
        "https://bored.example/#top",
    ] {
        let config = cfg(&[("BORED__CLIENT_TELEMETRY__ENDPOINT", bad)]);
        let error = load_client_telemetry(&config).expect_err(bad);
        assert!(
            error.to_string().contains("client-telemetry.endpoint"),
            "{bad}: {error}"
        );
    }
}
