"""scripts/ci_changes.py's decisions, with no network: the tier of each event, WIP titles (and pr-title.yml's
strip_wip), the docs-only and packaging rules, when an edit's run passes through on the pull request's pass marker and
its head's statuses (the newest finished Fast and Full of other runs passed; and when it runs for real), when a run is superseded (the pull request's head or base moved on from the event: no
marker), ci.yml's side of the marker (the exact key it restores and saves, and when it saves), the
plan's time limit (an answer that trickles in included), and that ci.yml's own plan for a base from before the pass
marker takes the same WIP prefixes (ci.yml's lint job runs this).

  python3 -I tests/test_ci_changes.py
"""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("ci_changes", ROOT / "scripts" / "ci_changes.py")
cc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cc)


def test_tiers():
    assert cc.tier_of("pull_request", "feat: a thing") == "full"
    for wip in ("WIP: feat: a thing", "wip: feat: x", "  [WIP] fix: y", "[wip]fix: y"):
        assert cc.tier_of("pull_request", wip) == "fast", wip
    assert cc.tier_of("pull_request", "fix: WIP: later in the title") == "full"
    assert cc.tier_of("push") == "main"
    assert cc.tier_of("workflow_dispatch", asked="fast") == "fast"
    assert cc.tier_of("workflow_dispatch", asked="full") == "full"
    assert cc.tier_of("workflow_dispatch", asked="") == "main"
    assert cc.tier_of("workflow_dispatch", asked="bogus") == "main"


def test_docs_only():
    assert not cc.needs_code(["docs/ci.md", "README.md"])
    assert cc.needs_code(["docs/ci.md", "src/main.rs"])
    assert cc.needs_code([])


def test_strip_wip():
    for wip in ("WIP: feat: a thing", "wip: feat: a thing", "  [WIP] feat: a thing", "[wip]feat: a thing",
                "WIP:feat: a thing"):
        assert cc.strip_wip(wip) == "feat: a thing", wip
    assert cc.strip_wip("feat: a thing") == "feat: a thing"
    assert cc.strip_wip("fix: WIP: later") == "fix: WIP: later"
    assert cc.strip_wip(None) == ""


def test_package():
    for f in ("scripts/package.sh", "src/update.rs", "src/update/releases.rs", "tests/update_handoff/run.sh",
              "tests/fixtures/release/v1.3.1/SHA256SUMS", "assets/keys/release_keys.json", "build.rs",
              ".forgejo/workflows/ci.yml", "scripts/ci-rust-toolchain.sh", "rust-toolchain.toml",
              "assets/longshot-hero.png", "assets/longshot.ico", "assets/longshot-hero.ico",
              "assets/windows/launcher.rc"):
        assert cc.needs_package(["src/main.rs", f]), f
    assert not cc.needs_package(["src/main.rs", "ui/main.slint", "Cargo.lock", "docs/ci.md", "tests/test_ci_changes.py",
                                 "src/updater_ui.rs", "scripts/ci_changes.py", "assets/lang/de.json",
                                 "assets/longshot-hero.svg"])
    assert cc.needs_package([])


class Clock:
    def __init__(self):
        self.now = 0.0

    def __call__(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds


def test_deadline():
    clock = Clock()
    d = cc.Deadline(150, clock)
    assert d.timeout() == 60
    clock.now = 120
    assert d.timeout() == 30
    clock.now = 150
    try:
        d.timeout()
        raise AssertionError("no TimeoutError")
    except TimeoutError:
        pass


def run_(number, pr=7, head="a" * 40, base="b" * 40, workflow="ci.yml", event="pull_request", payload=None):
    """A run as Forgejo's actions/runs gives it: its event payload a JSON string"""
    if payload is None:
        payload = json.dumps({"action": "synchronize", "number": pr, "pull_request": {
            "number": pr, "head": {"sha": head}, "base": {"sha": base, "ref": "main"}}})
    return {"id": 1000 + number, "index_in_repo": number, "workflow_id": workflow, "event": event,
            "commit_sha": head, "event_payload": payload, "status": "success"}


def run_main(argv, api, runs=None, asked_runs=None):
    """main() with the API replaced by api(path), its printed lines and $GITHUB_OUTPUT's as a dict. The statuses' runs
    are runs' (number -> run, or None for one the API doesn't find; a run not given is pull request 7's at HEAD and
    BASE), each path asked appended to asked_runs"""
    real, runs = cc.api, runs or {}

    def fake(server, path, token, timeout=60):
        if path.startswith("/repos/o/r/actions/runs?run_number="):
            if asked_runs is not None:
                asked_runs.append(path)
            number = int(path.split("run_number=")[1].split("&")[0])
            found = runs.get(number, run_(number))
            return {"total_count": int(found is not None), "workflow_runs": [found] if found else []}
        got = api(path)
        return compared(got) if "/compare/" in path and isinstance(got, list) else got   # (a fake's file list)

    cc.api = fake
    with tempfile.TemporaryDirectory() as d:
        out = Path(d) / "out"
        os.environ["GITHUB_OUTPUT"] = str(out)
        try:
            with contextlib.redirect_stdout(io.StringIO()):
                assert cc.main(["--server", "https://forge.example", "--repo", "o/r"] + argv) == 0
        finally:
            cc.api = real
            del os.environ["GITHUB_OUTPUT"]
        return dict(line.split("=", 1) for line in out.read_text().splitlines())


HEAD, BASE = "a" * 40, "b" * 40
FAST, FULL = cc.CONTEXTS
STATUSES = f"/repos/o/r/commits/{HEAD}/statuses"
COMPARE = f"/repos/o/r/compare/{BASE}...{HEAD}"   # (the event's exact base and head)


def compared(files):
    """The compare API's answer for one commit changing files (a list of {"filename": ...})"""
    return {"total_commits": 1, "files": files, "commits": [{"sha": HEAD, "parents": [{"sha": BASE}], "files": files}]}


def status(run, state, context=FULL, description=None, id_=None):
    """A commit status as Forgejo's API gives it, of run number run's job"""
    description = description or {"success": "Successful in 5m", "failure": "Failing after 2m",
                                  "pending": "Has started running"}[state]
    return {"id": id_ if id_ is not None else run * 10, "status": state, "context": context,
            "description": description, "target_url": f"https://forge.example/o/r/actions/runs/{run}/jobs/1"}


# (run 10 passed Fast and Full on the head; this run, 12, is still going)
PASSED_ONCE = [status(10, "success", FAST, id_=1), status(10, "success", FULL, id_=2),
               status(12, "pending", FAST, id_=3), status(12, "pending", FULL, id_=4)]


def paged(items, path):
    page = int(path.split("page=")[1].split("&")[0])
    limit = int(path.split("limit=")[1].split("&")[0])
    return items[(page - 1) * limit:page * limit]


def test_main():
    files = [{"filename": "src/main.rs"}]
    asked = []

    def api(path):
        asked.append(path)
        if path == "/repos/o/r/pulls/7":
            return {"head": {"sha": HEAD}, "base": {"sha": BASE}}
        if path == COMPARE:
            return files
        if path.startswith(STATUSES):
            return paged(PASSED_ONCE, path)
        raise AssertionError(path)

    pr = ["--pr", "7", "--head-sha", HEAD, "--base-sha", BASE, "--run-number", "12"]
    edited = ["--event", "pull_request", "--action", "edited", "--title", "feat: x"] + pr
    marked = edited + ["--passed-marker", "true"]
    got = run_main(marked, api)
    assert got == {"tier": "full", "passthrough": "true", "passed_in": cc.PASSED, "code": "true",
                   "package": "false", "superseded": "false"}, got
    # (the live head and base first, then the statuses (no file list), then the live head and base again just before
    # passing through)
    assert asked[0] == asked[-1] == "/repos/o/r/pulls/7", asked
    assert asked[1:-1] and all(p.startswith(STATUSES) for p in asked[1:-1]), asked
    # (no marker, said or not: the tier runs for real, its files read)
    for argv in (edited, edited + ["--passed-marker", "false"]):
        asked.clear()
        got = run_main(argv, api)
        assert got == {"tier": "full", "passthrough": "false", "passed_in": "", "code": "true", "package": "false",
                       "superseded": "false"}, got
        assert any(p == COMPARE for p in asked), asked
        assert asked[-1] == "/repos/o/r/pulls/7", asked   # (the pull request, after its files)
    # (an edit that changed the base runs for real, whatever the marker)
    got = run_main(marked + ["--base-changed"], api)
    assert got["passthrough"] == "false" and got["code"] == "true", got
    # (only an edit passes through: a push of code, a reopen, a run by hand never do, marker or not)
    for action in ("synchronize", "opened", "reopened"):
        got = run_main(["--event", "pull_request", "--action", action, "--title", "feat: x", "--passed-marker", "true"]
                       + pr, api)
        assert got["tier"] == "full" and got["passthrough"] == "false", (action, got)
    got = run_main(["--event", "workflow_dispatch", "--action", "edited", "--tier", "full", "--passed-marker", "true"],
                   api)
    assert got["passthrough"] == "false", got
    # (an edit in WIP runs only tier 1, reads no files and passes nothing through)
    asked.clear()
    got = run_main(["--event", "pull_request", "--action", "edited", "--title", "WIP: feat: x", "--passed-marker",
                    "true"] + pr, api)
    assert got["tier"] == "fast" and got["passthrough"] == "false" and got["package"] == "false", got
    assert asked == [], asked
    got = run_main(["--event", "pull_request", "--action", "synchronize", "--title", "[wip] feat: x"] + pr, api)
    assert got["tier"] == "fast" and asked == [], (got, asked)
    files[:] = [{"filename": "docs/ci.md"}]
    got = run_main(["--event", "pull_request", "--action", "opened", "--title", "docs: y"] + pr, api)
    assert got["code"] == "false" and got["package"] == "false", got
    files[:] = [{"filename": "src/update/releases.rs"}]
    got = run_main(["--event", "pull_request", "--action", "opened", "--title", "fix: y"] + pr, api)
    assert got["code"] == "true" and got["package"] == "true", got
    assert run_main(["--event", "push"], api) == {"tier": "main", "passthrough": "false", "passed_in": "", "code": "true",
                                                  "package": "false", "superseded": "false"}

    def down(path):
        raise OSError("no network")

    # (an API that does not answer: everything runs, a marker too, as its statuses are unknown)
    got = run_main(edited, down)
    assert got == {"tier": "full", "passthrough": "false", "passed_in": "", "code": "true", "package": "true",
                   "superseded": "true"}, got
    assert run_main(marked, down)["passthrough"] == "false"
    # (the marker is true or false, nothing else; no other option, nor an abbreviation)
    for argv in (edited + ["--passed-marker", "yes"], edited + ["--sha", "abc"], edited + ["--run", "4"]):
        try:
            with contextlib.redirect_stderr(io.StringIO()):
                run_main(argv, api)
            raise AssertionError(argv)
        except SystemExit:
            pass


def edit_with(statuses, fail=False, runs=None, asked_runs=None):
    """An edit with its marker, the head's statuses as given (or an API that fails them): the plan's outputs"""
    def api(path):
        if path.startswith(STATUSES):
            if fail:
                raise OSError("no answer")
            return paged(statuses, path)
        if path == "/repos/o/r/pulls/7":
            return {"head": {"sha": HEAD}, "base": {"sha": BASE}}
        if path == COMPARE:
            return [{"filename": "src/main.rs"}]
        raise AssertionError(path)

    return run_main(["--event", "pull_request", "--action", "edited", "--title", "feat: x", "--pr", "7", "--head-sha",
                     HEAD, "--base-sha", BASE, "--run-number", "12", "--passed-marker", "true"], api, runs, asked_runs)


def test_statuses_recency():
    """A marker passes through only when the head's newest finished Fast and Full of other runs both passed"""
    assert edit_with(PASSED_ONCE)["passthrough"] == "true"   # (pass, then edit)
    newer = [status(11, "success", FAST, id_=5), status(11, "failure", FULL, id_=6)]
    assert edit_with(PASSED_ONCE + newer)["passthrough"] == "false"   # (pass, then fail, then edit)
    assert edit_with(newer[::-1] + PASSED_ONCE[::-1])["passthrough"] == "false"   # (by id, not list order)
    newer = [status(11, "failure", FAST, id_=5), status(11, "success", FULL, id_=6)]
    assert edit_with(PASSED_ONCE + newer)["passthrough"] == "false"   # (a newer Fast failed, its Full passed)
    skipped = [status(11, "success", FULL, "Has been skipped", id_=5)]
    assert edit_with(PASSED_ONCE + skipped)["passthrough"] == "false"
    ignored = [status(11, "failure", FULL, "Has been cancelled", id_=5), status(11, "pending", FAST, id_=6),
               status(12, "failure", FULL, id_=7), status(12, "failure", FAST, id_=8),
               status(13, "failure", "CI / Full (push)", id_=9)]
    assert edit_with(PASSED_ONCE + ignored)["passthrough"] == "true"   # (cancelled, pending, its own, others')
    for context in (FAST, FULL):   # (both are needed)
        assert edit_with([st for st in PASSED_ONCE if st["context"] == context])["passthrough"] == "false"
    assert edit_with([])["passthrough"] == "false"   # (none)
    got = edit_with(PASSED_ONCE, fail=True)   # (an API failure: the tier runs, its files read)
    assert got["passthrough"] == "false" and got["code"] == "true", got
    many = [status(10, "pending", "other", id_=i) for i in range(100, 220)]
    assert edit_with(many + PASSED_ONCE)["passthrough"] == "true"   # (every page)


def test_statuses_are_this_pull_requests():
    """A status is the commit's: only those of runs of ci.yml for this pull request's event at its head and base count,
    and one whose run can't be found runs the tier for real"""
    for state in ("success", "failure"):   # (another pull request's newer pass or failure on the same head: not ours)
        newer = [status(11, state, FAST, id_=5), status(11, state, FULL, id_=6)]
        assert edit_with(PASSED_ONCE + newer, runs={11: run_(11, pr=8)})["passthrough"] == "true", state
    only = [status(11, "success", FAST, id_=5), status(11, "success", FULL, id_=6)]
    assert edit_with(only, runs={11: run_(11, pr=8)})["passthrough"] == "false"   # (another's pass alone)
    newer = [status(11, "failure", FULL, id_=6)]
    assert edit_with(PASSED_ONCE + newer, runs={11: run_(11)})["passthrough"] == "false"   # (ours: it blocks)
    for other in (run_(10, base="d" * 40), run_(10, head="c" * 40), run_(10, workflow="pr-title.yml"),
                  run_(10, event="push")):   # (another base, head, workflow or event: no pass of ours)
        assert edit_with(PASSED_ONCE, runs={10: other})["passthrough"] == "false", other
    for runs in ({10: None}, {10: run_(10, payload="{not json")}):   # (unresolvable: unsure, so it runs)
        got = edit_with(PASSED_ONCE, runs=runs)
        assert got["passthrough"] == "false" and got["code"] == "true", (runs, got)
    bare = [dict(st, target_url="https://elsewhere.example/x") for st in PASSED_ONCE]
    assert edit_with(bare)["passthrough"] == "false"
    asked = []   # (each run asked once, by its number)
    assert edit_with(PASSED_ONCE, asked_runs=asked)["passthrough"] == "true"
    assert asked == ["/repos/o/r/actions/runs?run_number=10&limit=50"], asked


def test_superseded():
    """A ready pull request's run whose event is behind the pull request (head or base moved on), or that can't tell,
    is superseded: it runs its checks but saves no marker"""
    live = {"head": {"sha": HEAD}, "base": {"sha": BASE}}

    def api(path):
        if path == "/repos/o/r/pulls/7":
            return live
        if path == COMPARE:
            return [{"filename": "src/main.rs"}]
        raise AssertionError(path)

    argv = ["--event", "pull_request", "--action", "synchronize", "--title", "feat: x", "--pr", "7", "--head-sha", HEAD,
            "--base-sha", BASE]
    assert run_main(argv, api)["superseded"] == "false"
    for moved in ({"head": {"sha": "c" * 40}, "base": {"sha": BASE}}, {"head": {"sha": HEAD}, "base": {"sha": "d" * 40}},
                  {}):
        live = moved
        got = run_main(argv, api)
        assert got["superseded"] == "true" and got["code"] == "true" and got["passthrough"] == "false", (moved, got)
    live = {"head": {"sha": HEAD}, "base": {"sha": BASE}}
    assert run_main([a for a in argv if a not in ("--base-sha", BASE)], api)["superseded"] == "true"   # (not said)

    def pulls_down(path):
        if path == "/repos/o/r/pulls/7":
            raise OSError("no answer")
        return api(path)

    assert run_main(argv, pulls_down)["superseded"] == "true"

    # (a superseded run's file list may be older than its head: a docs-only list skips nothing)
    def docs(path):
        return [{"filename": "docs/ci.md"}] if path == COMPARE else api(path)

    live = {"head": {"sha": HEAD}, "base": {"sha": BASE}}
    got = run_main(argv, docs)
    assert (got["superseded"], got["code"], got["package"]) == ("false", "false", "false"), got
    for moved in ({"head": {"sha": "c" * 40}, "base": {"sha": BASE}}, {"head": {"sha": HEAD}, "base": {"sha": "d" * 40}}):
        live = moved
        got = run_main(argv, docs)
        assert (got["superseded"], got["code"], got["package"]) == ("true", "true", "true"), (moved, got)


def test_live_head_and_base_first():
    """The live head and base are read before any pass-through and on both sides of the file list: a base that moved
    on while an edit queued runs for real, a push during the file list is superseded"""
    state = {"base": "d" * 40, "head": HEAD, "after": None}
    asked = []

    def api(path):
        asked.append(path)
        if path == "/repos/o/r/pulls/7":
            return {"head": {"sha": state["head"]}, "base": {"sha": state["base"]}}
        if path == COMPARE:
            if state["after"]:
                state["head"] = state["after"]
            return [{"filename": "docs/ci.md"}]
        if path.startswith(STATUSES):
            return paged(PASSED_ONCE, path)
        raise AssertionError(path)

    argv = ["--event", "pull_request", "--action", "edited", "--title", "feat: x", "--pr", "7", "--head-sha", HEAD,
            "--base-sha", BASE, "--run-number", "12", "--passed-marker", "true"]
    got = run_main(argv, api)   # (main moved on after the edit: its marker and statuses are of an old base)
    assert (got["superseded"], got["passthrough"], got["code"], got["package"]) == ("true", "false", "true", "true"), got
    assert not [p for p in asked if p.startswith(STATUSES) or p == COMPARE], asked
    state.update(base=BASE, after="c" * 40)
    asked.clear()
    got = run_main(argv[:-2], api)   # (a push while the files are listed: a docs-only list skips nothing)
    assert (got["superseded"], got["code"], got["package"]) == ("true", "true", "true"), got
    assert [p.split("?")[0] for p in asked] == ["/repos/o/r/pulls/7", COMPARE, "/repos/o/r/pulls/7"]
    state.update(head=HEAD, after=None)
    got = run_main(argv[:-2], api)   # (unmoved: the docs-only list is the head's)
    assert (got["superseded"], got["code"], got["package"]) == ("false", "false", "false"), got


def test_base_advanced_during_the_status_lookup():
    """The live head and base are read once more just before a pass-through: main moving on while the statuses and their
    runs are read runs the tier, superseded"""
    live = {"head": {"sha": HEAD}, "base": {"sha": BASE}}
    asked = []

    def api(path):
        asked.append(path)
        if path == "/repos/o/r/pulls/7":
            return dict(live)
        if path.startswith(STATUSES):
            live["base"] = {"sha": "d" * 40}
            return paged(PASSED_ONCE, path)
        if path == COMPARE:
            return [{"filename": "docs/ci.md"}]
        raise AssertionError(path)

    argv = ["--event", "pull_request", "--action", "edited", "--title", "feat: x", "--pr", "7", "--head-sha", HEAD,
            "--base-sha", BASE, "--run-number", "12", "--passed-marker", "true"]
    got = run_main(argv, api)
    assert (got["superseded"], got["passthrough"], got["passed_in"], got["code"], got["package"]) == (
        "true", "false", "", "true", "true"), got
    assert asked[-1] == "/repos/o/r/pulls/7" and COMPARE not in asked, asked


def test_files_from_compare_at_the_exact_commits():
    """A pull request's files are the compare API's at the event's base and head, every commit's, renames by both names;
    a compare that may be incomplete runs everything"""
    asked = []

    def with_compare(answer):
        def api(path):
            asked.append(path)
            if path == "/repos/o/r/pulls/7":
                return {"head": {"sha": HEAD}, "base": {"sha": BASE}}
            if path == COMPARE:
                return answer
            raise AssertionError(path)
        return run_main(["--event", "pull_request", "--action", "synchronize", "--title", "feat: x", "--pr", "7",
                         "--head-sha", HEAD, "--base-sha", BASE], api)

    got = with_compare(compared([{"filename": "docs/ci.md"}]))
    assert (got["code"], got["package"]) == ("false", "false"), got
    assert COMPARE in asked and not [p for p in asked if "/files" in p], asked   # (never the live list)
    two = {"total_commits": 2, "files": [{"filename": "docs/a.md"}], "commits": [
        {"sha": "1" * 40, "parents": [{"sha": BASE}], "files": [{"filename": "src/update.rs"}]},
        {"sha": HEAD, "parents": [{"sha": "1" * 40}],
         "files": [{"filename": "docs/b.md", "status": "renamed", "previous_filename": "src/main.rs"}]}]}
    got = with_compare(two)
    assert (got["code"], got["package"]) == ("true", "true"), got
    docs = [{"filename": "docs/a.md"}]
    one = {"sha": HEAD, "parents": [{"sha": BASE}], "files": docs}
    for incomplete in ({"total_commits": 2, "files": docs, "commits": [one]},
                       {"total_commits": 1, "files": docs,
                        "commits": [dict(one, parents=[{"sha": BASE}, {"sha": "e" * 40}])]},
                       {"files": docs}, {"message": "not found"}):
        got = with_compare(incomplete)
        assert (got["code"], got["package"]) == ("true", "true"), (incomplete, got)


def test_workflow_marker():
    """ci.yml restores the exact key the Full summary saves, passes only a cache hit on, and saves after a full pass"""
    workflow = (ROOT / ".forgejo" / "workflows" / "ci.yml").read_text(encoding="utf-8")
    key = ("key: full-passed-${{ github.event.pull_request.number }}-${{ github.event.pull_request.head.sha }}"
           "-${{ github.event.pull_request.base.sha }}")
    assert workflow.count(key) == 2 and workflow.count("path: full-passed\n") == 2
    assert "restore-keys" not in workflow.split("id: marker", 1)[1].split("- name:", 1)[0]
    assert "PASSED_MARKER: ${{ steps.marker.outputs.cache-hit == 'true' }}" in workflow
    write = workflow.split("- name: Write the pass marker", 1)[1].split("- name:", 1)[0]
    for part in ("success()", "github.event_name == 'pull_request'", "needs.plan.outputs.tier == 'full'",
                 '[ "$FAST" = success ] && [ "$PASSTHROUGH" != true ] || exit 0', "success=*|skipped=false) ;;"):
        assert part in write, part
    assert '[ "$SUPERSEDED" = false ] ||' in write and "SUPERSEDED: ${{ needs.plan.outputs.superseded }}" in write
    assert ("if: success() && steps.pass.outputs.write == 'true' && needs.plan.outputs.superseded == 'false'"
            in workflow)
    for part in ("superseded: ${{ steps.plan.outputs.superseded }}", "HEAD_SHA: ${{ github.event.pull_request.head.sha }}",
                 "BASE_SHA: ${{ github.event.pull_request.base.sha }}", '--head-sha "$HEAD_SHA" --base-sha "$BASE_SHA"',
                 "RUN_NUMBER: ${{ github.run_number }}", '--run-number "$RUN_NUMBER"', "grep -q -- '--head-sha'",
                 "superseded=true\\n"):
        assert part in workflow, part


def test_workflow_concurrency():
    """ci.yml's concurrency and an edit's plan: one group per pull request for every event of it (an edit and a push
    share it, so an edit queues behind the push's run), cancelling only on a pull request event that isn't an edit, and
    an edit's plan reading of its changes no more than the base (changes.ref)"""
    workflow = (ROOT / ".forgejo" / "workflows" / "ci.yml").read_text(encoding="utf-8")
    assert workflow.count("concurrency:") == 1   # (no job of its own)
    block = workflow.split("\nconcurrency:\n", 1)[1].split("\n\n", 1)[0]
    group = block.split("group:", 1)[1].split("\n", 1)[0].strip()
    assert "github.event.pull_request.number" in group, group
    for split in ("action", "changes", "edited", "head", "sha", "title", "run_id", "run_number"):
        assert split not in group, (split, group)
    cancel = block.split("cancel-in-progress:", 1)[1].split("\n", 1)[0].strip()
    assert cancel == "${{ github.event_name == 'pull_request' && github.event.action != 'edited' }}", cancel
    uses = [line.strip() for line in workflow.splitlines() if "github.event.changes" in line]
    assert uses == ["BASE_CHANGED: ${{ github.event.changes.ref && 'true' || 'false' }}"], uses
    assert workflow.count("$BASE_CHANGED") == 1   # (handed to ci_changes.py as --base-changed alone)
    # (the script takes nothing else of the changes: no option that would)
    options = set(re.findall(r'add_argument\("(--[a-z-]+)', (ROOT / "scripts" / "ci_changes.py").read_text()))
    assert "--base-changed" in options and "--head-sha" in options, options
    assert not [o for o in options if "change" in o and o != "--base-changed"], options


def plan_with(api, clock):
    """main() for an edit of a ready pull request, with the API and the plan's clock replaced: its outputs"""
    real_api, real_deadline = cc.api, cc.Deadline
    cc.api = api
    cc.Deadline = lambda seconds: real_deadline(seconds, clock)
    try:
        with tempfile.TemporaryDirectory() as d:
            os.environ["GITHUB_OUTPUT"] = str(Path(d) / "out")
            try:
                with contextlib.redirect_stdout(io.StringIO()):
                    assert cc.main(["--server", "https://forge.example", "--repo", "o/r", "--event", "pull_request",
                                    "--action", "edited", "--title", "feat: x", "--pr", "7", "--head-sha", HEAD,
                                    "--base-sha", BASE]) == 0
                return dict(line.split("=", 1) for line in (Path(d) / "out").read_text().splitlines())
            finally:
                del os.environ["GITHUB_OUTPUT"]
    finally:
        cc.api, cc.Deadline = real_api, real_deadline


def test_plan_deadline():
    """The plan's calls share PLAN_SECONDS: an API that answers slowly runs everything, in time."""
    clock = Clock()

    def slow(server, path, token, timeout):
        clock.now += timeout   # (each call times out after all of its allowance)
        raise TimeoutError("timed out")

    got = plan_with(slow, clock)
    assert clock.now <= cc.PLAN_SECONDS, clock.now
    assert got["code"] == "true" and got["package"] == "true" and got["passthrough"] == "false", got

    # (a compare that answers, docs alone, but spends the rest of the budget: the head and base can't be read again
    # after it, so the list is not provably the head's, and everything runs)
    clock, calls = Clock(), []

    def spent(server, path, token, timeout):
        assert 0 < timeout <= 60, timeout
        calls.append(path)
        if path == "/repos/o/r/pulls/7":
            return {"head": {"sha": HEAD}, "base": {"sha": BASE}}
        clock.now = cc.PLAN_SECONDS
        return compared([{"filename": "docs/ci.md"}])

    got = plan_with(spent, clock)
    assert calls == ["/repos/o/r/pulls/7", COMPARE], calls
    assert (got["superseded"], got["code"], got["package"]) == ("true", "true", "true"), got


class Trickle:
    """An HTTP answer that trickles in for 3 s: a byte every 50 ms"""

    def __init__(self):
        self.reads = 0

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False

    def read(self, n=-1):
        """As HTTPResponse.read(): to the end of the answer, 3 s away (each chunk lands well inside a socket timeout, so
        urlopen's own timeout never fires)"""
        while self.reads < 60:
            time.sleep(0.05)
            self.reads += 1
        return b"[]"


def test_api_bounds_the_answer():
    """api()'s timeout bounds the whole call, the reading of an answer that keeps trickling in included."""
    real, answer = cc.urllib.request.urlopen, Trickle()
    cc.urllib.request.urlopen = lambda req, timeout: answer
    try:
        start = time.monotonic()
        try:
            cc.api("https://forge.example", "/repos/o/r/pulls/7/files", "", timeout=0.5)
            raise AssertionError("no TimeoutError")
        except TimeoutError:
            pass
        took = time.monotonic() - start
    finally:
        cc.urllib.request.urlopen = real
    assert 0.4 <= took < 2, took
    assert answer.reads >= 3, answer.reads   # (it was answering, slowly, the whole time)


def test_old_base_plan_prefixes():
    """ci.yml's plan for a base from before the tiers takes a title's WIP prefix as wip_prefix does."""
    workflow = (ROOT / ".forgejo" / "workflows" / "ci.yml").read_text(encoding="utf-8")
    assert 'for p in %s)' % repr(cc.WIP_PREFIXES).replace("'", '"') in workflow
    assert 't = os.environ.get("PR_TITLE", "").lstrip()' in workflow and "t[: len(p)].upper() == p" in workflow


def main():
    tests = [(name, f) for name, f in globals().items() if name.startswith("test_") and callable(f)]
    for name, f in tests:
        f()
        print(f"ok {name}")
    print(f"{len(tests)} passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
