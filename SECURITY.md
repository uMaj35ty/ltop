# Security Policy

ltop is a local-first monitoring tool: the TUI runs unprivileged, reads
local kernel interfaces, and — only when you enable it — uses a privileged
eBPF helper plus active LAN probes. This document describes the supported
versions, how to report vulnerabilities, and the boundaries of the threat
model.

## Supported versions

Only the latest release line receives security fixes:

| Version | Supported |
| --- | --- |
| 0.2.x (latest) | ✅ |
| 0.3.0-beta (pre-release) | ✅ — fixes land on the branch |
| older | ❌ — please upgrade |

## Reporting a vulnerability

Please use **GitHub Private Vulnerability Reporting**
(Security → Report a vulnerability) — do not open a public issue for
something exploitable. Include the affected target (Linux/macOS ×
x86_64/aarch64), a reproduction path, and your assessment of impact.

You will get a response within 7 days. Fixes land in the next patch/minor
release; you will be credited in the release notes unless you prefer
otherwise.

## Threat model and boundaries

### Process privileges

- **The TUI runs unprivileged.** All kernel data comes from interfaces any
  process may read (`/proc`, `getifaddrs`, PF_ROUTE/netlink dumps, ephemeral
  UDP sockets). Killing/relaunching is limited to your own uid by the
  kernel.
- **`ltop-bpf` is an explicit, root-only helper** (systemd service). It
  attaches kprobes, needs `CAP_BPF` + `CAP_PERFMON` (+ `CAP_SYS_RESOURCE`
  on kernels < 5.11), and writes one snapshot file. The shipped unit
  sandbox it: `NoNewPrivileges`, `ProtectSystem=strict` with only
  `/run/ltop` writable, `ProtectHome`, `PrivateTmp`, kernel-interface
  protections, and a bounding set with no `CAP_SYS_ADMIN`. It holds no
  listening sockets and makes no network connections.

### Data on disk

- Session logs (`~/.local/state/ltop/`) record connection endpoints,
  process names and hostnames and are created **0600**.
- `/run/ltop/udp.json` is **world-readable by design** (the unprivileged
  TUI reads the root-written snapshot). It contains per-process/per-socket
  byte totals only — on multi-user hosts this is visible to every local
  user; keep that in mind before deploying the helper on shared machines.
- No telemetry: ltop never sends data anywhere beyond your own LAN probes.
  There are no update checks, no analytics, no phones-home.

### Network behavior (LAN-active features)

The LAN box queries the local network: unicast mDNS, NetBIOS node-status
and reverse-DNS lookups per neighbour, plus a configurable UDP "knock"
sweep (one empty datagram to discard port 9 per subnet host, ≤ 1022 hosts,
default every 60 s, toggleable). Replies are parsed defensively: transaction
IDs are randomized per query and validated together with the source
address; the parsers are bounds-checked pure Rust with fuzz-resistant
fallbacks. The TUI renders untrusted strings through ratatui (control
characters dropped), and the CLI output paths sanitize them explicitly.

### `ltop fleet` (SSH multi-node aggregation; 0.3.0-beta)

- **Key-only, batch-mode.** Every pull runs `ssh -o BatchMode=yes` —
  password auth cannot hang the poller because it cannot happen at all.
  ltop never stores, asks for, or forwards passwords or key passphrases;
  the one-time key installation (`ltop fleet setup`) hands the terminal
  to `ssh-copy-id` and any password prompt belongs to ssh, not ltop.
  There is no `password =` field in `fleet.conf` and none will be added.
- **Least-capability argv.** Every pull runs ssh with
  `ForwardAgent=no`, `ClearAllForwardings=yes`, `PermitLocalCommand=no`
  and `-T` (no TTY), so nothing in the user's ssh config can hand the
  manager's agent, ports or X11 to a node, and no `LocalCommand` from
  `~/.ssh/config` runs on the manager. A pulled snapshot is the only
  thing that comes back; there is no channel back into the manager or
  onward to other hosts.
- **No credential library.** fleet shells out to the system `ssh` binary;
  there is no in-process SSH implementation. Host-key verification is
  never relaxed: there is no `StrictHostKeyChecking=no` convenience flag,
  and first-contact fingerprint confirmation happens interactively in the
  user's own ssh session.
- **The manager key is the blast radius.** Whoever holds the fleet key
  can read metrics from every node it is installed on. The recommended
  hardening (printed by `fleet setup`) is a per-node *force-command*
  authorized_keys line locked to exactly `ltop --json` with port/agent/
  X11 forwarding disabled — a leaked key can then only read metrics.
- **Control surface is copy-only.** The `c` key copies a
  `ssh <node> 'kill <pid>'` line to the clipboard (OSC 52). ltop itself
  never executes anything on a node beyond the read-only snapshot
  command. Decide in fleet, act in your own terminal.
- **The HTTP second source (`ltop serve`) is token-gated and
  loopback-first.** Nodes can expose the same snapshot over HTTP instead
  of an ssh-pulled `ltop --json`: `ltop serve` binds `127.0.0.1` by
  default and requires `Authorization: Bearer <token>` (constant-time
  compare; the token is 128 bits of OS randomness, stored 0600 in the
  node's state dir, printed once at generation). The manager reaches a
  loopback-bound serve through `ssh -W` — the tunnel rides the same
  hardened argv and host-key verification as command pulls. `--bind` may
  expose serve on a Tailnet/LAN address for direct pulls; the token then
  is the only gate (ltop warns on non-loopback binds). A force-command
  `authorized_keys` line refuses the `direct-tcpip` channel `ssh -W`
  needs, so tunnel and force-command hardening are mutually exclusive
  for the same key — pick per node. Either way the endpoint is read-only
  (`GET /json`), returns only what `ltop --json` already returns, and
  never executes anything.
- **ControlMaster persistence is bounded and visible.** With `master =
  on` (the default), fleet keeps one authenticated connection per node
  alive for up to **10 minutes** (`ControlPersist=600`) so later rounds
  reuse it — that connection outlives an exited `ltop fleet` session by
  up to ten minutes, and it is still an authenticated session to the
  node (albeit one that can only run the node's own command line, which
  under the force-command hardening is exactly `ltop --json`). Turn it
  off with `master = off` in `fleet.conf`; close a socket immediately
  with `ssh -O exit <target>` (or delete it). The sockets live in
  `XDG_RUNTIME_DIR` (0700 on systemd hosts), falling back to the
  system temp dir on macOS/elsewhere, with ssh's own 0600 socket
  permissions.
- **Untrusted data everywhere.** Hostnames, process names and ssh stderr
  come from remote machines and are treated as adversarial: everything
  is sanitized (control characters stripped) and truncated before it can
  reach the terminal; stderr is classified by substring match and never
  echoed raw. The `fleet.conf` node table is written **0600** (it
  reveals LAN topology).
- Node count is capped at 64 so a typo'd config cannot become a fork
  bomb.

### Known, by-design trade-offs (not vulnerabilities)

- `--out`/`--csv`/`--replay` accept arbitrary paths **within the calling
  user's permissions** — they are features, not privilege boundaries.
- Exported CSVs of process names can contain spreadsheet-hostile content;
  fields are quoted and formula-prefixed (`=`/`+`/`-`/`@` get a leading
  apostrophe), but treat exports as data, not code.
- The eBPF `sk_ino` LRU has a documented, low-probability
  mis-attribution window after SLAB address reuse (see the roadmap).

## Supply chain

Releases are built from tagged commits with `--locked` (Cargo.lock is
committed). All GitHub Actions are pinned to commit SHAs; workflows run
least-privilege (CI and the release build are read-only; `contents: write`
is held by two jobs only — the release job and the site deploy, which
pushes `gh-pages` — and the tap job's token never persists on the runner).
Dependabot (actions + crates) and secret scanning with push protection are
enabled on the repository.
