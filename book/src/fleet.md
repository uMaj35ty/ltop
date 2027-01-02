# Fleet (multi-node aggregation)

`ltop fleet` answers "what is happening on *all* my machines" from one
terminal. The manager polls each node over SSH for its `ltop --json`
snapshot (schema v1) and aggregates the answers into one table. Nodes need
nothing but an installed ltop (any version ≥ 0.2.3) and SSH key access —
no daemon, no agent, no open port, no new software.

## Usage in three commands

```console
$ ltop fleet setup air                              # key doctor on the node (once)
$ ltop fleet --host air --host fedora --save        # add nodes, persist to fleet.conf
$ ltop fleet                                        # the control room
```

The sections below are the detail behind those lines — set up, add
nodes, run it, the second source, alerts and every option.

## Set up a node

```console
$ ltop fleet setup air
```

The doctor finds a local public key, hands the one-time authorization to
`ssh-copy-id` (any password prompt belongs to ssh, not ltop — ltop never
sees credentials), verifies `ltop --json` works on the node and reports its
version, then prints the recommended *force-command*
`authorized_keys` line that locks the key to exactly the snapshot command
(see [Security → Fleet](security.md#fleet-ssh-aggregation-030)).

## Add nodes

Either pass them on the command line once with `--save`:

```console
$ ltop fleet --host air --cmd '/opt/homebrew/bin/ltop --json' --host fedora --save
saved 2 node(s) to /home/you/.config/ltop/fleet.conf
```

or edit `~/.config/ltop/fleet.conf` directly (hand-written lines are
preserved across rewrites):

```text
interval = 2          # seconds between rounds
timeout  = 15         # per-node pull timeout
master   = on         # ControlMaster connection reuse
node = air
node = fedora
cmd fedora = /usr/local/bin/ltop --json
group web = web-*
group lab = lab-01 lab-02
```

`cmd <node>` is order-independent and matters on macOS: a non-interactive
ssh session has no PATH additions, so give the full path there
(`/opt/homebrew/bin/ltop --json` for Homebrew installs).

## Run it

On a terminal, `ltop fleet` opens its own TUI (independent of the six-box
local monitor) built from the same visual vocabulary: rounded boxes with
`┐…┌` title pieces, braille graphs, a two-line selection overlay and the
same `[key] label` footer. Three boxes:

- **¹fleet** — Σ rx / Σ tx braille graphs for the whole fleet with a
  step-scaled peak (instant rise, halving steps down, so one burst does
  not flatten the history *and* the old graph keeps its exact shape
  between events) floored by the window maximum (a burst still on
  screen is never clipped; the `peak` figure in the plot header is the
  scale the graph actually uses, 64 KiB/s at the minimum that idle
  graphs keep), a **true-time x-axis** (every sample carries its beat's
  timestamp and is resampled onto a uniform time grid, so jittery poll
  latency cannot distort the scroll speed; a gap longer than two
  intervals — space-pause, system sleep — is folded to a single step
  rather than bridged by a ramp nobody measured; changing the interval
  keeps every retained beat on screen, and the chart remembers the last
  four hours of samples by timestamp (not a fixed beat count), so a
  wide window is drawn from real history for as long as ltop has been
  running),
  **stacked per node**: every alive node gets a fixed
  identity-colored band (layer order = declaration order, band thickness
  = its share of the beat's Σ), so who is eating the bandwidth is
  readable straight off the graph. With six to eight alive nodes the
  five declaration-order nodes stack and the rest collapse into one dim
  "other" band; beyond eight the graphs fall back to the plain Σ line.
  The status strip doubles as the legend — one `▲` (up, in the node's
  band color) / `▼` (failed) / `…` (first round pending) per node
- **²nodes** — the node table. The selected row keeps its own numbers
  under their headers and gains a second line with what the table cannot
  hold (hostname, OS, ltop version, interface, LAN/disk counts)
- **groups** — declare `group NAME = member...` lines in `fleet.conf`
  (members are exact targets or `prefix*` patterns) and the node table
  becomes one box per group, side by side: each box has its own title
  (member count, degraded badge, hidden-row hint) and scroll position,
  sorting applies within a box, selection crosses box boundaries by
  target anchor, and boxes over 12 members switch to compact columns
  (name | rx | tx | load bar scaled to the box peak). The SIGMA chart
  bands switch units too — one band per group — so a hundred machines
  still read as five colored bands, and same-group machines share a
  color in the node strip. No `group` lines and fewer than 16 nodes
  render the single table exactly as before.
- **³alerts** — the active alerts, one rule-and-node line each; the box
  turns alert-red while any is active

Two layouts, switched with **Tab**: *classic* (graphs left, table right)
and *wide* (graphs across the top). The boxes abut into a lattice the way
the main monitor's six do: ³alerts is a full-width strip along the bottom
and ¹fleet / ²nodes share the space above it, so every frame line runs
from one window edge to the other. Box keys follow the main TUI's habits:
**1/2/3** show or hide a box, **←/→** move the focus between boxes, **z**
zoom the focused box.

- **↑/↓** select a node (selection follows the node through re-sorts) or,
  with ³alerts focused, the alert row
- **enter** with ³alerts focused opens the alert's detail: rule, node,
  when it fired and for how long, the current measurement (refreshed
  every beat), the refire count and cooldown tier, the last notification
  time — and **enter** again jumps to that node's own detail
- **enter** node detail — per-interface rates (busiest first, idle
  interfaces folded into a count), LAN/disk numbers and the top-5
  processes by network activity, rebuilt live from the node's last good
  snapshot
- **q** quit first in the footer, **m** opens the settings menu right
  after it — the menu holds the graph mode (`n`: stacked bands → hybrid
  bands + Σ trace → plain Σ line; with more than eight alive nodes
  every mode renders the plain Σ line), the sort order (`s`), the
  layout (`Tab`) and the help entry. **↑/↓** (or **j/k**) select a row,
  **enter** / **→** / **space** cycle it, **←** cycles back, and the key
  printed on a row (`n`, `s`, `Tab`, `h`) acts on that row; **esc** /
  **m** close it, and while it is open the footer lists only the keys
  that still work. Arrow keys are conventional and not shown
- **space** pause / resume background polling, **r** pull one round now
- **- / +** poll interval: shorter / longer (stepped 1 s … 60 s)
- **c** copy `ssh <node> 'kill <pid>'` for the selected node's most active
  process to the clipboard (OSC 52) — ltop only *copies* the command, your
  terminal executes it
- **h** / **?** help, **esc** close popups / leave zoom, **q** quit
  (with a popup open, `q` closes the popup first — same habit as the
  main view)

Nodes appear in the table from the first frame (`…` until their first
round lands). A failed row blanks its numbers and explains itself in
place — the reason plus the next step ("no SSH key configured — run
`ltop fleet setup nas`"); selecting it adds the raw detail and how long
ago the node last answered. The detail popup (**enter**) still rebuilds
from the node's last good snapshot, so one dead node never blanks the
view.

The TUI starts in the theme saved by the main ltop view; `--theme <file>`
loads another one for the session.

Mouse support mirrors the keyboard: click a box to focus it, click a row
in ²nodes / ³alerts to select it, double-click to open the detail, the
wheel moves the selection in whichever box is under the pointer (the
view follows while that box has focus), and the nodes scrollbar supports
track-click paging and thumb dragging. Inside popups, the wheel scrolls
and a click outside closes them; menu rows are clickable (a double-click
cycles the row). (Under tmux, events only reach ltop
when tmux's own mouse mode is off.)

Non-interactive runs (`--once`, or stdout not a terminal) print one table
per round instead — the same output a headless deployment (cron/systemd
user unit) consumes:

```console
$ ltop fleet --once
[t+1794… ] round 1
node          rx       tx   net procs conns  ms   top talker
air      4.5KiB  8.9KiB          4    53  2075  ZCode Helper (2.1KiB/s)
```

`net procs` counts the processes that had network I/O in this round's
sampling window (the ledger ltop tracks per-process accounting with) —
not the node's total process count.

Polling is per-node: every node is pulled on its own schedule and its
result lands as soon as it arrives, so one slow or dead node never holds
the others. The graphs, the round counter and the alert evaluation
advance on a fixed beat of `interval` seconds regardless of how long
individual pulls take. A node that fails is retried with a growing
backoff (interval ×2, ×4, … capped at max(interval, 30 s)) instead of hammering every
beat, and picking itself back up within one beat once it answers again.
**space** pauses polling entirely (in-flight pulls still land, the beat
freezes; on the chart the pause is folded to a single step, so the
history before and after it stays adjacent), **r** pulls every idle node
immediately. One consequence of
the fixed beat: rate rules only count *fresh* samples, so a slow node
that answers less often than once per beat neither triggers an alert on
a stale spike nor resets one with stale calm. `--once` keeps the old
all-nodes-in-parallel-then-exit semantics.

ssh's connect timeout does not bound name resolution — a retired machine
whose mDNS name no longer resolves can cost ~10 s per pull. With per-node
scheduling that stall now hits only that node's own cadence (the others
keep beating), and the failed node backs off instead of retrying every
interval. Keep `--timeout` close to what you need and drop nodes you
retired.

## Second source: `ltop serve`

SSH pulls run `ltop --json` on the node per beat, so every sample costs a
fresh two-round sampling (~1.2 s) plus an ssh round trip. `ltop serve` is
the second source for when that matters: a small read-only HTTP endpoint
on the node that keeps the sampler warm and answers `GET /json` with the
latest snapshot — pulls return in milliseconds and the beat can go down
to 1 second. Same schema v1, same zero-privilege rule as everything else
in ltop.

On the node:

```console
$ ltop serve --port 7777
ltop serve: generated a new token — give it to the manager
            (fleet.conf: token <node> = 48b1…)
ltop serve: listening on 127.0.0.1:7777 — GET /json (schema v1)
```

The token is generated on first start, stored in
`~/.local/state/ltop/serve-token` (0600) and printed once. Keep the node
running under a systemd user unit (`deploy/ltop-serve.user.service`) or
a macOS user LaunchAgent (no root on either; both need
`loginctl enable-linger` / login-item setup to outlive your session).

On the manager, switch that node's transport and hand it the token:

```console
$ ltop fleet --host air --transport http --token 48b1… --save
```

or in `fleet.conf`: `transport air = http`, `port air = 7777`,
`token air = …`. Everything else is per-node as before: the scheduler,
the graphs, alerts and the detail popup do not care which transport a
node uses, and a fleet can mix ssh and http nodes.

How the manager reaches a loopback-bound serve: through the same ssh it
already uses — the pull opens `ssh -W 127.0.0.1:7777 <node>` (stdio
tunneled to the node's serve port, hardened argv, ControlMaster reuse).
`--bind` can point serve at a Tailnet or LAN address so other clients
reach it directly (fleet itself still pulls through the `ssh -W` tunnel
either way); the token is then the only gate on that exposure, and ltop
warns loudly about non-loopback binds. One sharp edge: the `ssh -W` tunnel
needs a *direct-tcpip* channel, which a force-command `authorized_keys`
line (the `fleet setup` hardening) refuses — use the tunnel with your
regular key, or keep force-command for the ssh transport and expose
serve only over a trusted network. See [Security → Fleet](security.md)
for the token threat model.

## Alerts

Threshold rules live in `fleet.conf` and fire **system notifications** on
the machine running fleet (`notify-send` on Linux, `osascript` on macOS;
without a desktop session the state stays visible in the TUI/CLI only):

```text
alert node rx > 50M        # node rx over 50 MB/s
alert node tx > 1G         # node tx over 1 GB/s
alert proc chrome net > 20M   # processes matching "chrome" (case-insensitive,
                              # sums) over 20 MB/s
alert conn ip 203.0.113.7  # a connection to this IP appears
alert new-device           # a LAN neighbour not seen before (instant)
alert node-down            # node unreachable for 3 consecutive rounds
```

Anti-spam is built in: a rule must hold for **2 consecutive rounds**
(hysteresis) before firing, sends a *resolved* notification when it
clears, and a rolling window caps everything at 20 notifications per
hour — fires, refires and resolved notices share that budget, and a
flapping rule cannot exceed it from the resolve side either. A resolved
notice that the budget did swallow is **owed, not dropped**: it goes out
on the first beat with budget room. Crossing
again within one base cooldown of a resolve counts as the same flap: it
reuses the running backoff instead of firing immediately, so a hovering
rule cannot starve the other rules' notifications; only a resolve that
has settled for a full base cooldown starts a fresh episode.
`node-down`
is exempt from the hysteresis (an unreachable node cannot flap): it
fires after 3 consecutive failed rounds and clears one round after
recovery. While an alert stays active its re-notify cooldown **doubles
on every refire** (10 min → 20 → 40 …, capped at 16×), so a persistently
down node cannot crowd new alerts out of the budget; while a node is
unreachable its snapshot rules freeze (no stale-data refires or clears).
`alert new-device` is deliberately instant (first sight seeds the
baseline, so your existing LAN never alarms) and its notification names
the device. A device that shows up while another device's notification
is still cooling down is **never dropped on the floor**: it joins the
next fire/refire message, and if the episode resolves first it is named
in the resolved notice ("also seen: …"). The per-node baseline caps at
4096 devices (MAC-randomization floods park there silently); alert
rules cap at **64** per fleet — over-cap lines warn at startup and stay
in the file. The ¹fleet title shows `⚠ N` while alerts are active, the
³alerts box lists them, and non-tty runs print `⚠ …`/`✓ resolved …` lines. See
[Security → Fleet](security.md#fleet-ssh-aggregation-030) for why
notifications never carry raw remote stderr.

## Options

| Flag | Meaning |
|---|---|
| `--host <TARGET>` | node to poll, repeatable; overrides `fleet.conf` for this run |
| `--cmd <COMMAND>` | remote command for the most recent `--host` (default `ltop --json`) |
| `--transport <T>` | `ssh` (default) or `http` for the most recent `--host`; `http` pulls the node's `ltop serve` through an `ssh -W` tunnel |
| `--port <N>` | serve port for the most recent http host (default 7777) |
| `--token <HEX>` | serve Bearer token for the most recent http host (required for http; node side: `~/.local/state/ltop/serve-token`) |
| `--save` | persist the effective node list to `fleet.conf`; explicit `--transport`/`--port` values override the config, unset ones keep it |
| `--once` | one round, non-interactive, exit |
| `--interval <S>` | seconds between rounds (default 2, min 1) |
| `--timeout <S>` | per-node pull timeout (default 15) |
| `--top <N>` | CLI table only: show the N highest-rx rows (failed rows sink; truncation says `+N more`). Display only — every node is still pulled and alerted on |
| `--node <PREFIX>` | CLI table only: rows whose target starts with `PREFIX` (applied before `--top`) |
| `--theme <FILE>` | theme file for the TUI (default: the theme saved by the main ltop view) |
| `setup <TARGET> [--cmd <COMMAND>]` | key doctor: install, verify, print hardening line; `--cmd` overrides the remote command used to verify (macOS full paths) |

Security boundaries — key-only pulls, no credential storage, the
force-command recommendation, and the copy-only control surface — are
described in [Security → Fleet](security.md#fleet-ssh-aggregation-030).

## Compatibility

The wire format is the schema-v1 snapshot with an additive-only contract:
a 0.3.0 manager happily mixes nodes running 0.2.3 and 0.2.13, and
future nodes may add fields the old manager ignores. Nodes older than
0.2.3 (no `--json`) are reported in place with an upgrade hint instead of
failing silently.
