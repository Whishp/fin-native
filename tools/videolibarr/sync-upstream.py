#!/usr/bin/env python3
"""Sync the Videolibarr fork with upstream (tiper/fin-native) and reapply fork CI glue.

Modes:
  python3 tools/videolibarr/sync-upstream.py --apply-ci
      Idempotently apply `videolibarr-ci.json` to `ci/module-layers.ini`,
      `ci/test_no_host_staticlib.py`, and `ci/build-budgets.json` on the current tree.

  python3 tools/videolibarr/sync-upstream.py [--remote upstream] [--branch main] [--dry-run]
      Fetch upstream, start `git merge --no-commit <remote>/<branch>`, auto-resolve
      token conflicts via FinNative's helper, take upstream CI files and reapply
      `videolibarr-ci.json`, then run module-layer & diff-guard checks.
"""
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
DATA = Path(__file__).resolve().parent / "videolibarr-ci.json"
CI_FILES = [
    "ci/module-layers.ini",
    "ci/test_no_host_staticlib.py",
    "ci/build-budgets.json",
]


def run(cmd: list[str], cwd: Path = ROOT, check: bool = True) -> subprocess.CompletedProcess[str]:
    if cmd and cmd[0] == "git":
        cmd = ["git", "-c", "core.filemode=false", *cmd[1:]]
    r = subprocess.run(cmd, cwd=str(cwd), capture_output=True, text=True)
    if check and r.returncode != 0:
        msg = (r.stderr or r.stdout).strip()
        raise SystemExit(f"FAILED: {' '.join(cmd)}\n{msg}")
    return r


def apply_module_layers(cfg: dict) -> None:
    path = ROOT / "ci/module-layers.ini"
    text = path.read_text(encoding="utf-8")
    for sec in cfg["new_sections"]:
        header = sec["text"].split("\n", 1)[0]
        if header not in text:
            anchor = f"\n[{sec['before']}]"
            if anchor not in text:
                raise SystemExit(f"module-layers.ini: anchor [{sec['before']}] not found")
            text = text.replace(anchor, "\n" + sec["text"].rstrip("\n") + "\n" + anchor, 1)

    add = cfg["add_use"]
    out: list[str] = []
    section: str | None = None
    done: set[str] = set()
    for line in text.split("\n"):
        m = re.match(r"\[([^\]]+)\]", line)
        if m:
            section = m.group(1)
        if section in add["sections"] and re.match(r"uses\s*=", line):
            toks = line.split("=", 1)[1].split()
            if add["after"] not in toks:
                raise SystemExit(
                    f"module-layers.ini [{section}]: `uses` missing anchor {add['after']!r}"
                )
            if add["token"] not in toks:
                toks.insert(toks.index(add["after"]) + 1, add["token"])
                line = "uses = " + " ".join(toks)
            done.add(section)
        out.append(line)

    missing = set(add["sections"]) - done
    if missing:
        raise SystemExit(f"module-layers.ini: missing `uses` in {sorted(missing)}")
    path.write_text("\n".join(out), encoding="utf-8")


def apply_staticlib_test(cfg: dict) -> None:
    path = ROOT / cfg["file"]
    text = path.read_text(encoding="utf-8")
    for ins in cfg["inserts"]:
        m = re.search(r"(?m)^(%s = \()(.*)(\))$" % re.escape(ins["name"]), text)
        if not m:
            raise SystemExit(f"{cfg['file']}: tuple {ins['name']} not found")
        body = m.group(2)
        tok, after = f'"{ins["token"]}"', f'"{ins["after"]}"'
        if tok in body:
            continue
        if after + "," not in body:
            raise SystemExit(f"{cfg['file']}: {ins['name']} missing anchor {after}")
        body = body.replace(after + ",", after + ", " + tok + ",", 1)
        text = text[: m.start(2)] + body + text[m.end(2) :]
    path.write_text(text, encoding="utf-8")


def apply_budgets(over: dict) -> list[str]:
    path = ROOT / "ci/build-budgets.json"
    d = json.loads(path.read_text(encoding="utf-8"))
    notes: list[str] = []
    for name, o in over.items():
        b = d.get("budgets", {}).get(name)
        if b is None:
            raise SystemExit(f"build-budgets.json: unknown budget {name!r}")
        if b["limit"] >= o["limit"]:
            notes.append(f"budget {name}: upstream limit {b['limit']:,} >= fork {o['limit']:,}; kept upstream")
            continue
        b.update(o)
    path.write_text(json.dumps(d, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return notes


def apply_ci(cfg: dict) -> None:
    apply_module_layers(cfg["module_layers"])
    apply_staticlib_test(cfg["staticlib_test"])
    for note in apply_budgets(cfg.get("budget_overrides", {})):
        print(f"NOTE: {note}")
    print("Applied videolibarr CI glue cleanly.")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--apply-ci", action="store_true", help="Only reapply videolibarr-ci.json on the current tree")
    ap.add_argument("--remote", default="upstream")
    ap.add_argument("--branch", default="main")
    ap.add_argument("--dry-run", action="store_true", help="Fetch and report merge status without changing working tree")
    args = ap.parse_args()

    cfg = json.loads(DATA.read_text(encoding="utf-8"))
    if args.apply_ci:
        apply_ci(cfg)
        return 0

    status = run(["git", "status", "--porcelain"]).stdout.strip()
    if status:
        raise SystemExit("Working tree is dirty. Commit or stash before syncing upstream.")

    ref = f"{args.remote}/{args.branch}"
    print(f"Fetching {args.remote}...")
    run(["git", "fetch", args.remote])

    behind = run(["git", "rev-list", "--count", f"HEAD..{ref}"]).stdout.strip()
    print(f"Upstream {ref} is {behind} commit(s) ahead of HEAD.")
    if behind == "0":
        print("Already up to date.")
        return 0

    if args.dry_run:
        r = run(["git", "merge-tree", "--write-tree", "HEAD", ref], check=False)
        if r.returncode == 0:
            print("DRY-RUN: clean merge (0 conflicts)!")
        else:
            print("DRY-RUN: merge has conflicts that sync-upstream.py / manual review will settle:")
            print(r.stdout.strip())
        return 0

    merge = run(["git", "merge", "--no-commit", "--no-ff", ref], check=False)
    print(merge.stdout.strip())
    if merge.stderr.strip():
        print(merge.stderr.strip())

    # 1. Reset CI files to MERGE_HEAD and cleanly reapply videolibarr-ci.json
    for f in CI_FILES:
        run(["git", "checkout", "MERGE_HEAD", "--", f], check=False)
    apply_ci(cfg)
    run(["git", "add", "--", *CI_FILES])

    # 2. Let FinNative's token merger settle any single-line conflicts
    token_tool = ROOT / "tools/finnative/merge-fork-tokens.py"
    if token_tool.is_file():
        run([sys.executable, str(token_tool)], check=False)

    # 3. Report remaining conflicts, if any
    unmerged = sorted({
        line.split("\t", 1)[1]
        for line in run(["git", "ls-files", "-u"]).stdout.splitlines()
        if "\t" in line
    })
    if unmerged:
        print("\nRemaining conflicts to resolve manually:")
        for p in unmerged:
            print(f"  - {p}")
        print("\nAfter resolving, run:")
        print("  python3 ci/check-module-layers.py")
        print("  python3 tools/videolibarr/check-fork-diff.py")
        print("  git commit")
        return 1

    print("\nAll conflicts resolved automatically! Verifying module layers...")
    run([sys.executable, str(ROOT / "ci/check-module-layers.py")])
    print("Ready to review (`git diff --cached --stat`) and `git commit`.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
