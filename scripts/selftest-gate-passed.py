#!/usr/bin/env python3
"""Proves that .githooks/pre-push runs the gate unless it passed on the same files.

A small repository in a temporary directory has the real hook and scripts/gate-passed.py, with
a gate, tree checks and an affected.py that only say that they ran or what they are told. A hook
that takes other files for tested lets a broken change through, so each case names what it guards.
Run by scripts/tree-checks.sh.
"""
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
# Without the caller's GIT_* variables: a git hook exports GIT_DIR and GIT_INDEX_FILE.
ENV = dict({k: v for k, v in os.environ.items() if not k.startswith("GIT_")}, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
           GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@t", GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@t")


def main() -> int:
    bash = shutil.which("bash")
    if bash is None or shutil.which("rustc") is None:
        print("selftest-gate-passed: skipped, bash or rustc is not there")
        return 0
    failures: list[str] = []
    with tempfile.TemporaryDirectory() as tmp:
        root, aside = pathlib.Path(tmp) / "repo", pathlib.Path(tmp) / "aside"
        for d in ("scripts/lib", ".githooks"):
            (root / d).mkdir(parents=True)
        aside.mkdir()
        shutil.copy(HERE / "gate-passed.py", root / "scripts/gate-passed.py")
        shutil.copy(HERE / "lib/py.sh", root / "scripts/lib/py.sh")
        shutil.copy(HERE.parent / ".githooks/pre-push", root / ".githooks/pre-push")
        env = dict(ENV, ASIDE=aside.as_posix())
        scripts = {
            "scripts/gate.sh": '#!/usr/bin/env bash\n. "$ASIDE/during"\necho "the-gate$*"\n',
            "scripts/tree-checks.sh": '#!/usr/bin/env bash\necho the-checks\nexit "$(cat "$ASIDE/checks")"\n',
            "scripts/affected.py": 'import os, sys\nassert sys.argv[1:3] == ["--base", "origin/main"]\nprint(open(os.environ["ASIDE"] + "/crates").read())\n',
        }
        for name, text in scripts.items():
            (root / name).write_text(text, encoding="utf-8", newline="\n")
            (root / name).chmod(0o755)

        said: list[str] = []

        def git(*a: str) -> str:
            return subprocess.run(["git", *a], cwd=root, env=env, check=True, capture_output=True, text=True).stdout.strip()

        def push(crates: str, *args: str, during: str = ":", checks: int = 0) -> tuple[bool, bool]:
            """Whether the gate ran, and whether the hook let the push go on."""
            (aside / "crates").write_text(crates, encoding="utf-8")
            (aside / "during").write_text(during + "\n", encoding="utf-8", newline="\n")
            (aside / "checks").write_text(f"{checks}\n", encoding="utf-8", newline="\n")
            r = subprocess.run([bash, ".githooks/pre-push", *args], cwd=root, env=env, capture_output=True, text=True)
            said.extend(r.stdout.splitlines())
            return "the-gate" in r.stdout, r.returncode == 0

        def expect(what: str, got: tuple[bool, bool], ran: bool, ok: bool) -> None:
            if got != (ran, ok):
                failures.append(f"{what}: the gate ran and the push went on: {got}, expected {(ran, ok)}")

        file = root / "a"
        file.write_text("1", encoding="utf-8")
        git("init", "-q", "-b", "main")
        # The hook sees files that git was told not to show.
        git("config", "status.showUntrackedFiles", "no")
        git("add", "-A")
        git("commit", "-q", "-m", "one")
        expect("a gate that fails", push("-p a -p b", during="exit 1"), False, False)
        expect("the first run that passes, after one that failed", push("-p a -p b"), True, True)
        expect("the same files", push("-p a -p b"), False, True)
        expect("the same files that break fewer crates", push("-p b"), False, True)
        expect("the same files that break another crate", push("-p b -p c"), True, True)
        expect("the same files that break every crate", push("--workspace"), True, True)
        expect("one crate after a run of every crate", push("-p d"), False, True)
        expect("the same files with a check of the tree that fails", push("-p a", checks=1), False, False)
        git("commit", "-q", "--allow-empty", "-m", "other commit")
        expect("the same files in another commit", push("-p a"), False, True)
        # As git runs it: the name of a remote, and where it is.
        expect("the same files, pushed by git", push("-p a", "origin", "url"), False, True)
        expect("half of a run after a whole one", push("-p a", "--part", "default"), False, True)
        file.write_text("half", encoding="utf-8")
        git("commit", "-q", "-am", "half")
        expect("half of a run", push("-p h", "--part", "coverage"), True, True)
        expect("the same half", push("-p h", "--part", "coverage"), False, True)
        expect("the other half", push("-p h", "--part", "default"), True, True)
        expect("a whole run after its halves, which it does not add up", push("-p h"), True, True)
        if "the-gate--part default" not in said:
            failures.append(f"the gate is not told which half to run: {said}")
        file.write_text("2", encoding="utf-8")
        expect("a file changed and not committed", push("-p a"), True, True)
        expect("the same again, which has no hash", push("-p a"), True, True)
        git("commit", "-q", "-am", "two")
        expect("other files", push("-p a", during='echo 3 >a'), True, True)
        git("checkout", "-q", "a")
        expect("files that were changed while the gate ran", push("-p a"), True, True)
        expect("files committed while the gate ran on others", push("-p z", during="echo 4 >a; git commit -qam four"), True, True)
        expect("those files", push("-p z"), True, True)
        (root / "new").write_text("x", encoding="utf-8")
        expect("a file that git does not know", push("-p z"), True, True)
        (root / "new").unlink()
        kept = root / ".git/gate-passed"
        kept.write_text(kept.read_text(encoding="utf-8").replace("rustc ", "rustc 0."), encoding="utf-8")
        expect("another compiler", push("-p z"), True, True)
    if failures:
        print("\n".join(failures))
        print(f"selftest-gate-passed: {len(failures)} problem(s)")
        return 1
    print("selftest-gate-passed: ok (23 pushes, each as expected)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
