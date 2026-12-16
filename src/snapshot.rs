//! AI-friendly structured snapshot (schema v1) — one serialization source
//! shared by `ltop --json`, the monitoring log (v2 JSONL), `ltop watch`
//! output and `ltop report` input.
//!
//! Compatibility contract: the `schema` field lets consumers branch; fields
//! are additive-only within a schema version (new keys may appear, existing
//! keys never change meaning or disappear). Deserialize derives this side so
//! report can read back what watch/monlog wrote. Both directions of the
//! contract hold: serde ignores unknown keys (old binaries read new files),
//! and every struct is `#[serde(default)]` (new binaries read old files —
//! missing fields become zero-values). The known cost: a syntactically
//! valid line missing a whole section deserializes to empty defaults
//! instead of being rejected — the up-front `schema` check is what still
//! gates torn/half-written lines.

use serde::{Deserialize, Serialize};

use crate::app::App;

pub const SCHEMA: u32 = 1;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub schema: u32,
    pub meta: Meta,
    pub net: NetSnapshot,
    pub lan: LanSnapshot,
    pub disk: DiskSnapshot,
    pub conns: Vec<ConnSnapshot>,
    pub procs: Vec<ProcSnapshot>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub hostname: String,
    pub ts: u64,
    pub version: String,
    pub os: String,
    pub arch: String,
    /// eBPF helper snapshot is fresh (UDP per-process accounting is live)
    pub udp_helper: bool,
    /// Some(reason) = the connection scan is degraded (netlink refused,
    /// kernel without inet_diag, sandbox missing AF_NETLINK …): the conns
    /// array is known-incomplete, not empty-because-quiet. Additive field
    /// (0.3.x): old readers ignore it, old files deserialize to None.
    /// The whole pipeline (fleet alerts, UI badges) freezes instead of
    /// lying while this is set — see the consumer side.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conn_degraded: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IfaceSnapshot {
    pub name: String,
    pub operstate: String,
    pub speed_mbps: Option<u64>,
    pub duplex: Option<String>,
    pub mac: String,
    pub addresses: Vec<String>,
    pub rx_bps: f64,
    pub tx_bps: f64,
    /// session Σ (since ltop start; resettable)
    pub session_rx: u64,
    pub session_tx: u64,
    /// Alive Σ (since the interface came up; not resettable)
    pub alive_rx: u64,
    pub alive_tx: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NetSnapshot {
    pub selected: String,
    pub interfaces: Vec<IfaceSnapshot>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NeighborSnapshot {
    pub ip: String,
    /// None on macOS (system sanitizes MACs for non-Apple-signed binaries)
    pub mac: Option<String>,
    pub hostname: Option<String>,
    pub iface: String,
    pub is_gateway: bool,
    pub is_self: bool,
    pub tracked: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LanSnapshot {
    pub subnets: Vec<String>,
    pub gateways: Vec<String>,
    pub neighbours: Vec<NeighborSnapshot>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DiskDevSnapshot {
    pub name: String,
    pub mounts: Vec<String>,
    pub fstype: String,
    pub total: u64,
    pub used: u64,
    pub read_bps: f64,
    pub write_bps: f64,
    pub iops: f64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DiskSnapshot {
    pub devices: Vec<DiskDevSnapshot>,
    pub session_read: u64,
    pub session_write: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnSnapshot {
    pub proto: String,
    pub local: String,
    pub remote: String,
    pub state: String,
    pub process: Option<String>,
    pub pid: Option<u32>,
    pub user: String,
    pub inode: u64,
    pub bytes_recv: u64,
    pub bytes_sent: u64,
    pub bps_recv: f64,
    pub bps_sent: f64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProcSnapshot {
    pub pid: u32,
    pub name: String,
    pub net_recv: u64,
    pub net_sent: u64,
    pub net_bps_recv: f64,
    pub net_bps_sent: f64,
    pub udp_recv: u64,
    pub udp_sent: u64,
    pub disk_read: u64,
    pub disk_written: u64,
    pub disk_bps_read: f64,
    pub disk_bps_written: f64,
    pub alive: bool,
}

fn unix_ts() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// build the snapshot from a freshly sampled App (call after `update()`)
pub fn from_app(app: &App) -> Snapshot {
    let name = app.net.selected.clone().unwrap_or_default();
    let interfaces: Vec<IfaceSnapshot> = app
        .net
        .ifaces
        .iter()
        .map(|(iname, info)| {
            let rates = app.net.rates.get(iname);
            let (alive_rx, alive_tx) = app.net.alive_for(iname).unwrap_or((0, 0));
            IfaceSnapshot {
                name: iname.clone(),
                operstate: info.operstate.clone(),
                speed_mbps: info.speed_mbps,
                duplex: info.duplex.clone(),
                mac: info.mac.clone(),
                addresses: info.addrs.clone(),
                rx_bps: rates.map(|r| r.rx).unwrap_or(0.0),
                tx_bps: rates.map(|r| r.tx).unwrap_or(0.0),
                session_rx: rates.map(|r| r.rx_total).unwrap_or(0),
                session_tx: rates.map(|r| r.tx_total).unwrap_or(0),
                alive_rx,
                alive_tx,
            }
        })
        .collect();

    let neighbours = app
        .lan
        .sorted_neighbors()
        .iter()
        .map(|n| NeighborSnapshot {
            ip: n.ip.to_string(),
            mac: n.mac.clone(),
            hostname: n.hostname.clone(),
            iface: n.iface.clone(),
            is_gateway: n.is_gateway,
            is_self: n.is_self,
            tracked: app.lan.tracked.contains(&n.ip),
        })
        .collect();

    let conns = app
        .conn
        .conns
        .iter()
        .map(|c| ConnSnapshot {
            proto: if c.is_tcp() {
                "tcp".into()
            } else {
                "udp".into()
            },
            local: crate::collect::conn::sock_str(&c.local),
            remote: crate::collect::conn::sock_str(&c.remote),
            state: if c.is_listen() {
                "LISTEN".into()
            } else if c.is_tcp() {
                "ESTAB".into()
            } else {
                "UDP".into()
            },
            process: c.proc.clone(),
            pid: c.pid,
            user: app.conn.user_name(c.uid),
            inode: c.inode,
            bytes_recv: c.bytes_recv,
            bytes_sent: c.bytes_sent,
            bps_recv: c.rate_recv,
            bps_sent: c.rate_sent,
        })
        .collect();

    let procs = app
        .proc
        .procs
        .iter()
        .map(|p| ProcSnapshot {
            pid: p.pid,
            name: p.name.clone(),
            net_recv: p.net_recv,
            net_sent: p.net_sent,
            net_bps_recv: p.net_rr,
            net_bps_sent: p.net_sr,
            udp_recv: p.udp_recv,
            udp_sent: p.udp_sent,
            disk_read: p.disk_r,
            disk_written: p.disk_w,
            disk_bps_read: p.disk_rr,
            disk_bps_written: p.disk_wr,
            alive: p.alive,
        })
        .collect();

    Snapshot {
        schema: SCHEMA,
        meta: Meta {
            hostname: app.hostname.clone(),
            ts: unix_ts(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            udp_helper: app.udp.fresh,
            conn_degraded: app.conn.diag_error.clone(),
        },
        net: NetSnapshot {
            selected: name,
            interfaces,
        },
        lan: LanSnapshot {
            subnets: app
                .lan
                .subnets
                .iter()
                .map(|(_, n, p)| format!("{n}/{p}"))
                .collect(),
            gateways: app.lan.gateways.iter().map(|g| g.to_string()).collect(),
            neighbours,
        },
        disk: DiskSnapshot {
            devices: app
                .disk
                .devices
                .iter()
                .map(|d| DiskDevSnapshot {
                    name: d.name.clone(),
                    mounts: d.mounts.clone(),
                    fstype: d.fstype.clone(),
                    total: d.total,
                    used: d.used,
                    read_bps: d.rate_r,
                    write_bps: d.rate_w,
                    iops: d.iops,
                })
                .collect(),
            session_read: app.disk.totals().3,
            session_write: app.disk.totals().4,
        },
        conns,
        procs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// additive 契约的两侧:旧文件/旧行没有 conn_degraded → None(serde
    /// default,旧消费者的未知键忽略不受影响);新值照常读回
    #[test]
    fn conn_degraded_is_additive_both_ways() {
        let old = serde_json::json!({"schema": SCHEMA, "meta": {"hostname": "h", "ts": 1}});
        let s: Snapshot = serde_json::from_value(old).unwrap();
        assert_eq!(s.meta.conn_degraded, None, "旧文件缺字段 = None");
        let new = serde_json::json!({"schema": SCHEMA, "meta": {"hostname": "h", "ts": 1, "conn_degraded": "kernel -1"}});
        let s: Snapshot = serde_json::from_value(new).unwrap();
        assert_eq!(s.meta.conn_degraded.as_deref(), Some("kernel -1"));
    }

    /// None 不落盘(skip_serializing_if):干净节点的 meta 与 0.3.1 逐字节
    /// 同形;降级时字段才出现
    #[test]
    fn a_clean_meta_serializes_without_the_field() {
        let meta = Meta {
            hostname: "h".into(),
            ts: 1,
            version: "v".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            udp_helper: false,
            conn_degraded: None,
        };
        let clean = serde_json::to_string(&meta).unwrap();
        assert!(!clean.contains("conn_degraded"), "{clean}");
        let mut bad = meta.clone();
        bad.conn_degraded = Some("socket".into());
        assert!(serde_json::to_string(&bad)
            .unwrap()
            .contains("conn_degraded"));
    }
}
