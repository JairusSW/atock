<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/readme-banner/banner-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset=".github/readme-banner/banner-light.svg">
    <img src=".github/readme-banner/banner-light.svg" alt="atock" width="100%">
  </picture>
</h1>

<p align="center">
  a dead-simple, multi-device task queue and lock orchestrator
</p>

<p align="center">
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/rust-edition%202024-orange.svg" alt="Rust"></a>
  <a href="#platforms"><img src="https://img.shields.io/badge/platforms-macOS%20%7C%20Linux-blue.svg" alt="Platforms"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green.svg" alt="License"></a>
</p>

<p align="center">
  <a href="#why-atock">why atock</a> ·
  <a href="#install">install</a> ·
  <a href="#run-a-task">usage</a> ·
  <a href="#smart-scheduling">scheduling</a> ·
  <a href="#menu-bar--taskbar">menu bar</a> ·
  <a href="#json-api-for-agents">json api</a>
</p>

`atock` coordinates benchmarks, builds, tests, and background jobs across your machines without `flock` hacks or markdown lock files. Each device schedules its own work independently while streaming live queue status and ETAs to your other devices.

<p align="center">
  <img src=".github/screenshots/cli-dark.png" alt="atock CLI status and eta" width="62%" align="top">
  &nbsp;
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/screenshots/atockbar-dark.png">
    <source media="(prefers-color-scheme: light)" srcset=".github/screenshots/atockbar-light.png">
    <img src=".github/screenshots/atockbar-dark.png" alt="AtockBar macOS menu bar queue" width="33%" align="top">
  </picture>
</p>

## Why atock?

* **Tiny and zero-jitter.** Written in Rust (~1–2 MB RAM). Telemetry automatically pauses during `bench` runs so the daemon doesn't add noise to timing measurements.
* **Smart packing & ordering.** Runs `build`, `test`, and `general` tasks in parallel with no artificial slot limit while keeping `bench` runs strictly alone, with Slurm-style backfilling, shortest-job-first ordering, priorities, anti-starvation aging, and optional `--cooldown`.
* **Full native stdio.** Foreground `atock -- <cmd>` preserves raw stdin/stdout/stderr, TTY colors, exit codes, and `Ctrl-C` forwarding — locally and across `--on <host>`.
* **Crash, reboot, and stall safe.** Verifies OS boot IDs and PID start times on startup so unexpected shutdowns never leave a machine stuck locked, and flags hung processes as `STALLED`.
* **Built for humans and AI agents.** Clean CLI output, a minimal macOS menu bar queue with drag-to-reorder, Linux tray/Waybar support, and a localhost JSON/SSE API.

## Install

### macOS (CLI + daemon + menu bar app)

```sh
cargo build --release --workspace
(cd macos/AtockBar && swift build -c release)
./scripts/install-macos.sh
```

Installs `atock` and `atockd` into `/opt/homebrew/bin`, packages `/Applications/AtockBar.app`, and enables LaunchAgents for both.

### Linux (`remote`, `hub`, or any systemd host)

```sh
./scripts/deploy-linux.sh root@remote
```

Syncs source, builds release binaries, installs `atock` + `atockd` (and `atock-tray` when `dbus-1` is present) to `/usr/local/bin`, and starts `atockd.service`.

## Run a task

Queue a benchmark (runs alone, drains active builds first):

```sh
atock -t bench -p high -d "wago arm64 paired" --cooldown 5s -- ./bench.sh
```

Run parallel builds, tests, or general work:

```sh
atock -t build -- cargo build --release
atock -t test -r my-repo -- go test ./...
atock -- make check                          # defaults to `general` (alias: `misc`)
```

Run on another device with full live stdio:

```sh
atock --on remote -t bench -d "5950x baseline" -- ./bench.sh
```

Inspect all devices, queues, and ETAs:

```sh
atock status
```

```text
● mac (local)  next bench ~4m  2 running  cpu 42%  ram 18.2/64G
  Running
    #12 build  cargo build --release  1m12s / ~1m48s left  ~/Code/Tools/atock
    #13 test   go test ./...          40s / ~1m20s left   ~/Code/Wago/wago
  Queued (scheduled order)
    1.  #14 bench high  wago arm64 paired  in ~1m48s  ~/Code/Wago/wago  (draining #12, #13)

● remote (5950X)  free  cpu 8%  ram 6.4/23G  direct
  idle

○ hub (PC)  offline (last seen 3h12m ago)
```

Check ETAs for your current directory (and wait times for a newly queued task):

```sh
atock eta
```

```text
Directory: ~/Code/Wago/wago
  running #13  test  go test ./...
  #14 pos 1 bench  high wago arm64 paired  starts in 1m48s  finishes in ~4m48s (draining #12, #13)

New task wait ETA:
  mac              bench: 4m   timing: 4m   build: 4m   test: 4m   general: 4m
  remote (5950X)   bench: free   timing: free   build: free   test: free   general: free
  hub (PC)         offline
```

Manage live queues without killing running work:

```sh
atock prio 14 urgent                # reprioritize a queued task
atock cancel 14                     # remove from queue (--force to SIGTERM running)
atock inspect 14                    # full metadata, timestamps, stall state
atock host pause hub -r "gaming"    # pause dispatching new tasks on a host
atock host resume hub
```

## Smart scheduling

| Category | Concurrency | Behavior |
|---|---|---|
| `bench` | Exclusive | Drains active tasks, runs strictly alone, pauses telemetry |
| `timing` | Exclusive group (`timing`) | One `timing`/`bench` at a time; builds/tests may run alongside |
| `build` | Parallel | Runs concurrently with other builds, tests, and general work |
| `test` | Parallel | Runs concurrently with builds and other tests |
| `io` | Parallel | Parallel with builds/tests, held during `bench` |
| `general` (`misc`) | Parallel | Default when `-t` is omitted |
| `light` | Parallel | Runs alongside everything except exclusive `bench` |

* **Backfilling & shortest-first:** While a `bench` waits for active builds to drain, shorter queued tasks that finish within the remaining drain window backfill immediately without delaying the benchmark. Within the same priority tier, shorter tasks run first to minimize total wait time.
* **Auto-learned ETAs:** Completed task durations are stored in SQLite (`p75` per command & repo) so ETAs stay accurate even when `-e` is omitted. Overrunning tasks are never killed.
* **Per-host locks:** Machines never lock each other; peers only exchange live status over Tailscale/LAN direct HTTP+SSE with automatic SSH tunnel fallback.

Configuration lives in `~/.config/atock/config.toml`:

```toml
[host]
name = "mac"
listen = "0.0.0.0:9741"
local_http = "127.0.0.1:9742"
stall_timeout_secs = 300

[defaults]
category = "general"
priority = "normal"

[peers.remote]
direct = "http://100.91.101.55:9741"
ssh = "root@remote"
label = "remote (5950X)"

[peers.hub]
direct = "http://hub:9741"
ssh = "hub@hub"
label = "hub (PC)"
```

## Menu bar & taskbar

* **macOS (`AtockBar.app`)**: Minimal topbar icon (0–6 filled schedule bars from `logos/menubar/`) + live wait ETA (`free` or `4m (2)`). Hover to peek or click to pin a clean queue popover across all devices — hover any task for full description & command, and drag queued rows to reorder priorities without killing anything.
* **Linux (`atock-tray`)**: Freedesktop `StatusNotifierItem` tray widget plus `atock status --waybar` (or `atock-tray --waybar`) JSON output for Waybar/Polybar.

## JSON API (for agents)

Every inspection command supports `--json` (`atock status --json`, `atock eta --json`, `atock inspect <id> --json`). `atockd` also exposes a local HTTP/SSE API on `http://127.0.0.1:9742`:

* `GET /v1/cluster` — full snapshot of local host + all peers
* `GET /v1/snapshot` — local host snapshot
* `GET /v1/eta?cwd=<path>` — directory-filtered ETAs and new-task wait times
* `GET /v1/cluster/events` — live SSE stream of cluster updates
* `POST /v1/tasks/{id}/priority`, `POST /v1/tasks/{id}/cancel`, `POST /v1/queue/reorder`

## Platforms

`atock` and `atockd` run on macOS (arm64/x86_64) and Linux (x86_64/arm64). `AtockBar` targets macOS 14+, and `atock-tray` targets Linux desktops with StatusNotifierItem or Waybar.

## License

Licensed under the [MIT License](LICENSE).
