# Agent guide — bored

This file holds the **bored-specific** working rules. The machine-global rules
common to every repo — Kanban/bored workflow, iteration & versioning defaults,
branching & git safety, CI-after-push, PR self-review + comment loop, test
coverage, and MCP/secrets discipline — live in the shared **agent-shared
baseline**, imported on this machine via `~/.codex/AGENTS.md` and
`~/.claude/CLAUDE.md`. **Read that baseline first;** this file only records what
is specific to bored or overrides the baseline.

If you change a bored-specific rule, change it here — there is no parallel copy.
Cross-repo rules change in `agent-shared`, not here.

Project overview, stack, and deploy details live in [`README.md`](README.md);
this file is only the working-rules layer that used to be split across
`.cursor/rules/*.mdc`.

---

## Repository context

| Item | Value |
| --- | --- |
| **Remote / `gh` repo** | `vcheesbrough/bored` |
| **Trunk** | `main` |
| **Kanban board** | the bored product board on `https://bored.desync.link` (slug `bored-project`; resolve via `list_boards`) |
| **Phase** | post-MVP — iteration semver is `1.N.x` (baseline §2 post-MVP form) |

Iteration `N` matches the workspace **`Cargo.toml`** minor (`1.N.x`) at start of
work; feature branches are `feat/iteration-N-short-slug` from `main`. Start a
card with the **`start-iteration`** skill (baseline §1–§2); bored is post-MVP so
versions are `1.N.x`. Leave `Cargo.toml` at `1.N.0`: the patch `x` is the
release-versions plugin's gap-free counter on the `1.N` line (baseline §2, the
`release-flow` skill; card #477, README § Versioning), never set by hand.

**Release flow (the `release-flow` skill's per-repo facts):**

| Item | Value |
| --- | --- |
| **Plugin** | `woodpecker-plugin-release-versions` 0.2.0, pinned by digest once in `.woodpecker/build.yml` (`&release-versions-image`) |
| **Images** | one: `registry.desync.link/bored` |
| **Deploy targets** | `dev` from any branch, `prod` from `main` only — the plugin's default `environments`, so the setting is not set |
| **Pipelines** | `.woodpecker/build.yml`: `version` → build → tests → `publish` on push/manual; `resolve` → deploy → `tag` beside smoke on deployment. Beside it, `.woodpecker/code-vitals.yml` records `main`'s commits for code-vitals and never gates a build (README § Code vitals). Its plugin is bored's one image not pinned by digest: code-vitals' moving `:stable`, pulled every run, with the docker socket and code-vitals' prod writer password (code-vitals AGENTS.md § Deviations register) |
| **Skipped tests** | `e2e` may skip by lane-skip (§1); `publish` still runs after a skip, deliberately — README § Skipping an unchanged e2e |

Never create, move or delete release tags or `refs/builds/*` by hand, and never
push a second tag of an image (`:commit-<sha>`, `:latest`).

---

## 1. CI after every push (repo commands)

Run the **`ci-watch`** skill (baseline §4). Skill parameters:

- `OWNER=vcheesbrough`, `REPO=bored`.
- **Reproduce failures locally** from [.woodpecker/build.yml](.woodpecker/build.yml):
  - `./scripts/with-test-postgres.sh docker build --secret id=github_token,env=GITHUB_TOKEN --secret id=database_url,env=DATABASE_URL -t bored:ci-local .`
    (rustfmt / clippy / tests / trunk all run inside the Dockerfile). The `github_token` secret fetches the private
    `sovereign-config-provider` git dependency (see [README.md § Runtime configuration](README.md#runtime-configuration)) — export
    `GITHUB_TOKEN` first, per **Getting `GITHUB_TOKEN`** below. The wrapper starts the throwaway Postgres the
    backend tests need and exports `DATABASE_URL` for the `database_url` secret (card #471); without it the build
    fails at the test step.
  - `TEST_IMAGE=bored:ci-local docker compose -f e2e/docker-compose.test.yml up --build --force-recreate --abort-on-container-exit --exit-code-from playwright --no-attach migrate`
    (`--no-attach migrate`: the one-shot `migrate` service exits 0 by design, and an attached exit ends an
    `--abort-on-container-exit` run on the CI's compose v2.33 — card #640)

The [`.claude/watch-woodpecker.js`](.claude/watch-woodpecker.js) PostToolUse
hook automates the polling (set `WOODPECKER_TOKEN` for authenticated logs).

### e2e skips when its files already passed (lane-skip, card #531)

`lane-check` → `e2e` (skip guard first) → `lane-mark-e2e`, from
[`woodpecker-plugin-lane-skip`](https://github.com/vcheesbrough/woodpecker-plugin-lane-skip)
0.1.0, pinned by digest once (`&lane-skip-image`). How it decides, and why
`publish` still runs after a skip: README § Skipping an unchanged e2e.

- **A skipped e2e means nothing it tests changed since a green run:** the step
  ends green in seconds and its log prints the marker (the commit, branch and
  pipeline that passed). To force a run — a flake hunt, a suspected stale
  marker — start a manual pipeline with the variable `FULL_RUN=1`.
- **The lane config is [`lanes.yml`](lanes.yml) at the repo root**, never
  `.woodpecker/lanes.yml`: Woodpecker parses every `.yml` there as a workflow,
  and every lane-skip step sets `config: lanes.yml`.
- **The key is the build context**, so [`.dockerignore`](.dockerignore) decides
  what can change without re-running e2e. Exclude only files neither the image
  nor e2e reads; never exclude source, `e2e/`, `scripts/` or `.woodpecker/` to
  make a push skip. When the e2e step starts reading a path outside the build
  context, add it to the lane's `inputs`.
- **[`scripts/test-lane-skip.sh`](scripts/test-lane-skip.sh)** (step
  `lane-validation`) holds the wiring — check before e2e, the guard first, mark
  only after a pass, `publish` after every test step — and the covered-file
  list against `git ls-files`. Changing what may skip means changing its
  `MAY_SKIP` list too. Locally, after committing (the plugin reads `HEAD`):

  ```bash
  IMG=$(sed -n 's/.*&lane-skip-image \(.*\)/\1/p' .woodpecker/build.yml)
  docker run --rm -v "$PWD:/w" -w /w -e PLUGIN_MODE=files -e PLUGIN_CONFIG=lanes.yml \
    -e PLUGIN_LANE=app "$IMG" > /tmp/app-lane.txt
  ./scripts/test-lane-skip.sh /tmp/app-lane.txt     # needs python3 + PyYAML
  ```
- Never create or delete `refs/ci/green/*` markers by hand to steer a run;
  deleting one is safe (it costs a re-run), but `FULL_RUN=1` is the tool.
- **Markers older than 30 days are pruned** by the weekly cron
  `prune-lane-markers` ([`.woodpecker/prune-lane-markers.yml`](.woodpecker/prune-lane-markers.yml),
  card #556), the only workflow that may run on `cron`. A new workflow must
  filter on its events without `cron`;
  [`scripts/test-cron-pipeline.sh`](scripts/test-cron-pipeline.sh) (step
  `lane-validation`) fails otherwise. Bumping the lane-skip pin in
  `build.yml` means bumping it in the prune workflow too.

### Getting `GITHUB_TOKEN`

An ordinary `gh` login is enough — **no dedicated PAT is required.** The
`gh` OAuth token carries the `repo` scope, which authorises the private
`vcheesbrough/sovereign-config` fetch (verified 2026-09-18: `repo` present in
`x-oauth-scopes`, `200` on the repo, `git ls-remote` succeeds through the
`x-access-token` rewrite). Extract it with whichever line matches your `gh`:

```bash
# gh >= 2.5.0
export GITHUB_TOKEN="$(gh auth token)"

# gh < 2.5.0 — including the 2.4.0 that Ubuntu ships, where `gh auth token`
# does not exist and a command substitution would silently capture its error
# message instead of a token.
export GITHUB_TOKEN="$(gh auth status --show-token 2>&1 | sed -n 's/.*Token: //p')"
```

Check it took: `[ -n "$GITHUB_TOKEN" ] && echo "${#GITHUB_TOKEN} chars"` should
print ~40. If you would rather not use the `gh` token, any classic PAT with the
`repo` scope works.

Get this wrong and the build now says so:
[`scripts/docker-git-credential.sh`](scripts/docker-git-credential.sh) rejects a
secret that is not a plausible credential, naming `github_token` rather than
failing later with a misleading clone/revision error against `sovereign-config`.

### Without a token

If you genuinely cannot get one, run the same checks the image runs — these
need only your own git access to the private dependency, not the build secret:

```bash
cargo fmt -p backend -p shared -p mcp --check         # Dockerfile backend-builder
cargo clippy -p backend -p shared -p mcp -- -D warnings  # Dockerfile backend-builder
./scripts/with-test-postgres.sh \
  cargo test -p backend -p shared -p mcp              # Dockerfile backend-builder (needs Postgres)
cargo test -p frontend                                # HOST target, not wasm32 — see below
sh scripts/test-docker-git-credential.sh              # Dockerfile frontend-builder
sh scripts/test-deploy-app.sh </dev/null              # Dockerfile frontend-builder
# The sql-console-script-validation step (alpine + python3 bash curl jq):
./scripts/test-smoke-sql-console.sh
./scripts/test-attach-sqltool-outpost.sh
# The metrics-network-order and compose-credentials steps (docker CLI image + jq):
./scripts/test-metrics-network-order.sh
./scripts/test-compose-credentials.sh
```

`cargo test -p frontend` is deliberately untargeted: `frontend` is a
`[[bin]]`-only crate of plain logic tests, and a `wasm32-unknown-unknown` test
binary has no runner in the image. That is the full set — the Dockerfile runs
no wasm32 clippy and no `fmt`/`clippy` over `frontend`. `mcp` is checked and
tested beside the backend since card #644; its tests need no Postgres (they
stand up their own in-process stand-in for the REST API).

These do **not** run without a token: the `docker build` itself, `trunk build`,
and therefore the **whole** e2e compose run, which needs the
`TEST_IMAGE=bored:ci-local` image that build produces. Say so explicitly in the
PR rather than implying the e2e suite passed.

---

## 2. Cursor MCP — canonical fix (remember forever)

**When Cursor MCP fails** (e.g. `bored` won't connect,
`MCP_CLIENT_ID required when OIDC_TOKEN_URL is set`, tools missing after spawn),
run this checklist **before** improvising (baseline §7):

1. **Make Cursor match Claude Code.** Copy `mcpServers` from `~/.claude.json`
   into `~/.cursor/mcp.json` **wholesale** (same `command` / `args` / `env` per
   server). Add `"type": "stdio"` on each server if Claude omits it. **Do not**
   hand-merge one field at a time — that has historically recreated the broken
   state.

2. **OAuth must arrive atomically for `bored-mcp`.** `OIDC_TOKEN_URL`,
   `MCP_CLIENT_ID`, `MCP_CLIENT_SECRET`, `MCP_SCOPE`, `BORED_API_URL` must all
   be present together in `env` (Claude's layout), **or** all come from a single
   `envFile` Cursor reliably loads — never only token URL in inline `env` while
   client id lives only in `envFile` (Cursor merge order caused `NotPresent` +
   panic).

3. **`command`:** Use an **absolute path** to `bored-mcp` (release binary path).
   Don't rely on `${userHome}` in `command` unless you've confirmed Cursor
   expands it. The repo ships [`./.cursor/run-bored-mcp.sh`](.cursor/run-bored-mcp.sh)
   as a stable launcher that resolves the binary under the workspace's custom
   `target-dir`.

4. **Secrets:** If `~/.cursor/mcp.json` holds tokens → `chmod 600`. Never paste
   those values into chat.

5. **One reload boundary:** After changing MCP JSON, tell the user **once**
   whether **MCP reload** or **full quit Cursor** is needed; batch edits so they
   aren't restart-looping for the same incident.

**Other machines / other clones:** Sync `~/.cursor/rules/` + `~/.cursor/mcp.json`
via dotfiles or manual copy. The workspace `.cursor/mcp.json` is **gitignored**;
[`.cursor/mcp.json.example`](.cursor/mcp.json.example) stays empty — real config
comes from a Claude → Cursor sync, not a committed snippet with secrets.

Rebuild `cargo build -p mcp --release` when MCP **code** changes. Do not add
`bored-dev` / duplicate `bored` server entries on your own initiative.

---

## 3. Tool-specific helpers shipped in this repo

These files are intentionally per-tool and stay where they are:

| Path | Tool | Purpose |
|---|---|---|
| [`.cursor/run-bored-mcp.sh`](.cursor/run-bored-mcp.sh) | Cursor | stdio launcher for `bored-mcp` that resolves the binary under `~/.cargo/targets/bored/{debug,release}` (the workspace uses a custom Cargo target dir). |
| [`.cursor/mcp.json.example`](.cursor/mcp.json.example) | Cursor | Empty placeholder; the real `.cursor/mcp.json` is gitignored and synced from `~/.claude.json`. |
| [`.claude/watch-woodpecker.js`](.claude/watch-woodpecker.js) | Claude Code | PostToolUse hook that polls the latest Woodpecker pipeline after a push and emits a summary as `additionalContext`. Implements §1 automatically. Set `WOODPECKER_TOKEN` for authenticated log access. |

The `.claude/` folder itself is gitignored apart from this hook script; per-machine
Claude Code settings live in `.claude/settings.local.json` (also gitignored).

---

## 4. Runtime configuration — write it, don't pipeline-edit it

Bored's runtime config (OIDC, the browser session cookie key, observability settings)
lives in **sovereign-config**, not in `.woodpecker/build.yml` env blocks — see
[README.md § Runtime configuration](README.md#runtime-configuration) for the full
layering model and subtree layout.

- **Change a value** with the sovereign-config MCP/CLI (`put` / `put_secret` against
  `/bored/{dev,prod}/server/{oidc,session,observability,database}`, or `migrate`'s own
  `/bored/{dev,prod}/migrate/{database,server-role}`), then redeploy. Do **not**
  add a value back into `.woodpecker/build.yml` or `deploy/docker-compose.yml` — the
  whole point of card #288 was collapsing those inline blocks into one access-URL
  secret.
- **Two database logins, two passwords** (card #642; README § Logins has the table,
  the adoption steps and the rollback note):
  - **The server's** — role `bored_app`, read/write on rows only — is
    `/bored/{dev,prod}/server/database/password`; `…/migrate/server-role/password` is an
    **alias** of it. Rotating it is one write and a redeploy: `migrate` sets it on the
    role, and the deploy recreates the backend so it reads the new value.
  - **The owner's** — role `bored`, a superuser, used by `migrate` only — is
    `/bored/{dev,prod}/migrate/database/password`; the deploy's
    `/bored/devops/{dev,prod}/compose/POSTGRES_PASSWORD` is an **alias** of it. Rotating
    it is `ALTER ROLE bored PASSWORD …` inside the running `bored-db` (Postgres only
    reads `POSTGRES_PASSWORD` when it first initialises its volume), then the write.
  - **Never** put the owner's password, or a `user` leaf naming `bored`, under
    `/bored/{dev,prod}/server/database`, and never mount `migrate`'s access URL into the
    backend or reuse one URL for both: each works, and each hands the long-running
    server the login that can drop tables and read host files.
    `scripts/test-compose-credentials.sh` and `scripts/deploy-app.sh` refuse the
    compose-level forms of this; nothing can refuse the store-level ones.
- **The SQL console's credentials** (card #473) are `/bored/devops/{dev,prod}/compose/`
  `PGWEB_DB_PASSWORD` (the `bored_pgweb` role's password; the deploy sets it on
  every run, so rotating it is one write and a redeploy) and
  `PGWEB_AUTH_USER` / `PGWEB_AUTH_PASS` (pgweb's basic-auth backstop). **Never** point
  the console at the `bored` login or give `bored_pgweb` more than SELECT: a
  superuser behind pgweb's read-only mode can read host files. Who may open it is
  Authentik group membership (`bored-{dev,prod}-sql-console`); README § SQL console.
- **`server/*`** (`http-port`, `tls-cert`, `tls-key`, `static-dir`) is
  the one group that stays out of sovereign-config — it's image-internal, set via
  `Dockerfile` `ENV BORED__SERVER__*` or in-code defaults.
- **Rotating an access URL:** sovereign-config `rotate_connection` + rewrite the
  sovereign-config leaf that holds it, under `/woodpecker/repos/vcheesbrough/bored/`
  (`bored_{dev,prod}_sovereign_access_url` for the server,
  `bored_{dev,prod}_migrate_sovereign_access_url` for `migrate`; the broker serves
  both to the pipeline as `from_secret`) + redeploy. No app change, no image rebuild.
- **Bumping the sovereign-config server:** the provider dependency in
  `backend/Cargo.toml` negotiates a protocol version on connect, so a server upgrade
  needs no bored rebuild. Bump the `tag` to pick up client fixes, and before the
  server retires the protocol version the pinned provider speaks.

---

## Observability

The contract is the machine-global **`observability`** skill (and its
`references/rust.md` for the crate set). The backend meets its §1 bar since
card #415: all three signals over OTLP `http/protobuf`, one resource on every
signal, a span per request and per call that leaves the process, correlated
logs, RED + saturation metrics, `bored.build.info`, telemetry optional at
runtime, health separate from it. How it is wired: README § Telemetry. The
tests that protect it live in `backend/src/observability/tests.rs` — **do not
weaken them.**

**What is still short of the contract, deliberately:**

- **No exemplars.** The Rust SDK does not implement them; metric-to-trace
  correlation is by time range and labels.
- **No dropped-batch counter.** The SDK exports nothing about itself. Decision:
  record the gap rather than wrap the exporter. Export failures are logged by
  the SDK on its own `opentelemetry*` target at `warn`, rate-limited, on stdout
  (which Alloy still collects), and never on the OTLP log path.
- **`code.module.name`** on spans comes from `tracing-opentelemetry`'s location
  option and is not a semantic-convention name; the span-key test allowlists
  exactly that one key.
- **Logs are exported twice** — over OTLP and as stdout JSON, which Alloy
  still collects (`log_source="docker"`). The stdout copy is crash-safe and is
  what `docker logs` and e2e read; whether Alloy keeps shipping it is the
  platform's decision.
- **An inbound `traceparent` is trusted, sampling flag included.** The
  sampler is parent-based (the contract's default), so a client that sends
  `traceparent: …-00` through Traefik gets its requests' spans dropped, and it
  chooses the trace id its log lines are correlated under. Logs and metrics
  still record every request, so this suppresses the trace record, not the
  fact of the request. Accepted: sampling policy is the platform's to set
  (skill §2), and the trust boundary belongs at the edge — Traefik could drop
  or re-root inbound context — not in each product. Revisit with a
  non-default sampler in the `otel` layer if the trace record ever has to
  withstand a hostile client.
- **A db span's `error.type` is the database's answer, not the API's.**
  `bored.db.errors` and the `db` span classify the raw database error
  (`error::database_error_type`). Where a call site turns that into a
  different client answer — a foreign-key miss that is really a vanished
  column or card (404), a restore whose parent went (422) — or an expected
  retry (`routes::cascade`, a delete that found new children), the server
  span carries the API's class and the db span keeps `db_constraint`. Expect
  a little such noise on the metric; it is not an outage signal on its own.
- **Only `http/protobuf`.** `grpc` and `http/json` are valid OTLP protocols but
  this build carries only the http/protobuf client, so startup rejects them.
- **The one duplicated fact:** `observability.environment` (for `/api/info`,
  needed with telemetry off) and `deployment.environment.name` in
  `OTEL_RESOURCE_ATTRIBUTES`. The deploy states both for one `APP_ENV`, and the
  backend refuses to start if they disagree.

**Rules for every card:**

- **Decide telemetry per card.** Every card that changes behaviour records, on
  the card, whether it needs new or changed spans, metrics, log fields or
  correlation — "no change needed" is a decision to write down, not the
  default (skill §1).
- **Only `observability.rs` (and `observability/`) may name
  `opentelemetry_sdk`, `opentelemetry_otlp`, `tracing_opentelemetry` or
  `opentelemetry_appender_tracing`.** Product code uses `tracing`, the
  `opentelemetry` API crate and `observability::metrics`.
- **Metric labels come from enums** in `observability/metrics.rs`; identifiers,
  raw paths and user input go on span attributes, never labels. Span keys set
  at creation are literals inside `tracing` macros; they must be semconv names
  or `bored.`-prefixed.
- **One fact, one signal.** No per-request "request completed" line (the
  server span and the histogram are that record); no `debug!` per query (the db
  span is).
- **The redaction rule (card #366) covers every signal.** Tokens, cookies,
  client secrets, request bodies, query strings, SQL text and bound values stay
  out of log fields, span attributes and error messages — telemetry leaves the
  process and lands somewhere with different access control. A new log site
  describes an outbound or database error through `crate::redact`
  (`http_error`, `url`/`url_parts`, `identifier`, `variant_path`), never with
  the error's own `Display`. Spans follow the same rule: `url.path` and
  `url.full` carry no query, database spans carry a query *name*
  (`DbQuery`), and `error.type` is always an enum label.
- **New outbound calls and database calls get their spans by construction:**
  send HTTP through `http_client::send(Outbound::…, request)` and put
  `.traced(DbQuery::new(..))` before a `sqlx` call's `.await` (the
  `every_database_call_is_traced` scan enforces it). sqlx's own statement
  logging is off (`db::quiet`): it would log SQL text.
- **Dashboards and alerts are opt-in** (skill §8) and not yet opted into; card
  #437 is where that decision is made.

### Client telemetry (the SPA, card #416)

The SPA exports its own traces and logs (`service.name=bored-spa`) over
OTLP/HTTP JSON to the environment's ingest — the released
`otlp-collector-oidc` image, one per environment, same-origin behind Traefik
(`/v1/traces`, `/v1/logs`). Contract: the skill's `references/client-export.md`. Wiring:
README § Client telemetry. Tests: `frontend/src/telemetry/**/tests`,
`backend/src/routes/telemetry.rs`, `e2e/tests/telemetry.spec.ts`.

**Decisions and deviations, recorded:**

- **The bearer is the session's own access token** (D1), handed to the page by
  `GET /api/telemetry/token`. The browser providers carry a `telemetry:write`
  scope mapping (`authentik/`), login requests it, and the ingest's audience is
  the browser client id. Cost: the page can read a full bored API bearer for
  ≤ 15 min, and "who may send" is "who may use bored" (`bored-{env}-users`) —
  a per-user opt-out needs a separate telemetry provider. The "one refresh" a
  `401` gets is a *re-fetch* of the session's current token, not a forced OIDC
  refresh; it recovers a stale cached token, and a misconfiguration fails twice
  and stops export for the session.
- **Panics export their location only** (`code.file.path`, line, column), never
  the panic message — the card first allowed the message as the one exception
  to "no user content"; review withdrew it, since panics can format user data.
- **Identity is narrowed** to `user.id` and `user.name` (`CLAIM_ATTRIBUTES`,
  D2); the ingest does not stamp email or full name.
- **The unload flush is a `keepalive` fetch**, not `sendBeacon` (D3): a beacon
  cannot carry `Authorization`.
- **Span times come from an anchored clock** (card #458, `telemetry/clock.rs`):
  wall-clock epoch from `Date.now()` at the trace's root, durations from
  `performance.now()`, one anchor shared by the whole trace through
  `SpanContext`. Cost, as in OpenTelemetry JS: a device that sleeps *while a
  trace is open* loses the sleep from that trace's durations; the next trace
  re-anchors. Log records use `Date.now()`.
- **e2e reaches the ingest cross-origin** (CORS on). The rig's Traefik edge
  (`app` in `e2e/docker-compose.test.yml`, card #449) routes only the app;
  same-origin routing of `/v1/` is Traefik's contract, not bored's.

**Rules:**

- **Frontend failures go through `telemetry::error`** (or `error_detail`), not
  `leptos::logging::error!`. The console line is unchanged; the exported record
  carries only the fixed message, `error.type`, status and trace — never the
  error's text, which can quote user content.
- **Parents are explicit.** A new span takes its parent as a `SpanContext`
  argument; there is no ambient current span in the SPA. A REST call a screen
  load makes passes the load's context; a user action passes `None`.
- **New REST calls go through `api::send`**, which opens the `http.client`
  span and sends `traceparent`. Polled requests (the heartbeat) are not traced.
- **No client metrics**: the ingest's `ALLOWED_METRIC_NAMES` stays empty.

---

## Migrations (the `migrations` skill)

The machine-global **`migrations`** skill is the contract; bored adopted it in
card #640. How it runs: README § Migrations.

| Item | Value |
| --- | --- |
| **Command** | `bored-backend migrate` (`backend/src/migrate.rs`), service `migrate` in `deploy/docker-compose.yml` and `e2e/docker-compose.test.yml` |
| **Steps** | two, in order: `schema`, the embedded `backend/migrations/` (root span `migrate schema`); then `roles` (card #642), which gives the server's database role `bored_app` its `LOGIN` and password from config, on every run (root span `migrate roles`). A backfill or external setup a release needs is added as a later step, never to the server |
| **Server** | verifies at startup (`migrate::verify`, from `db::connect`) and refuses a pending, changed or failed migration; it never applies one |
| **Deploy order** | `scripts/deploy-app.sh`: Postgres + `migrate`, `docker wait` on its container (not `compose wait`, which misses one that already exited), then `up --no-deps bored`. Do not fold `migrate` back into one `up`: compose would stop the running backend before a failing `migrate` |
| **Credentials** | its own sovereign-config access URL, the secret file `SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE` (the sovereign-config leaf `/woodpecker/repos/vcheesbrough/bored/bored_{dev,prod}_migrate_sovereign_access_url`, served to the pipeline as `from_secret` by the broker), rooted at `/bored/<env>/migrate`: `database/*` is the owner's login, `server-role/password` what it sets on `bored_app`. The server's URL cannot read that subtree. Never a credential in `environment:` (e2e's fixed test passwords are the one exception) |
| **Logins** | split (card #642): `migrate` is the schema owner `bored`, a superuser; the server is `bored_app`, created by a migration with read/write on rows, `SELECT` on `_sqlx_migrations`, and nothing over the schema. README § Logins |

- **Every migration works with the release before it** (expand, then contract
  in a later release) and is never edited once applied.
- **A new table or sequence needs no `GRANT` for the server**: the role's default
  privileges cover what later migrations create. A migration that adds another *kind*
  of object the server must use (a function it calls that is not `PUBLIC`, a schema)
  grants it to `bored_app` itself.
- **Backend tests run as the server's role.** `db::connect_test` hands back a pool
  that has done `SET ROLE bored_app`, so every route test also proves the grants are
  enough. A test that needs the owner — DDL to plant a fault, a role catalogue — takes
  `db_support::as_owner` on one connection or `connect_test_as_owner`; do not widen
  the role's grants to make a test's setup pass. `backend/src/tests/server_role.rs`
  holds what the role must *not* be able to do.
- **Tests may apply migrations directly** (`db_support::connect_test`, via
  `migrate::migrator()`); the server never may. Keep the tests in
  `backend/src/migrate/tests.rs` — refusal, idempotency, rollback tolerance —
  green.
- **A test that reaches the migrate step's failure log runs under
  `capture_logs_async`.** With exactly one scoped subscriber alive,
  tracing-core caches a callsite's interest from whichever thread registers
  it first, so an uncaptured run can switch that line off for a capturing test
  running alongside.

---

## 5. PR review — repo hooks

Run the **`pr-review-loop`** skill (baseline §5: self-review every PR you open,
then the one-comment-at-a-time triage loop). Repo parameters for the skill:

- `OWNER=vcheesbrough`, `REPO=bored`.
- **Review criteria:** the baseline five — correctness, security / OWASP, test
  coverage of the changed behaviour, versioning, scope. No repo-specific rubric
  file (the old SurrealDB-era `.woodpecker/pr-review-prompt.md` was deleted,
  card #536).
- **The local review is the only review this repo gets.** The Woodpecker
  remote-review pipeline is disabled (`pr-review.yml.disabled`), so nothing
  reviews a PR here except the `pr-self-review` subagent Part A spawns.
  Self-review is not optional.
- **Sanity check** before batching commits: `cargo check -p <crate>` (Rust) or
  `trunk build` (frontend).
