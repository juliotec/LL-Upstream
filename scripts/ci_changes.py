#!/usr/bin/env python3
"""What a run of ci.yml runs (docs/ci.md, Forgejo Actions): its tier, whether a ready pull request's checks already
passed for its head and base, whether its files need the build at all, and whether they need the packaging check.

The tiers (the same as MagicBeanDev/Longshot's ci.yml):

  fast   a pull request in work in progress (its title starts with a WIP prefix): lint alone; `Fast` reports
  full   a ready pull request: lint and build-test (and package, for a pull request touching PACKAGE); `Fast` and
         `Full` report
  main   a push to main, or a run by hand (its `tier` input, main by default): everything, package included

An `edited` event (a title or a description changed, `forge.py pr ready` taking WIP: off) on a ready pull request
passes through when ci.yml found the pull request's pass marker for its head and base (--passed-marker true): the cache
`full-passed-<pull request>-<head>-<base>`, which an earlier run's `Full` saved only when Fast and Full both ran in full
there and passed (docs/ci.md). The marker says which pull request and base passed, not whether a later run on the same
head failed since, so a hit is checked against the head commit's statuses too (--head-sha, --run-number): the newest
finished `CI / Fast (pull_request)` and the newest finished `CI / Full (pull_request)` of other runs (not pending, not
cancelled, not this run's) must each be a success that ran (not "Has been skipped"), counting only the statuses whose run (looked
up by its number, actions/runs?run_number=) is ci.yml's for this pull request's event at this head and base (a status
alone is the commit's, maybe another pull request's or another base's); a run not found is unknown. The marker
supplies the pull request and the base, the statuses how recent the pass is. Both hold: the build jobs are skipped and `Full` succeeds, so a description edit costs no
build. Anything else runs the tier for real: no marker, an edit that changed the base (--base-changed), a newer
failure or skip, statuses unknown within PLAN_SECONDS or none found. (ci.yml queues an edit's run behind the pull
request's run still going, so an edit just after `pr ready` plans once that run's `Full` has finished and saved its
marker.)

The build is not needed when every file a pull request changes is in DOCS_ONLY, a place none of the jobs reads (the
tests read the source, the fixtures and Longshot's checkout, never these). A ready pull request runs the packaging check
too when a file it changes is in PACKAGE: release packaging, the updater, and the stable-upgrade harness. Anything
unsure runs everything: an API that does not answer in full within PLAN_SECONDS (every call and the reading of its answer
included), a compare that may be incomplete. A pull request's files are read from the compare API at the event's exact
base and head (GET /repos/{repo}/compare/{base}...{head}: every commit's files, a superset of the net change), never
the pull request's live list, which may be a newer head's; fewer commits listed than its total_commits, or a merge
among them, is unsure.
A WIP pull request's run reads no files (it runs lint alone).

A ready pull request's run reads the pull request itself first, before any pass-through, once more just before a
pass-through (after the statuses and their runs), and again after its files when it reads them: when its head or base
(GET /repos/{repo}/pulls/{n}) is no longer the event's (--head-sha, --base-sha) any time, or the API doesn't say, the
run is superseded and passes nothing through (superseded=true): it runs every check (code and package true: its file
list may not be its head's) and saves no pass marker (a newer run is coming).

  python3 -I scripts/ci_changes.py --server URL --repo OWNER/NAME --event EVENT [--action ACTION]
                                   [--pr N --title TITLE] [--passed-marker true|false] [--base-changed] [--tier TIER]
                                   [--head-sha SHA --base-sha SHA --run-number N]

prints tier=, passthrough=, passed_in=, code=, package= and superseded=, and appends them to $GITHUB_OUTPUT when that is
set. The title is read from $PR_TITLE when --title is not given (so a workflow never puts it in a shell's text).

ci.yml runs the base's copy of this file on a pull request, never the pull request's: a pull request can't skip its own
checks (pr-title.yml takes its WIP rule, strip_wip, from the base's copy too). Standard library only; it reads the API
with FORGEJO_TOKEN when set, else anonymously. No game data is involved.
"""

from __future__ import annotations

import argparse
import fnmatch
import json
import os
import re
import sys
import threading
import time
import urllib.request

# Lint runs on every change, including changes to its secret-scanning rules.
DOCS_ONLY = (
    "docs/*",
    "AGENTS.md",
    "CONTRIBUTING.md",
    "README.md",
    "RELEASING.md",
    ".gitleaks.toml",
    ".forgejo/ISSUE_TEMPLATE/*",
    ".forgejo/pull_request_template.md",
    ".forgejo/workflows/pr-title.yml",
)
# What the package job checks beyond the plain build, for a ready pull request: the release packaging (package.sh, its
# linker, the toolchain it installs and pins, the Windows resources and the icons package.sh and launcher.rc take, Wine),
# the updater and its keys, the stable-upgrade harness and its fixtures, and the job itself. (fnmatch's * crosses /:
# src/update/* is everything under it.) A push to main always packages.
PACKAGE = (
    "scripts/package.sh",
    "scripts/linux-release-linker.sh",
    "scripts/ci-rust-toolchain.sh",
    "rust-toolchain.toml",
    "scripts/ci-wine.sh",
    "scripts/release_keys.json",
    "build.rs",
    "assets/windows/*",
    "assets/longshot.ico",
    "assets/longshot-hero.ico",
    "assets/longshot-hero.png",
    "assets/keys/*",
    "src/update.rs",
    "src/update/*",
    "tests/update_handoff/*",
    "tests/fixtures/release/*",
    "tests/test_rust_window.py",
    ".forgejo/workflows/ci.yml",
)
# (copied from MagicBeanDev/Longshot's scripts/check_pr_description.py, WIP_PREFIXES and wip_prefix/strip_wip, which
# forge.py's pr wip and pr ready write and take off: keep the two the same)
WIP_PREFIXES = ("WIP:", "[WIP]")
TIERS = ("fast", "full", "main")
# (what Full says of a run that passed through)
PASSED = "an earlier run of this pull request, on this commit and this base"
PAGE = 50
MAX_PAGES = 60  # (3000 files: past that, unsure)
PLAN_SECONDS = 150  # (the statuses, the file list, every page of each, and the pull request: inside the job's 5 min)
# (the commit statuses the summaries of a pull request's run post: "<workflow> / <job> (<event>)")
CONTEXTS = ("CI / Fast (pull_request)", "CI / Full (pull_request)")
SKIPPED = "Has been skipped"
CANCELLED = "Has been cancelled"
WORKFLOW = "ci.yml"   # (a run's workflow_id: this workflow's file)
RUN_LINK = re.compile(r"/actions/runs/([0-9]+)(?:/|$)")   # (a status's target_url: its run's number)


def wip_prefix(title: str | None) -> str | None:
    """The WIP prefix title starts with, as written there, or None (any case, as Longshot's)"""
    t = (title or "").lstrip()
    return next((t[: len(p)] for p in WIP_PREFIXES if t[: len(p)].upper() == p), None)


def strip_wip(title: str | None) -> str:
    """The title without its WIP prefix (pr-title.yml checks what is left)"""
    t = (title or "").lstrip()
    p = wip_prefix(t)
    return t[len(p):].lstrip() if p else t


def tier_of(event: str, title: str | None = None, asked: str | None = None) -> str:
    """The run's tier: a pull request's by its title, a run by hand's as asked (main when not), a push's main."""
    if event in ("pull_request", "pull_request_target"):
        return "fast" if wip_prefix(title) else "full"
    if event == "workflow_dispatch":
        return asked if asked in TIERS else "main"
    return "main"


def needs_code(files: list[str]) -> bool:
    """True when any changed file may change what build-test checks (and for no file at all: unsure)."""
    if not files:
        return True
    return any(not any(fnmatch.fnmatchcase(f, p) for p in DOCS_ONLY) for f in files)


def needs_package(files: list[str]) -> bool:
    """True when any changed file may change what the package job checks (and for no file at all: unsure)."""
    if not files:
        return True
    return any(fnmatch.fnmatchcase(f, p) for f in files for p in PACKAGE)


class Deadline:
    """A time budget several API calls share"""

    def __init__(self, seconds: float, clock=time.monotonic):
        self.clock, self.end = clock, clock() + seconds

    def left(self) -> float:
        return self.end - self.clock()

    def timeout(self, most: float = 60) -> float:
        """The timeout for the next call, or TimeoutError when the budget is spent"""
        left = self.left()
        if left <= 0:
            raise TimeoutError("out of time")
        return min(most, left)


def api(server: str, path: str, token: str, timeout: float = 60):
    """One API call, its answer read in full within timeout seconds, or TimeoutError. (urlopen's timeout bounds each
    socket operation alone: an answer that keeps trickling in would outlast it, so the call runs in a thread of its own,
    abandoned when its time is up.)"""
    req = urllib.request.Request(f"{server}/api/v1{path}")
    req.add_header("Accept", "application/json")
    if token:
        req.add_header("Authorization", f"token {token}")
    done: dict = {}

    def call():
        try:
            with urllib.request.urlopen(req, timeout=timeout) as r:
                done["value"] = json.load(r)
        except BaseException as e:  # (handed to the caller)
            done["error"] = e

    worker = threading.Thread(target=call, daemon=True)
    worker.start()
    worker.join(timeout)
    if worker.is_alive():
        raise TimeoutError(f"no full answer within {timeout:.0f} s")
    if "error" in done:
        raise done["error"]
    return done["value"]


def compare_files(server: str, repo: str, base: str, head: str, token: str, deadline: Deadline) -> list[str] | None:
    """Every path the commits from base to head change, pinned to those exact commits (the API's
    compare/{base}...{head}, not the pull request's live file list, which may already be a newer head's): its files, each commit's files
    together, a superset of the net change (renames by both names). None when it may be incomplete: a commit not
    hexadecimal, fewer commits listed than total_commits, or a merge among them (whose own changes are not listed)."""
    if not all(re.fullmatch(r"[0-9a-fA-F]{7,64}", sha or "") for sha in (base, head)):
        return None
    got = api(server, f"/repos/{repo}/compare/{base}...{head}", token, deadline.timeout())
    commits, listed = got.get("commits"), got.get("files")
    if not isinstance(commits, list) or not isinstance(listed, list) or got.get("total_commits") != len(commits):
        return None
    if any(len(c.get("parents") or ()) > 1 for c in commits):
        return None
    files: list[str] = []
    for item in listed + [f for c in commits for f in c.get("files") or ()]:
        files.append(item["filename"])
        if item.get("previous_filename"):
            files.append(item["previous_filename"])
    return sorted(set(files))


def run_of(server: str, repo: str, number: str, token: str, deadline: Deadline) -> dict:
    """The run whose number is number (its index_in_repo, the runs/<n> of a status's link): the API's
    actions/runs?run_number=, its answer checked. LookupError when the API doesn't find it."""
    got = api(server, f"/repos/{repo}/actions/runs?run_number={number}&limit={PAGE}", token, deadline.timeout())
    for run in (got or {}).get("workflow_runs") or ():
        if str(run.get("index_in_repo")) == str(number):
            return run
    raise LookupError(f"run {number} not found")


def ours(run: dict, pr: int, head: str, base: str) -> bool:
    """Whether run is a run of ci.yml for this pull request's event at head and base (its event payload's number, head
    and base): a status is the commit's, and another pull request (or this one on another base) may share the head.
    LookupError when its payload doesn't parse"""
    if run.get("workflow_id") != WORKFLOW or run.get("event") != "pull_request":
        return False
    try:
        payload = json.loads(run.get("event_payload") or "")
    except ValueError as e:
        raise LookupError(f"run {run.get('index_in_repo')}'s event payload: {e}") from None
    pull = (payload or {}).get("pull_request") or {}
    return (str(payload.get("number", pull.get("number"))) == str(pr)
            and (pull.get("head") or {}).get("sha") == head and (pull.get("base") or {}).get("sha") == base)


def passed_last(server: str, repo: str, pr: int, head: str, base: str, run: str, token: str,
                deadline: Deadline) -> bool:
    """Whether the newest finished Fast and the newest finished Full of another run of this pull request on the commit
    head and the base are each a success that ran: their statuses of CONTEXTS, every page, not this run's own (run: its
    number, the runs/<n> of the status's link), not pending (running, waiting) and not cancelled, each status's run
    (run_of) of ci.yml for this pull request's event at head and base (ours; another's is passed over, newest first).
    False when either has none, or the API doesn't say in full; a run it can't find raises (unsure)."""
    if not re.fullmatch(r"[0-9a-fA-F]{7,64}", head or "") or pr is None:
        return False
    own = re.compile(r"/actions/runs/%s(/|$)" % re.escape(run)) if run else None
    finished: dict[str, list] = {c: [] for c in CONTEXTS}
    for page in range(1, MAX_PAGES + 1):
        batch = api(server, f"/repos/{repo}/commits/{head}/statuses?limit={PAGE}&page={page}", token,
                    deadline.timeout())
        for st in batch or ():
            state = st.get("status") or st.get("state") or ""
            if st.get("context") not in finished or state == "pending":
                continue
            if (st.get("description") or "").startswith(CANCELLED):
                continue
            if own and own.search(st.get("target_url") or ""):
                continue
            finished[st["context"]].append(st)
        if not batch or len(batch) < PAGE:
            break
    else:
        return False   # (more statuses than the pages read: unsure)
    runs: dict[str, bool] = {}
    for statuses in finished.values():
        for st in sorted(statuses, key=lambda st: (st.get("id") or 0, st.get("updated_at") or ""), reverse=True):
            found = RUN_LINK.search(st.get("target_url") or "")
            if not found:
                raise LookupError(f"a status without its run: {st.get('target_url')!r}")
            number = found.group(1)
            if number not in runs:
                runs[number] = ours(run_of(server, repo, number, token, deadline), pr, head, base)
            if not runs[number]:
                continue   # (another pull request's, or another base's: not ours to count)
            state = st.get("status") or st.get("state")
            if state != "success" or (st.get("description") or "").startswith(SKIPPED):
                return False
            break
        else:
            return False   # (none of ours)
    return True


def superseded(server: str, repo: str, pr: int, head: str, base: str, token: str, deadline: Deadline) -> bool:
    """Whether the pull request has moved on from the event's head or base (the API's pull request now), or is unsure"""
    if not head or not base:
        return True
    live = api(server, f"/repos/{repo}/pulls/{pr}", token, deadline.timeout())
    return (live.get("head") or {}).get("sha") != head or (live.get("base") or {}).get("sha") != base


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0], allow_abbrev=False)
    ap.add_argument("--server", required=True)
    ap.add_argument("--repo", required=True)
    ap.add_argument("--event", default="")
    ap.add_argument("--action", default="")
    ap.add_argument("--pr", type=int)
    ap.add_argument("--title")
    ap.add_argument("--passed-marker", choices=("true", "false"), default="false",
                    help="whether ci.yml restored the pull request's pass marker of its head and base (an edit)")
    ap.add_argument("--tier", default="")
    ap.add_argument("--base-changed", action="store_true", help="an edit that changed the base: never passes through")
    ap.add_argument("--head-sha", default="", help="the event's head commit (github.event.pull_request.head.sha)")
    ap.add_argument("--base-sha", default="", help="the event's base commit (github.event.pull_request.base.sha)")
    ap.add_argument("--run-number", default="", help="this run's number (github.run_number): its own statuses")
    args = ap.parse_args(argv)
    server, token = args.server.rstrip("/"), os.environ.get("FORGEJO_TOKEN", "")
    if not args.event:
        ap.error("--event is needed")
    title = args.title if args.title is not None else os.environ.get("PR_TITLE", "")
    tier = tier_of(args.event, title, args.tier)
    print(f"ci_changes: tier {tier} ({args.event}{' ' + args.action if args.action else ''})")
    deadline = Deadline(PLAN_SECONDS)
    code, package, passthrough, passed_in, moved_on = True, False, False, "", False

    def live_moved() -> bool:
        """Whether the pull request's head or base now (the API's) is not the event's, or is unknown"""
        try:
            return superseded(server, args.repo, args.pr, args.head_sha, args.base_sha, token, deadline)
        except Exception as e:  # (any failure: unsure, so the tier runs and no marker)
            print(f"::warning::ci_changes: the pull request's head and base are unknown ({e!r}): the tier runs, no "
                  "marker")
            return True

    if args.event == "pull_request" and args.pr is not None and tier == "full":
        # (first, before any pass-through: a pull request whose head or base is no longer the event's (main moved on
        # while an edit queued) passes nothing through, skips nothing by its files and saves no marker)
        moved_on = live_moved()
        if (not moved_on and args.action == "edited" and args.passed_marker == "true" and not args.base_changed):
            try:
                passthrough = passed_last(server, args.repo, args.pr, args.head_sha, args.base_sha, args.run_number,
                                          token, deadline)
            except Exception as e:  # (any failure: unsure, so the tier runs)
                print(f"::warning::ci_changes: the head's statuses are unknown ({e!r}): the tier runs")
            if passthrough and live_moved():   # (once more, after the statuses: main may have moved on meanwhile)
                passthrough, moved_on = False, True
            if passthrough:
                passed_in = PASSED
                print(f"ci_changes: Full already passed in {PASSED}: this edit's run passes through")
            else:
                print("ci_changes: the head's newest finished Fast and Full are not both a pass: the tier runs")
        if not moved_on and not passthrough:
            try:
                files = compare_files(server, args.repo, args.base_sha, args.head_sha, token, deadline)
            except Exception as e:  # (any failure: unsure, so everything runs)
                print(f"::warning::ci_changes: the pull request's files are unknown ({e!r}): every job runs")
                files = None
            code = True if files is None else needs_code(files)
            package = True if files is None else (code and needs_package(files))
            if files is not None:
                build = "run" if code else "are not needed (docs only)"
                print(f"ci_changes: {len(files)} paths; the build and tests {build}; the packaging check "
                      f"{'runs' if package else 'is not needed'}")
            # (again after the files: the head before and after the list both the event's, so the files are its)
            moved_on = live_moved()
        if moved_on:   # (its file list may not be its head's: nothing is skipped by it, and no marker is saved)
            code, package = True, True
            print("ci_changes: the pull request has moved on from this event (or is unknown): nothing passes through "
                  "or is skipped, no pass marker is saved")
    lines = [
        f"tier={tier}",
        f"passthrough={'true' if passthrough else 'false'}",
        f"passed_in={passed_in}",
        f"code={'true' if code else 'false'}",
        f"package={'true' if package else 'false'}",
        f"superseded={'true' if moved_on else 'false'}",
    ]
    print("\n".join(lines))
    out = os.environ.get("GITHUB_OUTPUT")
    if out:
        with open(out, "a", encoding="utf-8") as f:
            f.write("".join(line + "\n" for line in lines))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
