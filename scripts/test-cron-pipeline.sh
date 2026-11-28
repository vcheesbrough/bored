#!/usr/bin/env bash
# Validate the cron side of .woodpecker/ without running it (card #556).
#
# bored's first cron (prune-lane-markers) fires every workflow whose `when`
# admits the `cron` event, so this holds both sides:
#   1. prune-lane-markers.yml runs on that cron only, and does nothing but
#      prune lane markers: one lane-skip step in mode `prune`, run as the
#      plugin (no commands), with a whole number of days of at least 7 (an
#      active branch's markers must survive), no dry_run (the schedule must
#      actually delete), `config: lanes.yml` and the github_token it deletes
#      with;
#   2. that step uses the same digest-pinned lane-skip image as build.yml's
#      &lane-skip-image, so bored keeps one pin of the plugin;
#   3. no other workflow (.yml or .yaml, as Woodpecker loads both) can run on
#      a cron: every `when` rule either names its events without `cron`
#      (a list, or an `include:` map), or is `evaluate: 'false'`. A workflow
#      with no `when`, a rule with no `event` filter, or an exclude-only
#      `event:` map matches every other event, cron included.
# Negative cases mutate the parsed workflows to prove each rule bites.
#
# Usage: scripts/test-cron-pipeline.sh   (needs python3 + PyYAML)

set -euo pipefail

cd "$(dirname "$0")/.."

python3 - <<'PY'
import copy
import glob
import os
import re
import shutil
import sys
import tempfile

import yaml

PRUNE = ".woodpecker/prune-lane-markers.yml"
BUILD = ".woodpecker/build.yml"
CRON = "prune-lane-markers"
IMAGE = re.compile(r"^ghcr\.io/vcheesbrough/woodpecker-plugin-lane-skip:\d+\.\d+\.\d+@sha256:[0-9a-f]{64}$")
GITHUB_TOKEN = {"from_secret": "github_token"}


def events(rule):
    value = rule.get("event")
    if isinstance(value, dict):
        # include/exclude form: an exclude-only rule admits every other event,
        # cron included, so it counts as unfiltered.
        value = value.get("include")
    if value is None:
        return None
    return set([value] if isinstance(value, str) else value)


def lane_images(doc):
    return {
        str(s.get("image"))
        for s in ((doc or {}).get("steps") or {}).values()
        if "woodpecker-plugin-lane-skip" in str(s.get("image", ""))
    }


def check(workflows):
    problems = []
    prune = workflows.get(PRUNE)
    if prune is None:
        return [f"{PRUNE} is missing"]

    # 1. the prune workflow: the cron only, one plugin step that only prunes.
    if prune.get("when") != [{"event": "cron", "cron": CRON}]:
        problems.append(f"{PRUNE}: when is not exactly the {CRON} cron ({prune.get('when')})")
    steps = prune.get("steps") or {}
    if list(steps) != ["prune"]:
        problems.append(f"{PRUNE}: steps are {list(steps)}, expected only prune")
    step = steps.get("prune") or {}
    image = str(step.get("image", ""))
    if not IMAGE.match(image):
        problems.append(f"{PRUNE}: prune does not use the lane-skip plugin pinned by digest")
    if step.get("commands") or step.get("entrypoint"):
        problems.append(f"{PRUNE}: prune runs commands; it must only run the plugin")
    settings = step.get("settings") or {}
    if settings.get("mode") != "prune":
        problems.append(f"{PRUNE}: mode is {settings.get('mode')!r}, not prune")
    days = settings.get("days")
    if not (isinstance(days, int) and not isinstance(days, bool) and days >= 7):
        problems.append(f"{PRUNE}: days is {days!r}; a whole number of at least 7")
    if settings.get("dry_run") not in (None, False):
        problems.append(f"{PRUNE}: dry_run is set, so the schedule would delete nothing")
    if settings.get("config") != "lanes.yml":
        problems.append(f"{PRUNE}: config is not lanes.yml")
    if settings.get("github_token") != GITHUB_TOKEN:
        problems.append(f"{PRUNE}: github_token is not from_secret github_token")

    # 2. one pin of the plugin across bored.
    build_images = lane_images(workflows.get(BUILD))
    if build_images != {image}:
        problems.append(f"{PRUNE}: image {image!r} is not build.yml's lane-skip pin {sorted(build_images)}")

    # 3. nothing else runs on cron.
    for path, doc in sorted(workflows.items()):
        if path == PRUNE:
            continue
        for rule in (doc or {}).get("when") or [{}]:
            if str(rule.get("evaluate")).lower() == "false":
                continue
            found = events(rule)
            if found is None:
                problems.append(f"{path}: a when rule has no event filter, so it also runs on cron")
            elif "cron" in found:
                problems.append(f"{path}: runs on cron")
    return problems


def load(directory):
    # Woodpecker loads both extensions as workflows.
    paths = glob.glob(f"{directory}/*.yml") + glob.glob(f"{directory}/*.yaml")
    return {".woodpecker/" + os.path.basename(p): yaml.safe_load(open(p)) for p in paths}


workflows = load(".woodpecker")
failed = False


def report(ok, message):
    global failed
    print(("ok   " if ok else "FAIL ") + message)
    failed |= not ok


problems = check(workflows)
for p in problems:
    report(False, p)
report(not problems, f"only {CRON} runs on cron, and it only prunes")
report(BUILD in workflows and ".woodpecker/code-vitals.yml" in workflows, "the push workflows were found")


def mutated(change):
    copied = copy.deepcopy(workflows)
    change(copied)
    return check(copied)


def prune_step(w):
    return w[PRUNE]["steps"]["prune"]


def build_on_cron(w):
    w[BUILD]["when"] = [{"event": ["push", "deployment", "manual", "cron"]}]


def vitals_without_events(w):
    w[".woodpecker/code-vitals.yml"]["when"] = [{"branch": "main"}]


def vitals_exclude_only(w):
    w[".woodpecker/code-vitals.yml"]["when"] = [{"event": {"exclude": ["pull_request"]}, "branch": "main"}]


def vitals_include_cron(w):
    w[".woodpecker/code-vitals.yml"]["when"] = [{"event": {"include": ["push", "cron"]}, "branch": "main"}]


def build_without_when(w):
    w[BUILD].pop("when")


def prune_on_push(w):
    w[PRUNE]["when"] = [{"event": ["cron", "push"]}]


def prune_on_any_cron(w):
    w[PRUNE]["when"] = [{"event": "cron"}]


def prune_runs_commands(w):
    prune_step(w)["commands"] = ["rm -rf ."]


def extra_step(w):
    w[PRUNE]["steps"]["mark"] = {"image": prune_step(w)["image"], "settings": {"mode": "mark"}}


def wrong_mode(w):
    prune_step(w)["settings"]["mode"] = "check"


def one_day(w):
    prune_step(w)["settings"]["days"] = 1


def days_as_string(w):
    prune_step(w)["settings"]["days"] = "30"


def dry_run(w):
    prune_step(w)["settings"]["dry_run"] = True


def no_config(w):
    prune_step(w)["settings"].pop("config")


def inline_token(w):
    prune_step(w)["settings"]["github_token"] = "ghp_inline"


def unpinned(w):
    prune_step(w)["image"] = "ghcr.io/vcheesbrough/woodpecker-plugin-lane-skip:0.1.0"


def second_pin(w):
    prune_step(w)["image"] = "ghcr.io/vcheesbrough/woodpecker-plugin-lane-skip:0.2.0@sha256:" + "0" * 64


def missing(w):
    w.pop(PRUNE)


cases = [
    ("build.yml admitting cron", build_on_cron),
    ("a workflow rule with no event filter", vitals_without_events),
    ("an exclude-only event map", vitals_exclude_only),
    ("an include event map naming cron", vitals_include_cron),
    ("a workflow with no when", build_without_when),
    ("prune also running on push", prune_on_push),
    ("prune running on any cron", prune_on_any_cron),
    ("prune running shell commands", prune_runs_commands),
    ("a second step in the prune workflow", extra_step),
    ("a mode other than prune", wrong_mode),
    ("a 1-day retention", one_day),
    ("days as a string", days_as_string),
    ("a dry-run schedule", dry_run),
    ("no lane config", no_config),
    ("an inline token", inline_token),
    ("an unpinned image", unpinned),
    ("a second lane-skip pin", second_pin),
    ("the prune workflow missing", missing),
]
for label, change in cases:
    found = mutated(change)
    report(bool(found), f"catches: {label}" + (f" ({found[0]})" if found else ""))

# The loader itself: a .yaml workflow with no `when` must be seen.
scratch = tempfile.mkdtemp()
try:
    for path in glob.glob(".woodpecker/*.yml"):
        shutil.copy(path, scratch)
    with open(os.path.join(scratch, "rogue.yaml"), "w") as f:
        f.write("steps:\n  hi:\n    image: alpine\n    commands: [echo hi]\n")
    found = check(load(scratch))
    report(bool(found), "catches: a .yaml workflow with no when" + (f" ({found[0]})" if found else ""))
finally:
    shutil.rmtree(scratch)

if failed:
    sys.exit(1)
print("\ncron pipeline OK")
PY
