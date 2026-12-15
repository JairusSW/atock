#!/usr/bin/env python3
"""Compatibility shim for legacy benchmark-lock.py callers -> delegates to `atock`.

Please migrate to `atock` directly:
  atock -t bench -d "<desc>" -e <dur> -- <command...>
  atock status --json
"""

import argparse
import json
import os
import shutil
import subprocess
import sys


def find_atock():
    for cand in (
        shutil.which("atock"),
        "/usr/local/bin/atock",
        os.path.expanduser("~/.local/bin/atock"),
        "/opt/homebrew/bin/atock",
    ):
        if cand and os.path.isfile(cand) and os.access(cand, os.X_OK):
            return cand
    return None


def main():
    parser = argparse.ArgumentParser(description="Legacy benchmark-lock shim (delegates to atock)")
    parser.add_argument("--wait", action="store_true")
    parser.add_argument("--owner", default="")
    parser.add_argument("--status", action="store_true")
    parser.add_argument("--planned-minutes", type=float, default=None)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()

    atock = find_atock()
    if not atock:
        print("benchmark-lock.py: `atock` binary not found in PATH", file=sys.stderr)
        return 127

    if args.status:
        proc = subprocess.run([atock, "status", "--local", "--json"], capture_output=True, text=True)
        if proc.returncode != 0:
            print(proc.stderr.strip(), file=sys.stderr)
            return proc.returncode
        data = json.loads(proc.stdout)
        host = (data.get("hosts") or [{}])[0]
        running = host.get("running") or []
        state = "held" if running else "free"
        out = {
            "state": state,
            "migrated_to": "atock",
            "host": host.get("host"),
            "running": running,
            "queued": host.get("queued") or [],
            "headline_wait_secs": host.get("headline_wait_secs", 0),
        }
        if running:
            r0 = running[0]
            out["owner"] = {
                "owner": r0.get("description") or " ".join(r0.get("command") or []),
                "child_pid": r0.get("child_pid"),
                "cwd": r0.get("cwd"),
                "command": r0.get("command"),
                "started_utc": r0.get("started_at"),
            }
        print(json.dumps(out, indent=2))
        return 0

    cmd = args.command
    if cmd[:1] == ["--"]:
        cmd = cmd[1:]
    if not cmd:
        parser.error("use `atock -t bench -d \"desc\" -- COMMAND [ARGS...]`")

    print(
        "note: benchmark-lock.py is deprecated; delegating to `atock -t bench` "
        "(switch to `atock` directly)",
        file=sys.stderr,
    )

    atock_cmd = [atock, "-t", "bench"]
    if args.owner.strip():
        atock_cmd += ["-d", args.owner.strip()]
    if args.planned_minutes is not None and args.planned_minutes > 0:
        secs = max(1, int(args.planned_minutes * 60))
        atock_cmd += ["-e", f"{secs}s"]
    atock_cmd.append("--")
    atock_cmd.extend(cmd)

    os.execv(atock, atock_cmd)


if __name__ == "__main__":
    sys.exit(main())
