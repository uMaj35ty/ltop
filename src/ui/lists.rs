//! 数据→显示列表适配与选择状态:procs/conns 展示序、分组开合、选中迁移。

use crate::app::{App, BOX_CONNS, BOX_DISKS, BOX_LAN, BOX_PROCS};
use crate::collect::conn::{Conn, ConnFilter, ConnSort};

use super::*;
/// Rows of a box's current list, for selection clamping
/// 滚动偏移的统一封顶:最后一页(与 draw_procs/draw_conns/鼠标点击同源),
/// 旧版各自手写 min(len-1) 导致滚到底后点击错位、只剩单行
pub fn clamped_offset(app: &App, idx: usize, visible: usize) -> usize {
    app.scroll[idx].min(list_len(app, idx).saturating_sub(visible.max(1)))
}

/// 跳到列表顶/底(Home/End/g/G):有选中模型的盒移动选中,DISKS 盒只滚
pub fn jump_selection(app: &mut App, idx: usize, top: bool) {
    if idx == crate::app::BOX_DISKS {
        app.scroll[idx] = if top { 0 } else { usize::MAX };
        return;
    }
    let len = list_len(app, idx);
    if len == 0 {
        return;
    }
    let target = if top { 0 } else { len - 1 };
    app.sel[idx] = Some(target);
    // 窗口跟随,与 move_selection 同语义
    let cap = box_capacity(idx);
    let off = &mut app.scroll[idx];
    if target < *off {
        *off = target;
    } else if target + 1 >= *off + cap {
        *off = target + 1 - cap;
    }
}

pub fn list_len(app: &App, idx: usize) -> usize {
    match idx {
        BOX_LAN => app.lan.neighbors.len(),
        BOX_CONNS => conn_items(app).len(),
        BOX_PROCS => procs_display(app).len(),
        BOX_DISKS => disk_rows(app).len(),
        _ => 0,
    }
}

/// Process list in display order: tracked rows pinned at the top in the
/// order they were activated, the rest following the active sort.
/// `/` 搜索:名字子串过滤(大小写不敏感);空串不过滤
pub(crate) fn name_matches(name: &str, q: &str) -> bool {
    q.is_empty() || name.to_lowercase().contains(&q.to_lowercase())
}

/// proc 分组的聚合信息(可见行、聚合行与详情共用)
#[derive(Clone, Copy, Default)]
pub struct GroupInfo {
    pub n: usize,
    pub rx: u64,
    pub tx: u64,
    pub rr: f64,
    pub rs: f64,
}

/// CONNS proc 排序下的可见行:聚合父行或单条连接
/// `rep` 从未被读(原库即如此;pub 模块时代免 dead_code 检)
#[allow(dead_code)]
pub enum ConnItem<'a> {
    Agg {
        key: String,
        name: String,
        rep: &'a Conn,
        info: GroupInfo,
    },
    /// `child`:展开组的子行(渲染时树形缩进)
    Row { c: &'a Conn, child: bool },
}

impl ConnItem<'_> {
    /// 稳定 id:连接行 = inode;聚合行 = 归属键哈希,最高位置 1
    /// (真实 socket inode 远小于 2^63,不会相撞)
    pub fn id(&self) -> u64 {
        match self {
            Self::Row { c, .. } => c.inode,
            Self::Agg { key, .. } => {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                key.hash(&mut h);
                0x8000_0000_0000_0000 | (h.finish() & 0x7fff_ffff_ffff_ffff)
            }
        }
    }

    pub fn is_agg(&self) -> bool {
        matches!(self, Self::Agg { .. })
    }

    pub fn conn(&self) -> Option<&Conn> {
        match self {
            Self::Row { c, .. } => Some(c),
            _ => None,
        }
    }
}

/// CONNS 的可见行序列(默认折叠 proc 分组;搜索时全部展开)
pub fn conn_items(app: &App) -> Vec<ConnItem<'_>> {
    let list = conns_display(app);
    if app.conn.sort != ConnSort::Proc {
        return list
            .into_iter()
            .map(|c| ConnItem::Row { c, child: false })
            .collect();
    }
    // 搜索时全部展开:命中不可见的折叠组等于没搜到。仅当搜索目标是
    // CONNS 本身——目标是 procs 时 conns 未被过滤,摊平只会白白降信息密度
    let expand_all = !app.search.is_empty() && app.search_box == BOX_CONNS;
    let group_open = |key: &str| -> bool { app.proc_expand_default != app.expanded.contains(key) };
    let mut out: Vec<ConnItem> = Vec::new();
    let mut i = 0;
    while i < list.len() {
        let key = crate::collect::conn::owner_key(list[i]);
        let n = list[i..]
            .iter()
            .take_while(|c| crate::collect::conn::owner_key(c) == key)
            .count();
        if n == 1 {
            out.push(ConnItem::Row {
                c: list[i],
                child: false,
            });
            i += 1;
            continue;
        }
        let group = &list[i..i + n];
        let info = GroupInfo {
            n,
            rx: group.iter().map(|c| c.bytes_recv).sum(),
            tx: group.iter().map(|c| c.bytes_sent).sum(),
            rr: group.iter().map(|c| c.rate_recv).sum(),
            rs: group.iter().map(|c| c.rate_sent).sum(),
        };
        let expanded = expand_all || group_open(&key);
        out.push(ConnItem::Agg {
            key: key.clone(),
            name: key.clone(),
            rep: group[0],
            info,
        });
        if expanded {
            out.extend(group.iter().map(|c| ConnItem::Row { c, child: true }));
        }
        i += n;
    }
    out
}

/// 选中聚合行时的归属键(展开/折叠用)
pub fn selected_agg_key(app: &App, idx: usize) -> Option<String> {
    match conn_items(app).get(app.sel[idx]?) {
        Some(ConnItem::Agg { key, .. }) => Some(key.clone()),
        _ => None,
    }
}

/// 选中行是否为聚合父行
pub fn selected_is_agg(app: &App, idx: usize) -> bool {
    idx == BOX_CONNS
        && app.sel[idx].is_some()
        && conn_items(app)
            .get(app.sel[idx].unwrap())
            .is_some_and(|i| i.is_agg())
}

/// 组当前是否展开
pub fn group_is_open(app: &App, key: &str) -> bool {
    app.proc_expand_default != app.expanded.contains(key)
}

/// 设定组开/合(相对默认态反转)
pub fn set_group_open(app: &mut App, key: &str, open: bool) {
    if open != app.proc_expand_default {
        app.expanded.insert(key.to_string());
    } else {
        app.expanded.remove(key);
    }
}

/// 切换组开/合
pub fn toggle_group(app: &mut App, key: &str) {
    let open = group_is_open(app, key);
    set_group_open(app, key, !open);
}

pub fn procs_display(app: &App) -> Vec<&crate::collect::proc::ProcRow> {
    let mut out = Vec::new();
    for pid in &app.tracked.procs {
        if let Some(p) = app.proc.procs.iter().find(|p| p.pid == *pid) {
            out.push(p);
        }
    }
    for p in app.proc.procs.iter() {
        if !app.tracked.procs.contains(&p.pid)
            && (app.search_box != BOX_PROCS || name_matches(&p.name, &app.search))
        {
            out.push(p);
        }
    }
    out
}
/// Connection list in display order: tracked pinned first, then the rest.
pub fn conns_display(app: &App) -> Vec<&Conn> {
    // Proc 排序下不按追踪单行置顶——单行浮到顶部会在 pin 顺序下把同名
    // 进程的分组撕成多个碎组(死亡的追踪行还以墓碑身份带着旧进程名混在
    // 最前);改为整组提升,见 proc_grouped_display
    if app.conn.sort == ConnSort::Proc {
        let mut out = proc_grouped_display(app);
        out = match app.conn.filter {
            ConnFilter::All => out,
            ConnFilter::Lan => out
                .into_iter()
                .filter(|c| matches!(c.remote.0, std::net::IpAddr::V4(v4) if v4.is_private()))
                .collect(),
            ConnFilter::Tcp => out.into_iter().filter(|c| c.is_tcp()).collect(),
            ConnFilter::Udp => out.into_iter().filter(|c| !c.is_tcp()).collect(),
        };
        if let Some(ip) = app.conn.peer_filter {
            out.retain(|c| c.remote.0 == std::net::IpAddr::V4(ip));
        }
        if app.search_box == BOX_CONNS && !app.search.is_empty() {
            let q = app.search.to_lowercase();
            out.retain(|c| c.proc.as_deref().unwrap_or("").to_lowercase().contains(&q));
        }
        return out;
    }
    let mut out = Vec::new();
    for ino in &app.tracked.conns {
        if let Some(c) = app.conn.conns.iter().find(|c| c.inode == *ino) {
            out.push(c);
        }
    }
    for c in app.conn.conns.iter() {
        if !app.tracked.conns.contains(&c.inode) {
            out.push(c);
        }
    }
    let mut out = match app.conn.filter {
        ConnFilter::All => out,
        ConnFilter::Lan => out
            .into_iter()
            .filter(|c| matches!(c.remote.0, std::net::IpAddr::V4(v4) if v4.is_private()))
            .collect(),
        ConnFilter::Tcp => out.into_iter().filter(|c| c.is_tcp()).collect(),
        ConnFilter::Udp => out.into_iter().filter(|c| !c.is_tcp()).collect(),
    };
    // LAN 联动的对端过滤(enter from lan row)
    if let Some(ip) = app.conn.peer_filter {
        out.retain(|c| c.remote.0 == std::net::IpAddr::V4(ip));
    }
    // `/` 搜索:仅作用于目标盒(非目标盒直通显示)
    if app.search_box == BOX_CONNS && !app.search.is_empty() {
        let q = app.search.to_lowercase();
        out.retain(|c| c.proc.as_deref().unwrap_or("").to_lowercase().contains(&q));
    }
    out
}

/// Proc 排序的显示序:按归属键整组为单位,含追踪行的组整体提升到最前,
/// 其余组保持排序给出的流量降序;组内相邻永不打散(活行在原位,同键墓碑
/// 从尾部并回本组、排在活行之后)。conn_items 的连续同键分组因此恒定
/// 每键一组
pub(crate) fn proc_grouped_display(app: &App) -> Vec<&Conn> {
    let all = &app.conn.conns;
    // 保序归组:排序后的活行同键相邻;墓碑追加在尾部,同键可能再次出现
    // ——并入已存在的组(排在该组活行之后)
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, c) in all.iter().enumerate() {
        let k = crate::collect::conn::owner_key(c);
        match groups.iter_mut().find(|(kk, _)| *kk == k) {
            Some((_, v)) => v.push(i),
            None => groups.push((k, vec![i])),
        }
    }
    let tracked: std::collections::HashSet<u64> = app.tracked.conns.iter().copied().collect();
    let has_tracked = |v: &Vec<usize>| v.iter().any(|&i| tracked.contains(&all[i].inode));
    // 稳定排序:含追踪的组提前,组间相对顺序不变
    groups.sort_by_key(|(_, v)| !has_tracked(v));
    let mut out = Vec::with_capacity(all.len());
    for (_, v) in &groups {
        for &i in v {
            out.push(&all[i]);
        }
    }
    out
}

/// the connection list after the active filter, in display order
/// 仅测试消费:lib 侧展示序列已统一走 conn_items(拆分前同为 test-only)
#[allow(dead_code)]
pub fn conn_list(app: &App) -> Vec<&Conn> {
    conns_display(app)
}

/// stable id of the selected row of a list box
pub fn selected_id(app: &App, idx: usize) -> Option<u64> {
    match idx {
        BOX_PROCS => procs_display(app)
            .get(app.sel[BOX_PROCS]?)
            .map(|p| p.pid as u64),
        BOX_LAN => app
            .lan
            .sorted_neighbors()
            .get(app.sel[BOX_LAN]?)
            .map(|n| u32::from(n.ip) as u64),
        BOX_CONNS => conn_items(app).get(app.sel[BOX_CONNS]?).map(|i| i.id()),
        _ => None,
    }
}

/// pid behind the selected row, when there is one
pub fn selected_pid(app: &App, idx: usize) -> Option<u32> {
    match idx {
        BOX_PROCS => procs_display(app).get(app.sel[BOX_PROCS]?).map(|p| p.pid),
        BOX_CONNS => conn_items(app)
            .get(app.sel[BOX_CONNS]?)
            .and_then(|i| i.conn())
            .and_then(|c| c.pid),
        _ => None,
    }
}

/// toggle tracking of the item shown in the detail panel
pub fn toggle_track(app: &mut App, idx: usize, id: u64) {
    match idx {
        BOX_PROCS => app.tracked.toggle_proc(id as u32),
        BOX_CONNS => app.tracked.toggle_conn(id),
        _ => {}
    }
}

/// rows that fit in a list box (border + header + the selected row's 2nd line)
pub fn box_capacity(idx: usize) -> usize {
    BOX_AREAS
        .lock()
        .unwrap()
        .iter()
        .find(|(i, _)| *i == idx)
        .map(|(_, r)| (r.height.saturating_sub(3)).max(1) as usize)
        .unwrap_or(10)
}

/// Re-anchor a box's selection onto the entity it names (pid for procs,
/// inode for conns) after the list re-sorted underneath it, and keep the row
/// inside the viewport. An entity that left the list clears the selection.
pub fn reselect(app: &mut App, idx: usize, id: u64) {
    let pos = match idx {
        BOX_PROCS => procs_display(app).iter().position(|p| p.pid as u64 == id),
        BOX_LAN => app
            .lan
            .sorted_neighbors()
            .iter()
            .position(|n| u32::from(n.ip) as u64 == id),
        BOX_CONNS => conn_items(app).iter().position(|i| i.id() == id),
        _ => None,
    };
    app.sel[idx] = pos;
    if let Some(n) = pos {
        let cap = box_capacity(idx);
        let off = &mut app.scroll[idx];
        if n < *off {
            *off = n;
        } else if n + 1 >= *off + cap {
            *off = (n + 1).saturating_sub(cap);
        }
    }
}

/// Move the cursor of a list box, keeping it inside the visible window
pub fn move_selection(app: &mut App, idx: usize, delta: i32) {
    let len = list_len(app, idx);
    if len == 0 {
        return;
    }
    let cap = box_capacity(idx);
    let next = match app.sel[idx] {
        None => Some(if delta < 0 { len - 1 } else { 0 }),
        Some(cur) => Some((cur as i32 + delta).clamp(0, len as i32 - 1) as usize),
    };
    app.sel[idx] = next;
    // keep the selected row (which is 2 lines tall) inside the viewport
    if let Some(n) = next {
        let off = &mut app.scroll[idx];
        if n < *off {
            *off = n;
        } else if n + 1 >= *off + cap {
            *off = (n + 1).saturating_sub(cap);
        }
    }
}
