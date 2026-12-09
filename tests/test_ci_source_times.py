"""scripts/ci_source_times.py in a scratch git repository: record and apply date the unchanged files back and leave the
changed ones new, a file whose name is not UTF-8 included (ci.yml's lint job runs this).

  python3 -I tests/test_ci_source_times.py
"""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "ci_source_times.py"
OLD = 946684800
# (Latin-1 "café.rs": not UTF-8, as a Linux file system allows)
ODD = os.fsdecode(b"caf\xe9.rs")


def run(repo: Path, *argv: str) -> str:
    env = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
    return subprocess.run([sys.executable, "-I", str(SCRIPT), *argv], cwd=repo, env=env, check=True,
                          capture_output=True, text=True).stdout


def test_record_apply():
    with tempfile.TemporaryDirectory() as d:
        repo = Path(d)
        env = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        subprocess.run(["git", "init", "-q", str(repo)], check=True, env=env)
        for name in ("same.rs", "changed.rs", ODD):
            (repo / name).write_text(f"// {name!r}\n", encoding="utf-8")
        subprocess.run(["git", "-C", str(repo), "add", "-A"], check=True, env=env)
        (repo / "target").mkdir()
        assert "3 files' SHA-256 recorded" in run(repo, "record", "target")
        (repo / "changed.rs").write_text("// changed\n", encoding="utf-8")
        out = run(repo, "apply", "target")
        assert "2 files unchanged" in out and "1 new or changed" in out, out
        assert (repo / "same.rs").stat().st_mtime == OLD
        assert (repo / ODD).stat().st_mtime == OLD
        assert (repo / "changed.rs").stat().st_mtime != OLD


def main():
    tests = [(name, f) for name, f in globals().items() if name.startswith("test_") and callable(f)]
    for name, f in tests:
        f()
        print(f"ok {name}")
    print(f"{len(tests)} passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
