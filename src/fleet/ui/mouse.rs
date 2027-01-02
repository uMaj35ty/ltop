//! fleet TUI 鼠标:滚动条拖拽、盒子命中、行选中、双击详情、弹窗滚轮。

use crate::ui::{scrollbar_col_at, scrollbar_thumb_row};

use super::*;
/// 鼠标事件入口(事件循环把所有 Mouse 事件交到这里)。优先级:弹窗
/// (滚轮滚动 / 弹窗外点击关闭)> 滚动条拖拽 > 盒子命中(点击换焦点、
/// 点行选中、双击行开详情、滚轮滚内容)
pub fn on_mouse(ui: &mut UiState, view: &UiView, m: &crossterm::event::MouseEvent) {
    use crossterm::event::{MouseButton, MouseEventKind};
    let (col, row) = (m.column, m.row);
    let dbl = ui.last_click.is_some_and(|(t0, c0, r0)| {
        t0.elapsed() < std::time::Duration::from_millis(400) && c0 == col && r0 == row
    });
    match m.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            ui.last_click = Some((std::time::Instant::now(), col, row));
        }
        MouseEventKind::Up(MouseButton::Left) => {
            ui.sb_drag = None;
            ui.sb_drag_group = None;
        }
        _ => {}
    }
    if let Some(rect) = ui.popup_rect {
        let inside = col >= rect.x && col < rect.right() && row >= rect.y && row < rect.bottom();
        match m.kind {
            MouseEventKind::ScrollUp => scroll_modal(ui, -1),
            MouseEventKind::ScrollDown => scroll_modal(ui, 1),
            MouseEventKind::Down(MouseButton::Left) if !inside => {
                // 关弹窗的这一下不进双击窗口:否则紧接着同位置的第二次
                // 点击会被当成双击,把刚关掉的详情又打开(评审轮 4 实指)
                ui.last_click = None;
                close_modal(ui);
            }
            MouseEventKind::Down(MouseButton::Left) if ui.menu.is_some() => {
                // 菜单行可点选:标题行之下第 N 行 = 第 N 项;同一行双击 =
                // 循环该项(与 enter 同义)
                let hit = row
                    .saturating_sub(rect.y)
                    .checked_sub(1)
                    .filter(|r| (*r as usize) < menu_len());
                if let Some(r) = hit {
                    let r = r as usize;
                    if dbl && ui.menu == Some(r) {
                        menu_cycle(ui, false);
                    } else {
                        ui.menu = Some(r);
                    }
                }
            }
            _ => {}
        }
        return;
    }
    // nodes 滚动条拖拽(抓手在 Down 时记录,Drag 沿途映射回偏移)
    if let MouseEventKind::Drag(MouseButton::Left) = m.kind {
        if let Some(grab) = ui.sb_drag {
            if let Some(g) = ui.sb_drag_group {
                // 组盒拖拽:同一套滑块线性映射,写各自盒的滚动槽
                if let Some(p) = ui.group_boxes.get(g) {
                    let geom = pane_geom(
                        &p.targets,
                        ui.group_scroll[g],
                        ui.is_focused(BOX_NODES),
                        &ui.sel_target,
                        p.rect,
                    );
                    if let Some(bar) = geom.bar {
                        let track = bar.height.saturating_sub(2);
                        if track > 0 && geom.len > geom.visible {
                            let thumb =
                                ((row as i32 + grab as i32 - bar.y as i32 - 1).max(0)) as usize;
                            let denom = usize::from(track.saturating_sub(1)).max(1);
                            ui.group_scroll[g] = (thumb * (geom.len - geom.visible) / denom)
                                .min(geom.len.saturating_sub(geom.visible));
                            sel_follows_pane(ui, g);
                        }
                    }
                }
                return;
            }
            if let Some(outer) = ui.boxes[BOX_NODES].filter(|r| inner_of(*r).is_some()) {
                let (len, _off, visible, bar) = nodes_geom(ui, view, outer);
                if let Some(bar) = bar {
                    let track = bar.height.saturating_sub(2);
                    if track > 0 && len > visible {
                        let row = row as i32;
                        let grab = grab as i32;
                        let thumb = (row + grab - bar.y as i32 - 1).max(0) as usize;
                        // 线性映射的分母用 track-1:滑块推到轨道末端必须
                        // 恰好到达最大偏移(用 track 做分母永远差一格,
                        // "拖到底"到不了底)
                        let denom = usize::from(track.saturating_sub(1)).max(1);
                        let off = thumb * (len - visible) / denom;
                        ui.scroll[BOX_NODES] = off.min(len.saturating_sub(visible));
                        sel_follows_view(ui, view, ui.sort);
                    }
                }
            }
        }
        return;
    }
    match m.kind {
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            // 滚轮 = 移动选中(选中锚定视口,下一帧 follow 自然把内容
            // 带过来);旧版直接改偏移,下一帧被 follow 按选中位置弹回,
            // 选中在首行时滚轮完全无效(测试注释自己写着"会夹回")
            let d: i32 = if m.kind == MouseEventKind::ScrollUp {
                -3
            } else {
                3
            };
            for (idx, box_r) in ui.boxes.iter().enumerate() {
                let Some(r) = box_r else { continue };
                let hit = col >= r.x && col < r.right() && row >= r.y && row < r.bottom();
                if !hit {
                    continue;
                }
                match idx {
                    BOX_NODES => {
                        // 组网格:滚轮落在哪个组盒,就只在那个盒内移动选中
                        if let Some(g) = pane_at(ui, col, row) {
                            let targets = ui.group_boxes[g].targets.clone();
                            ui.move_selection(&targets, d);
                        } else {
                            let displayed = sorted_order(&view.order, &view.samples, ui.sort);
                            ui.move_selection(&displayed, d);
                        }
                    }
                    BOX_ALERTS => ui.move_alert_sel(view, d),
                    _ => {}
                }
                break;
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            // 命中的盒子优先级:alerts(条状,内嵌于下缘)> nodes > fleet
            let hit_alerts = ui.boxes[BOX_ALERTS]
                .filter(|r| col >= r.x && col < r.right() && row >= r.y && row < r.bottom());
            let hit_nodes = ui.boxes[BOX_NODES]
                .filter(|r| col >= r.x && col < r.right() && row >= r.y && row < r.bottom());
            if let Some(outer) = hit_alerts {
                ui.focus = BOX_ALERTS;
                if let Some(inner) = inner_of(outer) {
                    // 最右列只在滚动条真画出来时才保留给它:没有溢出的
                    // 时候那一列就是普通内容,吞掉点击=每行末列死区
                    let has_bar =
                        scrollbar_col_at(inner, alert_rows(view).len(), inner.height as usize, 0)
                            .is_some();
                    if has_bar && col == inner.right() - 1 {
                        // alerts 自己的滚动条:暂不做拖拽,滚轮已覆盖
                    } else if let Some(key) = alert_at(ui, view, outer, row) {
                        let prev = ui.sel_alert.clone();
                        ui.sel_alert = Some(key.clone());
                        if dbl && prev == Some(key.clone()) {
                            ui.alert_detail = Some(key);
                            ui.alert_detail_scroll = 0;
                        }
                    }
                }
                return;
            }
            if let Some(outer) = hit_nodes {
                // 命中换算必须在焦点切换**之前**:这次点击才把焦点切到
                // nodes,先切再算就会拿"持焦"的两行浮层几何,去换算一张
                // 按"未持焦"单行绘制的表——点行错位一格(tmux 真鼠标实测)
                if !ui.group_boxes.is_empty() {
                    // 组网格路由:命中的组盒内做行命中与滚动条交互,写
                    // 各自盒的滚动槽
                    let g = pane_at(ui, col, row);
                    let hit = g.and_then(|gi| pane_node_at(ui, gi, row));
                    ui.focus = BOX_NODES;
                    let Some(g) = g else { return };
                    let p = ui.group_boxes[g].clone();
                    let geom = pane_geom(
                        &p.targets,
                        ui.group_scroll[g],
                        ui.is_focused(BOX_NODES),
                        &ui.sel_target,
                        p.rect,
                    );
                    if let Some(bar) = geom.bar {
                        if col == bar.x {
                            let thumb = scrollbar_thumb_row(bar, geom.len, geom.off, geom.visible);
                            let track = bar.height.saturating_sub(2);
                            let max_off = geom.len.saturating_sub(geom.visible);
                            if row == bar.y {
                                ui.group_scroll[g] = geom.off.saturating_sub(geom.visible.max(1));
                                sel_follows_pane(ui, g);
                            } else if row >= bar.bottom() - 1 {
                                ui.group_scroll[g] = (geom.off + geom.visible.max(1)).min(max_off);
                                sel_follows_pane(ui, g);
                            } else if row == thumb {
                                ui.sb_drag = Some(thumb.saturating_sub(row));
                                ui.sb_drag_group = Some(g);
                            } else if row > bar.y && row < bar.bottom() - 1 && track > 0 {
                                let pos = (row - bar.y - 1) as usize;
                                let denom = usize::from(track.saturating_sub(1)).max(1);
                                ui.group_scroll[g] =
                                    (pos * (geom.len - geom.visible) / denom).min(max_off);
                                sel_follows_pane(ui, g);
                            }
                            return;
                        }
                    }
                    if let Some(node) = hit {
                        let prev = ui.sel_target.clone();
                        ui.sel_target = node.clone();
                        if dbl && prev == node {
                            ui.detail = Some(node);
                            ui.detail_scroll = 0;
                        }
                    }
                    return;
                }
                let hit_node = node_at(ui, view, outer, row);
                let geom = nodes_geom(ui, view, outer);
                ui.focus = BOX_NODES;
                if inner_of(outer).is_none() {
                    return;
                }
                let (len, off, visible, bar) = geom;
                if let Some(bar) = bar {
                    if col == bar.x {
                        // 滚动条:点箭头/轨道翻页,点滑块进入拖拽;
                        // 视口滚到哪选中跟到哪(否则下一帧被 follow 拉回)
                        let thumb = scrollbar_thumb_row(bar, len, off, visible);
                        let track = bar.height.saturating_sub(2);
                        let max_off = len.saturating_sub(visible);
                        if row == bar.y {
                            ui.scroll[BOX_NODES] = off.saturating_sub(visible.max(1));
                            sel_follows_view(ui, view, ui.sort);
                        } else if row >= bar.bottom() - 1 {
                            ui.scroll[BOX_NODES] = (off + visible.max(1)).min(max_off);
                            sel_follows_view(ui, view, ui.sort);
                        } else if row == thumb {
                            ui.sb_drag = Some(thumb.saturating_sub(row));
                        } else if row > bar.y && row < bar.bottom() - 1 && track > 0 {
                            // 点轨道:直接跳到该位置
                            let pos = (row - bar.y - 1) as usize;
                            let denom = usize::from(track.saturating_sub(1)).max(1);
                            ui.scroll[BOX_NODES] = (pos * (len - visible) / denom).min(max_off);
                            sel_follows_view(ui, view, ui.sort);
                        }
                        return;
                    }
                }
                if let Some(node) = hit_node {
                    let prev = ui.sel_target.clone();
                    ui.sel_target = node.clone();
                    if dbl && prev == node {
                        ui.detail = Some(node);
                        ui.detail_scroll = 0;
                    }
                }
                return;
            }
            if let Some(r) = ui.boxes[BOX_FLEET] {
                if col >= r.x && col < r.right() && row >= r.y && row < r.bottom() {
                    ui.focus = BOX_FLEET;
                }
            }
        }
        _ => {}
    }
}
