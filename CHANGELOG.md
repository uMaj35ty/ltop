# Changelog

All notable changes to this project are documented in this file.
The format is based on [Keep a Changelog](https://keepachangelog.com/), and this project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Changed

- **Relicensed from MIT to MIT + NO CLAUDE (MITNC-1.0)**: the usual MIT
  rights now exclude Anthropic, PBC and its affiliates — no license of
  any kind for their crawlers, training pipelines, or research models,
  with an express text-and-data-mining opt-out under EU DSM Directive
  Art. 4(3). The `LICENSE` file carries the new text; crate metadata
  moved to `license-file` (MITNC-1.0 is not an SPDX-listed id, and
  `license-file` is how MITNC-1.0 prescribes Cargo packages); READMEs
  (en/zh), book (en/zh) and the landing page badges/footers say the
  same; the docs site now ships a `robots.txt` blocking Anthropic
  crawlers; cargo-deny resolves the workspace crate via a
  `[[licenses.clarify]]` pin so the license gate stays green.
  Released versions (≤ 0.3.2) remain MIT.

## [Unreleased]

### Added

- **Hundred-node fleets: grouping** (0.3.3-beta line). `fleet.conf`
  gains `group NAME = member...` declarations (exact targets or
  `prefix*` patterns; same-name lines continue the list; raw lines
  round-trip through `--save`). With groups resolved, the nodes region
  renders one box per group — two columns when the region is wide
  enough, each box with its own title (member count, degraded badge,
  hidden-row hint), scrollbar and scroll position; sorting applies
  within a box and selection crosses box boundaries by target anchor.
  Boxes over 12 members switch to compact columns
  (name | rx | tx | load bar scaled to the box peak). The SIGMA chart
  bands switch units too: one band per group (first five named, the
  rest merged into a dim "other" band), so a hundred machines still
  read as five colored bands and the per-node status strip doubles as
  the legend (same-group machines share a color). No `group` lines and
  fewer than 16 nodes -> the exact single-table rendering as before,
  byte for byte.
- **256-node cap with a pull-concurrency gate**: MAX_NODES 64 -> 256;
  the fork-bomb guard moved from node count to at most 32 in-flight
  pulls (deferred nodes keep their schedule and start as slots free).
- **CLI row filters**: `ltop fleet --top N` shows the N highest-rx rows
  (failed rows sink; truncation announces itself with `+N more`) and
  `--node PREFIX` filters by target prefix. Display-only: every node is
  still pulled and alerted on.

### Changed

- Two large UI files were split into module directories as pure code
  movement (fleet/ui.rs -> fleet/ui/{mod,layout,mouse,modes,chart,
  nodes,alerts,chrome}; ui/mod.rs -> ui/{layout,tables,widgets,
  scrollbar,lists,net,lan,disks,conns,procs,footer,popups,detail}) —
  behavior untouched, gates green.

## [0.3.2] - 2026-12-16

### Fixed

- **The shipped `ltop-serve.user.service` silenced the connection
  scan**: its `RestrictAddressFamilies` list lacked `AF_NETLINK`, so the
  served snapshot carried `conns: []` — rc 0, HTTP 200, nothing in the
  journal. A firing conn-ip alert cleared itself on the second beat of
  such an outage, and the manager saw a healthy node with zero
  connections. The unit lists the family now (with a comment explaining
  why), and the scan's health travels with the data (see Added).
- **A UTF-8 BOM silenced the first config line**: `config.conf` saved as
  "UTF-8 with BOM" turned `lang` into an unknown key with zero warnings.
  The BOM is stripped at load; a regression test drives the real binary
  from outside the process.
- **`ltop fleet --once` turned a panicking pull thread into nothing**:
  the node showed the pending placeholder and did not influence the
  exit code; it now produces a failed sample, like the per-beat
  scheduler already did.
- **Speed values hugging a 1024 boundary printed `1024.0` of the old
  unit** (1048528–1048575 bytes as `1024.0KiB`) in the fleet/dump
  tables — the CLI formatter now carries early, like `theme::fmt_units`
  already did.
- **`ltop-bpf --out` silently kept the default snapshot path** when the
  value was missing; it errors like every other flag.
- **scripts/snap-diff.py defaulted to the pre-rename
  `/run/lanmon/udp.json`** (the daemon writes `/run/ltop/udp.json`) —
  it failed out of the box without a manual `-p`.
- **A failed run of `scripts/atomgit-push.sh` wedged every later push**:
  the mirror worktree leaked (and its stale registration survived even a
  manual `rm -rf`); the script now clears both before recreating it.
- **AUR**: `arch=($CARCH)` let an aarch64 host install the x86_64-only
  tarball (failing only at exec time); it is pinned to `x86_64`, and the
  committed `.SRCINFO` was regenerated (it predated the `!strip`
  option).

### Added

- **A degraded connection scan is a fact, not a zero**: the scan's
  health now travels the whole pipeline as an additive snapshot field
  (`meta.conn_degraded`; old readers ignore it, clean metas serialize
  byte-identical to 0.3.1). `ltop serve` announces degradation and
  recovery in the journal, fleet freezes conn-ip alerts while a node
  reports degradation instead of false-clearing them, and both the CLI
  table and the fleet TUI badge the node with the reason. Rate and
  process rules are unaffected — the degradation is conn-scan-scoped.
- **The recording stop reason shows on the PROCS title** as
  `⚠ rec stopped: …` (size cap, write failure) — a footer dot going
  dark was the only signal before.

### Changed

- **The fleet CLI table identifies nodes by target in every round
  type.** Success rows used to show the node's hostname while error and
  pending rows showed the conf target; a script grepping `--once` output
  by target missed every healthy row. One name per row now, matching
  the TUI table, the alert keys and fleet.conf — remote hostnames no
  longer reach this table at all.
- **The toolchain is pinned** (`rust-toolchain.toml`, kept out of the
  crate) and CI runs `--locked`; **the release pipeline asserts the tag
  matches Cargo.toml** before installing a toolchain.
- **`ltop --replay` accepts re-serialized captures**: field scanning
  tolerates whitespace after the colon (python/jq/pretty-printed files
  used to be skipped wholesale), and torn-line validation no longer
  builds a throwaway JSON tree per line.
- **The PTY test suite waits 30s for exits** (10s false-failed under
  load, same history as its start-up timeout).

## [0.3.1] - 2026-12-15

### Fixed

- **A fleet alert threshold written with a space was parsed as bare
  bytes**: `alert node rx > 500 KiB/s` fired at 500 B/s — 512× too
  early, silently. The alert-line parser passed only the first
  whitespace-separated word of the threshold to the bandwidth parser
  (which accepts `KiB/s` and trailing spaces just fine); it now hands
  over the whole expression, with the trailing `#` comment still
  stripped, and parse tests pin the spaced forms.

## [0.3.0] - 2026-12-15

Stable cut of the 0.3.0 line: everything listed under
[0.3.0-beta](https://github.com/uMaj35ty/ltop/releases/tag/v0.3.0-beta)
shipped as written, and the beta soaked on two machines with no further
code changes — this release retires the beta suffix.

## [0.3.0-beta] - 2026-12-14

### Added

- **A true-time x-axis for the fleet Σ chart**: samples now carry their
  beat's timestamp and are resampled onto a uniform time grid before
  rendering — uneven poll latency (a slow node dragging its beat) no
  longer compresses or stretches parts of the scroll, so the curve's
  horizontal speed is constant and events stay where they happened. The
  per-node bands are resampled onto the same grid, and the "other" band
  sums time-aligned series instead of the old position-wise patch-up.
  Stacked cells also gain dominant-band hysteresis: near-tie columns
  keep the left cell's band instead of flickering between two identity
  colors in steady state.
- **The fleet footer follows the main monitor's convention and gains an
  m settings menu**: `q` quit leads, `m` menu sits right after it —
  the menu holds the graph mode, sort order, layout and the help entry
  (↑↓ or j/k select, enter/→/space cycle the row, ← cycles back, the
  key printed on a row acts on that row, esc closes; q closes the menu
  first). Rows are clickable (a double-click cycles), the wheel moves
  the selection, and while the menu is open the footer lists only the
  keys that still work. The footer drops the arrow keys (conventional,
  never shown) and the help/graph/sort/layout hints now live in the
  menu instead of cluttering the footer; the help list leads with q and
  skips arrows.
- **¹fleet graph modes (`n`)**: the Σ chart cycles stacked per-node
  bands → hybrid (bands + a Σ trace line riding the top, the main
  monitor's hybrid treatment applied to the stacked chart) → a plain Σ
  line; with more than eight alive nodes every mode renders the plain
  Σ line. The header shows the current mode (`n graph …`) and the help
  lists the key.

- **`ltop fleet` — SSH multi-node aggregation** (0.3.0-beta branch): the
  manager polls each node's `ltop --json` (schema v1, additive-only
  contract; nodes need any ltop ≥ 0.2.3, no new software) and aggregates
  rx/tx (non-lo), connection counts, the processes with network I/O in
  the sampling window (the `net procs` column) and the top talker per
  node.
- **Dedicated TUI in the main monitor's visual language**: three btop-style
  boxes — ¹fleet (Σ rx/tx braille graphs with damped peaks and a per-node
  status strip), ²nodes (the node table; the selected row keeps its numbers
  and gains a detail line) and ³alerts (active alerts, red-bordered while
  any is active) — with two layouts (`Tab`: classic / wide), `1/2/3` to
  show or hide boxes, `←/→` to move the focus between boxes, `z` to zoom,
  sort cycling (`s`: config/rx/tx/procs/conns, selection anchored to the
  node), pause/resume (`space`), pull-now (`r`), a stepped poll interval
  (`-` / `+`), a per-node detail popup (`enter`, rebuilt live from the last
  good snapshot), bilingual help (`h`), and OSC 52 copy of
  `ssh <node> 'kill <pid>'` (`c` — copy-only, ltop never executes anything
  on nodes beyond the read-only snapshot command). The TUI reuses the theme
  saved by the main view; `--theme <file>` overrides it for one session.
  `--once` and non-tty stdout keep a table-per-round CLI output (the
  future headless daemon shape). The Σ graphs are **stacked per node** —
  each alive node a fixed identity-colored band (layer order = node
  declaration order, thickness = its share of the beat; 6–8 alive nodes
  stack the declaration-order top five and fold the rest into a dim
  "other" band; >8 fall back to the plain Σ line), and the per-node
  status strip doubles as the legend. The three boxes abut into a lattice like
  the main monitor's (³alerts is a full-width strip along the bottom), so
  every frame line runs from one window edge to the other; on narrow
  terminals the footer drops whole keys instead of cutting a label.
- **Alert details and mouse interaction**: ³alerts rows carry the
  current measurement inline (`rx 318KiB > 100K` / `down 4 beats` —
  refreshed every beat, the same caliber as the notifications) and
  **enter** opens a per-alert detail: rule, node, fired-at and duration,
  the live measurement, the refire count and cooldown tier, the last
  notification time, with enter jumping to that node's detail. The
  engine now exposes per-alert state (message/since/refires) instead of
  discarding it after the notification. Mouse support (the main TUI's
  habits): click to focus a box, click rows to select, double-click for
  the detail, wheel to scroll, nodes-scrollbar track-click paging and
  thumb dragging, popups close on outside click. The ³alerts ↑/↓ now
  select rows instead of just scrolling.
- **`ltop serve` — the second pull source**: a small read-only HTTP
  endpoint on a node that keeps the sampler warm and answers
  `GET /json` with the latest schema-v1 snapshot — fleet pulls return
  in milliseconds (no per-pull two-round sampling) and the beat can go
  down to 1 second. Token-gated (128-bit OS-random, 0600 state file,
  constant-time compare, printed once at generation), binds
  `127.0.0.1` by default with a loud warning on other binds, SIGPIPE
  ignored so one dead client can't kill the server. fleet.conf gains
  `transport`/`port`/`token <node>` lines (and `--transport`/`--port`
  /`--token` CLI flags); the manager reaches a loopback-bound serve
  through `ssh -W` on the same hardened argv and ControlMaster
  machinery — or `--bind` it onto a Tailnet/LAN address for direct
  pulls. Ships with `deploy/ltop-serve.user.service`; per-node
  transports can mix freely in one fleet. Zero new dependencies: the
  one-endpoint HTTP wire is hand-rolled, bound-checked pure std, shared
  by both ends.
- **`ltop fleet setup <target>` key doctor**: finds a local pubkey, hands
  the one-time authorization to `ssh-copy-id` (ltop never touches
  passwords), verifies `--json` + version on the node, resolves the remote
  binary path and prints the force-command `authorized_keys` line.
- **`~/.config/ltop/fleet.conf`** node table: line format with unknown
  lines preserved, atomic write, 0600 on new files, `--save` merges CLI
  hosts, 64-node cap.
- **Threshold alerts with system notifications**: `alert node
  rx/tx > <rate>`, `alert proc <name> net > <rate>`, `alert conn ip <ip>`,
  `alert new-device` (instant, first-sight baseline) and `alert node-down`
  (3 missed rounds, exempt from hysteresis — an unreachable node cannot
  flap) in `fleet.conf`; hysteresis (2 consecutive rounds),
  a 10-minute re-notify cooldown that doubles on each refire (capped at
  16×, so persistent alerts yield the hourly budget to new fires),
  resolved notifications, and a rolling 20-per-hour cap shared by fires,
  refires and resolved notices. Delivery is a
  zero-dependency shell-out
  (`notify-send` / macOS `osascript`); a missing notifier never blocks
  polling. Active alerts show as `⚠ N` in the ¹fleet title, as one
  rule-and-node line each in the ³alerts box, and one line per alert in
  non-tty output.
  `alert new-device` notifications name the devices they saw.
- **`ltop fleet setup <target> --cmd <remote>`**: the key doctor accepts
  the same remote-command override as polling, for nodes off the default
  PATH (macOS full paths); the verify pull, the `command -v` probe and
  the printed force-command line all follow it.
- **`deploy/ltop-fleet.user.service`**: systemd *user* unit template for
  the headless fleet daemon (hardened sandbox, notifications degrade
  gracefully without a session).
- **Security documentation for the fleet surface**: SECURITY.md and the
  books' Security → Fleet chapter cover the key-only model, the
  force-command recommendation, the serve token threat model and the
  dash-target rule; the Fleet chapters document flags, keys and alert
  semantics in both languages, and the READMEs name the beta feature set.

### Fixed

- **The plain Σ line ran backwards in time** (line mode, and the fallback
  used beyond eight alive nodes): the visible window was sliced
  newest-first while its timestamps stayed oldest-first, so the newest
  sample was drawn at the left edge — a burst appeared on the left and
  travelled right. The stacked and hybrid bands were unaffected (their
  trace is derived from the band tops). Rendering-level tests now pin
  the orientation of every mode.
- **Changing the poll interval keeps the whole retained history on
  screen**: the window was cut by sample count (the last `width`
  samples) while the grid is laid out in time, so after `+` the retained
  samples covered one corner of the window and the rest was painted as
  zero although the history was still in memory — with 240 one-second
  beats, going to 5 s left 33 of the 42 classic-layout columns blank and
  going to 2 s left 59 of the 118 wide-layout ones. The whole retained
  history is resampled onto the grid now, in either direction, so both
  cases show data in every column. Retention itself is by time span
  now: the chart remembers the last four hours of samples, pruned by
  timestamp instead of a fixed 240-beat count (one-second beats used to
  cover four minutes), so a window `width × interval` seconds wide is
  drawn from real measurements for as long as ltop has been running,
  and only the time before ltop started stays empty.
- **Pauses and suspend no longer draw ramps nobody measured**: a gap
  longer than two intervals (space-pause, system sleep, or the coarse
  beats sampled before `-`) is folded to a single nominal step, so the
  graph shows what the beat axis always showed — the two ends adjacent —
  instead of a linear bridge across the gap, and a pause longer than the
  window no longer pushes the earlier history off the chart.
- **The stacked and hybrid charts no longer clip spikes that are still
  in the window**: their scale used the step peak alone, which halves
  every beat and soon drops below a spike still on screen — the spike
  was flattened to the ceiling and 3M looked like 4M. All three modes
  now share the main monitor's rule (the larger of the window maximum
  and the step peak), and the `peak` label reports the scale the graph
  actually uses — 64 KiB/s at the minimum that idle graphs keep.
- **A fresh install no longer hears about a config it never had**: with
  no `~/.config/ltop/config.conf` yet — the starting point of every new
  machine — every entry point printed `ltop: cannot read config — using
  defaults (No such file or directory)`: `--schema` once, `--dump` and
  `--json` twice, `fleet --help` too, the fleet table on every round,
  and the TUI left the line on screen after it exited. A missing file is
  the normal first-run state and is silent again; a file that exists but
  cannot be read (or is not UTF-8) still warns, now once per process
  like bad-value lines. Covered by tests that run the real binary against
  an empty HOME.
- **The m menu works with the mouse**: the popup's hit rectangle was
  cleared every frame while the menu was open (the frame-end check did
  not know about the menu), so the mouse could not see it — an outside
  click did not close it, clicks and the wheel went through to the box
  underneath, and a double-click opened a node detail with the menu
  still up.
- **Menu keys match what the menu shows**: the keys printed on the rows
  (`n`, `s`, `Tab`, `h`) now act on their row (only `h` did), `←` cycles
  backwards, and `j`/`k`/`l` follow the main monitor's menu habits.
- **Smaller fleet view fixes**: dominant-band hysteresis no longer paints
  a band's lone first dot in its neighbour's colour; the zh menu lines
  its values up (labels are padded by display width, not character
  count); the fleet title reads `n graph …` with a space; beyond eight
  alive nodes it says `line`, the mode actually drawn; the zh help and
  detail popups carry their zh titles.
- **Housekeeping**: end-to-end regression tests run the real `ltop` in a
  real PTY for the dead-terminal and signal cases
  (`tests/tty_watchdog.rs`); the detached-child test polls for its
  conditions instead of sleeping fixed intervals (it could fail under a
  full parallel run on macOS), and a scheduler test waits for its gated
  pull to start instead of assuming the fetch thread was already
  scheduled; the crate package carries only what the
  application needs (the docs, the changelog, the security note, deploy
  files, scripts, tests and CI files are excluded);
  `pin-project-lite` moved off a
  yanked release; the `cargo-deny-action` pin is locked to a commit like
  every other action; the contributing guide describes the release
  pipeline as it is (tarballs + `SHA256SUMS`, not signed).
- **Graphs no longer morph while idle ("old graph changes as the x-axis
  moves")**: the y-scale peak decayed continuously (×0.97 per beat), so
  the scale — and with it the entire drawn history — reshaped every
  single beat. Peaks now step down in halvings: instant rise unchanged,
  but between events the scale is frozen and old samples keep their
  exact shape; after a spike the scale descends in ~log2 steps (main
  monitor net/disk and the fleet Σ chart share the new peak_step).
- **A TUI whose terminal vanished no longer hangs as a CPU-burning
  zombie**: closing the hosting tmux/SSH session left the process stuck
  inside crossterm's tty read loop (EOF/EBADF never break there, so the
  event call never returns and the SIGTERM flag check is never reached —
  measured: 23s+ alive at 10–70% CPU, immune to SIGTERM/SIGHUP). A
  watchdog thread polls the terminal for HUP/ERR and takes the process
  down directly; a live terminal is never touched (12s live-soak no false
  kill), and the normal SIGTERM path still works. Both the main monitor
  and the fleet TUI get it. Three gaps found later in this cycle are
  closed in the same place: `ltop < /dev/null` (crossterm then reads
  `/dev/tty`, which the watchdog did not watch — the zombie came back
  unchanged, one full core), any poll event other than HUP/ERR counting
  as "dead", and arming only after the warm-up sampling. An external
  SIGINT/SIGQUIT during a TUI session now takes the normal exit path
  too, instead of dying with the terminal left in raw mode; the
  headless CLI, `--once` and `fleet setup` keep the default immediate
  Ctrl-C.
- **The TUIs now run even when stdin is not a terminal** (`ltop <
  /dev/null`, launch scripts, setsid wrappers): on macOS crossterm's
  event source cannot initialize from a non-tty stdin and the TUI died
  at once with a cryptic `Failed to initialize input reader`. Both TUIs
  now attach the controlling terminal to stdin themselves before
  drawing, and on macOS the event source runs on plain file-descriptor
  polling (`use-dev-tty`; the kqueue-based one cannot initialize in
  that shape), so it works on every platform. With no controlling
  terminal at all they say so in plain words instead of crossterm's
  error. And when the terminal does hang up, the shutdown is clean:
  the streams are pointed at `/dev/null` first and the process exits 0,
  where ratatui's `Terminal::drop` used to print its restore error to
  the dead terminal and end in a panic (`exit 101`). The headless forms
  (`--json`, `--dump`, `--schema`, `fleet --once`, `fleet setup`) never
  touch stdin.
- **A swallowed clear now gets its closure**: the hourly budget could
  swallow the resolved notice of a fired episode with no retry (fires
  retry via due, clears didn't) — the user got the alert push and never
  the all-clear. The engine queues the owed closure and sends it on the
  first beat with budget room.
- **A device seen mid-episode is no longer lost**: a new LAN device
  detected during another device's cooldown was already in the baseline
  (never fresh again) and reached no notification. Pending ids merge
  into the next fire/refire message and surface in the resolved notice
  as "(also seen: …)".
- **The recording byte budget is per session** (a round-10 regression):
  the counter was process-level, so a second session inherited the
  first one's bytes and stopped at once; each session restarts from
  zero, and the header line goes through the same auto-stop discipline
  as snapshot rows.
- **watch keeps user-chosen paths alone**: an explicit `--out` no longer
  truncates an existing capture (loud bail instead) and skips the
  retention purge (custom directories may hold user archives); a flush
  failure no longer swallows the stop-reason summary.
- **Replay/report rate spikes fixed for resurrected processes**: a
  process disappearing and reappearing (name+pid reused) had its whole
  gap delta divided by the adjacent sample interval, inflating peaks
  tens of times; baselines are dropped on disappearance (the same
  caliber as the conn presence guard). Replay counts unparseable lines
  like report does ("N lines skipped"), and the report interval is a
  true median.
- **The additive-only schema contract is finally enforced on reads**:
  every snapshot struct serde-defaults missing fields, so a future
  additive change won't make new binaries reject every old recording.
- **report/fleet agree on loopback**: the report's NIC Σ/peaks counted
  `lo` (rx+tx double-counted, and diverging from fleet, which excludes
  it).
- **Display/math edge nits**: the byte-rate formatter no longer prints
  "1024KiB" at unit boundaries (early carry); an absurd hand-written
  alert threshold (1e300) echoes as-is instead of saturating to
  i64::MAX; clock rollback no longer shows an inverted report window.
- **`ltop fleet` headless forms obey SIGTERM/SIGHUP**: the production
  loop never read the term flag (only the TUI loops did), so `systemd
  stop` waited out the kill timeout instead of draining. The scheduler
  now checks the flag alongside `stop`.
- **Quitting a wide fleet no longer freezes the alt screen**: the exit
  drain joined fetch threads one by one (64 nodes ≈ 20s worst case, and
  a fetch whose peer holds the pipe open hung forever). The drain now
  waits concurrently under a 1.5s cap and detaches whatever is still
  running — children are already killed inside their threads, the
  kernel collects the rest at exit.
- **Starting/restarting a process from its detail panel no longer leaks
  a zombie**: `start_cmd` dropped the Child without waiting; with a live
  parent, init never adopts it, so every restart left a zombie until
  ltop exited. A named reap thread waits the child (and exits with it).
- **serve tolerates thread/socket exhaustion**: connection threads used
  the panicking `thread::spawn` (a failed spawn killed the whole accept
  loop); they now mirror the busy-drain discipline — `Builder` + serial
  fallback on the original socket.
- **The process detail panel works on macOS**: three fields read
  `/proc` directly (no such thing there) — the selected-process overlay
  showed `cmd` as `-` and the live detail lacked `cmd`; both now read
  the ledger's cmdline (proc_pidpath on mac), and the status-field block
  (uid/state/threads/VmRSS) is explicitly linux-gated like its exe/cwd
  neighbours instead of failing silently.
- **Recordings can't eat the disk anymore**: TUI session logs and
  `watch` captures grew unbounded (~150–300 MB/day on a busy desktop);
  both stop automatically at 256 MiB through the same surfaced-reason
  channel.
- **macOS collector race fixes**: a netstat that spawned just after the
  timeout sweep registered its pid too late and escaped the SIGKILL (a
  second sweep catches it); a dead RT-scan worker now releases
  `rt_scan_busy` instead of wedging future scans.
- **Config has its guardrails**: alert rules cap at 64 (each beat
  evaluates rules × nodes; over-cap lines warn and stay in the file via
  extra), `--host`/`--cmd` reject inputs over 1024 characters, and the
  new-device baseline caps at 4096 devices per node (MAC randomization
  can't grow it unbounded).
- **Crash-leftover atomic-write tempfiles are swept at startup** (config
  and fleet.conf; pid-liveness check — a concurrently writing instance
  is never touched).
- **The BTF story stopped contradicting itself**: compat/faq claimed a
  BTF-less kernel runs "full" while ebpf.md (and the code — CO-RE
  resolves against `/sys/kernel/btf/vmlinux` at load) said it fails the
  load; docs now agree. The macOS page also matches reality: nettop's
  per-process UDP split is a second `-m udp` pass, the NET box counts
  via per-interface `netstat -I <iface> -b`, and source builds produce a
  `ltop-bpf` stub (release artifacts don't ship it); the zh fleet page
  no longer claims `--bind` lets fleet skip the ssh hop (other clients
  reach serve directly, fleet itself still tunnels).
- **The resolved notification follows the alert it actually announced**:
  the clear gate keyed on activation-time settle, so a fire dropped by the
  hourly budget left a lone "resolved" notice and a ReFire sent from a
  flap episode never got its closure. The engine now tracks per episode
  whether a notification really went out (`notified`) — fired episodes
  always get their resolve, silenced episodes never announce one.
- **A new device re-crossing within the flap window is announced**: the
  per-device damping names the device from the episode's last announced
  set when the re-fire beat has no fresh ids (the device entered the
  baseline on first sight).
- **The main monitor's surface (six boxes, config, collectors) got the
  same sweep the fleet had**: the atomic config write fsyncs before the
  rename; terminal-setup partial failures restore raw mode; SIGTERM/SIGHUP
  exit through the normal restore path instead of leaving the terminal
  raw; `--log-interval` clamps and warns like the config key; recording
  failures surface in the settings row and auto-stop the recorder; hiding
  the zoomed box with its digit key leaves zoom; hand-edited config lines
  with bad values warn once and stay in the file; PROCS/CONNS click
  mapping accounts for the two-line selected row (clicks below the
  selection landed one row low, and the bottom border could select an
  off-screen row); the LAN scroll clamps to the split table area so the
  bottom neighbour is reachable when the macOS privacy hint is shown; the
  zoom footer only shows when zoom is actually active; session logs and
  capture files are created 0600; report/replay tables pad CJK by display
  width; a non-UTF-8 process name no longer drops the whole disk-delta
  entry; a dead sweep/RT-scan worker releases its busy flag instead of
  wedging future scans; statvfs math saturates.
- **A flapping rule can no longer starve the other rules' notifications**:
  every re-activation used to reset the refire backoff, so a rule hovering
  at its threshold spent two budget slots (immediate Fire + unconditional
  Clear) per ~4-beat flap cycle and saturated the shared hourly window.
  Re-crossing within one base cooldown of a resolve is now treated as the
  same flap: it reuses the running backoff and **both** of its
  notifications (fire and resolve) stay quiet — the hovering rule costs at
  most one Fire+Clear pair per settled cycle and cannot spend the shared
  budget from either side; only a resolve that has settled for a full base
  cooldown starts a fresh episode with an immediate Fire.
- **A genuinely new device is no longer swallowed by the flap window**:
  `new-device` damps per device — another new device arriving within one
  base cooldown of the previous resolve is a different event and is
  announced (it would otherwise be baseline-seeded silently and never
  mentioned anywhere).
- **fleet.conf-derived strings are sanitized on every terminal exit**: the
  startup warning lines (bad alert/node/key lines), the CLI table's node
  column, the CLI alert lines and the notification bodies all pass through
  `sanitize_text` now — a hand-edited conf line containing ANSI escapes
  can no longer inject them into the terminal.
- **Duplicate-key warnings now name the loser**: the superseded line (the
  one that will be dropped by the next save) is warned, not the winner
  that just took effect; for equal-value duplicates the surviving raw is
  the last one written.
- **Node lines beyond the 64-node cap are no longer silently deleted by
  `--save`**: they warn ("node table is full") and stay in the file, a
  65th `--host` on the CLI is rejected outright, and CLI hosts beyond a
  full table warn with the count instead of silently dropping.
- **Duplicate `node =` lines warn** (first wins, the loser is converged
  away by the next save) instead of vanishing silently.
- **A new `GraphMode` cannot panic the chart**: the braille branch's
  `unreachable!()` for pixel modes became a silent skip.
- **Inline comments survive `--save` on `node =` and the scalar keys**
  (`interval`/`timeout`/`master`) too — the raw line is re-emitted while
  its value matches, same as the per-node side lines.
- **`--save` no longer writes a token-less http node**: the http-requires-
  token check now runs before the file write, so an exploratory
  `--transport http --save` without `--token` fails loudly instead of
  poisoning fleet.conf for every later run.
- **Resolved notifications now name the rule**, not just the node —
  with several rules on one node, `已解除:node(alert node tx > 1G)` says
  which one recovered.
- **The fleet TUI `q` closes an open popup first** instead of quitting
  the whole view (the main TUI's habit); quit is still `q` on the empty
  state and `Ctrl-C`. Every popup close (outside click, `q`, `esc`,
  `enter`) goes through the same path: scroll positions reset and the
  double-click window clears, so the click right after a keyboard close
  cannot reopen the popup.
- **A resolved alert no longer leaves a dead selection** in ³alerts:
  with the box focused and the selected key gone from the list (alert
  recovered), the view re-anchors to the first row instead of showing no
  highlight and silently ignoring Enter.
- **The ¹fleet status strip (the stack legend) degrades whole entries**:
  nodes that do not fit are dropped entirely with a dim `+N` marker
  instead of clipping the next name mid-word (the one exception: a
  single name wider than the whole strip still clips; the strip reserves
  width for the marker by dropping entries from the tail, and skips the
  marker entirely when nothing fits).
- **fleet.conf survives the machine losing power**: the atomic write
  fsyncs the temp file before the rename, so a crash can no longer
  rename an empty or half-written file into place.
- **Hand-written inline comments on `transport`/`port` (and the free-text
  `cmd`/`token`) lines survive `--save`**: the original line is kept and
  re-emitted verbatim as long as its parsed value still matches the
  node's state; once a value changes, the canonical form replaces it.
  (Orphan lines already kept their raw form.)
- **Config lines that cannot work warn at startup** instead of failing
  silently: a non-numeric `interval`, an unknown `master` value, an
  unparseable `transport`/`port`, a duplicate known key (the later line
  wins), and an unreadable fleet.conf (defaults used) all print one
  stderr line each. A bad-value line stays in the file verbatim; a
  duplicate line is converged away by the next `--save`.
- **Rate thresholds must be positive**: `alert node rx > -5M` (or `> 0`)
  — an always-firing rule — is rejected and lands in the warned
  "unrecognized alert line" bucket instead of silently firing forever.
- **`fleet setup`'s copy-paste fallback lines quote the target**: the
  printed `ssh <target> …` and `ltop fleet --host <target> --save` lines
  wrap anything outside the plain host charset in single quotes, so a
  target with spaces or shell metacharacters pastes safely.
- **The shipped `ltop-serve.user.service` could not do its first start**:
  `ProtectSystem=strict` + `ProtectHome=read-only` left the token dir
  unwritable, so `ltop serve` exited EROFS and `Restart=on-failure`
  crash-looped. Both unit templates carve their write targets back out —
  the fleet daemon's ControlMaster socket dir via `ReadWritePaths=%t`
  (`/run/user`, which always exists) and serve via `StateDirectory=ltop`
  (the next entry covers why the earlier `ReadWritePaths=` attempt was
  not enough).
- **The serve unit still crash-looped on a truly fresh node**: the
  `ReadWritePaths=%h/.local/state/ltop` carve-out is resolved by systemd
  during mount-namespace setup, *before* exec, and fails the whole unit
  when the directory does not exist yet — which is exactly a fresh
  node's first start. With `RestartSec=5` the default start-rate limit
  never trips, so the loop was infinite. (The earlier "verified live"
  claim was tested on a machine where the directory already existed.)
  The unit now uses `StateDirectory=ltop`, which creates
  `~/.local/state/ltop` before the sandbox applies and exposes it
  read-write.
- **Resolved notifications bypassed the anti-storm budget**: the
  hysteresis-clear branch emitted `Clear` before the hourly-cap check
  and the notification dispatcher had no limit of its own, so one
  threshold-flapping rule could send uncapped "resolved" notices
  forever — the budget capped only the fire side. Resolved notices now
  share the same rolling hourly window; the engine state still resets,
  so the TUI stays truthful even when a notice is dropped.
- **The busy-503 drain was not actually bounded at 500 ms**: the accept
  loop set the socket read timeout (5 s) before the busy check, and
  `read_head`'s own deadline only applies *between* reads — a silent
  client's first read blocked for the full socket timeout, so every
  overflow connection stalled the accept thread for 5 s and a slow
  trickle of them could keep new clients out indefinitely. The read
  timeout is now shortened to the drain deadline before answering busy.
- **`--transport ssh --save` could not revert an http node**: the merge
  treated an unset CLI flag as the default value, and `Transport::Ssh`
  (like port 7777) is both the default and a legal explicit choice — the
  old `transport`/`port` lines were silently written back. Explicit CLI
  values are now tracked and override the config; unset values keep it.
- **node-down fired a round later than documented**: the 3-miss
  threshold was additionally gated by the general 2-round hysteresis
  (only new-device was exempt), so the notification landed on the 4th
  consecutive failed round — an unreachable node cannot flap, so the
  extra hysteresis was pure delay. node-down now fires on the 3rd miss
  and clears one round after recovery.
- **Dash-prefixed node targets reached the ssh argv verbatim**: ssh
  parses its argv with getopt, so a `fleet.conf`/`--host` target
  starting with `-` became ssh's own option — positioned after the
  pinned hardening flags and able to override them (worst case, a local
  `ProxyCommand`). `setup` already rejected these; polling does too now
  (the CLI rejects with an error; a config line is refused with a
  startup warning and preserved verbatim in the file).
- **Mirror-interface dedupe missed one-directional traffic**: the gate
  registered an interface only when `rx > 0`, so during an upload-only
  window (`rx = 0`, `tx > 0`) a bonded node's mirrored interface
  double-counted tx. Any interface with traffic in either direction is
  now registered.
- **A 5xx from serve was reported as "not a schema-v1 snapshot"**: the
  http error classification only special-cased 4xx auth failures. A 503
  (busy, prewarm) now reports "node serve overloaded" with the status
  line as the hint, instead of sending the user off to check the schema.
- **An empty serve-token file bricked `ltop serve`**: a truncated or
  half-written token file (crash between create and write) failed the
  `create_new` on every start with a misleading "cannot create token
  file" — and under the unit, restart forever. An existing but empty
  file is now reset 0600 with a fresh token, printed once as on first
  generation.
- **Docs claims corrected**: the stacked-graph chapter said ">8 alive
  nodes fall back to Σ" and skipped the 6–8 regime (declaration-order
  top-5 + a dim "other" band); a `stack_bands` doc comment described a
  traffic-ranked stacking that the code deliberately does not do
  (declaration order was chosen so bands never re-color); and the book's
  Security → Fleet section — which the fleet chapters point at for the
  token threat model — never mentioned serve or the token.
- **Mouse hit-testing could select the wrong row** (review round, proven
  with real SGR sequences through tmux): clicking a nodes row while the
  box was unfocused mapped rows with the focused two-line selection
  geometry against a table drawn one-line-per-row — clicking `n3`
  selected `n2`. Hit-testing now uses the same focus gating and the same
  scroll geometry as drawing, and nodes clicks map against the pre-click
  focus.
- **The ³alerts strip scrolled past its own selection**: it reused the
  nodes-table follow rule (which budgets two lines for the selected row)
  while alert rows are one line tall, so selecting a later alert hid
  earlier rows and left a blank bottom row, and click mapping diverged
  from what was drawn. The strip now has its own one-line follow rule,
  shared by drawing and hit-testing.
- **Wheel and scrollbar drags actually scroll**: both only nudged an
  offset that the next frame's selection-anchoring reverted (with the
  selection on the first row they did nothing at all). The wheel now
  moves the selection (btop-style), and scrollbar paging/dragging moves
  the selection to the top visible row, so the anchor and the viewport
  stop fighting.
- **Stacked-graph identity colors stay put**: colors were indexed by
  position among *alive* nodes, so a node going down re-colored every
  later band. Colors now follow the full declaration order; legend and
  bands agree.
- **HTTP pulls cannot double-count one measurement**: `ltop serve`
  publishes a new snapshot only every node tick, so a manager polling
  faster than that received the same snapshot repeatedly — and each
  arrival advanced the alert hysteresis, letting a single over-threshold
  reading fire (and a single calm reading clear). Commits are now deduped
  by the snapshot's `meta.ts`, which the manager previously ignored.
- **`ltop serve` hardening**: binds only after the first snapshot is
  published (used to answer for ~2 s, and its defensive 503 branch never
  read the request, so clients saw a connection reset instead of 503);
  the accept loop backs off on repeated accept errors (EMFILE used to
  spin a full core); concurrent connection threads are capped at 64;
  request heads have a 10 s total deadline (the per-read timeout alone
  let a 1-byte-per-5 s trickle hold a connection for a day); payload
  bodies are shared by reference instead of copied per request before
  auth; a pre-existing wide-permission token file is normalized to 0600
  and the token file is created 0600 directly.
- **`ltop fleet --once` can alert again**: the single round could never
  satisfy the resident-mode hysteresis, so the alert path was dead and
  the exit code was always 0. Script mode now evaluates with hysteresis
  and node-down thresholds of 1 (`new-device` still needs the resident
  daemon's baseline) and exits 1 when any node failed or an alert fired.
- **A broken pipe can't kill the manager**: `cli_main` restores SIGPIPE
  to its default for `| head`, so `pull_http` writing the request into a
  just-died ssh could take the whole process down with it (reproduced
  1-in-300 under CPU contention); `ltop fleet` re-ignores SIGPIPE and
  alert lines are written through the same guarded `writeln!` as the
  table, so `ltop fleet | head -3` now exits cleanly through the
  documented stop-and-drain path.
- **Config round-trip fixes**: `alert<TAB>…` lines are alert rules again
  (they used to vanish into `extra` silently); a UTF-8 BOM no longer
  disables the first setting; `#` is only stripped as an inline comment
  from numeric/enum values (a token or command containing `" #"` keeps
  it); `--save` rewrites alert lines verbatim so trailing comments
  survive; the fleet.conf temp file is created 0600 (no 0644 window) and
  a failed chmod fails the save instead of renaming a wide-permission
  file into place.
- **Failure classification and misc**: `Stdio forwarding request failed`
  / `open failed` (serve down on an http node) classify as unreachable;
  the remote snapshot's `schema` *value* is now checked, not just its
  shape; the `ssh -W` tunnel argv is canonical (`-W` before the target,
  target once — the old order worked only thanks to OpenSSH's option
  permutation); `--transport/--port/--token` no longer leak into later
  `--host`s; a two-segment node version no longer triggers the false
  "--json missing" warning in setup; `setup --cmd` rejects control
  characters (they would have split the printed force-command line);
  the `ms` column resolves to 8 ms (was quantized at 30 ms, showing 31
  ms for a 4 ms http pull); `alert conn ip` rejects tokens containing
  `@` (they would corrupt the alert key).
- **Docs match the code**: no more "sub-second" beats (floor is 1 s),
  setup no longer claims to report latency, the backoff cap is
  max(interval, 30 s), the request-head cap is 16 KiB, `--once` output
  is a table per round, and the SKILL's http example uses the real
  `transport <node> = http` syntax.


- **The fleet TUI no longer eats keypresses.** The per-node ssh children
  inherited the TUI's stdin and forwarded it to the remote side, so while
  a round was in flight keypresses were swallowed by ssh instead of
  reaching the TUI (measured: four arrow presses, one effect — and rounds
  are in flight most of the time). Children now get `/dev/null` as stdin.
- **The selected node keeps its numbers.** The selection overlay replaced
  the row with other facts, hiding the selected node's rx/tx/procs/conns/
  top talker — exactly the row you selected. The overlay now draws the row
  itself and puts the extra facts on a second line.
- **Popups scroll instead of running off the screen.** The detail popup
  listed every interface (25+ on a Mac, most of them idle) and overflowed
  the terminal; interfaces are now sorted by traffic with idle ones folded
  into a count, and both popups scroll with a ↓/↑ marker and clamp their
  scroll position to the content.
- **Narrow terminals stay readable.** Table columns are kept whole (no
  half-cut headers; the last column shrinks first) and free text is cut
  with an ellipsis instead of running into the border mid-word.
- **`q` no longer waits for the in-flight round.** The stop flag rides
  into the ssh wait loop and kills the child immediately; an interrupted
  round is discarded instead of applied (its error samples would have
  fabricated node-down misses and could fire notifications on exit).
- **Alert re-notifies back off exponentially** (cooldown doubling, capped
  at 16×). Previously four always-dead nodes filled the 20/hour
  notification budget with node-down re-fires, silently dropping new
  alerts' notifications.
- **Snapshot rules freeze while a node is unreachable.** A failed round
  keeps the last good snapshot, and proc/conn rules kept evaluating it:
  alerts re-notified against stale data every cooldown and never
  cleared. A failed round is now "no data" — no hysteresis progress, no
  events — and a refire requires the current round to still hold.
- **`alert conn ip` matches the host exactly.** The remote is "ip:port";
  substring matching made a rule for 192.168.1.1 fire on .10 and .100.
  IPv6 remotes ("::1:443") still work via the same host-part split.
- **`fleet setup` pins one key and sanitizes remote strings.** ssh-copy-id
  runs with `-i <pubkey>` so the installed key is the one whose
  force-command line gets printed; node-controlled strings (hostname,
  remote binary path) are sanitized, and the remote path must pass a
  shell-safe whitelist before being copied into an authorized_keys line.
  The `command -v ltop` probe now runs under the same 20s bound as the
  verify pull.
- **Honest labels and first-frame table.** The process column is now
  `net procs` (processes with network I/O in the sampling window — it
  was silently not the total process count); nodes render a `…` pending
  row from the first frame instead of appearing only after their first
  round; the help text no longer claims failed rows keep the last good
  numbers (the detail popup does).
- **macOS connect timeouts classify as unreachable.** ssh on macOS
  prints "Operation timed out"; it fell through to the generic
  "pull failed" hint. The top-level `--help` also lists the `fleet`
  subcommand now.
- **Resolved notifications name the node.** The message was built from
  the part of the alert key *before* the `@` — the rule text — so a
  clear said which rule resolved but never which node.
- **Hardening sweep (P3):** notifier processes are spawned and reaped
  asynchronously, so a hung `notify-send`/`osascript` can no longer
  stall the poll loop; per-node stdout is capped at 8 MiB (a mis-set
  `--cmd` cannot balloon memory); `fleet.conf`'s atomic write gives its
  temp file a per-process unique name (two saves in one run used to
  collide on `create_new`) and its 0600/preserve-permissions behavior is
  now actually tested; the TUI no longer panics on tiny terminals
  (≤ 5 columns tripped out-of-bounds buffer writes — a 1..=60 × 1..=15
  sweep over all popup states guards it).

### Changed

- **The fleet poll cadence defaults to 2 s** (was 5 s), matching the
  main monitor's tick; the `- / +` ladder and `fleet.conf`'s
  `interval =` key are unchanged (1 s … 60 s).
- **Per-node polling with a fixed beat**: each node is pulled on its own
  schedule and lands as soon as it answers — one slow or dead node (a
  retired mDNS name can cost ~10 s per pull) no longer holds the round;
  the graphs, the round counter and alert evaluation advance every
  `interval` seconds regardless. Failed nodes retry with a growing
  backoff (×2, ×4, … capped at max(interval, 30 s)) instead of hammering every beat;
  **space** pauses polling (in-flight pulls still land), **r** pulls
  every idle node at once, and `-` / `+` retune the beat live. Rate
  rules only evaluate fresh samples, so a node answering slower than the
  beat can neither fire on a stale spike nor clear on stale calm.
  `--once` keeps the pull-all-in-parallel-then-exit semantics. Measured
  against real nodes: with a 10 s stalling node in the list, the CLI now
  prints exactly one table per `interval` (was ~12 s per round at
  interval 2).
- **Least-capability ssh argv**: every pull adds `ForwardAgent=no`,
  `ClearAllForwardings=yes`, `PermitLocalCommand=no` and `-T`, so
  nothing in the user's ssh config can hand the manager's agent, ports
  or X11 to a node, and no `LocalCommand` runs on the manager.
- **serde_json 1.0.157**: picks up the two `RawValue` deserialization
  fixes (RUSTSEC-2026-0649 / RUSTSEC-2026-0650) — fleet parses snapshots
  fetched over ssh, i.e. data from other machines.
- **Quit no longer waits on dying ssh sessions**: after a timeout or
  stop kill, the pull's pipes are drained with a 150 ms cap instead of
  waiting for the remote side to tear the channel down (measured
  ~0.7 s); quitting the TUI/CLI now takes ~0.2 s even with pulls in
  flight (was ~0.75 s).
- Poller hardening: per-node ssh children are killed on pull timeout (no
  orphan accumulation), pipes are read concurrently (a full pipe cannot
  stall the child), ControlMaster/ControlPersist reuses authenticated
  connections across rounds (socket in `XDG_RUNTIME_DIR`, 0600).
- ssh stderr is classified into actionable bilingual hints (missing key →
  setup, host key, key permissions, resolve, unreachable, remote command
  missing/old node, bad snapshot, timeout); details are sanitized and
  truncated before display. A failed row shows the reason and, when it
  fits, the next step; selecting it adds the raw detail and when the node
  last answered, and the CLI prints the full line.

## [0.2.13] - 2026-10-31

### Added

- **btop-style scrollbar for the disks list** — an overflowing DISKS box
  draws a scrollbar in its right edge (`↑`/`↓` arrows, one-row `█` thumb on
  a blank track, focus-independent). The track is interactive: click above/
  below the thumb to page, grab the thumb and drag to scroll (mouse-drag
  events were previously ignored). The wheel already scrolled without focus;
  now the affordance is visible
- **the disks list is keyboard-browsable** — `d` (mounts expand/collapse)
  now also aims the arrow/Home/End/g/G keys at the disks box, waking up the
  scroll-only branch of `jump_selection`; disks never enters the p/c/l focus
  model, so zoom/enter/k are untouched
- **fs type tail in the DISKS device label** — the filesystem type renders
  as a dim ` · ext4` suffix after the device name (identity info that stays
  visible on narrow terminals, where the pretty-alias/mount tail truncates
  first)

### Removed

- **the device tree on macOS** — the DISKS box there now lists mounted
  volumes only. VMs and simulators attach their virtual disks as
  host-visible synthesized devices — often a dozen or more per machine —
  and the host cannot see anything about their internal capacity or usage,
  so those rows would be pure noise (one physical SSD listed 30+ nodes).
  Linux keeps the full tree: a Linux VM's disks never appear as host block
  devices (they are plain files in a filesystem), so the tree reflects real
  hardware — disk → partition → dm with unmounted rows, where LUKS/LVM
  layering is the point. The macOS list falls out of the same source — an
  empty tree falls back to a flat mounted-volumes table (same rows,
  scrollbar, mount expand/collapse and fs-type tail)

### Fixed

- **pid-reuse guard on kill/restart confirmations** — the kill and restart
  dialogs now snapshot the target's command line when they open and
  re-verify the pid against the process ledger before any signal: a process
  that exits while the dialog is open and has its pid recycled can no longer
  route a SIGTERM to an unrelated process (restart relaunches only after a
  verified exit, or directly when the verified process already exited)
- **PageUp/PageDown page by visible height** — they previously stepped 3
  rows, indistinguishable from one arrow press; the page size now matches
  the box's capacity and is reused by the scrollbar's track clicks

### Changed

- **absolute used bytes in the DISKS USED cell** — the cell now reads
  bar + percent + used (dim), e.g. `▓▓░ 3% 12.7GiB`. On macOS the used
  figure comes from `getattrlist(ATTR_VOL_SPACEUSED)` — the same per-volume
  source `df` uses — because statfs' `f_bfree` on APFS is the container's
  shared pool: `total − free` came out identical on every volume of a
  container (400 GiB each on a machine whose volumes actually use
  12.7 / 375 / 1.8 GiB). statfs' container-level total stays as the
  capacity figure (df's Total column matches). The USED column widens
  16 → 21; applies to tree rows and volume rows alike
- **first-run refresh defaults to 2.0s** — `tick_ms` ships as 2000 (was
  1000): plenty for a monitor's cadence, gentler on idle machines. Config
  files that name `tick_ms` explicitly are unaffected, and `+`/`-` still
  steps ±250 ms
- **the DISKS title badge counts mounted volumes, not tracked devices** —
  the old `N dev` was the rate/capacity data-plane size, which on macOS
  includes the always-zero synthesized APFS layer and every mounted
  simulator runtime image (one physical SSD reported as "32 dev"). The
  badge is now `N vol` = devices carrying at least one mountpoint; on Linux
  the tree below still shows the full physical hierarchy
- **CI gains a supply-chain gate and a format gate** — `cargo-deny`
  (RustSec advisories, license allowlist, registry provenance, `deny.toml`)
  and `cargo fmt --check` join the test/clippy matrix; the tree is
  rustfmt-normalized
- the `deploy/aur/.SRCINFO` copy now tracks the PKGBUILD it describes
  (it was a v0.2.4 fossil; the PKGBUILD itself already references
  `v$pkgver`, so per-release regeneration keeps the service-file source and
  checksums aligned)

### Internal

- Tests: scrollbar render (arrows/thumb positions, no-overflow case),
  hit-test and drag-mapping geometry kernels (pure, no shared state), `d`
  key targeting, page-size stepping, jump keys on disks, fstype tail
  rendering, the macOS volumes-fallback list (mounted only, badge count),
  and the pid-reuse verdict matrix

## [0.2.12] - 2026-10-29

### Fixed

- **dim text visibility across themes**: btop's `inactive_fg` is decorative
  by convention, but ltop renders table headers, session labels and tips
  with it — 52 built-in themes sat below a 3:1 contrast ratio and three
  (everforest-dark-hard/-medium, gruvbox_material_dark) shipped an
  inactive_fg identical to the background (invisible). The palette now
  enforces a WCAG 3:1 floor at load: dim is blended toward the text color
  until it reads, capped short of plain text so the hierarchy survives.
  Applies to builtins, `--theme` files and omarchy hot reloads alike;
  transparent-background themes are left untouched (not measurable)
- **on-palette accent fallback**: 27 built-in themes ship without
  `graph_text`, silently leaving IPs, clock and values in the Dracula
  fallback cyan. `graph_text` now falls back to `main_fg`, then `title`
- omarchy-void shipped without `main_fg` and silently inherited the
  Dracula text color
- `--theme <file>` failures no longer fall back silently: a warning names
  the file that could not be loaded
- unattributed connections (macOS: other users' / system sockets, the
  `NO_UID` sentinel) now group and label as `n/a` instead of printing the
  raw `uid:4294967295`; documented in the FAQ alongside `sudo ltop`

### Changed

- **selection/expansion contrast is theme-derived, not hardcoded**: the
  two-line selection overlay sweeps the download-gradient hue over the
  theme background until it is both visible against the row background
  and readable under its span colors (previously a fixed 12% wash that
  vanished on themes whose gradient start ≈ the background); the left
  anchor bar falls back to a readable fg when accent blends into the
  wash. Expanded CONNS aggregate rows and tracked/pinned rows (CONNS,
  PROCS, LAN) now keep their hue but move luminance until the theme text
  reads at WCAG 3:1, and their foreground picks the better-reading of
  the theme's two anchors instead of hardcoded black/white
- eBPF helper updated to aya 0.16 (aya-obj unified at 0.6; no API changes)
- **udp snapshots carry a schema version** (`"v":1` leading field);
  `ltop --dump` shows the running daemon's version, so a stale helper
  left behind by PATH shadowing (`/usr/local/bin` before `~/.cargo/bin`)
  becomes detectable. Pre-versioning helpers (≤0.2.11) read back as none

## [0.2.11] - 2026-10-25

Docs-site performance and a LAN-box usability closure: the macOS privacy
hint now tells you the fix, chapter images are natively rendered at small
size, and the AtomGit mirror joins the documented channels.

### Added

- **LAN box hint when macOS gates neighbour MACs**: the box now shows an
  actionable dim footer — `ltop lan-setup` restores real MACs (no root) —
  instead of only describing the restriction; it also renders when the
  RTM scan has populated mac-less rows (list non-empty), the state users
  actually hit. Clears itself once the snapshot agent supplies MACs
- AtomGit mirror documented as a channel: clone URL in the installation
  chapters (en/zh) and the skills pages (China-network friendly)

### Changed

- **Chapter screenshots natively rendered at small size**: the
  introduction and tui chapter images are real terminal captures
  (asciinema + agg glyph rendering, text crisp) shipped as lossless WebP
  — pixel-identical, 3.3× smaller than the previous PNGs (intro
  107→33 KB, tall 135→37 KB, wide 161→49 KB)
- lan-setup reminders in the README quick-install (en/zh) and the site
  quickstart step 1
- compat chapter (en/zh): documented the known-key config fallback
  limitation

## [0.2.10] - 2026-10-24

Tech-debt and QoL line: long-window `report` no longer loads whole capture
files, real MAC addresses on macOS behind the 27 privacy gate, ledger and
config hygiene.

### Added

- **`ltop lan-setup` (macOS)** — installs a per-user launchd agent that
  rotates `arp -a -n` / `ifconfig` snapshots every 30 s via Apple platform
  binaries, so the LAN and NET boxes show real neighbour and interface MACs
  on macOS 27 (which gates that data by responsible-process attribution ×
  platform signature: even Apple-signed `arp` run from an app comes back
  empty, and `getifaddrs` MACs read `02:00:00:00:00:00`). No root, no
  entitlements; `--remove` undoes it; missing/stale snapshots fall back to
  the previous in-process paths. `ltop lan-setup --remove` reverts cleanly
- **eBPF sk_ino invalidation** — `kprobe/inet_sock_destruct` clears the
  sk→inode cache when a socket dies, closing the low-probability
  mis-attribution after SLAB address reuse that the 0.2.7 audit documented
  (kernels without the symbol fall back to the old LRU-eviction semantics)

### Changed

- **`ltop report` streams** — snapshots are aggregated line-by-line instead
  of materialized; a 7-day × 5 s window (~120 k snapshots) no longer sits
  fully in RAM (OOM risk on long watch captures). Output is byte-identical
  (equivalence test pins both paths)
- **proc ledger keyed by pid with generation reset** — a process renaming
  itself no longer splits into two ledger rows (name follows the latest
  comm), and a pid reuse zeroes the old generation's counters instead of
  silently mixing them
- **config writes are atomic** (same-dir tmp + rename) and unknown keys /
  comment lines are preserved verbatim across saves instead of being
  silently dropped
- **CLI usage errors follow one convention** — `ltop[ sub]: <message>
  (try --help)`, bilingual per the user's language setting, exit code 1
- **udp writer switch clears `last_inodes`** — the detail panel no longer
  lists inode rows from a previous ltop-bpf generation after it takes over

## [0.2.9] - 2026-10-24

Network & security audit across all four release targets (Linux/macOS ×
x86_64/aarch64) — terminal-escape hardening for every CLI output path, LAN
spoofing protections for hostname resolution, macOS disk-accounting fix
(rusage offsets), privilege & supply-chain hardening.

### Fixed

- **mac PROCS disk columns were wrong (and the rusage buffer overran)**:
  `proc_pid_rusage` writes 160 bytes for rusage_info_v2 but the buffer was
  152 and the offsets one field off — every call overran the stack buffer by
  8 bytes, and the displayed Σ read / Σ written were actually
  child-elapsed-time and the read total. Offsets pinned against the SDK
  header (read @144, write @152, buffer 168) and live-verified against a
  dd writer (6 GB written reported correctly; the old code reported 0/0)
- **Terminal escape injection via CLI outputs** (`--replay`, `report`,
  `--dump`): strings from external JSONL files (process names, hostnames)
  and from the LAN (mDNS/NBNS hostnames, local process comms) were printed
  raw by the non-TUI paths — an ESC sequence in a hostile JSONL or hostname
  could clear the screen, overwrite the clipboard or fake prior output. All
  CLI text output now passes a control-character filter (the TUI itself was
  already safe through ratatui)
- **LAN hostname spoofing hardened**: mDNS replies must now come from the
  queried address AND carry a per-query randomized transaction ID
  (previously a fixed 0x6c74 was sent and replies from anyone were
  accepted); NBNS likewise randomizes its ID (was fixed 0x2a2a)
- **Watch captures and monitoring logs are created 0600**: they hold full
  connection endpoints, process names and hostnames — previously
  umask-dependent 0644, readable by other users on shared-home hosts
- **CSV export hardening**: fields starting with `=` `+` `-` `@` get a
  leading apostrophe (spreadsheet formula injection), fields containing
  newlines are quoted (row-break injection)
- **RTM_GET reply parsing bounds** (mac): the sockaddr walk now checks the
  full 4-byte header before reads, and the probe loop is bounded at 64
  iterations (a route-broadcast storm can no longer spin it)
- **`/run/ltop/udp.json` reads are capped at 8 MB** — defense in depth on
  the root-written snapshot the unprivileged TUI parses
- **The recording-finish message prints after the alternate screen closes**
  (it used to be discarded together with the screen, so the log path was
  never visible)

### Hardening (supply chain / privilege)

- **systemd unit sandboxed**: NoNewPrivileges, ProtectSystem=strict with
  ReadWritePaths=/run/ltop, ProtectHome, PrivateTmp, kernel-interface
  protections, and CapabilityBounding/Ambient = CAP_BPF + CAP_PERFMON +
  CAP_SYS_RESOURCE (previously an unhardened root service)
- **All GitHub Actions pinned to commit SHAs** (previously mutable tags,
  referenced from jobs holding the tap/deploy tokens)
- **Workflow permissions least-privileged**: CI read-only, release build
  jobs read-only with contents:write scoped to the release job only;
  TAP_TOKEN no longer left behind in the runner's .git/config nor executed
  under `set -x`
- Release builds use `--locked`

### Internal

- macproc cfg hygiene: mac-only FFI declarations and functions are now
  gated — Linux builds no longer carry un-gated extern declarations, and
  the module-wide dead-code allow is narrowed to per-item
- Tests: 148 passing (141 in 0.2.8), zero warnings on Linux and macOS
  builds

## [0.2.8] - 2026-10-24

macOS resilience for display sleep / long idle, plus chart stability —
NET/CONNS no longer zero out and wedge after idle, stalled subprocesses can
no longer freeze a sampling tick, and rate charts no longer reset on a
transient sampling miss.

### Fixed

- **NET/CONNS no longer die after display sleep or long idle (macOS)**
  - App Nap is disabled for the whole process (NSProcessInfo user-initiated
    activity, letting the system still sleep): an idle ltop is no longer
    throttled or suspended, so the sampling tick keeps running across idle
    periods
  - `nettop` invocations now run under a 1.5 s budget with SIGKILL on
    overrun — `Command::output()` had no timeout, so a single stalled nettop
    (the first call after wake can take seconds) froze the entire sampling
    tick, taking CONNS and PROCS with it; failure clears the rows and lights
    the stale badge, and the next tick self-heals
  - NET interface state survives a missed sampling round (per-interface
    `netstat` budget timeout): rates, chart history and the alive Σ are kept
    frozen instead of being zeroed
- **Rate charts no longer reset on a transient sampling miss (NET box)**
  - root cause: interface-state retention wiped everything absent from the
    current round — one missed round erased the chart history AND dropped
    the selected interface, re-picking a different one (the "trace suddenly
    disappears and resets / left side vanishes while a new chart jumps in"
    symptom)
  - a wholly failed round now changes nothing; a single interface missing
    for up to 20 rounds keeps its history frozen with the selection stable,
    and re-joins with a true counter delta across the gap
  - sustained absence (> 20 rounds) still evicts state — including
    `base_totals`, which previously never pruned
- **Rate charts scale to a damped peak (NET & DISK I/O, both platforms)**:
  the auto-scale used the visible-window maximum, so a single spike sample
  (reconnect burst, IOPS flurry) multiplied the scale several times and
  flattened the whole existing trace to the floor until the spike slid out
  of the window — reading as "the chart suddenly resets" or "the left side
  vanishes while a new chart jumps in". All four charts now scale to a
  damped peak that rises instantly and decays ×0.97 per sample, so a spike
  towers briefly and the baseline rescales back smoothly

### Internal

- Tests: 146 passing (141 in 0.2.7), zero warnings on Linux and macOS
  builds

## [0.2.7] - 2026-10-24

macOS bug fixes plus TUI experience changes — grouped settings panel with
guarded record/kill hotkeys, complete Chinese translations, CJK-safe popup
layout, and zoom / CONNS grouping fixes.

### Fixed

- **`--replay` now understands every session log the app itself writes**
  - Bare `--replay` discovers all three session-file prefixes: watch captures
    (`ltop-session-*`), TUI monlog (`ltop-log-*`) and legacy bare `session-*`;
    the state dir now comes from `log::log_dir`, deleting the byte-identical
    `replay::log_dir` copy
  - Headers accept both `watch_start` (watch) and `session_start` (monlog):
    watch captures no longer show host `—`, start 1970-01-01, interval 0s
  - Disk keys accept `disk_read`/`disk_written` (current schema) alongside
    legacy `disk_r`/`disk_w`: the Σ read/Σ written columns no longer stay 0
  - New end-to-end test feeding real `watch` output through `--replay` (the
    old tests pinned legacy-format fixtures only and could never catch this)
- **`--theme <file>` actually works again**: the flag is whitelisted in the
  CLI and documented in usage; a file passed this way takes priority over the
  saved-theme restore (in 0.2.6 the flag exited with `unknown option` while
  the README advertised it)
- **`parse_hex` rejects non-ASCII theme values**: a corrupt or hostile theme
  file can no longer trigger a char-boundary panic before the panic hook is
  installed
- **Global kill key `k` respects `allow_global_kill`** (default off): with
  the toggle off, the key can no longer SIGTERM the selected row without
  confirmation — the footer hint already hid with the toggle, behaviour now
  matches; the detail-panel `k` → confirm path is unaffected
- **Settings panel row misalignment**: inserting the recording row shifted
  every handler below it by one — cycling "recording" changed the log
  interval, cycling "global kill key" changed the tombstone TTL, and the last
  row (conns proc groups) did nothing. All 14 rows now act on their own
  value, recording (same path as the `L` key) and global kill are operable
  from settings, and a regression test pins the mapping
- **Hybrid graph seeds the first segment from the first sample** (matching
  the Line branch): a descending first sample no longer notches the area
  outline; regression test added (the old `[0,100]` fixtures started at 0
  and masked it)
- **Grid spare-height routing fixed**: spare rows go to the CONNS/PROCS boxes
  themselves (the old code used a within-pair column index as a grid row
  index, sending spare height to the wrong box once CONNS was hidden)
- **`cargo clippy --all-targets` back to zero warnings**: a duplicated and a
  missing `#[test]` attribute fixed — the Solid-mode regression test had
  never been running; two more test-code warnings cleaned up
- **Linux CONNS degradation is visible**: a rejected netlink dump (missing
  INET_DIAG/UDP_DIAG config, SELinux policy) lights a ⚠ badge with the
  kernel errno in the CONNS title instead of silently emptying the box
- **mac CONNS/PROCS degradation is visible**: a failed nettop spawn clears
  the stale flows and lights a stale badge (it used to freeze last round's
  rows with zeroed rates and no signal)
- **`watch --stop` sentinel responds at slice granularity**: with
  `--interval 3600`, "stop as soon as it appears" no longer lags up to a full
  hour (help text now holds)
- **Session file names get a `-<pid>` suffix**: two instances started within
  the same second no longer truncate each other's file (the truncated writer
  kept writing at its old offsets, producing NUL-sparse files that report
  counts as skipped); parsers, purge and discovery accept old and new names
- **report active-time caliber corrected**: a name counts once per snapshot —
  same-named multi-process sets (chrome/nginx workers) no longer multiply
  `active_s` by the worker count; `active_s` = (samples − 1) × interval
  (the first sighting is the baseline), so it can no longer exceed the
  window's wall-clock span
- **replay busiest intervals divide by actual dt**: paused/stalled stretches
  no longer inflate the rate by the pause factor, aligning the column with
  the per-process peak (`peak_net_bps`) caliber
- **mac netstat leak fixed**: unfinished `netstat -I` children are SIGKILLed
  when the 500 ms budget expires (previously every stalled interface leaked
  one thread + child per tick, unbounded over long sessions)
- **LAN sweeps clamp huge subnets**: host enumeration truncates to a /22 —
  a /8 VPN no longer builds a 16.7-million-address Vec and near-deadloops the
  sweep thread each interval; gateway membership now uses mask arithmetic
- **mac RTM subnet scan runs only when the ARP table is privacy-blocked**, and
  no longer clears MACs it already has (the MAC column stopped flickering on
  every scan cycle)
- **ARP broadcast entries detected by the all-f MAC**: on /23+/8 subnets
  `.255` is a legal host and is no longer dropped by the last-octet
  heuristic
- **Double-click detail guarded**: aggregate parent rows (already toggled by
  the first click, id is a hash) and LAN rows no longer open a bogus
  "connection is gone" / empty detail popup; the field cursor resets on open
- **Search expands CONNS groups only when CONNS is the search target**: a
  procs-targeted search no longer flattens unfiltered CONNS groups
- **FS blacklist adds afp/webdav/glusterfs/ceph/cephfs/lustre/ocfs2**: a
  stale network mount's minute-long `statvfs` can no longer freeze the whole
  UI tick (disk sampling runs on the UI path)
- **`watch --duration` unit multiplication is checked**: an oversized value
  no longer wraps into a wrong short duration and exits silently (release
  builds have no overflow checks)
- **ltop-bpf single-instance lock moves ahead of load/attach**, keyed by the
  output file name: a systemd/manual race no longer transiently double-attaches
  every probe, and two instances writing different snapshot files can coexist
- **Chinese translations completed** for the confirm kill/restart dialogs,
  help panel intro and keys header, zoom footer, detail panel hints
  (track/copy/close/kill/start), process state fields (running/exited) and
  the main footer key labels (`quit`/`menu`/`boxes`/`zoom`/`kill`)
- **CJK-aware popup layout widths**: every width computation in the help
  panel, detail panel (label column, command wrapping, hint rows) and the
  settings config-path truncation now measures terminal display width
  (unicode-width, CJK = 2 columns) instead of char count, and the help popup
  width includes the data-caliber header lines — Chinese text no longer
  overflows and gets clipped (the "help panel shows half the information"
  case)
- **CONNS proc groups no longer fragment when connections are tracked**: the
  tracked-row pinning floated individual connections to the top in pin
  order, shredding same-name process groups into several separate trees
  (each with its own Σ header); a tracked connection that had since closed
  floated its tombstone — carrying the process's stale comm — into the mix.
  Under Proc sort the display now works on whole groups: a group containing
  tracked connections is hoisted as one unit, tracked rows stay highlighted
  inside their group, and same-key tombstones merge back into their group;
  other sort orders keep the old pin-to-top behavior. Regression test
  included
- **Zoom exits only via `z`; `Esc` inside zoom clears just the box focus**
  and stays full-screen (the zoom footer now shows `z` exit zoom and
  `esc` unfocus). Previously `Esc` tore down zoom and focus together, so a
  clean full-screen view without the focus highlight was unreachable.
  Regression test included

### Added

- **`allow_global_log` config (default off)** gates the global record hotkey
  `L` so an accidental Shift+L never starts writing a session log; recording
  remains available via `--log` and the settings panel. The settings popup is
  now grouped into labeled sections (general / graphs / recording / lan /
  conns & procs) with the new toggle in the recording group

### Changed

- The full snapshot is only built while recording: `from_app`'s per-connection
  formatting and String clones no longer run every tick with `--log` off
  (a wasted full round of allocations at the default 250 ms tick)
- The eBPF `sk_ino` LRU's known limitation (low-probability mis-attribution
  after SLAB address reuse) is documented in source; the functional fix
  (invalidation probe or per-packet revalidation) is tracked in the roadmap
- Docs aligned with the implementation: quickstart uses a single-file report
  example (report takes exactly one file — the glob example errored on its
  own once a directory held two logs); crash-safe wording narrowed to
  process-crash-safe (per-line appends, no fsync — power loss is not
  covered); the `active_s` description matches the new caliber

### Internal

- Tests: 141 passing (132 in 0.2.6), `cargo clippy --all-targets` zero
  warnings

## [0.2.6] - 2026-10-23

### Added

- **detail 面板鼠标交互** — 单击字段行移动字段游标(与 ↑↓ 等价),双击字段行
  复制该字段值(OSC 52,ssh 下直达本地剪贴板),滚轮逐字段步进,点击弹窗外
  关闭面板
- **NET 图表比例耦合**(opt-in,默认关)— `net_graph_coupled = true` 后,
  上下行差距达 `net_graph_scale_ratio` 倍(默认 5,可配 2–20)时,小方向的
  图表按真实比例占图表高度(小窗保底 1/2,高图 1/3),头部显示缩放徽标,
  不再把微小的反向流量放大成与主方向相同的波形
- macOS:CONNS 归属名回退链补 kinfo p_comm——proc_pidpath 对 launchd
  常驻进程(如 brew services 的 syncthing)返回 0 时,该进程的连接分组
  不再显示 "?",正确显示进程名

## [0.2.5] - 2026-10-23

### Added

- **Documentation website** — landing page, gallery, skills page, roadmap and
  an mdBook manual (12 chapters, English with a full Chinese mirror),
  deployed to GitHub Pages; the README is slimmed to pitch + quick start with
  the deep details moved to the site (layout, eBPF internals, data plane,
  compatibility matrix, comparison, FAQ)
- **31 Omarchy themes merged into the built-in library** — each theme's
  effective btop palette, selectable in the theme menu as `omarchy-<name>`;
  builtin themes 41 → **72**
- `ltop watch --retention <DAYS>` — purge old capture files at start
  (default 7 days, `0` = keep forever)
- `proc_exit_retention_min` config — evict exited-process ledgers after
  N minutes (default 30, `0` = keeps the old keep-forever behavior)
- `scripts/soak.sh` — long-run memory soak harness (55 min runs, RSS flat)

### Changed

- **macOS NET box**: per-interface `netstat -I` queries now run in parallel
  under a 500 ms total budget, and `awdl0`/`llw0` are excluded (their kernel
  queries stall). `watch --duration 2s` completes in ~3.3 s where it took
  6–13 s; en0 counters verified against `netstat` ground truth

### Internal

- Resource audit closed: every ledger, cache and history is bounded or
  evicted (proc ledger, io_prev, watch files were the three unbounded ones;
  charts, tombstones, monlog retention, eBPF LRU maps and LAN neighbours
  verified bounded); 55-min soak with flat RSS
- Tests: 132 passing on Linux, clippy clean

## [0.2.4] - 2026-10-23

### Added

- **`ltop watch`** — headless capture to schema-v1 JSONL: reuses the TUI
  sampling layer (`--interval`, default 5 s), stops on `--duration`
  (`10s`/`5m`/`2h`), a `--stop` sentinel file (consumed on sight), or SIGINT
  (graceful: the last snapshot lands in the file). Output defaults to
  `~/.local/state/ltop/ltop-session-<ts>.jsonl`, separate from the TUI
  monitoring log and exempt from its retention purge. `--proc <name>` focus
  mode records only matching processes and their connections (tracked by
  name, so a restart that changes the pid keeps the timeline continuous).
  Line-by-line appends are crash-safe; no root required.
- **`ltop report <file>`** — window summary of a watch capture or a TUI
  monitoring log (same schema): per-process window sums (window
  differencing across pid restarts), peak rates (UDP peaks derived from
  row deltas), active time and last alive/exited state; per-connection
  sums/peaks/lifetimes keyed by inode (macOS synthetic flow hash), vanished
  connections keep their last known totals; NIC-scope global totals and the
  peak interval. Filters: `--top N` (default 5, by traffic), `--proc`
  (substring, or glob when it contains `*`), `--fields
  net,udp,disk,conns`, and `--json` for a ~2 KB machine-readable summary
  (a 10-minute watch costs ~40k tokens to poll via `--json` vs ~1k as a
  report — about 97% fewer). Old `session-*` logs (v1, procs-only) are
  rejected with a pointer to `--replay`; arbitrary queries stay with `jq`.

### Removed

- **`loli` alias retired** — the out-of-the-box `loli` symlink (a leftover
  from the original *localist top* naming) is no longer shipped: release
  tarballs, the Homebrew formula and the AUR package stub all drop it.
  The invoked-name mechanism stays: `ln -s ltop <name>` gives any alias
  version-correct `--help`. Existing installed symlinks keep working
  (brew upgrade cleans the formula-owned one); nothing is uninstalled
  retroactively.

### Changed

- Snapshot structs now derive `Deserialize` (report reads back what
  watch/monlog wrote); `meta.version/os/arch` became `String` (same JSON).
- **CLI messages are bilingual**: English by default; setting `lang = zh`
  in `config.conf` switches usage text, errors, finalize messages and the
  report/replay tables to Chinese — consistently across `watch`, `report`,
  `--replay` and the monitoring-log notice (previously the new subcommands
  printed Chinese-only while the TUI `--help` was English-only). The
  privileged helper `ltop-bpf` (journal-facing) and all JSON output keys
  stay English.

## [0.2.3] - 2026-10-23

### Added

- **AI-friendly interfaces**: `ltop --json` emits a schema-versioned
  structured snapshot (all five domains, rates included, platform semantics
  like macOS MAC sanitization marked); `ltop --schema` is the versioned
  machine-readable field reference; an agent skill
  (`docs/skills/ltop-observe/SKILL.md`) packages diagnostic recipes.
- **Monitoring log v2**: full-domain JSONL snapshots sharing the `--json`
  schema (was PROCS-only); `log_tracked_only` filters the procs array.

### Changed

- Added `serde`/`serde_json` dependencies for the snapshot/log serialization.

- **OSC 52 copy in the detail popup**: ↑↓/jk moves a field cursor, `y`
  copies the selected value to the terminal clipboard (works over SSH, no
  X11/Wayland dependency); hint row shows `[y] copy`.
- **Home/End/g/G jump**: focused lists jump to first/last row (top/bottom
  for scroll-only boxes); guarded against the SSH ghost-modifier sequences.
- **Alive Σ in the NET box**: since-interface-up totals shown beside the
  resettable session Σ (the underlying counters were already collected).
- **GraphMode::Block**: seamless half-block bars as a non-default graph
  style (graphs menu only; the `n` cycle keeps the original five).
- **Renamed** the monitoring log to `ltop-log-<ts>.jsonl` (old
  `session-*` files still read and purged) and the module to `log`.

### Fixed

- mac detail popup showed `-` for exe/cwd: now sourced from
  `proc_pidpath` / `PROC_PIDVNODEPATHINFO`.

## [0.2.2] - 2026-10-22

### Fixed

- Help panel showed a hard-coded "localist top v0.1.0"; the version now
  follows the build (`CARGO_PKG_VERSION`) and the branding is consistent
  ("ltop") across the help panel, `--help`, replay output and doc comments.

## [0.2.1] - 2026-10-22

### Added

- **macOS support (Apple Silicon & Intel)** — all six boxes run natively:
  PROCS and CONNS poll `nettop` (per-process rows and per-socket flows,
  TCP and UDP in one spawn), CONNS attribution scans the caller's own
  sockets via libproc, DISK reads IOKit IOMedia statistics plus per-process
  rusage disk I/O, LAN parses `arp -an` and the default route. Verified on
  hardware (macOS 27, MacBook Air). macOS has no eBPF: counters are
  cumulative per live socket, so traffic completing within one sampling
  tick is not counted; other users' connections are not attributed (`n/a`).
- Release tarballs for `aarch64-darwin` and `x86_64-darwin` (ltop + loli
  symlink; ltop-bpf stays Linux-only), CI runs the full suite on a macOS
  runner.

## [0.2.0] - 2026-10-21

### Added

- **aarch64 (arm64) Linux support** — the eBPF probes gained an arm64 pt_regs
  branch (syscall args in x0-x7, retval in x0, libbpf-style `__TARGET_ARCH_*`
  defines passed by build.rs), release tarballs ship for both
  `x86_64-linux` and `aarch64-linux`, CI runs the full suite natively on an
  arm runner, and the architecture guard now accepts aarch64.
- Verified end-to-end under QEMU aarch64 emulation (Ubuntu 24.04 arm64,
  kernel 6.8): all ten probes attach and per-pid/per-inode accounting matches.

## [0.1.3] - 2026-10-21

### Changed

- Internal paths renamed for consistency: config `~/.config/ltop/`, state &
  logs `~/.local/state/ltop/`, eBPF snapshot `/run/ltop/udp.json` (was
  `localist-top` / `lanmon`). Existing config and monitoring logs migrate
  automatically on first start; the GitHub v0.1.2 release is superseded by
  this one.

## [0.1.2] - 2026-10-21

### Fixed

- wide/tall layouts: the two charts could balloon to 4/5 of the screen height
  on tall terminals when the lists had little content; the graph area is now
  capped at half the screen and surplus rows flow to the lists.
- Release binaries are now built on a glibc 2.35 baseline (ubuntu:22.04) —
  the 0.1.1 binaries required GLIBC_2.39 and failed on older distributions.
- `ltop --dump | head` no longer panics on pipe close (SIGPIPE restored).

### Added

- Live Omarchy theme following, opt-in: `--follow-theme` (or
  `theme_live_follow = true` in the config; off by default). While in the
  `omarchy` follow mode, re-writing the desktop theme (e.g.
  `omarchy-theme-set`) hot-reloads ltop's palette within one tick — verified
  on the real desktop across three theme switches.

### Changed

- The crates.io crate is **`ltop`** (`cargo install ltop`). A one-off
  `localist-top` crate with the same 0.1.2 source was published briefly and is
  yanked; on-disk config/log paths are unchanged.

## [0.1.1] - 2026-10-21

First public release.

### Added

- Six-box btop-style TUI (NET / LAN / DISK I/O / DISKS / CONNS / PROCS) with three layouts (classic / wide / tall), 41 embedded btop themes plus Omarchy theme following, and an English/Chinese bilingual interface.
- eBPF network accounting for TCP+UDP via the privileged `ltop-bpf` helper: per-pid and per-socket-inode ledgers, kprobe-attached send/recv probes (v4+v6), secondly snapshots to `/run/lanmon/udp.json`; the unprivileged TUI diffs the snapshots. Degrades silently when the helper is absent.
- LAN neighbour discovery (passive ARP + UDP knock + mDNS/NetBIOS/reverse-DNS hostname resolution), per-neighbour connection count/rate/Σ byte display, and `enter` to pin a neighbour to the top while filtering CONNS to that peer.
- CONNS process grouping (`proc` sort): same-name processes grouped with `▸/▾` collapse/expand via `enter`/`←`/`→`/mouse, search auto-expands, group state persisted in settings.
- Single-focus model: `p`/`c`/`l` light procs/conns/lan exclusively (keys and mouse clicks alike); selection follows the entity across re-sorts in all three list boxes.
- Monitoring log & replay: `L` records per-pid ledgers to JSONL, `--replay` reports session deltas, `--csv` export; `--dump` for one-shot diagnostics.
- `cargo test` suite: 95 tests (unit, rendered-frame TestBackend, live netlink+snapshot integration); clippy clean across all targets.
- `-h`/`--help` and `-V`/`--version` on the shipped binaries (`ltop`, `ltop-bpf`); help follows the invoked name, so the bundled `loli` symlink (alias, shipped in release tarballs and the AUR package) reports as itself.

### Notes

- x86_64 Linux only; a launch check aborts with a clear message on other architectures.
- Data scopes differ by design (PROCS = payload via eBPF; NET box = NIC bytes incl. headers/retransmits) — see the in-app help panel and README "Data scopes".

[Unreleased]: https://github.com/uMaj35ty/ltop/compare/v0.3.2...HEAD
[0.3.0-beta]: https://github.com/uMaj35ty/ltop/releases/tag/v0.3.0-beta
[0.3.0]: https://github.com/uMaj35ty/ltop/releases/tag/v0.3.0
[0.3.1]: https://github.com/uMaj35ty/ltop/releases/tag/v0.3.1
[0.2.13]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.13
[0.2.12]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.12
[0.2.11]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.11
[0.2.10]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.10
[0.2.9]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.9
[0.2.8]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.8
[0.2.7]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.7
[0.2.6]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.6
[0.2.5]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.5
[0.2.4]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.4
[0.2.3]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.3
[0.2.2]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.2
[0.2.1]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.1
[0.2.0]: https://github.com/uMaj35ty/ltop/releases/tag/v0.2.0
[0.1.3]: https://github.com/uMaj35ty/ltop/releases/tag/v0.1.3
[0.1.2]: https://github.com/uMaj35ty/ltop/releases/tag/v0.1.2
[0.1.1]: https://github.com/uMaj35ty/ltop/releases/tag/v0.1.1
