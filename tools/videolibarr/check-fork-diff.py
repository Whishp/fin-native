#!/usr/bin/env python3
"""Guard script: ensure the Videolibarr fork keeps a minimal, allowlisted diff over upstream."""
from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
DATA = Path(__file__).resolve().parent / "videolibarr-ci.json"


def git(*args: str) -> str:
    r = subprocess.run(
        ["git", "-C", str(ROOT), "-c", "core.filemode=false", *args],
        capture_output=True,
        text=True,
    )
    if r.returncode != 0:
        raise SystemExit(f"git {' '.join(args)} failed: {r.stderr.strip()}")
    return r.stdout


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--base", default="upstream/main")
    args = ap.parse_args()

    cfg = json.loads(DATA.read_text(encoding="utf-8"))
    owned_prefixes = tuple(cfg["owned_prefixes"])
    allowed_upstream = set(cfg["allowed_upstream_files"])

    base = git("merge-base", "HEAD", args.base).strip()
    numstat = git("diff", "--ignore-cr-at-eol", "--numstat", base)

    owned_files: list[str] = []
    upstream_rows: list[tuple[int, int, str]] = []
    unexpected: list[str] = []

    for line in numstat.splitlines():
        parts = line.split("\t", 2)
        if len(parts) != 3:
            continue
        add_s, del_s, path = parts
        adds = int(add_s) if add_s.isdigit() else 0
        dels = int(del_s) if del_s.isdigit() else 0
        if path.startswith(owned_prefixes):
            owned_files.append(path)
        elif path in allowed_upstream:
            upstream_rows.append((adds, dels, path))
        else:
            unexpected.append(path)

    total_add = sum(a for a, _, _ in upstream_rows)
    total_del = sum(d for _, d, _ in upstream_rows)

    print(f"Fork-owned files: {len(owned_files)}")
    print(f"Touched upstream files: {len(upstream_rows)} (+{total_add} / -{total_del} lines)")
    for a, d, p in sorted(upstream_rows, key=lambda x: x[2]):
        print(f"  +{a:<4} -{d:<4} {p}")

    if unexpected:
        print("\nUNEXPECTED upstream edits (not in tools/videolibarr/videolibarr-ci.json):", file=sys.stderr)
        for p in sorted(unexpected):
            print(f"  ! {p}", file=sys.stderr)
        return 1

    print("\ncheck-fork-diff: OK (all upstream edits within allowlist)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
