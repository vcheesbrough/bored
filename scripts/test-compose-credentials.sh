#!/bin/sh
# Guards the credential boundary between the backend and its `migrate` step
# (card #642), which nothing else in CI can see: it is a property of
# deploy/docker-compose.yml, and no test stack is deployed with it.
#
# `migrate` logs in to Postgres as the schema owner (a superuser); the backend
# as a role that can only read and write rows. What keeps the owner's
# password out of the long-running backend is that each service is mounted a
# *different* sovereign-config access URL, as a secret file:
#
#   bored    SOVEREIGN_CONFIG_ACCESS_URL_FILE           rooted at /bored/<env>/server
#   migrate  SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE   rooted at /bored/<env>/migrate
#
# One stray line in the compose file — the backend given migrate's secret,
# migrate's URL moved into `environment:`, both secrets read from one
# variable — would undo that and still deploy, still pass e2e, still look
# healthy. So the rules are checked here, on the file compose itself resolves.
#
# The check is then turned on itself: each rule is broken in a copy of the
# resolved config, and the checker must object — a check that cannot fail
# proves nothing.
#
# Usage: test-compose-credentials.sh [compose file]  (needs docker compose, jq)

set -eu

file="${1:-deploy/docker-compose.yml}"

# Dummy values for every required variable, and every profile on, so the whole
# file resolves. The values are recognisable, so the "never in environment"
# rule below can look for them.
config=$(
  BORED_IMAGE_TAG=x BORED_CONTAINER_NAME=bored-dev APP_ENV=dev BORED_HOST=h \
  PG_VOLUME=b POSTGRES_PASSWORD=dummy-postgres-password \
  SOVEREIGN_CONFIG_ACCESS_URL_FILE=dummy-server-url \
  SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE=dummy-migrate-url \
  PGWEB_DB_PASSWORD=p PGWEB_AUTH_USER=u PGWEB_AUTH_PASS=p PGWEB_AUTH_B64=b \
  COMPOSE_PROFILES='*' \
    docker compose -f "$file" config --format json 2>/dev/null
)

# Prints one line per broken rule; nothing when the config is sound.
problems() {
  jq -r '
    def sources(svc): [(.services[svc].secrets // [])[] | .source] | sort;
    def env(svc): (.services[svc].environment // {});

    # 1. Each service is mounted its own access URL, and only that.
    (if sources("bored") != ["SOVEREIGN_CONFIG_ACCESS_URL_FILE"]
       then "bored: secrets are \(sources("bored")), want only SOVEREIGN_CONFIG_ACCESS_URL_FILE" else empty end),
    (if sources("migrate") != ["SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE"]
       then "migrate: secrets are \(sources("migrate")), want only SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE" else empty end),

    # 2. The two secrets are filled from two different deploy variables.
    (if (.secrets.SOVEREIGN_CONFIG_ACCESS_URL_FILE.environment // "") != "SOVEREIGN_CONFIG_ACCESS_URL_FILE"
       then "secret SOVEREIGN_CONFIG_ACCESS_URL_FILE is not read from the variable of that name" else empty end),
    (if (.secrets.SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE.environment // "") != "SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE"
       then "secret SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE is not read from the variable of that name" else empty end),

    # 3. Each binary is pointed at its own mounted file.
    (if env("bored").SOVEREIGN_CONFIG_ACCESS_URL_FILE != "/run/secrets/SOVEREIGN_CONFIG_ACCESS_URL_FILE"
       then "bored: SOVEREIGN_CONFIG_ACCESS_URL_FILE does not name its own secret file" else empty end),
    (if env("migrate").SOVEREIGN_CONFIG_ACCESS_URL_FILE != "/run/secrets/SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE"
       then "migrate: SOVEREIGN_CONFIG_ACCESS_URL_FILE does not name its own secret file" else empty end),

    # 4. No credential in either service`s environment: not a rendered value
    #    (an exited migrate keeps its environment in `docker inspect`), and
    #    not a variable that would carry one.
    (("bored", "migrate") as $svc
     | env($svc) | to_entries[]
     | select((.value // "" | tostring | test("dummy-(server-url|migrate-url|postgres-password)"))
              or (.key | test("PASSWORD|SECRET|^SOVEREIGN_CONFIG_ACCESS_URL$|^BORED__DATABASE__USER$")))
     | "\($svc): environment carries a credential or login in \(.key)"),

    # 5. The database container is still given the owner password as a file.
    (if (sources("bored-db") != ["POSTGRES_PASSWORD"])
          or ((.services["bored-db"].environment // {}).POSTGRES_PASSWORD_FILE != "/run/secrets/POSTGRES_PASSWORD")
          or ((.services["bored-db"].environment // {}) | has("POSTGRES_PASSWORD"))
       then "bored-db: POSTGRES_PASSWORD must reach it as the secret file only" else empty end)
  '
}

failures=0
pass() { echo "ok   - $1"; }
fail() { echo "FAIL - $1" >&2; failures=$((failures + 1)); }

found=$(printf '%s' "$config" | problems)
services=$(printf '%s' "$config" | jq '[.services | keys[] | select(. == "bored" or . == "migrate" or . == "bored-db")] | length')
if [ "$services" != 3 ]; then
  fail "expected the bored, migrate and bored-db services in $file; the check is checking nothing"
elif [ -n "$found" ]; then
  fail "the backend and migrate do not each hold only their own credential:"
  echo "$found" >&2
else
  pass "bored and migrate are each mounted only their own access URL, as a file"
fi

# The control: break one rule at a time in a copy of the resolved config. The
# checker must name the fault.
bites() {
  label="$1" mutation="$2" expect="$3"
  if printf '%s' "$config" | jq "$mutation" | problems | grep -q "$expect"; then
    pass "rejects $label"
  else
    fail "does not reject $label"
  fi
}
bites "the backend mounted migrate's access URL" \
  '.services.bored.secrets += [{source: "SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE"}]' \
  '^bored: secrets are'
bites "migrate sharing the backend's access URL" \
  '.services.migrate.secrets = [{source: "SOVEREIGN_CONFIG_ACCESS_URL_FILE"}]' \
  '^migrate: secrets are'
bites "both secrets read from one variable" \
  '.secrets.SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE.environment = "SOVEREIGN_CONFIG_ACCESS_URL_FILE"' \
  'SOVEREIGN_CONFIG_MIGRATE_ACCESS_URL_FILE is not read from'
bites "migrate pointed at the backend's secret file" \
  '.services.migrate.environment.SOVEREIGN_CONFIG_ACCESS_URL_FILE = "/run/secrets/SOVEREIGN_CONFIG_ACCESS_URL_FILE"' \
  '^migrate: SOVEREIGN_CONFIG_ACCESS_URL_FILE does not name'
bites "migrate's access URL in its environment" \
  '.services.migrate.environment.SOVEREIGN_CONFIG_ACCESS_URL = "dummy-migrate-url"' \
  '^migrate: environment carries'
bites "a database password in the backend's environment" \
  '.services.bored.environment.BORED__DATABASE__PASSWORD = "anything"' \
  '^bored: environment carries'
bites "the backend told to log in as another role" \
  '.services.bored.environment.BORED__DATABASE__USER = "bored"' \
  '^bored: environment carries'
bites "the owner password in the database container's environment" \
  '.services["bored-db"].environment.POSTGRES_PASSWORD = "anything"' \
  '^bored-db: POSTGRES_PASSWORD'

if [ "$failures" -gt 0 ]; then
  echo "$failures compose credential check(s) failed" >&2
  exit 1
fi
echo "all compose credential checks passed"
