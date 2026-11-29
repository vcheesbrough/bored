# bored

A full-stack Rust Kanban board app. Axum backend, Leptos WASM frontend, Postgres, OIDC auth, SSE real-time updates.

## Stack

| Crate | Purpose |
|---|---|
| `leptos` (CSR) | Frontend framework |
| `trunk` | WASM build tool |
| `axum` + `axum-server` (rustls) | Backend web framework with TLS |
| `sqlx` (Postgres) | Database access; schema migrations in `backend/migrations/`, applied by the one-shot `bored-backend migrate` step |
| `jsonwebtoken` + `reqwest` | OIDC ID-token / access-token validation against cached JWKS |
| `axum-extra` (cookies) | httpOnly auth cookie handling |
| `tracing` + `tracing-subscriber` | Structured JSON logs to stdout, collected into Loki |
| `rmcp` | MCP server SDK (used by `mcp/`) |

## Workspace layout

```
bored/
├── Cargo.toml          # workspace: [shared, backend, frontend, mcp] + shared dep/lint tables
├── backend/            # Axum API server
├── frontend/           # Leptos WASM SPA
├── shared/             # request/response types (serde)
├── mcp/                # MCP server (bored-mcp) exposing the bored API as tools
├── e2e/                # Playwright suite + mock OIDC compose for CI
├── scripts/            # one-off ops scripts (e.g. mcp_smoke_all.py)
├── deploy/
│   └── docker-compose.yml
├── Dockerfile
└── .woodpecker/
    ├── build.yml          # CI: build + e2e on push; manual deployment pipeline
    └── pr-review.yml.disabled  # Claude PR review agent (disabled; see below)
```

**Adding a dependency.** If only one member needs it, declare it in that
member's `Cargo.toml`. If a second member needs it, move it to
`[workspace.dependencies]` in the root manifest and have both members write
`dep.workspace = true`; a member that needs extra features adds them on top
(`dep = { workspace = true, features = [...] }`), which is why the workspace
entry carries the features *every* member wants and no more.

**Lints** are set once in `[workspace.lints]` and inherited by every member via
`[lints] workspace = true`. Cargo rejects a member that both inherits and adds
its own entries, so a crate-specific exception goes in source as a `#![allow]`
(see `backend/src/main.rs`).

## Versioning

bored follows the shared **release-flow** contract (one build per push, promote never rebuild, the first deploy writes the git tag), enforced at run time by [`woodpecker-plugin-release-versions`](https://github.com/vcheesbrough/woodpecker-plugin-release-versions) 0.2 (card #477). The plugin owns every version, lookup, policy and tagging decision; [`.woodpecker/build.yml`](.woodpecker/build.yml) keeps only bored's own build, tests and deploy commands. The rules:

- `Cargo.toml` `[workspace.package].version` stores `MAJOR.MINOR.0` (e.g. `1.77.0`). Only `MAJOR.MINOR` is read — the patch digit is a placeholder. Bump `MAJOR.MINOR` manually when starting an iteration (the minor is the iteration number); never set the patch.
- **PATCH is the next number on that `MAJOR.MINOR` line**, from 0. The `version` step claims it by creating `refs/builds/<version>` on GitHub, which refuses an existing name, so builds racing on several branches never share a version (the loser retries with the next). A failed build uses its number up, so gaps mark failed builds. The count includes existing release tags, so the old pipeline-number tags (`1.74.427`, card #461) are never reused. Build refs live outside `refs/tags`: they do not show as GitHub tags and a plain clone does not fetch them.
- **Git tag == docker tag == burned-in version:** `.release-tag` is the image's only docker tag (`registry.desync.link/bored:<version>`; no `:commit-<sha>`, no `:latest`), is passed as `--build-arg RELEASE_TAG` and compiled into the binary (`shared::app_version`), and is the git tag pushed after a successful deploy. The image carries `org.opencontainers.image.version` and `.revision` labels, which `publish` and `resolve` check.
- **A git tag means "deployed":** it is pushed only after a successful dev or prod deploy step, and a commit has at most one. A deployment of a commit that already has one redeploys that same build, even if a re-run push pipeline built the commit again since; a commit never deployed gets its newest published build. The build is found through git (the tag, else the commit's build refs), not `CI_PIPELINE_PARENT`, so restarting a failed deployment or promoting a deployment to another environment works.
- **Tags mark deployed builds on any branch**, not releases: a dev deploy of a feature branch tags that branch's commit, and squash-merges give `main` new commits, which need their own build. So the highest `1.N.*` tag is not necessarily what prod runs — the prod release is the tag on the `main` commit prod was deployed from (`/api/info` reports it). Tags also keep deleted branches' deployed commits reachable.
- **Which version is where:** deployed — `git ls-remote --tags origin` and match the commit; built — `git ls-remote origin 'refs/builds/*'`, where the `^{}` line under each ref is its commit. Never create, move or delete a release tag or build ref by hand.

Legacy `v1.x` tags from the old scheme remain in history on earlier release lines; new tags are plain semver.

## CI

Woodpecker has two pipelines, both defined in [`.woodpecker/build.yml`](.woodpecker/build.yml), plus the separate `code-vitals` workflow on `main` pushes (see [Code vitals](#code-vitals)):

**On every push or manual run**:

1. **version** — the release-versions plugin (`mode: version`) claims the build's version and writes `.release-tag` (see [Versioning](#versioning)).
2. **build** — builds and verifies the production image tagged with `.release-tag` **locally** (does *not* push). Lint (`cargo fmt --check`, `cargo clippy -D warnings`) and tests (`cargo test -p backend -p shared`) run *inside* the Dockerfile's `backend-builder` stage — against a throwaway Postgres that [`scripts/with-test-postgres.sh`](scripts/with-test-postgres.sh) starts beside the build and hands in as the `database_url` build secret — and the `scripts/test-*.sh` script tests inside its `frontend-builder` stage, so a green build implies a green check suite.
3. **lane-check** — [`woodpecker-plugin-lane-skip`](https://github.com/vcheesbrough/woodpecker-plugin-lane-skip) (`mode: check`, card #531) decides whether e2e runs; see [Skipping an unchanged e2e](#skipping-an-unchanged-e2e). It reads git alone, so it runs beside build.
4. **e2e** — unless lane-check found that its files already passed, runs `e2e/docker-compose.test.yml` (mock OIDC, the freshly-built local image behind a Traefik edge as in production, the telemetry ingest and a fake OTLP receiver, and Playwright). Reports are written to `/srv/dev/playwright-reports/<pipeline>-<branch>-<sha>/`. Each pipeline runs it as its own compose project, `bored-e2e-<pipeline number>`, so concurrent pipelines cannot tear down each other's stacks; [`scripts/prune-stale-e2e-projects.sh`](scripts/prune-stale-e2e-projects.sh) first removes projects hours old, which cancelled pipelines leak.
5. **lane-mark-e2e** — after e2e passes, records the pass (`mode: mark`) so a later pipeline with the same files skips. Nothing waits on it.
6. **publish** — the release-versions plugin (`mode: publish`) re-checks the image's version/revision labels, refuses a version the registry already holds (or cannot rule out), then pushes `registry.desync.link/bored:<version>` **only after e2e and the other test steps pass**, so the registry holds only images that passed every test step or, where e2e skipped, whose sources are byte-identical to a build that passed e2e (see [Skipping an unchanged e2e](#skipping-an-unchanged-e2e)). This is what makes the deployment-path `resolve` lookup a genuine tested gate.

Beside them, **sql-console-script-validation**, **metrics-network-order**, **code-vitals-workflow-validation** ([`scripts/test-code-vitals-workflow.sh`](scripts/test-code-vitals-workflow.sh), below) and **lane-files → lane-validation** (the lane config: `verify`, then [`scripts/test-lane-skip.sh`](scripts/test-lane-skip.sh) over the wiring and the covered-file list) are test steps too, and publish waits for all of them.

A push **never deploys** and pushes no git tag (only its `refs/builds/<version>` claim). Dev is deployed by hand, from any branch, with a deployment to `dev` (Woodpecker's Deploy action on a pipeline of the commit). That lets several branches build at once without racing each other for the one shared dev environment. It also means `bored-dev` no longer tracks `main`, and nothing makes a `main` build run on dev before it is deployed to prod: deploy the `main` commit to `dev` first if you want that smoke check against real Authentik, sovereign-config and the Traefik edge, which e2e does not give.

**On a manual deployment event** (`CI_PIPELINE_DEPLOY_TARGET=dev|prod`):

1. **resolve** — *promote, don't rebuild.* The release-versions plugin (`mode: resolve`) refuses a target other than `dev` or `prod`, and `prod` from any branch but the repo's default (`main`). It then settles `.release-tag`: the commit's release tag if it was deployed before, else its newest published build ref, and checks that image's version/revision labels in the registry. **This is the fail-closed gate:** a commit with no green push pipeline has no published build, so the step refuses with "push a fix or re-run the build".
2. **apply-authentik-blueprint-dev / -prod** — runs [`woodpecker-plugin-authentik-blueprint`](https://github.com/vcheesbrough/woodpecker-plugin-authentik-blueprint) so Authentik OAuth providers stay in sync before the app rolls out. It waits for `resolve`, so nothing touches Authentik until the target and branch are accepted. A dev deploy, which may come from any branch, applies only [`authentik/blueprint-dev.yaml`](authentik/blueprint-dev.yaml) with only the dev client secret, so a dev deploy of an unmerged branch does not, by itself, touch prod Authentik state; the full dev-and-prod [`authentik/blueprint.yaml`](authentik/blueprint.yaml) is applied only by a prod deploy, which is limited to `main`. This guards against accidents, not a hostile branch: the branch controls its own pipeline YAML and receives the Authentik admin `authentik_api_token`, so a real boundary would need the secret broker to withhold that token and the prod secrets from non-`main` pipelines.
3. **deploy-dev / deploy-prod** — render the telemetry and compose layers from sovereign-config, then run [`scripts/deploy-app.sh`](scripts/deploy-app.sh), which first refuses to deploy onto a missing Postgres volume (see [Database](#database)) and then brings up Postgres and runs the one-shot `migrate` step, waiting for it to exit 0, before replacing the backend with `docker compose -f deploy/docker-compose.yml up -d --no-deps --wait --wait-timeout 120 bored` (see [Migrations](#migrations)), against the host's docker socket, followed by the SQL console when it is enabled. The step succeeds only after the containers are healthy. There is no SSH or `scp` step.
4. **tag-release-dev / tag-release-prod** — *after* a successful deploy step, the release-versions plugin (`mode: tag`) pushes the annotated git tag matching `.release-tag`. It runs beside the SQL console smoke test, not after it: a smoke failure fails the pipeline, but the build was deployed and stays tagged. Idempotent: on an already-tagged commit it is a no-op, so a redeploy or dev-then-prod of the same build tags once; it refuses a second tag on a commit or a tag moving commits.

The PR pipeline (`.woodpecker/pr-review.yml.disabled`) runs the Claude PR review agent on every pull request. It is **currently disabled** (renamed to `*.disabled`) because the agent image fails to pull; PR review is handled manually for now (see [`AGENTS.md`](AGENTS.md) §7). Re-enable by renaming back to `pr-review.yml`.

### Code vitals

[`.woodpecker/code-vitals.yml`](.woodpecker/code-vitals.yml) is a workflow of its own (card #567): on every `main` push or manual run, one [code-vitals](https://github.com/vcheesbrough/code-vitals) plugin step records the trunk commits code-vitals has not yet measured (its log shows `collect: bored: … commit(s) measured`). Its `settings:` are bored's measurement config — the trunk, where the version is read (`Cargo.toml` `[workspace.package]`, then `[package]`) and the area rules (`backend/` → backend, `frontend/` → web, `shared/` and `mcp/` → shared, ruleset version 1) — and code-vitals' deployments re-read them from that file at `main`'s head, so they live nowhere else. Changing the area rules needs a new `areas.version`, which re-measures bored's whole history at the next code-vitals deploy (code-vitals README § Measuring a repo). The step is `failure: ignore` and nothing waits on it, so it can never fail or hold up a build; a missed run is caught up by the next. It uses code-vitals' moving `:stable` tag with `pull: true` (code-vitals AGENTS.md § Deviations register) and the docker socket, to start the collector on code-vitals' networks. [`scripts/test-code-vitals-workflow.sh`](scripts/test-code-vitals-workflow.sh) holds that shape on every push.

### Skipping an unchanged e2e

e2e is the one expensive run-time test, so it is the one lane (card #531). fmt, clippy and the unit and Postgres tests run inside `docker build`, which runs every pipeline. The `app` lane in [`lanes.yml`](lanes.yml) — at the repo root, because Woodpecker parses every `.yml` under `.woodpecker/` as a workflow — keys e2e on every tracked file the Dockerfile's build context admits through [`.dockerignore`](.dockerignore), plus its `inputs` (the e2e rig, the pipeline, the scripts the build and e2e call), `lanes.yml`, the Dockerfile and `.dockerignore`, all read from the commit. When that key already has a green marker (`refs/ci/green/e2e/<key>` on GitHub), e2e's first command prints the marker (the commit, branch and pipeline that passed) and ends the step green.

- **What skips:** a push that changes only what `.dockerignore` leaves out — root Markdown docs, `LICENSE`, `.claude/`, `.cursor/`, `.idea/`, `.run/`, `.cargo/`. Any other change, including to `.woodpecker/build.yml`, `lanes.yml` or `.dockerignore` itself, runs e2e. A squash-merge whose tree matches its branch's last green e2e skips on `main` too.
- **Seeing a skip:** the `e2e` step ends in seconds and its log shows `lane-skip: SKIPPING e2e — lane app key <key> has already passed:`, followed by the commit, branch and pipeline that passed. `lane-mark-e2e` then logs `e2e at lane app key <key> was already marked green`, and `publish` runs as usual. An `e2e` log without that `SKIPPING` line means the suite ran.
- **Forcing a run:** start a manual pipeline with the variable `FULL_RUN=1` (for a flake hunt or a suspected stale marker). It still records the pass.
- **Publishing after a skip:** publish still runs, so every commit — a docs-only squash-merge to `main` included — gets a deployable version. The image is not untested: its sources are byte-identical to a build that passed e2e, and every other test ran in this pipeline. A key cannot promise byte-identical output (the final stage's `apt-get install` is not version-pinned); `FULL_RUN=1` re-runs e2e when that matters. Skipping publish would leave a docs-only `main` commit with nothing for prod to deploy, and re-running it would skip again.
- **Errors never skip:** if lane-check cannot read the commit, the config or the markers, e2e runs. A failed mark only costs one re-run.
- **Markers** live outside `refs/tags`, so clones never fetch them: `git ls-remote origin 'refs/ci/green/*'`. Deleting one is always safe; it only costs a re-run.
- **Pruning:** the weekly Woodpecker cron `prune-lane-markers` (on `main`) runs [`.woodpecker/prune-lane-markers.yml`](.woodpecker/prune-lane-markers.yml), the plugin's `prune` mode with `days: 30` (card #556): it deletes markers older than 30 days and logs `N of M markers are older than 30 days` and `deleted N markers`. It is the only workflow that runs on `cron`, which [`scripts/test-cron-pipeline.sh`](scripts/test-cron-pipeline.sh) holds (step `lane-validation`). Register it in Woodpecker (repo settings → Crons, or `POST /api/repos/7/cron` with `{"name":"prune-lane-markers","branch":"main","schedule":"@weekly"}`); "Run now" there fires it by hand. To see what it would delete without deleting, run the plugin with `dry_run` (reading a public repo's markers needs no token):

  ```bash
  docker run --rm -e PLUGIN_MODE=prune -e PLUGIN_DAYS=30 -e PLUGIN_DRY_RUN=true -e CI_REPO=vcheesbrough/bored \
    "$(sed -n 's/.*&lane-skip-image \(.*\)/\1/p' .woodpecker/build.yml)"
  ```

### Required secrets

Pipeline YAML uses `from_secret: <name>` like native Woodpecker secrets, but values are **not** stored in Woodpecker itself: they are fetched from **OpenBao** via the Woodpecker secret extension ([`woodpecker-openbao-broker`](https://github.com/vcheesbrough/woodpecker-openbao-broker)). Add or rotate values in OpenBao under the paths your broker maps for this repo; the names below are the keys the pipeline expects after merge. For `authentik_api_token` and `bored_mcp_prod_client_secret`, use the helper in the mini-config repo: [`scripts/patch-bored-woodpecker-openbao-secrets.sh`](https://github.com/vcheesbrough/mini-config/blob/main/scripts/patch-bored-woodpecker-openbao-secrets.sh) (writes to `secret/woodpecker/repos/vcheesbrough/bored` via `bao kv patch`).

| Secret | Used by |
|---|---|
| `zot_ci_user` / `zot_ci_password` | publish (push to `registry.desync.link`), resolve (read the image's labels there) and deploy-dev / -prod (`docker login` to pull the bored image from it) |
| `github_token` | `woodpecker-plugin-release-versions` (`version` creates `refs/builds/<version>`, `resolve` lists tags and build refs, `tag` pushes release tags — so it needs push access to the repo), the lane-skip plugin (`lane-check` reads the e2e markers, `lane-mark-e2e` pushes them under `refs/ci/green/`, the `prune-lane-markers` cron deletes old ones), **and** the `build` step's `docker build --secret id=github_token` (fetches the private `sovereign-config-provider` git dependency — see [Runtime configuration](#runtime-configuration)) |
| `authentik_api_token` | apply-authentik-blueprint-dev / -prod (Authentik admin API) |
| `code_vitals_prod_writer_password` | the `code-vitals` workflow — code-vitals' prod writer, from the broker's shared layer (no bored-specific value) |
| `bored_dev_oidc_client_secret` | blueprint var `AUTHENTIK_BORED_DEV_CLIENT_SECRET` only — deploy-dev reads the OIDC client secret from sovereign-config now, not this secret directly |
| `bored_prod_oidc_client_secret` | blueprint var `AUTHENTIK_BORED_PROD_CLIENT_SECRET` only (prod deploys) — deploy-prod reads the OIDC client secret from sovereign-config now, not this secret directly |
| `bored_mcp_prod_client_secret` | blueprint var `AUTHENTIK_BORED_MCP_PROD_CLIENT_SECRET` (MCP OAuth client; prod deploys only) |
| `bored_dev_sovereign_access_url` | deploy-dev — read-only sovereign-config connection URL for `/bored/dev/server` |
| `bored_prod_sovereign_access_url` | deploy-prod — read-only sovereign-config connection URL for `/bored/prod/server` |
| `bored_dev_migrate_sovereign_access_url` | deploy-dev — read-only sovereign-config connection URL for `/bored/dev/migrate`, mounted into the `migrate` container only (the schema owner's database login; see [Database](#database)) |
| `bored_prod_migrate_sovereign_access_url` | deploy-prod — the same, for `/bored/prod/migrate` |
| `bored_devops_sovereign_access_url` | deploy-dev / deploy-prod — `SOVEREIGN_CONFIG_URL` for `sovereign-config render`: read-only connection **`bored-devops`** rooted at `/bored/devops` (the telemetry layer; see [Telemetry](#telemetry)) |
| `claude_oauth_token` | PR review agent |
| `pr_reviewer_gh_app_id` | PR review agent |
| `pr_reviewer_gh_app_installation_id` | PR review agent |
| `pr_reviewer_gh_app_private_key_b64` | PR review agent |

`bored_dev_session_cookie_key` / `bored_prod_session_cookie_key` are retired — the session cookie key now lives at `session/cookie-key` in sovereign-config alongside the rest of runtime config.

## Deployment

Two environments share the same compose file:

| Env | URL | Container | Postgres volume | OIDC scope |
|---|---|---|---|---|
| dev | `https://bored-dev.desync.link` | `bored-dev` | `bored-dev-pg` | `bored:dev:access` |
| prod | `https://bored.desync.link` | `bored` | `bored-prod-pg` | `bored:prod:access` |

The container runs its own rustls listener on port 443 with a self-signed cert; Traefik terminates the public-facing TLS (Let's Encrypt via `certresolver=myresolver`) and forwards HTTPS to the container. Docker probes `GET /health` on the internal listener every 10 seconds, allowing only that loopback probe to accept the self-signed certificate. After a 15-second startup grace period, three consecutive 3-second failures mark the container unhealthy. The health check never depends on telemetry. Traces, logs and metrics leave the process over OTLP (see [Telemetry](#telemetry)); logs are *also* written to stdout as JSON, which the homelab's Alloy collects from the container's Docker log stream into Loki, labelling it from the `observability.service.name` / `observability.deployment.environment` labels in `deploy/docker-compose.yml`. On `docker stop` the backend ends every SSE stream (browsers reconnect to the next container), stops accepting, drains open connections for up to 4 s, flushes telemetry and exits (`stop_grace_period: 15s`).

**Memory.** The backend container is capped at 256 MB with no swap (`mem_limit` / `memswap_limit`). It was 768 MB while the embedded SurrealDB held its whole key index in memory (~530 MB peak, card #470); Postgres (card #471) took that out of the process. The backend reports its own resident memory as `process.memory.usage`. Over the week to 2026-11-10 it stayed between 7 and 26 MB in both environments (card #489), so the cap is a ceiling for a runaway, not a working limit. Watch that metric before tightening it further.

### Database

Each environment runs its own Postgres 16 (`bored-db` in `deploy/docker-compose.yml`, pinned by digest) on a network private to the compose project; only the backend and its `migrate` step can reach it. The schema in [`backend/migrations/`](backend/migrations/) is applied by `migrate`, never by the server ([Migrations](#migrations)); an unreachable database, or one `migrate` has not brought up to date, stops the server's startup before the listener binds.

#### Logins

Three roles, each with one job (card #642 split the first two; the third is the [SQL console](#sql-console)'s):

| Role | Who logs in as it | What it can do | Password |
|---|---|---|---|
| `bored` | `migrate` only — a container that exits | Everything: it owns the schema, and the postgres image creates it as a **superuser** | `/bored/<env>/migrate/database/password`; `/bored/devops/<env>/compose/POSTGRES_PASSWORD` is an **alias** of it, so the database container and `migrate` cannot disagree |
| `bored_app` | the backend, for its whole life | `SELECT`/`INSERT`/`UPDATE`/`DELETE` on bored's tables and use of its sequences; `SELECT` only on `_sqlx_migrations`. No `CREATE`, `DROP`, `ALTER`, `TRUNCATE`, no roles, no host files | `/bored/<env>/server/database/password`; `/bored/<env>/migrate/server-role/password` is an **alias** of it, so the password `migrate` sets is the one the backend logs in with |
| `bored_pgweb` | the SQL console | `SELECT` only | `/bored/devops/<env>/compose/PGWEB_DB_PASSWORD` |

- **Who creates what.** A migration (`20261128120000_server_role.sql`) creates `bored_app` with no login and no password, grants it the rows, and sets default privileges so tables and sequences later migrations add are covered without another `GRANT`. `migrate`'s second step, `roles`, then gives it `LOGIN` and its password, on every deploy.
- **Each process reads only its own credential.** The backend's sovereign-config connection is rooted at `/bored/<env>/server` and `migrate`'s at `/bored/<env>/migrate`; each container is mounted only its own access URL, as a secret file. So the owner's password is not in the backend's container, its config, or anything its connection can read. `scripts/test-compose-credentials.sh` (step `compose-credentials`) holds the compose file to that, and `scripts/deploy-app.sh` refuses a deploy whose two URLs are missing or the same.
- **Rotating the backend's password:** write a new `/bored/<env>/server/database/password`, then redeploy. `migrate` sets it on the role and the deploy recreates the backend (`up --force-recreate`), which reads the new value. Between the write and the deploy the running backend is unaffected, unless it restarts: it would then read a password the role does not have yet.
- **Rotating the owner's password:** `ALTER ROLE bored PASSWORD '…'` inside the running `bored-db` (Postgres reads `POSTGRES_PASSWORD` only when it first initialises its volume), then write the same value to `/bored/<env>/migrate/database/password`. The backend is not involved.
- **Never give the backend the owner's login** (a `user` leaf of `bored`, or the owner's password, under `/bored/<env>/server/database`): it works, and silently undoes the split.
- **Keeping the password out of the logs.** `migrate` has Postgres build the `ALTER ROLE` statement itself (`format()` with `%L`, from a bound parameter), inside a transaction that first switches off, for itself, statement, slow-statement (plain and sampled) and error-statement logging; on bored's side only the error's class is ever logged. **One Postgres setting is beyond its reach: `log_transaction_sample_rate` must stay `0`** (its default; the compose file sets none of these). Postgres picks the transactions it logs in full when they start, before the transaction can opt out, so turning it on would write the statement, password included, to the server log on some deploys.

**Adopting the split in an environment** (once, before its first deploy of 1.88 or later; it changes nothing the running 1.87 backend reads):

1. Create `/bored/<env>/migrate/database/password` holding the current owner password — today's `/bored/<env>/server/database/password` — and make `/bored/devops/<env>/compose/POSTGRES_PASSWORD` an alias of it.
2. Create `/bored/<env>/migrate/server-role/password` as an alias of `/bored/<env>/server/database/password`.
3. Create a read-only sovereign-config connection rooted at `/bored/<env>/migrate` and store its URL in the sovereign-config leaf `/woodpecker/repos/vcheesbrough/bored/bored_<env>_migrate_sovereign_access_url`, served to the pipeline as `from_secret` by the broker.
4. Deploy. The backend now logs in as `bored_app`. Its password is still the same *value* as the owner's.
   `migrate` now takes its log level from its own subtree (default `info`), not the server's; see [Runtime configuration](#runtime-configuration).
5. Give the owner a password of its own (rotate the owner, above), so the value the backend holds no longer opens the owner's login. Until this step the split is in place but the two passwords are equal.

Doing step 5's rotation on the backend's password instead also works, at the cost of the restart window described above.

**Rolling back past the split.** An image older than 1.88 logs in as `bored` with `/bored/<env>/server/database/password`, for both its server and its `migrate`. Before deploying one, put the owner's password back in that leaf (and, if a `user` leaf was ever added there, remove it). The `bored_app` role and its grants stay; they do not affect an older release.

#### Migrations

Every deploy runs **`migrate`** (card #640, the machine-global `migrations` skill): a one-shot container from the backend's own image, `bored-backend migrate`, service `migrate` in `deploy/docker-compose.yml`. It runs two steps. `schema` applies every embedded migration not yet applied and logs how many (`migrate step complete: schema is current`). `roles` (card #642) gives the backend's database role its login and password ([Logins](#logins)). Each step exports one root span (`migrate schema`, with `bored.migrate.applied`; `migrate roles`; either with `error.type` on failure). Then it exits. It is `restart: "no"`, so it runs only at a deploy, never on a container restart or host reboot.

- **The server verifies, never applies.** At startup it reads `_sqlx_migrations` and refuses to serve, exiting non-zero, if a migration it embeds is pending (`migration_pending`, naming `bored-backend migrate`), was applied under a different checksum (`migration_changed`) or was left failed (`migration_dirty`). A deploy that skipped `migrate` fails loudly instead of looking healthy.
- **Order, and what a failure leaves.** `scripts/deploy-app.sh` starts Postgres and `migrate`, waits for `migrate` to exit (`docker wait` on its container; `compose wait` would miss one that had already exited), and only then replaces the backend (`up --no-deps bored`). It is a step of its own because, given `up bored`, compose stops the running backend *before* it starts the `migrate` that backend depends on. A failed `migrate` therefore fails the deploy with its log printed and the old backend still serving. Fix forward, or re-run the deploy if the cause was transient; never apply a migration by hand against prod.
- **Checking a deploy:** `docker inspect -f '{{.State.ExitCode}}' bored-dev-migrate-1` (prod: `bored-migrate-1`) is `0`; an exited `migrate` is expected, not down. Its log is in Loki under `service_name=bored`.
- **Compatibility.** `migrate` runs while the previous release still serves, so every migration must work with release N-1: expand in one release, contract (drop, rename, tighten) in a later one. Migrations are forward-only; never edit an applied one (sqlx checksums them).
- **Rollback** is deploying an older image. Its `migrate` and its server both tolerate migrations they do not know, applied by a newer release (`set_ignore_missing(true)`); nothing is un-applied. This holds for images from 1.84 on; older images refuse a database with a migration newer than theirs.
- **Credentials.** `migrate` reads its config from sovereign-config as the server does, but through an access URL of its own, mounted as a secret *file* (`/run/secrets/SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE`), never `environment:`: an exited container keeps its environment in `docker inspect`. That connection is rooted at `/bored/<env>/migrate`, which holds the schema owner's login and the password for the backend's role; the server's connection cannot read it ([Logins](#logins)).
- **Session limits.** `migrate` connects with the backend's own session limits (`statement_timeout` 30 s, `lock_timeout` 15 s), so a migration that needs a lock the serving release holds fails fast instead of queueing requests behind it. A migration that genuinely needs longer sets `SET LOCAL statement_timeout` itself.
- **e2e** runs the same `migrate` service before the backend (`e2e/docker-compose.test.yml`), started with `--no-attach migrate` because compose v2.33 ends an `--abort-on-container-exit` run when any attached container exits, even with 0.

**Schema decisions.** Ids are the API's lower-case ULIDs as `text`; timestamps are `timestamptz` (microseconds — exactly the API's wire format); `updated_at` is restamped by a trigger; card numbers come from `card_number_seq`, unique under concurrency and gap-tolerant. Foreign keys are deliberate: `columns → boards` and `cards → columns` are `ON DELETE RESTRICT` (the routes delete children themselves, audited, so a forgotten path fails instead of silently losing history), `card_links → cards` is `ON DELETE CASCADE` (a backstop; the routes delete and audit links first). `audit_log` has no foreign keys — history outlives what it describes. A restore whose parent is gone is a 422 saying which to restore first.

**Images** (card #67) are rows in `images`: the bytes as `bytea`, plus their detected MIME type. They are an exception to the ULID rule: their id is a server-generated **UUIDv4** (`uuid`), so an image URL reveals nothing and cannot be guessed. A card body refers to an image only by its URL (`![image](/api/images/{id})`), so `images` has no card column and no foreign key: cut and paste can move that markdown to any card, and history restore can bring back any old body. Images are therefore **never deleted or changed**. `GET /api/images/{id}` serves them `private, max-age=31536000, immutable` with an `ETag` and conditional 304s, plus `nosniff` and a sandboxing CSP, because the bytes are user-supplied (an SVG can carry script). Uploads are capped at 10 MiB and held in memory, so there is no streaming. Hardening for public exposure is card #639.

**A missing volume stops the deploy** (card #537). Postgres initialises an empty database on an empty data directory, and `migrate` would migrate it and the backend serve an empty board with no error. So the deploy never creates `bored-<env>-pg`: `scripts/deploy-app.sh` checks it exists before anything starts, and fails if it does not (renamed, removed by hand, or a host rebuilt without it). Two ways past it, both explicit:

- **Restoring** an environment: create the empty volume by hand (`docker volume create bored-<env>-pg`), deploy, then load the latest dump (below, or mini-config `RECOVERY.md` step 11b).
- **A genuinely new environment**: deploy with `BORED_ALLOW_EMPTY_DB=1` set as a pipeline variable on that one deployment — an additional pipeline variable in Woodpecker's deploy dialog, or a query parameter on the deploy API call (`POST /api/repos/7/pipelines/<N>?event=deployment&deploy_to=dev&BORED_ALLOW_EMPTY_DB=1`). Woodpecker hands pipeline variables to every step, and `sovereign-config render` passes the step's environment through to `deploy-app.sh`, which creates the volume and carries on. Any other value is not the override, and a volume that exists is used as it is, override or not. Creating the volume by hand, as for a restore, is the same decision and needs no variable.
- **Docker itself failing** (the daemon or its socket unreachable) is not a missing volume: the deploy fails with docker's own message and never creates anything, override or not.

**Backups.** The homelab's nightly backup (mini-config `backup-stack/pre-backup.sh`) takes `pg_dump -Fc` of each environment's database. To take one by hand:

```bash
docker exec bored-bored-db-1 pg_dump -U bored -Fc bored > bored-prod-$(date -u +%Y%m%d-%H%M%SZ).dump   # prod (project `bored`)
docker exec bored-dev-bored-db-1 pg_dump -U bored -Fc bored > bored-dev-$(date -u +%Y%m%d-%H%M%SZ).dump
# restore into an empty database: pg_restore -U bored -d bored --no-owner < file.dump
```

**Rolling back.** Not to SurrealDB: card #489 removed the one-off SurrealDB import (`bored-backend migrate-from-surreal`, `scripts/migrate-from-surreal.sh`, the `surreal-migrate` compose service) and the retired SurrealKV volumes `bored-{dev,prod}-db`, after both environments had run on Postgres for three weeks (prod since 2026-10-19). A rollback is a deployment of the old commit, so it runs that commit's own pipeline and compose file, not this one. **Never deploy a pre-#471 commit.** Its deploy recreates `bored-<env>-db` empty, and the SurrealDB build starts on that empty store, serving an empty board with no error. Anything written there is not backed up either: mini-config's nightly backup stopped tarring `bored-{dev,prod}-db` (mini-config#79). Every commit from `1.72.396` up to the merge of card #489 runs on Postgres and redeploys normally. That covers the `1.72` to `1.77` lines, including `1.77.0` and `1.77.2`, which were deployed before #489. The boundary is the commit, not a version: #489 ships on the `1.77` line too, so `1.77.x` builds fall on both sides of it. A pre-#489 commit's deploy step still recreates an empty `bored-<env>-db` volume, so remove it again afterwards (`docker volume rm bored-<env>-db`). To check a commit: `git show <sha>:.woodpecker/build.yml | grep -cE 'docker volume create bored-(dev|prod)-db'` prints non-zero for such a commit. Any image runs only if it is not older than the newest migration in `backend/migrations/`. To recover data, restore the latest `pg_dump` (mini-config `RECOVERY.md` step 11b, or the commands above). A final archive of each retired store was kept with the homelab backups (`/var/lib/backup/retired/bored-{dev,prod}-db-<date>.tar` on mini); see card #489.

### SQL console

A read-only [pgweb](https://github.com/sosedoff/pgweb) at **`https://<host>/dbconsole`** (card #473, a port of v-note #299), for looking at bored's database while diagnosing something. It is the `sqltool` service in `deploy/docker-compose.yml`, behind the compose profile `sqltool`.

**Who can reach it.** Three gates, in order:

1. **LAN/VPN only** (`lan-vpn-only@docker`), with a rate limit.
2. **Authentik** forward auth through the proxy provider `bored-sql-console-<env>`. Only members of the group **`bored-<env>-sql-console`** get past it; add or remove people in Authentik.
3. **pgweb's own basic auth** as a backstop, which keeps the console closed if Authentik is ever not in front of it. Traefik injects that credential after Authentik approves, so nobody is prompted twice.
   - Its limits: the credential sits in the container's Traefik label. Anyone who can `docker inspect` on mini, or read Traefik's API or dashboard, can read it, but they already control the host.
   - Other containers on `proxy-backend` can reach pgweb directly, skipping the LAN and Authentik gates. For them the backstop is the only gate, and its random 64-hex-character password is what holds.
   - Behind every gate, the console can still only read (the grants below).

The container's healthcheck goes red if an unauthenticated request is ever *not* refused.

**What it can do.** It connects as **`bored_pgweb`**, never as `bored`. That role is created by a migration (`backend/migrations/20261020000000_pgweb_readonly_role.sql`) with:
- SELECT only, including on tables later migrations add. This is the boundary: even a session that switches itself out of read-only mode cannot write.
- read-only transactions and a 30 s `statement_timeout` as the session's *defaults*. A session can change both, so the hard cap on a query is pgweb's own `--query-timeout=30`.
- every statement logged by Postgres, as the audit trail.

pgweb's own `--readonly` mode is a client-side filter: a superuser behind it can still read host files through `pg_read_file`. The role is the real boundary. The session is locked to that connection, so it cannot be repointed from the browser.

**How it is deployed.** The deploy steps set `COMPOSE_PROFILES=sqltool`.
- `scripts/deploy-app.sh` gives the role its password from `/bored/devops/<env>/compose/PGWEB_DB_PASSWORD` once the backend is healthy, and then starts the console.
- The basic-auth pair is `PGWEB_AUTH_USER` / `PGWEB_AUTH_PASS` in the same layer.
- `scripts/attach-sqltool-outpost.sh` attaches the provider to the shared embedded outpost. It only ever appends; the outpost must never be declared in a blueprint.
- `scripts/smoke-sql-console.sh` checks after every deploy that an anonymous request is redirected to Authentik, not served.

**Turning it off.** Remove `sqltool` from `COMPOSE_PROFILES` in `.woodpecker/build.yml`; the deploy and smoke steps share one anchor per environment. The next deploy then removes the container (`rm -sf sqltool`), sets `bored_pgweb NOLOGIN`, and the smoke check skips itself. Turning it back on restores the login. To remove the console completely, also delete the `bored-sql-console-<env>` provider, application and group from the blueprints and from Authentik.

**Metrics.** pgweb's metrics (`:9191/metrics`) are discovered by Alloy through the `observability.metrics.*` labels, as `service_name=bored-sql-console`.

### Environment variables

The full set lives in [`deploy/docker-compose.yml`](deploy/docker-compose.yml):

```
APP_ENV                          # "dev" or "prod" (deploy-script-facing name; forwarded into the
                                  # container as BORED__OBSERVABILITY__ENVIRONMENT, and set on it as
                                  # the observability.deployment.environment label Alloy reads)
APP_BRANCH                       # dev only: the branch this deploy was built from. Reported by
                                  # /api/info for the board watermark; kept out of APP_ENV so it
                                  # does not start a new Loki stream set per push
APP_VERSION                      # optional override; leave unset (see "Version and reload" below)
SOVEREIGN_CONFIG_ACCESS_URL_FILE # sourced from bored_{dev,prod}_sovereign_access_url,
                                  # materialised as a file (not left in the container's process env)
OTEL_*                           # handed to the container via deploy/otel.env (env_file), never
                                  # in docker's own env; rendered from /bored/devops/<env>/otel (see "Telemetry")
```

Everything else — OIDC settings, the session cookie key, log level, the database
password — is resolved at startup from a layered configuration composition root
(`backend/src/config.rs`), **not** individual compose env vars. See
[Runtime configuration](#runtime-configuration) below.

When `oidc.issuer-url` is unset or blank (local dev / tests) the auth middleware short-circuits and
injects a synthetic `anonymous` claim, so the API stays usable without an IdP.

### Version and reload

`RELEASE_TAG` is compiled into **both** halves of the image — the backend binary and the wasm bundle
(`shared::app_version`). An open browser tab polls `/api/info` and, when the version it gets back is
not the one its own bundle was built from, reloads itself onto the new deploy
([`frontend/src/connection.rs`](frontend/src/connection.rs)). While that poll is failing, or while a
board's SSE stream is down, the navbar shows an `offline` badge and
[`frontend/src/api.rs`](frontend/src/api.rs) refuses every mutation — a stale board must not be
written to.

So **`APP_VERSION` must either be unset or match the image's own `RELEASE_TAG`.** Any other value is
a mismatch the tab can never resolve: it reloads once, comes back still mismatched, and then logs
that it is refusing to reload again rather than looping. The e2e stack sets no override for exactly
this reason.

### Runtime configuration

Bored's runtime config (OIDC, the browser session cookie key, observability settings) is resolved at
startup through three layers, lowest priority first:

1. **in-memory defaults** — ports, log level, the database's port/name/user, service name.
2. **[sovereign-config](https://github.com/vcheesbrough/sovereign-config)** — added only when
   `SOVEREIGN_CONFIG_ACCESS_URL_FILE` (or `SOVEREIGN_CONFIG_ACCESS_URL`) is present and non-blank, so
   local dev, unit tests, and e2e (which have no sovereign-config server) fall back to defaults + env.
3. **`BORED__*` environment overrides**, `__`-nested (e.g. `BORED__OIDC__CLIENT-ID` /
   `BORED__OIDC__CLIENT_ID` → `oidc.client-id` — both kebab- and snake_case leaf spellings work, since
   a POSIX shell variable can't contain `-`).

Each config group is written to its own sub-branch:

```
/bored/{dev,prod}/server/oidc            # issuer-url, client-id, client-secret (secret),
                                          # redirect-uri, required-scope, end-session-url,
                                          # mcp/issuer-url, mcp/client-id
/bored/{dev,prod}/server/session         # cookie-key (secret) — required whenever oidc is configured
/bored/{dev,prod}/server/observability   # environment, log-level
/bored/{dev,prod}/server/database        # password (secret) of the read/write role; host comes
                                          # from compose (BORED__DATABASE__HOST), port/name/user
                                          # default to 5432 / bored / bored_app
```

`bored-backend migrate` reads a subtree of its own, through its own connection (see
[Logins](#logins)); the server cannot read it:

```
/bored/{dev,prod}/migrate/database       # password (secret) of the schema owner; user defaults
                                          # to bored
/bored/{dev,prod}/migrate/server-role    # password (secret): what migrate sets on bored_app —
                                          # an alias of server/database/password
/bored/{dev,prod}/migrate/observability  # optional: log-level for the migrate step (default info)
```

`migrate` reads nothing under `/bored/{dev,prod}/server`, so the server's
`observability/log-level` no longer applies to it: to see more of a failing migrate step, set
`/bored/<env>/migrate/observability/log-level` (or alias it to the server's leaf) and redeploy.
Its `environment` comes from compose (`APP_ENV`), as the server's does.

`server/*` (`http-port`, `tls-cert`, `tls-key`, `static-dir`) is **never** stored in
sovereign-config — it's image-internal and identical across deployments, set via defaults or the
image's own `BORED__SERVER__*` env (see the `Dockerfile` runtime stage).

`oidc` is bored's one **optional** group — an absent or blank `oidc/issuer-url` runs the server in
auth-disabled mode (a synthetic `anonymous` claim), matching local-dev behavior; a present issuer
makes every other `oidc` leaf (and `session/cookie-key`) a required, fail-closed startup error if
missing.

**Access URLs.** Each environment has two read-only sovereign-config connections, each scoped to
its own subtree: the server's (`/bored/dev/server`, `/bored/prod/server`) and `migrate`'s
(`/bored/dev/migrate`, `/bored/prod/migrate`; card #642). bored has no secrets stored in
Woodpecker: each URL is a leaf **in sovereign-config itself** —
`/woodpecker/repos/vcheesbrough/bored/bored_{dev,prod}_sovereign_access_url` and
`…/bored_{dev,prod}_migrate_sovereign_access_url` — served to the pipeline as `from_secret` by the
broker, alongside the other values the pipeline reads that way (the mini-config broker cutover).
Rotation is `rotate_connection` + rewrite that leaf + redeploy; no app change, no image rebuild.

**Version pin.** `backend/Cargo.toml` pins `sovereign-config-provider` to a sovereign-config
release tag (currently `3.0.1`, the oldest release that speaks protocol `v6`; the deployed server
may run a newer release, and the CLI image in `.woodpecker/build.yml` is pinned the same way). The provider negotiates a protocol
version on connect, so a server upgrade does not require rebuilding bored; it fails closed only
once the server has retired every protocol version the provider speaks.
`sovereign-config-provider` is a private git dependency; the Docker build fetches it via
`scripts/docker-git-credential.sh`, which needs the `github_token` secret (`--secret
id=github_token,env=GITHUB_TOKEN` on `docker build`). An ordinary `gh` login supplies a token
with enough scope — see [AGENTS.md § Getting `GITHUB_TOKEN`](AGENTS.md#getting-github_token) for
the extraction command and for which local checks remain runnable without one.

### Telemetry

The backend exports **traces, logs and metrics over OTLP** (`http/protobuf`) to the homelab's
collector, `monitor-alloy:4318`, following the machine-global `observability` contract
([`backend/src/observability.rs`](backend/src/observability.rs) is the only place the SDK
appears). It is configured by the standard `OTEL_*` variables and **nothing else** — there are no
telemetry keys in the `observability` config group.

**Where the variables come from.** Each environment has a layer of its own in sovereign-config,
holding the `OTEL_*` leaves as direct children and nothing else:

```
/bored/devops/{dev,prod}/otel/OTEL_SERVICE_NAME            # bored (prod aliases dev)
/bored/devops/{dev,prod}/otel/OTEL_RESOURCE_ATTRIBUTES     # deployment.environment.name=<env>,telemetry_source=otlp
/bored/devops/{dev,prod}/otel/OTEL_EXPORTER_OTLP_ENDPOINT  # alias of /observability/otlp-endpoint
/bored/devops/{dev,prod}/otel/OTEL_EXPORTER_OTLP_PROTOCOL  # http/protobuf (prod aliases dev)
```

The deploy steps render it —
`sovereign-config render /bored/devops/<env>/otel -- ./scripts/compose-up-with-otel.sh … up` —
and the script writes the variables to `deploy/otel.env`, which `deploy/docker-compose.yml`
reads through `env_file:` (`required: false`), unsets them so docker itself never sees them
(the docker CLI is OpenTelemetry-instrumented and would rewrite `OTEL_RESOURCE_ATTRIBUTES`),
and deletes the file once compose has read it. The compose file holds no value. Retargeting or
silencing telemetry is a write to the store and a redeploy, not a commit. The collector address is
one shared leaf, `/observability/otlp-endpoint`, aliased into every environment. `telemetry_source=otlp`
is how Alloy marks bored's OTLP logs `log_source="otlp"` in Loki.

**Off.** No `OTEL_*` variable set means telemetry is off and the process runs exactly as it
otherwise would: stdout JSON, no exporters, no background threads, and one startup line saying
`telemetry off`. That is how `cargo run`, `cargo test` and e2e run. An environment runs without
telemetry by leaving the layer off the render line; `OTEL_SDK_DISABLED=true` in the layer silences
it while keeping the layer, and `OTEL_{TRACES,METRICS,LOGS}_EXPORTER=none` silences one signal.
Inbound `traceparent` is still adopted and propagated when off.

**Fails loudly, never quietly.** With any `OTEL_*` variable present the whole set is validated at
startup: a missing endpoint (never the SDK's `localhost` default), a protocol other than
`http/protobuf`, an unknown sampler or exporter, a sampler ratio outside `[0, 1]`, a propagator
other than `tracecontext`, or a missing `service.name` / `deployment.environment.name` stops the
process. An *unreachable* collector does not: batches are dropped and the SDK says so on stdout.

**The one duplicated fact.** `observability.environment` (the `/api/info` watermark, needed with
telemetry off) and `deployment.environment.name` (the telemetry identity) both state the
environment. The pipeline's `APP_ENV` and the layer's `OTEL_RESOURCE_ATTRIBUTES` must agree; the
backend refuses to start if they do not.

**What is emitted.** A `server` span per request, parented on Traefik's edge span, with a child
span per call that leaves the process; log records carrying `trace_id`/`span_id` (on the OTLP
record and in the stdout JSON); `http.server.request.duration`, `bored.sse.*`, `bored.db.errors`,
`bored.auth.outcomes` and `bored.build.info` (version and revision, compiled in). See AGENTS.md
§ Observability for what is still short of the contract.

### Client telemetry

The SPA sends its **own traces and logs** (`service.name=bored-spa`, OTLP/HTTP JSON) to the
environment's **ingest**: the released [`otlp-collector-oidc`](https://github.com/vcheesbrough/otlp-collector-oidc)
image, unmodified, one instance per environment, on bored's own hostname — Traefik routes
`/v1/traces` and `/v1/logs` (the only paths the SPA uses; no gRPC, no client metrics) to it and
everything else to the app. The ingest
authenticates the bearer, stamps `user.id`/`user.name`, `deployment.environment.name` and
`telemetry_source=client`, drops any `service.name` other than `bored-spa`, and forwards to
`monitor-alloy` like the server's own export. Frontend code: [`frontend/src/telemetry/`](frontend/src/telemetry/mod.rs).

**The bearer.** The ingest reads only `Authorization: Bearer <access JWT>` with `telemetry:write`
and the browser client's audience. The SPA gets the session's current access token from
`GET /api/telemetry/token` (cookie sessions only, `no-store`) and reads it per export. On a `401`
it drops its cached token and **re-fetches it once**; a second `401` stops export for the session.
The re-fetch is not a forced OIDC refresh: the route returns the session's current token, which
the auth middleware rotates only inside its 60 s refresh window. So it recovers what a `401` most
often is — a cached token that outlived the session's rotation, or one that expired in the
browser's cache — and anything else (a provider or ingest misconfiguration) fails the second time
too and stops export, which is the point of the rule. Sessions that began before the scope existed
get `403` from the route until the next sign-in. The panic record carries the source location
only, never the panic message (free text that can quote user content).

**Timestamps.** Spans use an *anchored clock* (card #458): a trace's root span reads `Date.now()`
and `performance.now()` together, and every span in that trace is stamped wall-clock epoch +
monotonic duration on that one anchor, so browser spans line up with the server spans they parent
and children stay inside their parents. Log records are stamped with `Date.now()`. The SPA no longer
uses `performance.timeOrigin + performance.now()`, which drifts from the wall clock (over a second
in headless Chromium, and by the whole sleep on a device that slept with the tab open).

**Configuration.** The app tells the SPA where to send in `/api/info`'s `telemetry` block, from
the optional `client-telemetry` config group; no endpoint (or auth disabled) means the SPA never
initialises OTLP:

```
/bored/{dev,prod}/server/client-telemetry/endpoint   # https://<bored host>
```

The ingest's own variables are a sibling of the `otel` layer, rendered the same way (by
`scripts/compose-up-ingest.sh`, which passes an allowlist of collector variables through
`deploy/ingest.env` and keeps every `OTEL_*` away from docker itself):

```
/bored/devops/{dev,prod}/ingest/OIDC_ISSUER_URL              # alias of server/oidc/issuer-url
/bored/devops/{dev,prod}/ingest/OIDC_AUDIENCE                # alias of server/oidc/client-id
/bored/devops/{dev,prod}/ingest/ALLOWED_SERVICE_NAMES        # bored-spa
/bored/devops/{dev,prod}/ingest/CLAIM_ATTRIBUTES             # sub=user.id,preferred_username=user.name
/bored/devops/{dev,prod}/ingest/CLIENT_RESOURCE_ATTRIBUTES   # deployment.environment.name=<env>,telemetry_source=client
/bored/devops/{dev,prod}/ingest/OTEL_EXPORTER_OTLP_ENDPOINT  # alias of /observability/otlp-endpoint
/bored/devops/{dev,prod}/ingest/OTEL_EXPORTER_OTLP_PROTOCOL  # http/protobuf
/bored/devops/{dev,prod}/ingest/OTEL_RESOURCE_ATTRIBUTES     # the ingest's own: …,telemetry_source=otlp
/bored/devops/{dev,prod}/ingest/LOG_OUTPUT                   # otlp
```

**Never in the deploy gate.** The ingest is its own compose project (`deploy/otlp-ingest.yml`,
`<project>-ingest`), started after the app without `--wait`; a failure to start it is a warning in
the deploy log. **Stopping that project is the emergency stop**: the SPA drops its telemetry and
carries on. Client metrics are refused (`ALLOWED_METRIC_NAMES` empty).

## Local development

```bash
# A Postgres for the backend (any 16.x works; this is the one CI and prod run)
docker run -d --name bored-pg -e POSTGRES_USER=bored -e POSTGRES_PASSWORD=dev -e POSTGRES_DB=bored \
  -p 5432:5432 postgres:16-alpine

# The schema, and the login of the backend's own role (bored_app). migrate connects as the
# owner (bored, the POSTGRES_USER above); run it again after pulling a new migration.
BORED__DATABASE__HOST=localhost BORED__DATABASE__PASSWORD=dev \
  BORED__SERVER_ROLE__PASSWORD=dev-app cargo run -p backend -- migrate

# Backend (plain HTTP on :3000 by default; anonymous auth when oidc.issuer-url is unset).
# It logs in as bored_app, with the password migrate was just given for it.
BORED__DATABASE__HOST=localhost BORED__DATABASE__PASSWORD=dev-app cargo run -p backend

# Backend tests: each test creates its own database on the server DATABASE_URL names.
# with-test-postgres.sh starts (and afterwards removes) a throwaway server for them.
# Pointed at the bored-pg above instead, they reset bored_app's password to the suite's
# own: re-run the migrate line afterwards.
./scripts/with-test-postgres.sh cargo test -p backend -p shared

# Frontend (requires trunk + the wasm32-unknown-unknown target)
cd frontend && trunk serve
```

No sovereign-config access URL is set locally, so config comes from defaults + `BORED__*` env only —
see [Runtime configuration](#runtime-configuration). If both `BORED__SERVER__TLS_CERT` and
`BORED__SERVER__TLS_KEY` point at PEM files, the backend instead binds rustls to `:443`. Inside the
production image those paths default to `/app/cert.pem` / `/app/key.pem` (a self-signed cert is
generated at image build time).

The full CI suite — fmt, clippy, unit tests, build, and Playwright — can be reproduced locally with the exact commands CI uses (see [`.cursor/rules/woodpecker-after-push.mdc`](.cursor/rules/woodpecker-after-push.mdc) for the canonical recipe).

## License

Source-available under the [PolyForm Noncommercial License 1.0.0](LICENSE). This is **not** an OSI-approved open source license — see [LICENSE-TIER.md](LICENSE-TIER.md).

**Commercial use** — including use in a for-profit organisation's production systems, products, or services — requires a separate license. Contact: vincent@desync.link.
