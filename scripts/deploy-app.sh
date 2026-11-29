#!/bin/sh
# The app half of a deploy: a check that the database volume exists (card
# #537), the one-shot `migrate` step (card #640), the compose up of the
# backend, then the read-only SQL console (card #473) when it is enabled. (Until card
# #489 it first ran the one-off SurrealDB import check, card #471.) Run under `sovereign-config render
# … --` so every part sees the rendered telemetry and compose layers.
#
# Usage: deploy-app.sh <docker compose project args...>
#   e.g. deploy-app.sh -p bored-dev -f deploy/docker-compose.yml
#
# Environment, besides what deploy/docker-compose.yml interpolates:
#   PG_VOLUME                          the Postgres data volume; it must already
#                                      exist (card #537)
#   BORED_ALLOW_EMPTY_DB               `1` creates a missing PG_VOLUME instead of
#                                      refusing — a genuinely new environment only
#   COMPOSE_PROFILES                   naming `sqltool` enables the SQL console
#   SOVEREIGN_CONFIG_ACCESS_URL_FILE   the backend's sovereign-config access URL
#                                      (rooted at /bored/<env>/server)
#   SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE
#                                      `migrate`'s own (rooted at
#                                      /bored/<env>/migrate; card #642). Required,
#                                      and must not be the backend's
# Required only when COMPOSE_PROFILES names `sqltool` (rendered from
# /bored/devops/<env>/compose):
#   PGWEB_DB_PASSWORD                  password for the read-only bored_pgweb role
#   PGWEB_AUTH_USER / PGWEB_AUTH_PASS  the console's basic-auth backstop; this
#                                      script derives PGWEB_AUTH_B64 from them for
#                                      the Traefik header that satisfies it
#
# A script rather than an inline `sh -c '…'` in .woodpecker/build.yml, which
# keeps the step's commands short and testable (scripts/test-deploy-app.sh).
#
# Nothing here reads input: Woodpecker hands the step's script to the shell on
# stdin, and a `docker compose` that read it would eat the rest of the step
# (deploys 385, 390, 391). stdin is detached for everything below.

set -eu
exec < /dev/null

here=$(dirname "$0")

# --- SQL console guards (card #473) -----------------------------------------
#
# Matched the way compose matches it: an exact name in a comma-separated list,
# not a substring (`nosqltool` must not enable it).
#
# The guards are HERE rather than as `:?` in deploy/docker-compose.yml on
# purpose: compose interpolates the whole file before filtering by profile, so
# a `:?` on the profiled service would make these credentials mandatory for
# every deploy. What must never happen is a *fallback* to the application's
# login: that is a superuser, and pgweb's read-only mode does not stop a
# superuser reading host files. Missing means fail, never substitute.
case ",${COMPOSE_PROFILES:-}," in
  *,sqltool,*)
    console=on
    for name in PGWEB_DB_PASSWORD PGWEB_AUTH_USER PGWEB_AUTH_PASS; do
      if [ -z "$(printenv "$name" || true)" ]; then
        echo "ERROR: $name is required when COMPOSE_PROFILES enables sqltool" >&2
        exit 1
      fi
    done
    # PGWEB_DB_PASSWORD is placed raw inside pgweb's connection URL
    # (deploy/docker-compose.yml), so only URL-unreserved characters are
    # allowed; anything else (`@`, `:`, `/`, `#`, `%`, …) would break the URL and
    # the console would never connect. Generate it as hex.
    case "$PGWEB_DB_PASSWORD" in
      *[!A-Za-z0-9._~-]*)
        echo "ERROR: PGWEB_DB_PASSWORD may contain only A-Z a-z 0-9 . _ ~ - (it goes into a URL)" >&2
        exit 1
        ;;
    esac
    # One credential, two consumers — pgweb checks it, Traefik injects it — so
    # it is derived here rather than stored twice.
    PGWEB_AUTH_B64=$(printf '%s:%s' "$PGWEB_AUTH_USER" "$PGWEB_AUTH_PASS" | base64 | tr -d '\n')
    export PGWEB_AUTH_B64
    ;;
  *)
    console=off
    # Compose still interpolates the profiled service, so these must resolve
    # to *something*; empty is what an unset variable would give anyway.
    export PGWEB_DB_PASSWORD="${PGWEB_DB_PASSWORD:-}"
    export PGWEB_AUTH_USER="${PGWEB_AUTH_USER:-}"
    export PGWEB_AUTH_PASS="${PGWEB_AUTH_PASS:-}"
    export PGWEB_AUTH_B64=""
    ;;
esac

# --- two access URLs, never one (card #642) ---------------------------------
#
# `migrate` logs in as the schema owner and the backend as a read/write role,
# and what keeps the owner's password out of the backend is that each
# container is given a different sovereign-config connection. Compose would
# happily mount an empty secret, or the same URL twice; both are refused
# here, before anything is started. The same URL in both would "work" — and
# quietly put the owner's credential back within the backend's reach.
#
# Nothing here prints either value: they are credentials.
if [ -z "${SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE:-}" ]; then
  echo "ERROR: SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE is required (migrate's sovereign-config access URL, rooted at /bored/<env>/migrate)" >&2
  exit 1
fi
if [ "$SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE" = "${SOVEREIGN_CONFIG_ACCESS_URL_FILE:-}" ]; then
  echo "ERROR: SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE is the backend's access URL; migrate needs its own connection, so the backend cannot read the schema owner's password" >&2
  exit 1
fi

# --- the database volume (card #537) ----------------------------------------
#
# Postgres initialises an empty database on an empty data directory, and the
# backend would then migrate it and serve an empty board with no error. So a
# missing volume — renamed, removed by hand, or a host restored without it —
# stops the deploy here instead of being silently recreated. Only a
# genuinely new environment starts empty, and only when the deploy says so:
#   BORED_ALLOW_EMPTY_DB=1   create the missing volume and carry on
# (or create it by hand first: `docker volume create <volume>` is the same
# explicit decision). A volume that exists is used as it is, override or not.
#
# The docker CLI runs without the OTEL_* variables (see below), here in a
# subshell because compose-up-with-otel.sh still needs them afterwards.
: "${PG_VOLUME:?PG_VOLUME is required (the Postgres data volume, e.g. bored-dev-pg)}"
plain_docker() (
  for name in $(env | sed -n 's/^\(OTEL_[A-Z0-9_]*\)=.*/\1/p'); do
    unset "$name"
  done
  docker "$@"
)
#
# Only docker's own "no such volume" answer counts as missing. Any other
# failure (the daemon or its socket unreachable, a permission error) says
# nothing about the volume, so it fails the deploy with docker's message and
# never takes the create-it path, override or not: on prod that volume is
# the data.
if inspect_out=$(plain_docker volume inspect --format '{{.Name}}' "$PG_VOLUME" 2>&1); then
  volume=present
else
  case "$inspect_out" in
    *"no such volume"*) volume=missing ;;
    *)
      echo "ERROR: could not check database volume $PG_VOLUME:" >&2
      echo "$inspect_out" >&2
      exit 1
      ;;
  esac
fi
if [ "$volume" = present ]; then
  echo "==> database volume $PG_VOLUME present"
elif [ "${BORED_ALLOW_EMPTY_DB:-}" = 1 ]; then
  echo "==> database volume $PG_VOLUME missing; BORED_ALLOW_EMPTY_DB=1, creating it (this environment starts with an empty database)"
  plain_docker volume create "$PG_VOLUME" > /dev/null
else
  echo "ERROR: database volume $PG_VOLUME does not exist." >&2
  echo "  Deploying would start Postgres on an empty database and serve an empty board." >&2
  echo "  Restoring? Create the volume, deploy, then load the dump (mini-config RECOVERY.md step 11b)." >&2
  echo "  A genuinely new environment? Deploy with BORED_ALLOW_EMPTY_DB=1." >&2
  exit 1
fi

# --- the migrate step (card #640) -------------------------------------------
#
# The schema is brought up to date by `migrate` (the same image, run as
# `bored-backend migrate`) before the backend is touched; the backend only
# checks it. Its own step, not just the backend's `depends_on`, because of
# how compose orders a recreate: given `up bored`, compose stops the running
# backend *before* it starts the new `migrate` it depends on, so a failed
# migration would leave nothing serving. Here a failure stops the deploy with
# the old backend still up (the `migrations` skill §2 "Failure").
#
# `up` without `--wait` (which would return as soon as the container is
# running), then `docker wait` on its container, which blocks until it exits
# and prints its exit code — at once if it has exited already. Not `compose
# wait`: compose v2.33 (the deploy image's) only looks at *running*
# containers, so a `migrate` with nothing to apply that exits before the wait
# starts reads as "no containers" and fails a good deploy. Postgres comes up
# first: `migrate` depends on it being healthy.
"$here/compose-up-with-otel.sh" "$@" up -d --pull always bored-db migrate
echo "==> waiting for migrate"
migrate_id=$(plain_docker compose "$@" ps -aq migrate)
if [ -z "$migrate_id" ]; then
  echo "ERROR: no migrate container after up; the running backend was left in place." >&2
  exit 1
fi
migrate_exit=$(plain_docker wait "$migrate_id")
if [ "$migrate_exit" != 0 ]; then
  echo "ERROR: migrate failed (exit ${migrate_exit:-unknown}); the running backend was left in place." >&2
  echo "  Its log (also in Loki, service_name=bored):" >&2
  plain_docker compose "$@" logs --no-color --no-log-prefix migrate >&2 || true
  exit 1
fi
echo "==> migrate exited 0"

# --- the backend ------------------------------------------------------------

# `--no-deps`: Postgres is up and `migrate` has just exited 0, so there is
# nothing left to start, and compose must not start `migrate` a second time
# with the old backend already stopped. The backend's startup check refuses a
# schema `migrate` has not brought up to date, before its health check passes.
#
# Named service only: with the console's profile active, a bare `up --wait`
# would start pgweb too and wait on it, before its role can log in (the role
# gets its password below).
#
# `--force-recreate` (card #642): `migrate` has just set the backend's
# database password to whatever the store holds now. A deploy of a new image
# replaces the backend anyway; a redeploy of the same image would otherwise
# leave it running with the password it read at its own startup, and after a
# rotation that password no longer opens a new connection. Recreating it
# every time makes "write the leaf, redeploy" the whole of a rotation.
"$here/compose-up-with-otel.sh" "$@" up -d --force-recreate --no-deps --wait --wait-timeout 120 bored

# compose-up-with-otel.sh hides the rendered OTEL_* variables from the docker
# CLI it runs; the plain `docker compose` calls below must not see them either
# (the CLI is OpenTelemetry-instrumented and would export its own spans).
for name in $(env | sed -n 's/^\(OTEL_[A-Z0-9_]*\)=.*/\1/p'); do
  unset "$name"
done

# --- the SQL console --------------------------------------------------------

if [ "$console" = on ]; then
  # The migration that creates bored_pgweb ran in `migrate` above, so the role
  # exists by now; only its password and LOGIN are set here, idempotently, on
  # every deploy — rotating the credential is a change to the stored leaf.
  #
  # Over the database container's local socket, which the postgres image
  # trusts, so no application credential is handled out here at all.
  #
  # Where the password goes, and where it must not:
  # * not on a command line — `-e PGWEB_NEW_PASSWORD` names the variable only,
  #   so docker copies the value from this process's environment and it never
  #   appears in `ps` on the agent host;
  # * not in this script's SQL text — psql's \getenv reads it from that env;
  # * not in Postgres's log — the server does receive the plain statement, and
  #   would log it with the password if logging statements, logging slow ones,
  #   or if it failed, so this session turns all three off first (allowed:
  #   `bored` is a superuser).
  # Nothing in this block may echo it either: it does not come from
  # `from_secret`, so Woodpecker does not mask it in the step log.
  echo "==> provisioning the bored_pgweb login"
  export PGWEB_NEW_PASSWORD="$PGWEB_DB_PASSWORD"
  docker compose "$@" exec -T -e PGWEB_NEW_PASSWORD bored-db \
    psql -v ON_ERROR_STOP=1 -q -U bored -d bored <<'SQL'
SET log_statement = 'none';
SET log_min_error_statement = 'panic';
SET log_min_duration_statement = -1;
\getenv pgweb_pw PGWEB_NEW_PASSWORD
ALTER ROLE bored_pgweb WITH LOGIN PASSWORD :'pgweb_pw';
SQL
  unset PGWEB_NEW_PASSWORD
  # Recreated so it connects with the credential just set (nothing in the
  # compose model changed, so a plain `up` would leave a stale container).
  echo "==> starting the SQL console"
  docker compose "$@" up -d --force-recreate --no-deps --wait --wait-timeout 60 sqltool
else
  # Switching the profile off has to remove a console that is running: `up`
  # leaves a container whose service dropped out of the active profiles, and a
  # profiled service is not an orphan either. `--profile sqltool` is needed to
  # address it at all; `rm -sf` is a no-op when there is nothing to remove.
  echo "==> ensuring the SQL console is not running"
  docker compose "$@" --profile sqltool rm -sf sqltool
  # And that its role cannot log in: with the console off nothing should be
  # able to use that credential. Idempotent, so it runs on every such deploy;
  # turning the profile back on restores the login (and password) above.
  echo "==> disabling the bored_pgweb login"
  docker compose "$@" exec -T bored-db \
    psql -v ON_ERROR_STOP=1 -q -U bored -d bored -c 'ALTER ROLE bored_pgweb NOLOGIN' < /dev/null
fi
