//! Ratatui drawing of the shell. Everything clickable is registered in the
//! `HitMap` at the moment it is drawn, from the same rect (see `layout`).
//! Colours and glyphs come from `theme`; labels, keys and reasons from the
//! manifest. The look follows INTERFACE_PLAN.md "Design language"; the old
//! Nexus TUI (`rust/tui/src/render/`) is the visual reference.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::Frame;
use serde_json::Value;

use crate::app::{now_secs, App, GitGroup, GitSideRow, WaitKind, COMPACTING_LOCK, QUESTION_LOCK};
use crate::layout::{contains, Flags, Heights, HitMap, Regions};
use crate::paint;
use crate::state::ConnectionState;
use crate::text::{self, truncate, truncate_middle, width};
use crate::theme::Theme;
use crate::ui::*;

mod groups_ui;
mod onboarding_ui;

const CANVAS: &str = "surface.canvas";
const PANEL: &str = "surface.panel";
const RAISED: &str = "surface.raised";
const SIDEBAR: &str = "surface.sidebar";
const PRIMARY: &str = "text.primary";
const SECONDARY: &str = "text.secondary";
const MUTED: &str = "text.muted";
const ACCENT: &str = "interactive.accent";
const MULTI: &str = "interactive.multi";
/// The keyboard-focused rail tile, the subagent back strip and hover fills in the left sidebar.
const ACTIVE: &str = "interactive.active";
/// The one selected/focused fill: a neutral gray across the whole row, button or option.
const SELECTED: &str = "interactive.row_selected";
/// The selected project tile and session rows in the left sidebar.
const SIDEBAR_SELECTED: &str = "interactive.sidebar_selected";
const HIGHLIGHT: &str = "text.highlight";

struct Cx<'a> {
    app: &'a App,
    t: &'a Theme,
}

impl Cx<'_> {
    fn st(&self, fg: &str, bg: &str) -> Style {
        self.t.style(fg, bg)
    }
    fn ell(&self) -> &str {
        self.t.structure("ellipsis")
    }
    fn sep(&self) -> String {
        format!(" {} ", self.t.structure("separator"))
    }
    fn hovered(&self, r: Rect) -> bool {
        self.app.mouse.is_some_and(|(x, y)| contains(r, x, y))
    }
    fn level(&self, l: Level) -> (&str, &str) {
        match l {
            Level::Info => ("i", "status.info"),
            Level::Success => (self.t.status("done").0, "status.success"),
            Level::Warning => ("!", "status.warning"),
            Level::Error => (self.t.status("error").0, "status.error"),
        }
    }
}

fn clear(buf: &mut Buffer, r: Rect, style: Style) {
    let r = r.intersection(buf.area);
    for y in r.y..r.y + r.height {
        for x in r.x..r.x + r.width {
            let c = &mut buf[(x, y)];
            c.reset();
            c.set_style(style);
        }
    }
}

fn put(buf: &mut Buffer, x: u16, y: u16, s: &str, style: Style, max_w: u16) -> u16 {
    if max_w == 0 || y >= buf.area.y + buf.area.height {
        return x;
    }
    let (nx, _) = buf.set_stringn(x, y, s, max_w as usize, style);
    nx
}

fn copy_label(app: &App, control: crate::app::CopyControl, label: &str) -> String {
    if !app.copy_control_confirmed(control) {
        return label.to_owned();
    }
    let mark = "✓";
    format!(
        "{mark}{}",
        " ".repeat(width(label).saturating_sub(width(mark)))
    )
}

fn json_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// `$HOME` shortened to `~` for paths shown to the user.
pub(crate) fn short_home(path: &str) -> String {
    let home = std::env::var("HOME").ok();
    home.as_deref()
        .filter(|home| {
            path == *home
                || path
                    .strip_prefix(*home)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
        .map(|home| format!("~{}", &path[home.len()..]))
        .unwrap_or_else(|| path.to_owned())
}

// ============================================================================
// entry point
// ============================================================================

/// Draw one frame and rebuild the hit map from it.
pub fn render(frame: &mut Frame, app: &mut App) {
    render_frame(frame, app);
    // Every way out of the modal ends here: its pictures and pixel mouse go too.
    let annotating = matches!(
        app.ui.overlay,
        Some(Overlay {
            kind: OverlayKind::Annotate(_),
            ..
        })
    );
    if !annotating {
        app.annotate_live.borrow_mut().teardown();
    }
}

fn render_frame(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    app.size = (area.width, area.height);
    app.terminal_panel.screen.sync_theme(&app.theme);
    for parked in &mut app.terminal_panel.parked {
        parked.screen.sync_theme(&app.theme);
    }
    let now = std::time::Instant::now();
    observe_splash(app, now);
    if matches!(
        app.ui.splash.phase(app.ui.splash.frame(now), area.width),
        crate::splash::Phase::Loading | crate::splash::Phase::Flash
    ) {
        // Core is starting or connecting: the splash alone, no chrome.
        app.hits = HitMap::default();
        app.timeline_screen = None;
        app.timeline_drag = None;
        let clear_style = app.theme.style(PRIMARY, CANVAS);
        let palette = splash_palette(app);
        let splash_frame = app.ui.splash.frame(now);
        let buf = frame.buffer_mut();
        clear(buf, area, clear_style);
        app.ui.splash.render(buf, area, splash_frame, &palette);
        return;
    }
    if app.ui.view == View::Onboarding {
        // The first-run tour covers the window: no chrome around it.
        app.hits = HitMap::default();
        app.timeline_screen = None;
        app.timeline_drag = None;
        let mut hits = HitMap::default();
        {
            let a: &App = app;
            let cx = Cx {
                app: a,
                t: &a.theme,
            };
            onboarding_ui::draw_onboarding(&cx, frame.buffer_mut(), area, &mut hits);
            if let Some(o) = &a.ui.overlay {
                draw_overlay(&cx, frame.buffer_mut(), area, o, &mut hits);
            }
            // Toasts ("Connect a provider first") use the whole window as their centre.
            let mut regions =
                Regions::compute(area, Flags::default(), |_| crate::layout::Heights {
                    heading: 0,
                    banner: 0,
                    waiting: 0,
                    composer: 3,
                });
            regions.centre = area;
            regions.timeline = Rect::new(
                area.x,
                area.y + 3,
                area.width,
                area.height.saturating_sub(6),
            );
            draw_toasts(&cx, frame.buffer_mut(), &regions, &mut hits);
        }
        app.hits = hits;
        return;
    }
    // `is_busy` is called from the session list and project rail once per
    // entry; compute its answer for the whole model once per frame.
    app.refresh_busy_cache();
    app.clear_rail_counts();
    app.clear_descendants();
    // The tree of groups follows the project, the sessions and the focused tab.
    app.groups_reconcile();
    let mut right_scroll_limit = 0;
    let flags = Flags {
        left_open: app.ui.left_open,
        right_open: app.right_docked(),
        drawer: app.ui.drawer,
        left_width: app.ui.left_width,
        session_child: app.viewed().is_some_and(|s| s.parent_id.is_some())
            && app.ui.view == View::Session,
    };
    let mut regions = {
        let a: &App = app;
        Regions::compute(area, flags, |w| heights(a, w))
    };
    // Lay the groups into the centre, and the focused tab's page into its body.
    let tree = regions.centre;
    let visible = app.ui.groups.layout.visible(tree);
    let focused_id = app.ui.groups.layout.focused_group().id;
    let focused_body = visible
        .iter()
        .find(|(g, _)| *g == focused_id)
        .map(|(_, r)| crate::layout::group_body(*r));
    let collapsed = app.ui.groups.layout.collapsed(tree);
    let session_focused = app.session_focused();
    let session_owner = if session_focused {
        Some(focused_id)
    } else {
        app.viewed_id().and_then(|id| {
            visible.iter().find_map(|(group_id, _)| {
                app.ui.groups.layout.group(*group_id).and_then(|group| {
                    group
                        .active_tab()
                        .filter(|tab| tab.kind == crate::groups::Kind::Session && tab.id == id)
                        .map(|_| *group_id)
                })
            })
        })
    };
    let session_page = session_owner.is_some();
    let active_kind = app.ui.groups.layout.active_tab().map(|t| t.kind);
    {
        let a: &App = app;
        let session_body = session_owner
            .and_then(|id| visible.iter().find(|(g, _)| *g == id))
            .map(|(_, r)| crate::layout::group_body(*r));
        regions.retarget_session(session_body, |w| heights(a, w));
    }
    if matches!(
        active_kind,
        Some(crate::groups::Kind::File | crate::groups::Kind::Diff)
    ) {
        regions.panel = focused_body;
    }
    // The group showing the attached terminal: the focused one, else any other.
    let live_terminal = app
        .ui
        .groups
        .layout
        .groups()
        .into_iter()
        .filter(|g| {
            g.active_tab().is_some_and(|t| {
                t.kind == crate::groups::Kind::Terminal
                    && app.terminal_panel.selected.as_deref() == Some(t.id.as_str())
            })
        })
        .max_by_key(|g| g.id == focused_id)
        .map(|g| g.id);
    regions.terminal = live_terminal.and_then(|id| {
        visible
            .iter()
            .find(|(g, _)| *g == id)
            .map(|(_, r)| crate::layout::group_body(*r))
    });
    // Unfocused groups show their session's own timeline, read-only.
    let mut wanted: Vec<(String, u16)> = Vec::new();
    for (gid, rect) in &visible {
        if Some(*gid) == session_owner {
            continue;
        }
        let id = app
            .ui
            .groups
            .layout
            .group(*gid)
            .and_then(|g| g.active_tab())
            .filter(|t| t.kind == crate::groups::Kind::Session && !t.id.is_empty())
            .map(|t| t.id.clone());
        if let Some(id) = id {
            let w = crate::layout::group_body(*rect).width.saturating_sub(2);
            app.background_timeline(&id, w as usize);
            wanted.push((id, w));
        }
    }
    app.ui.groups.bg.retain(|k, _| wanted.contains(k));
    app.ui.groups.area = tree;
    app.ui.groups.rects = visible.clone();
    app.ui.groups.dividers = if collapsed {
        Vec::new()
    } else {
        app.ui.groups.layout.dividers(tree)
    };
    app.ui.groups.hidden = app.ui.groups.layout.hidden(tree);
    if let Some(item) = app.wait_focused().filter(|w| w.kind == WaitKind::Question) {
        let rows = wait_rows(app, regions.waiting.width, usize::MAX, "…").len();
        let available = (regions.waiting.height as usize).saturating_sub(1);
        let draft = app.ui.asks.entry(item.id).or_default();
        draft.scroll_max = rows.saturating_sub(2).saturating_sub(available);
        draft.scroll = draft.scroll.min(draft.scroll_max);
    }
    let mut hits = HitMap::default();
    let tab_rects;
    let tab_tips: Vec<(Rect, String)>;
    let mut timeline_screen = None;
    let mut turn_details_geometry = None;
    let mut metrics = (0usize, 0usize, None::<usize>, false);
    let timeline = if session_page {
        let a: &App = app;
        Some(a.timeline_for(regions.timeline.width.saturating_sub(2) as usize))
    } else {
        None
    };
    if let Some(t) = &timeline {
        app.note_live_groups(t);
        if let Some((key, offset)) = app.ui.pending_timeline_anchor.take() {
            if !app.ui.scroll.follow {
                if let Some(b) = t.blocks.iter().find(|b| b.key == key) {
                    let max_top = t
                        .lines
                        .len()
                        .saturating_sub(regions.timeline.height as usize);
                    let offset = offset.min(b.end.saturating_sub(b.start).saturating_sub(1));
                    let top = (b.start + offset).min(max_top);
                    app.ui.scroll = Scroll {
                        follow: top >= max_top,
                        top,
                    };
                }
            }
        }
    }
    {
        let a: &App = app;
        let cx = Cx {
            app: a,
            t: &a.theme,
        };
        let buf = frame.buffer_mut();
        clear(buf, area, cx.st(PRIMARY, CANVAS));
        draw_header(&cx, buf, &regions, &mut hits);
        if let Some(l) = regions.left {
            draw_left(
                &cx,
                buf,
                Rect::new(
                    l.x + u16::from(regions.rail.is_some()),
                    l.y,
                    l.width
                        .saturating_sub(1 + u16::from(regions.rail.is_some())),
                    l.height,
                ),
                &mut hits,
            );
            let ex = l.right().saturating_sub(1);
            draw_sidebar_edge(&cx, buf, ex, l);
            // Dragging the edge resizes the sidebar; hovering it shows the handle.
            let edge = Rect::new(ex, l.y, 1, l.height);
            hits.add(edge, Target::SidebarEdge);
            if cx.hovered(edge) || a.ui.left_drag {
                for y in edge.y..edge.bottom() {
                    put(
                        buf,
                        ex,
                        y,
                        cx.t.structure("rail_heavy"),
                        cx.st(ACCENT, CANVAS),
                        1,
                    );
                }
            }
        }
        if let Some(rail) = regions.rail {
            draw_rail(&cx, buf, rail, &mut hits);
            if let Some(left) = regions.left {
                for y in left.y..left.bottom() {
                    put(
                        buf,
                        left.x,
                        y,
                        cx.t.structure("rail"),
                        cx.st("border.default", SIDEBAR),
                        1,
                    );
                }
            }
        }
        if let Some(r) = regions.right {
            right_scroll_limit = draw_right(
                &cx,
                buf,
                Rect::new(r.x + 1, r.y, r.width.saturating_sub(1), r.height),
                &mut hits,
            );
            draw_sidebar_edge(&cx, buf, r.x, r);
        }
        if let Some(back) = regions.back {
            draw_session_back(&cx, buf, back, &mut hits);
        }
        // Group strips and the bodies of everything but the focused session page.
        let drawn = groups_ui::draw_groups(&cx, buf, &regions, session_owner, &mut hits);
        tab_rects = drawn.tab_rects;
        tab_tips = drawn.tips;
        if session_page {
            draw_heading(&cx, buf, regions.heading);
            draw_banner(&cx, buf, regions.banner, &mut hits);
        }
        // The session stays drawn under the settings modal.
        if let Some(t) = &timeline {
            metrics = draw_timeline(&cx, buf, regions.timeline, &mut hits, t);
            let mut screen = Buffer::empty(regions.timeline);
            for y in regions.timeline.y..regions.timeline.bottom() {
                for x in regions.timeline.x..regions.timeline.right() {
                    screen[(x, y)] = buf[(x, y)].clone();
                }
            }
            timeline_screen = Some(screen);
            let selection = a.timeline_drag.as_ref().map(|(s, _)| s).or_else(|| {
                a.timeline_selection
                    .as_ref()
                    .and_then(|(session, s)| (a.viewed_id() == Some(session.as_str())).then_some(s))
            });
            if let Some(selection) = selection {
                if selection.dragged() && selection.area == regions.timeline {
                    let max = metrics.0.saturating_sub(metrics.1);
                    let top = if a.ui.scroll.follow {
                        max
                    } else {
                        a.ui.scroll.top.min(max)
                    };
                    selection.highlight(buf, top, cx.t);
                }
            }
        }
        if session_page {
            draw_waiting(&cx, buf, regions.waiting, &mut hits);
            draw_composer(&cx, buf, regions.composer, &mut hits);
            if !session_focused {
                if let (Some(id), Some((_, rect))) = (
                    session_owner,
                    visible.iter().find(|(g, _)| Some(*g) == session_owner),
                ) {
                    hits.add(crate::layout::group_body(*rect), Target::GroupBody(id));
                }
            }
        }
        if let Some(behind) = metrics.2 {
            draw_jump(&cx, buf, regions.composer, behind, &mut hits);
        }
        if session_focused {
            draw_inline_list(&cx, buf, &regions, &mut hits);
            draw_completion(&cx, buf, &regions, &mut hits);
        }
        if let Some(rail) = regions.rail {
            // Beside the rail, over the sidebar when it is open.
            let limit = Rect::new(
                rail.right(),
                rail.y,
                regions.centre.right().saturating_sub(rail.right()),
                rail.height,
            );
            draw_rail_popup(&cx, buf, rail, limit);
        }
        if a.ui.overlay.is_none()
            && a.ui.dialog.is_none()
            && a.ui.edit.is_none()
            && a.ui.drawer.is_none()
            && a.ui.view == View::Session
        {
            if let Some(t) = &timeline {
                turn_details_geometry = draw_turn_details(&cx, buf, area, &mut hits, t);
            }
        }
        if a.ui.view == View::Settings {
            draw_settings(&cx, buf, area, &mut hits);
        }
        draw_toasts(&cx, buf, &regions, &mut hits);
        if let Some((side, r)) = regions.drawer {
            // The scrim dims the page under the drawer (the header keeps its
            // toggles); clicks outside the drawer close it.
            paint::scrim(cx.t, buf, regions.centre);
            hits.add(regions.centre, Target::Scrim);
            match side {
                Side::Left => draw_left(&cx, buf, r, &mut hits),
                Side::Right => right_scroll_limit = draw_right(&cx, buf, r, &mut hits),
            }
            // a hairline marks the drawer's inner edge over the centre column
            let ex = match side {
                Side::Left => r.right().saturating_sub(1),
                Side::Right => r.x,
            };
            for y in r.y..r.bottom() {
                put(buf, ex, y, cx.t.structure("rail"), cx.st(MUTED, PANEL), 1);
            }
        }
        if let Some(e) = &a.ui.edit {
            hits.add(area, Target::EditScrim);
            let title = match &e.target {
                crate::ui::EditTarget::RenameSession { .. } => "Rename session",
                _ => &e.label,
            };
            let is_terminal_rename =
                matches!(e.target, crate::ui::EditTarget::RenameTerminal { .. });
            let height = if is_terminal_rename { 10 } else { 8 };
            let m = modal(
                &cx,
                buf,
                area,
                modal_box(area, MODAL_SMALL, height),
                title,
                &mut hits,
            );
            let (rows, _) = e.buf.layout(m.w.max(1) as usize);
            let masked = "•".repeat(e.buf.text().chars().count());
            put(
                buf,
                m.x,
                m.body.y,
                if matches!(
                    e.target,
                    crate::ui::EditTarget::ProviderKey { .. }
                        | crate::ui::EditTarget::McpHeader { .. }
                ) {
                    &masked
                } else {
                    rows.first().map(String::as_str).unwrap_or("")
                },
                cx.st(PRIMARY, PANEL).add_modifier(Modifier::UNDERLINED),
                m.w,
            );
            if matches!(e.target, crate::ui::EditTarget::AddProject) {
                put(
                    buf,
                    m.x,
                    m.body.y + 1,
                    "Absolute path of a directory on the machine running Core",
                    cx.st(MUTED, PANEL),
                    m.w,
                );
            }
            if is_terminal_rename {
                let by = m.body.bottom().saturating_sub(1);
                let labels = [
                    ("Cancel", Target::EditCancel),
                    ("Rename", Target::EditConfirm),
                ];
                let total: u16 = labels
                    .iter()
                    .map(|(l, _)| width(l) as u16 + 4 + 2)
                    .sum::<u16>()
                    .saturating_sub(2);
                let mut x = m.x + m.w.saturating_sub(total);
                for (label, target) in labels {
                    let s = format!("[ {label} ]");
                    let sw = width(&s) as u16;
                    let rect = Rect::new(x, by, sw, 1);
                    let hot = cx.hovered(rect);
                    let style = if hot {
                        cx.st(PRIMARY, SELECTED).add_modifier(Modifier::BOLD)
                    } else {
                        cx.st(PRIMARY, RAISED)
                    };
                    let x1 = put(buf, x, by, &s, style, sw);
                    hits.add(Rect::new(x, by, x1 - x, 1), target);
                    x = x1 + 2;
                }
            }
            hint_row(&cx, buf, &m, &[("enter", "save"), ("esc", "cancel")]);
        }
        if let Some(o) = &a.ui.overlay {
            draw_overlay(&cx, buf, area, o, &mut hits);
        }
        if let Some(d) = &a.ui.dialog {
            let confirm = if d.busy {
                format!("{} Working…", cx.t.spinner(a.frame))
            } else {
                d.confirm.clone()
            };
            let mut body = d.body.clone();
            let error_row = d.error.as_ref().map(|err| {
                let g = cx.t.status("error").0;
                (body.len(), format!("{g} {err}"))
            });
            if let Some((_, ref line)) = error_row {
                body.push(line.clone());
            }
            draw_dialog(
                &cx,
                buf,
                area,
                &d.title,
                &body,
                Some((
                    &d.cancel,
                    &confirm,
                    d.danger,
                    d.button,
                    matches!(
                        d.action,
                        crate::ui::Confirmed::CloseDirty { .. }
                            | crate::ui::Confirmed::CloseDirtyGroup { .. }
                    )
                    .then(|| a.manifest.ui_text("layout.unsaved.discard", &[]))
                    .as_deref(),
                    d.busy,
                    d.error.as_deref(),
                )),
                match &d.action {
                    crate::ui::Confirmed::AttachTerminalEvidence { offset, .. } => Some(*offset),
                    _ => None,
                },
                &mut hits,
            );
        } else if let Some((title, body)) = a.blocking() {
            draw_dialog(&cx, buf, area, &title, &body, None, None, &mut hits);
        }
        if a.ui.overlay.is_none() && a.ui.dialog.is_none() {
            for (anchor, label) in &tab_tips {
                draw_tooltip(&cx, buf, *anchor, label, &mut hits);
            }
        }
    }
    // The splash wipes into the first live frame: cells right of the curtain
    // still show the splash.
    if app.ui.splash.phase(app.ui.splash.frame(now), area.width) == crate::splash::Phase::Curtain {
        let palette = splash_palette(app);
        app.ui.splash.overlay(frame.buffer_mut(), now, &palette);
    }
    // The terminal cursor shows where typing goes.
    if let Some(p) = cursor_position(app, &regions) {
        frame.set_cursor_position(p);
    }
    app.hits = hits;
    match turn_details_geometry {
        Some((anchor, rect)) => {
            if let Some(popover) = app.ui.turn_details.as_mut() {
                popover.anchor = anchor;
                popover.rect = rect;
            }
        }
        None => app.ui.turn_details = None,
    }
    app.ui.right_scroll_limit = right_scroll_limit;
    app.ui.right_top = app.ui.right_top.min(right_scroll_limit);
    app.ui.groups.tab_rects = tab_rects;
    let max = metrics.0.saturating_sub(metrics.1);
    let top = if app.ui.scroll.follow {
        max
    } else {
        app.ui.scroll.top.min(max)
    };
    if let (Some(screen), Some((selection, _))) = (&timeline_screen, &mut app.timeline_drag) {
        selection.capture(screen, top);
    }
    app.timeline_screen = timeline_screen;
    app.regions = regions;
    app.ui.timeline_total = metrics.0;
    app.ui.timeline_height = metrics.1;
    if metrics.3 {
        if let Some(id) = app.viewed_id().map(str::to_owned) {
            app.ui.prompt_anchors.remove(&id);
        }
    }
    if let Some(t) = &timeline {
        app.ui.timeline_blocks = t.blocks.clone();
        let n = app.ui.timeline_blocks.len();
        // A fold changes line ranges and can add or remove blocks; keep the
        // selection on the same key rather than the same index.
        if let Some(key) = app.ui.timeline_sel_key.clone() {
            if let Some(i) = app.ui.timeline_blocks.iter().position(|b| b.key == key) {
                app.ui.timeline_sel = Some(i);
            }
        }
        app.ui.timeline_sel = app.ui.timeline_sel.map(|i| i.min(n.saturating_sub(1)));
    }
    // keep the stored scroll honest after clamping
    if !app.ui.scroll.follow {
        let max_top = metrics.0.saturating_sub(metrics.1);
        if max_top > 0 && app.ui.scroll.top >= max_top {
            app.ui.scroll = Scroll::default();
        }
    }
    app.flush_path_link_requests();
    app.clear_busy_cache();
}

/// Feed the splash the milestones the client can observe. Time never moves the
/// bar; a failed start stops covering the screen so the error can be read.
fn observe_splash(app: &mut App, now: std::time::Instant) {
    app.ui
        .splash
        .set_animate(!app.theme.opts.reduced_motion && !app.theme.mono());
    let failed = matches!(
        &app.state.connection,
        ConnectionState::Offline { .. }
            | ConnectionState::AuthFailed { .. }
            | ConnectionState::Incompatible { .. }
    ) || matches!(
        &app.state.connection,
        ConnectionState::Reconnecting { attempt, .. } if *attempt >= 2
    );
    if failed {
        app.ui.splash.dismiss();
        return;
    }
    // A headless or test app already holds its live data before the first
    // frame, so there was no launch to show: cut straight to the shell. A real
    // launch paints the splash before sync runs, even when Core is already up,
    // and then plays through its flash and curtain.
    if !app.ui.splash.seen() {
        let already_live = app.state.connection.is_live()
            || app.state.snapshots_applied > 0
            || app.state.config.is_some()
            || app.state.core.is_some();
        if already_live {
            app.ui.splash.dismiss();
            return;
        }
        app.ui.splash.mark_seen();
    }
    let stage = if app.state.connection.is_live() && app.state.snapshots_applied > 0 {
        5
    } else if app.state.connection.is_live() {
        4
    } else if app.state.config.is_some() {
        3
    } else if app.state.snapshots_applied > 0 {
        2
    } else if app.state.core.is_some() {
        1
    } else {
        0
    };
    app.ui.splash.reach(stage, now);
}

fn splash_palette(app: &App) -> crate::splash::Palette {
    let ink = app.theme.style(PRIMARY, CANVAS);
    let logo = ink.add_modifier(Modifier::BOLD);
    // The flash brightens white ink toward pure white on a truecolor dark
    // terminal; elsewhere bold is the only extra emphasis there is.
    let peak = if app.theme.opts.tier == crate::theme::Tier::TrueColor
        && app.theme.opts.mode == crate::theme::Mode::Dark
    {
        ink.add_modifier(Modifier::BOLD)
            .fg(Color::Rgb(255, 255, 255))
    } else {
        logo
    };
    crate::splash::Palette {
        logo,
        ink,
        dim: app.theme.style("text.faint", CANVAS),
        muted: app.theme.style(MUTED, CANVAS),
        border: app.theme.style("border.strong", CANVAS),
        peak,
        ascii: app.theme.opts.ascii,
    }
}

/// Render to a text grid (one string per row), for tests and frame dumps.
pub fn render_text(app: &mut App, w: u16, h: u16) -> Vec<String> {
    buffer_rows(&render_buffer(app, w, h))
}

/// Render to a cell buffer (styles included), for frame dumps and SVG.
pub fn render_buffer(app: &mut App, w: u16, h: u16) -> Buffer {
    use ratatui::backend::TestBackend;
    let mut term = ratatui::Terminal::new(TestBackend::new(w, h)).expect("test terminal");
    term.draw(|f| render(f, app)).expect("draw");
    term.backend().buffer().clone()
}

pub fn buffer_rows(buf: &Buffer) -> Vec<String> {
    (0..buf.area.height)
        .map(|y| {
            let mut s = String::new();
            let mut x = 0;
            while x < buf.area.width {
                let c = &buf[(x, y)];
                let sym = c.symbol();
                s.push_str(sym);
                x += (text::width(sym) as u16).max(1);
            }
            s.trim_end().to_owned()
        })
        .collect()
}

/// The editor uses the modal body, leaving its header and footer visible.
/// The editor's text area: below the title row and, as in the read-only view,
/// a blank row when the panel has room; the find bar takes the last two rows.
pub(crate) fn file_editor_area(r: Rect, finding: bool) -> Rect {
    let top = if r.height >= 8 { 2 } else { 1 };
    Rect::new(
        r.x.saturating_add(1),
        r.y.saturating_add(top),
        r.width.saturating_sub(2),
        r.height.saturating_sub(top + if finding { 3 } else { 1 }),
    )
}

fn manager_editor_parts(
    m: &Modal,
    main_top: u16,
    content_x: u16,
    content_w: u16,
    note: &str,
) -> (Vec<String>, Rect, u16) {
    let note_lines = text::wrap(note.trim(), content_w as usize);
    let top = main_top
        .saturating_add(1)
        .saturating_add(note_lines.len() as u16)
        .saturating_add(1);
    let buffer = Rect::new(content_x, top, content_w, m.hint_y.saturating_sub(top));
    (note_lines, buffer, m.hint_y)
}

/// The Memory/Soul editor's CodeBuffer area for a frame of `size`.
pub(crate) fn manager_editor_buffer_area(size: (u16, u16), note: &str) -> Rect {
    let area = Rect::new(0, 0, size.0, size.1);
    let m = Modal::of(settings_box(area));
    let main_top = m.body.y.saturating_add(2);
    let nav_w = 22u16.min(m.w.saturating_sub(24));
    let content_x = m.x + nav_w + 2;
    let content_w = m.w.saturating_sub(nav_w + 2);
    manager_editor_parts(&m, main_top, content_x, content_w, note).1
}

/// `modified`, `saved`, or why a save would be refused, right-aligned in the header.
fn edit_status(edit: &FileEdit) -> String {
    match (edit.saving, edit.stale, edit.dirty()) {
        (true, _, _) => "saving…".into(),
        (_, true, _) => "changed on disk · reload".into(),
        (_, _, true) => "● modified".into(),
        _ => "editing".into(),
    }
}

/// The editor: the same gutter as the read-only view, the cursor line, and a hint row.
fn draw_file_edit(cx: &Cx, buf: &mut Buffer, r: Rect, edit: &FileEdit, hits: &mut HitMap) {
    let finding = cx.app.ui.file_search.as_ref();
    edit.buf
        .render(buf, file_editor_area(r, finding.is_some()), cx.t);
    if finding.is_none() && r.height >= 3 {
        // The editor leaves its bottom row for the same selection hint the
        // read-only source shows; Find owns that row while it is open.
        let hint = format!("ctrl+a select all{}ctrl+c copy", cx.sep());
        put(
            buf,
            r.x + 1,
            r.bottom() - 1,
            &hint,
            cx.st(MUTED, CANVAS),
            r.width.saturating_sub(1),
        );
    }
    if let Some(search) = finding {
        let count = edit.buf.find(&search.query, search.case_sensitive).len();
        let y = r.bottom().saturating_sub(2);
        let limit = r.right().saturating_sub(1);
        let mut x = put(
            buf,
            r.x + 1,
            y,
            "Find ",
            cx.st(MUTED, CANVAS),
            r.width.saturating_sub(2),
        );
        let input = format!("{} ", search.query);
        let start = x;
        x = put(
            buf,
            x,
            y,
            &input,
            cx.st(PRIMARY, CANVAS),
            limit.saturating_sub(x),
        );
        hits.add(
            Rect::new(start, y, x.saturating_sub(start).max(1), 1),
            Target::EditorFindInput,
        );
        for (label, target) in [
            (format!(" {count} matches "), None),
            (
                format!("Aa:{} ", if search.case_sensitive { "on" } else { "off" }),
                Some(Target::EditorFindCase),
            ),
            ("↑ ".into(), Some(Target::EditorFindPrevious)),
            ("↓ ".into(), Some(Target::EditorFindNext)),
            ("Close".into(), Some(Target::EditorFindClose)),
        ] {
            let start = x;
            x = put(
                buf,
                x,
                y,
                &label,
                cx.st(SECONDARY, CANVAS),
                limit.saturating_sub(x),
            );
            if let Some(target) = target {
                if x > start {
                    hits.add(Rect::new(start, y, x - start, 1), target);
                }
            }
        }
        let y = r.bottom().saturating_sub(1);
        let mut x = put(
            buf,
            r.x + 1,
            y,
            "Replace ",
            cx.st(MUTED, CANVAS),
            r.width.saturating_sub(2),
        );
        let start = x;
        x = put(
            buf,
            x,
            y,
            &format!("{} ", search.replacement),
            cx.st(PRIMARY, CANVAS),
            limit.saturating_sub(x),
        );
        hits.add(
            Rect::new(start, y, x.saturating_sub(start).max(1), 1),
            Target::EditorReplaceInput,
        );
        for (label, target) in [
            (" Replace ", Target::EditorReplaceOne),
            ("All", Target::EditorReplaceAll),
        ] {
            let start = x;
            x = put(
                buf,
                x,
                y,
                label,
                cx.st(SECONDARY, CANVAS),
                limit.saturating_sub(x),
            );
            if x > start {
                hits.add(Rect::new(start, y, x - start, 1), target);
            }
        }
    }
}

fn cursor_position(app: &App, g: &Regions) -> Option<Position> {
    if app.ui.dialog.is_some() || app.blocking().is_some() {
        return None;
    }
    if let (Some(edit), true, None, View::Session) = (
        &app.ui.file_edit,
        app.ui.file_open,
        &app.ui.overlay,
        app.ui.view,
    ) {
        let r = g.panel.unwrap_or(g.timeline);
        if let Some(search) = &app.ui.file_search {
            let (prefix, value, y) = if search.replace_focus {
                (9, &search.replacement, r.bottom().saturating_sub(1))
            } else {
                (6, &search.query, r.bottom().saturating_sub(2))
            };
            return Some(Position::new(
                (r.x + prefix + width(value) as u16).min(r.right().saturating_sub(2)),
                y,
            ));
        }
        return edit
            .buf
            .cursor(file_editor_area(r, false))
            .map(|(x, y)| Position::new(x, y));
    }
    // The file modal hides the page underneath, including the composer's
    // caret, unless the editor above is the one taking input.
    if app.ui.file_open || app.ui.diff_open.is_some() {
        return None;
    }
    if app.ui.view == View::Onboarding {
        return None;
    }
    if app.ui.view == View::Settings {
        if app.ui.overlay.is_some() {
            return None;
        }
        if let Some(edit) = app.ui.manager_edit.as_ref() {
            let note = app.manager_editor_note(edit.kind);
            let area = manager_editor_buffer_area(app.size, &note);
            return edit.buf.cursor(area).map(|(x, y)| Position::new(x, y));
        }
        let m = Modal::of(settings_box(g.area));
        let col = text::width(&app.ui.settings_search.text()) as u16;
        return Some(Position::new(
            m.x + 2 + col.min(m.w.saturating_sub(3)),
            m.body.y,
        ));
    }
    if let Some(Overlay {
        kind: OverlayKind::Palette(p),
        ..
    }) = &app.ui.overlay
    {
        let m = Modal::of(palette_box(g.area));
        let (_, (_, c)) = p.query.layout(m.w.saturating_sub(2) as usize);
        return Some(Position::new(m.x + 2 + c as u16, m.body.y));
    }
    if app.ui.overlay.is_some() {
        return None;
    }
    if let Some(e) = &app.ui.edit {
        let height = if matches!(e.target, crate::ui::EditTarget::RenameTerminal { .. }) {
            10
        } else {
            8
        };
        let m = Modal::of(modal_box(g.area, MODAL_SMALL, height));
        let (_, (_, col)) = e.buf.layout(m.w.max(1) as usize);
        return Some(Position::new(
            m.x + (col as u16).min(m.w.saturating_sub(1)),
            m.body.y,
        ));
    }
    if app.terminal_focused {
        if !app.terminal_controlled {
            return None;
        }
        let body = g.terminal?;
        let has_banner = app.terminal_panel.notice.is_some() || app.terminal_panel.error.is_some();
        let screen = crate::terminal_panel::screen_area_with_banners(
            body,
            false,
            app.terminal_panel.screen.gap,
            has_banner,
            app.terminal_panel.find.is_some(),
        );
        return app
            .terminal_panel
            .screen
            .cursor_position(screen)
            .map(|(x, y)| Position::new(x, y));
    }
    if app.ui.focus == Focus::Waiting {
        return ask_input_cursor(app, g);
    }
    if app.ui.focus != Focus::Composer || !app.writable() {
        return None;
    }
    let inner = composer_inner_with(
        composer_without_pending(g.composer, app.pending_inputs().len()),
        app.composer_ref().images.len(),
    );
    let (rows, (cr, cc)) = app.composer_view().layout(inner.width as usize);
    let input_height = inner.height as usize;
    let first = app.ui.composer_drag.map_or_else(
        || visible_first(rows.len(), cr, input_height),
        |(_, top)| top,
    );
    if cr < first || cr - first >= input_height {
        return None;
    }
    Some(Position::new(
        inner.x + cc as u16,
        inner.y + (cr - first) as u16,
    ))
}

/// The terminal cursor in the question card's custom answer field.
fn ask_input_cursor(app: &App, g: &Regions) -> Option<Position> {
    if !app.writable() {
        return None;
    }
    let c = app.ask_current()?;
    if c.sent || c.review() || !c.field() {
        return None;
    }
    if ask_docked(app) {
        let inner = composer_inner_with(
            composer_without_pending(g.composer, app.pending_inputs().len()),
            0,
        );
        let (rows, (cr, cc)) = c.pick()?.input.layout(inner.width as usize);
        let first = visible_first(rows.len(), cr, inner.height as usize);
        if cr < first || cr - first >= inner.height as usize {
            return None;
        }
        return Some(Position::new(
            inner.x + cc as u16,
            inner.y + (cr - first) as u16,
        ));
    }
    let r = g.waiting;
    if r.height < 3 || r.width < 12 {
        return None;
    }
    let card = Rect::new(r.x + 2, r.y, r.width.saturating_sub(4), r.height);
    let x = card.x + 3;
    let end = card.right().saturating_sub(2);
    let inner_w = end.saturating_sub(x);
    let (_, (row, col)) = c.pick()?.input.layout(inner_w.saturating_sub(2) as usize);
    let at = wait_rows(app, r.width, r.height as usize, "\u{2026}")
        .iter()
        .position(|line| matches!(line, WRow::Input(i, _) if *i == row))?;
    Some(Position::new(x + 2 + col as u16, card.y + at as u16))
}

pub(crate) fn visible_first(total: usize, cursor_row: usize, h: usize) -> usize {
    if total <= h {
        0
    } else {
        (cursor_row + 1).saturating_sub(h).min(total - h)
    }
}

// ============================================================================
// heights
// ============================================================================

/// The text area inside the card, below the attachment thumbnails.
pub(crate) fn composer_inner_with(r: Rect, images: usize) -> Rect {
    let r = composer_card(composer_content(r), images);
    Rect::new(
        r.x + 4,
        r.y + 2,
        r.width.saturating_sub(8),
        r.height.saturating_sub(6),
    )
}

pub(crate) fn composer_without_pending(r: Rect, count: usize) -> Rect {
    let extra = if count == 0 {
        0
    } else {
        (count.min(4) + 2) as u16
    }
    .min(r.height.saturating_sub(8));
    let extra = if extra < 3 { 0 } else { extra };
    Rect::new(r.x, r.y + extra, r.width, r.height.saturating_sub(extra))
}

#[cfg(test)]
mod composer_geometry_tests {
    use super::*;

    #[test]
    fn pending_cards_shift_the_input_and_respect_small_terminals() {
        let r = Rect::new(10, 20, 80, 14);
        assert_eq!(composer_inner_with(composer_without_pending(r, 0), 0).y, 22);
        assert_eq!(composer_inner_with(composer_without_pending(r, 1), 0).y, 25);
        assert_eq!(composer_inner_with(composer_without_pending(r, 8), 0).y, 28);
        assert_eq!(composer_inner_with(composer_without_pending(r, 1), 1).y, 28);
        let short = Rect::new(0, 0, 80, 10);
        assert_eq!(composer_without_pending(short, 1), short);
    }

    #[test]
    fn attachment_thumbnails_wrap_by_width_and_are_square() {
        assert_eq!(composer_image_rows(80, 0), 0);
        assert_eq!(composer_image_rows(80, 1), 4, "name + 3 rows");
        assert_eq!(composer_image_rows(80, 9), 4, "nine fit one line");
        assert_eq!(composer_image_rows(80, 10), 8, "the tenth wraps");
        assert_eq!(composer_image_rows(40, 8), 8, "four per line");
    }
}

fn composer_content(r: Rect) -> Rect {
    Rect::new(r.x, r.y, r.width, r.height.saturating_sub(1))
}

/// Rows the composer's attachment strip needs above the card: each thumbnail
/// is a square with its muted name on the row above. A collapsed paste has no
/// strip: its marker sits in the draft.
fn composer_image_rows(width: u16, images: usize) -> u16 {
    if images == 0 {
        return 0;
    }
    let gap = 2u16;
    let available = width.saturating_sub(6);
    let per_line = (available + gap)
        .checked_div(crate::images::COMPOSER_THUMB_COLS as u16 + gap)
        .unwrap_or(0)
        .max(1) as usize;
    let lines = images.div_ceil(per_line);
    (lines * (1 + crate::images::COMPOSER_THUMB_ROWS)) as u16
}

fn composer_card(r: Rect, images: usize) -> Rect {
    let offset = composer_image_rows(r.width, images).min(r.height.saturating_sub(7));
    Rect::new(r.x, r.y + offset, r.width, r.height - offset)
}

fn heights(app: &App, w: u16) -> Heights {
    let banner = u16::from(!app.banners().is_empty());
    let inner_w = w.saturating_sub(8) as usize;
    let docked = ask_docked(app);
    let rows = match app
        .ask_current()
        .filter(|_| docked)
        .and_then(|c| c.pick().cloned())
    {
        Some(pick) => pick.input.layout(inner_w).0.len(),
        None => app.composer_view().layout(inner_w).0.len(),
    }
    .clamp(1, 8) as u16;
    let images = if docked {
        0
    } else {
        app.composer_ref().images.len()
    };
    let (waiting, mut composer) = (
        waiting_height(app, w),
        rows + 7
            + if app.pending_inputs().is_empty() {
                0
            } else {
                app.pending_inputs().len().min(4) as u16 + 2
            }
            + composer_image_rows(w, images),
    );
    // Schedule mode draws its strip above the composer card, on two rows when the centre is narrow
    // (plan 83).
    if let Some(schedule) = app.schedule_mode() {
        composer += if schedule.error.is_some() {
            3
        } else if w < 185 {
            2
        } else {
            1
        };
    }
    Heights {
        heading: u16::from(
            !app.narrow() && app.ui.view != View::Settings && app.viewed_root().is_some(),
        ),
        banner,
        waiting,
        composer,
    }
}

/// Option rows the question card shows at most; the cursor scrolls the rest.
/// Rows the custom answer field shows at most; it scrolls with the cursor.
const ASK_INPUT_ROWS: usize = 3;

// ============================================================================
// header
// ============================================================================

fn toggle_glyph(cx: &Cx, side: Side) -> String {
    let open = match side {
        Side::Left => {
            if cx.app.narrow() {
                cx.app.ui.drawer == Some(Side::Left)
            } else {
                cx.app.ui.left_open
            }
        }
        Side::Right => {
            if cx.app.narrow() {
                cx.app.ui.drawer == Some(Side::Right)
            } else {
                cx.app.ui.right_open
            }
        }
    };
    cx.t.sidebar_glyph(match (side, open) {
        (Side::Left, true) => "left_open",
        (Side::Left, false) => "left_closed",
        (Side::Right, true) => "right_open",
        (Side::Right, false) => "right_closed",
    })
    .to_owned()
}

fn draw_header(cx: &Cx, buf: &mut Buffer, g: &Regions, hits: &mut HitMap) {
    let base = cx.st(SECONDARY, SIDEBAR);
    clear(buf, g.header, base);
    for (side, rect, focus) in [
        (Side::Left, g.toggle_left, Focus::ToggleLeft),
        (Side::Right, g.toggle_right, Focus::ToggleRight),
    ] {
        let focused = cx.app.ui.focus == focus;
        // Keyboard focus fills the whole toggle with the gray selected fill.
        let style = if focused {
            cx.st(PRIMARY, SELECTED)
        } else {
            cx.st(SECONDARY, SIDEBAR)
        };
        if focused {
            clear(buf, rect, style);
        }
        let glyph = toggle_glyph(cx, side);
        let gw = width(&glyph) as u16;
        match side {
            Side::Left => {
                let x = if g.rail.is_some() {
                    rect.x + rect.width.saturating_sub(gw) / 2
                } else {
                    rect.x + 1
                };
                put(
                    buf,
                    x,
                    rect.y,
                    &glyph,
                    style,
                    rect.right().saturating_sub(x),
                );
            }
            Side::Right => {
                let gx = rect.x + rect.width.saturating_sub(gw + 1);
                put(buf, gx, rect.y, &glyph, style, gw);
            }
        }
        hits.add(
            rect,
            if side == Side::Left {
                Target::ToggleLeft
            } else {
                Target::ToggleRight
            },
        );
    }

    // The sidebar icons live in the band over the docked left sidebar.
    if let Some(l) = g
        .left
        .filter(|l| l.width.saturating_sub(1) > crate::layout::RAIL_WIDTH)
    {
        draw_tab_icons(cx, buf, l, hits);
    }

    // unread notices: the plain number, only when there are some
    let unread = cx.app.ui.alerts.unread();
    if unread > 0 {
        let s = unread.to_string();
        let x = g.bell.x + g.bell.width.saturating_sub(width(&s) as u16 + 1);
        put(
            buf,
            x,
            g.bell.y,
            &s,
            cx.st("text.secondary", SIDEBAR),
            g.bell.width,
        );
        hits.add(g.bell, Target::Notifications);
    }

    // title, breadcrumbs and status, centred over the centre column
    let tx0 = g.title.x.max(g.centre.x);
    let tr = Rect::new(
        tx0,
        g.title.y,
        g.title.right().min(g.centre.right()).saturating_sub(tx0),
        g.title.height,
    );
    if tr.width < 3 {
        return;
    }
    // The session tabs live in the groups' strips; the header keeps the run status.
    draw_crumb(cx, buf, tr);
}

/// The header keeps the run status at the right edge.
fn draw_crumb(cx: &Cx, buf: &mut Buffer, tr: Rect) {
    let a = cx.app;
    let status = header_status(cx);
    let status_w = status.as_ref().map_or(0, |(s, _)| width(s) + 2);
    if let Some((s, style)) = &status {
        let sx = tr.right().saturating_sub(width(s) as u16 + 1);
        put(buf, sx, tr.y, s, *style, width(s) as u16);
    }
    let parts: Vec<String> = if a.ui.view == View::Settings {
        vec!["Settings".to_owned()]
    } else {
        Vec::new()
    };
    let sep = format!(" {} ", cx.t.structure("breadcrumb"));
    let room = (tr.width as usize).saturating_sub(status_w + 2);
    let shown = paint::crumb_left(&parts, &sep, cx.ell(), room);
    let (head, last) = match shown.rfind(&sep) {
        Some(i) => shown.split_at(i + sep.len()),
        None => ("", shown.as_str()),
    };
    let x = put(buf, tr.x + 1, tr.y, head, cx.st(MUTED, SIDEBAR), tr.width);
    put(
        buf,
        x,
        tr.y,
        last,
        cx.st(PRIMARY, SIDEBAR).add_modifier(Modifier::BOLD),
        tr.right().saturating_sub(x),
    );
}

fn session_glyph(cx: &Cx, id: &str, bg: &str, kind: crate::theme::SpinnerKind) -> (String, Style) {
    let a = cx.app;
    let ascii = cx.t.opts.ascii;
    if a.session_waiting(id) {
        let (g, tok) = cx.t.attention("waiting");
        (g.to_owned(), cx.st(tok, bg))
    } else if a.is_busy(id) {
        (
            cx.t.spinner_kind(a.frame, kind).to_owned(),
            cx.st(PRIMARY, bg),
        )
    } else if a.ui.failed_sessions.contains(id) {
        (
            if ascii { "o" } else { "\u{25cf}" }.to_owned(),
            cx.st("status.error", bg),
        )
    } else if a.ui.unread_sessions.contains(id) {
        (
            if ascii { "*" } else { "\u{25cf}" }.to_owned(),
            cx.st("status.info", bg),
        )
    } else {
        (
            if ascii { "." } else { "\u{b7}" }.to_owned(),
            cx.st(MUTED, bg),
        )
    }
}

fn header_status(cx: &Cx) -> Option<(String, Style)> {
    let a = cx.app;
    match &a.state.connection {
        ConnectionState::Live => {
            a.viewed_id()?;
            if !a.wait_items().is_empty() {
                // `◆ waiting for you`: a wait is pending in this session or a child.
                let (g, _, tok) = cx.t.status("waiting");
                Some((format!("{g} waiting for you"), cx.st(tok, SIDEBAR)))
            } else {
                None
            }
        }
        ConnectionState::Starting | ConnectionState::Connecting => Some((
            format!("{} {}", cx.t.spinner(a.frame), a.state.connection.label()),
            cx.st(SECONDARY, SIDEBAR),
        )),
        c => {
            let (g, _, tok) = cx.t.status("error");
            Some((
                format!(
                    "{g} {}",
                    // A dropped stream reads as offline too (DESIGN_PLAN D18):
                    // the banner says it is retrying.
                    if matches!(c, ConnectionState::Reconnecting { .. }) {
                        "offline"
                    } else {
                        c.label()
                    }
                ),
                cx.st(tok, SIDEBAR),
            ))
        }
    }
}

// ============================================================================
// banner and toasts
// ============================================================================

/// A viewed subagent's four-cell root-back strip: a grey full-height gutter at
/// the page's left edge, with the arrow centred in it. The whole strip is the
/// hit area and returns to the root.
fn draw_session_back(cx: &Cx, buf: &mut Buffer, r: Rect, hits: &mut HitMap) {
    if r.height == 0 || r.width == 0 {
        return;
    }
    let hot = cx.hovered(r);
    let fill = if hot { ACTIVE } else { RAISED };
    clear(buf, r, cx.st(MUTED, fill));
    let arrow_x = r.x + r.width.saturating_sub(1) / 2;
    let arrow_y = r.y + r.height.saturating_sub(1) / 2;
    put(
        buf,
        arrow_x,
        arrow_y,
        cx.t.control("back"),
        cx.st(if hot { PRIMARY } else { MUTED }, fill),
        1,
    );
    hits.add(r, Target::SessionRootBack);
}

/// The first row of an open session's page, on the black page surface. A root
/// session keeps it blank: its full title is already the active tab. A viewed
/// subagent is named here, shifted right of the full-height root-back strip.
fn draw_heading(cx: &Cx, buf: &mut Buffer, r: Rect) {
    if r.height == 0 {
        return;
    }
    let a = cx.app;
    let Some(viewed) = a.viewed() else {
        return;
    };
    let style = cx.st(SECONDARY, CANVAS);
    clear(buf, r, style);
    if viewed.parent_id.is_none() {
        return;
    }
    let title = if viewed.title.is_empty() {
        "Untitled"
    } else {
        viewed.title.as_str()
    };
    let edge = r.right().saturating_sub(1);
    // Keep the title readable: at least two fifths of the row (and never
    // less than 12 cells when there is room), then compact the metadata.
    let min_title = (r.width.saturating_mul(2) / 5)
        .max(12)
        .min(r.width.saturating_sub(3).max(1));
    let max_meta = edge.saturating_sub(r.x + 1 + min_title + 2);
    let meta = heading_metadata(
        &session_meta_parts(a, viewed),
        max_meta as usize,
        &cx.sep(),
        cx.t.structure("separator"),
        cx.ell(),
    );
    let meta_w = width(&meta) as u16;
    let meta_x = edge.saturating_sub(meta_w);
    let room = meta_x.saturating_sub(r.x + 1 + 2);
    put(
        buf,
        r.x + 1,
        r.y,
        &truncate(title, room as usize, cx.ell()),
        style,
        room,
    );
    if meta_w > 0 {
        put(buf, meta_x, r.y, &meta, cx.st(MUTED, CANVAS), meta_w);
    }
}

/// The heading's four metadata values in stable order: agent, model, provider,
/// effort. Missing model values read `default`, matching the composer.
fn session_meta_parts(app: &App, s: &crate::api::Session) -> [String; 4] {
    let agent = crate::text::capitalize(s.agent_label());
    let reference = app.effective_model(Some(s));
    let (provider, model) = if reference.is_empty() {
        ("default".to_owned(), "default".to_owned())
    } else {
        let (provider, name, _) = model_parts(app, &reference);
        (
            if provider.is_empty() {
                "default".to_owned()
            } else {
                provider
            },
            if name.is_empty() {
                "default".to_owned()
            } else {
                name
            },
        )
    };
    let effort = s
        .extra
        .get("effort")
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty())
        .unwrap_or("default")
        .to_owned();
    [agent, model, provider, effort]
}

/// Join metadata in stable order, first with the spaced separator, then with
/// the compact one, then with each field shortened to an equal share. A row too
/// narrow for four fields falls back to one ellipsised line.
fn heading_metadata(parts: &[String], room: usize, sep: &str, compact: &str, ell: &str) -> String {
    if room == 0 || parts.is_empty() {
        return String::new();
    }
    let full = parts.join(sep);
    if width(&full) <= room {
        return full;
    }
    let tight = parts.join(compact);
    if width(&tight) <= room {
        return tight;
    }
    let separators = width(compact) * parts.len().saturating_sub(1);
    let Some(budget) = room.checked_sub(separators) else {
        return truncate(&tight, room, ell);
    };
    if budget < parts.len() {
        return truncate(&tight, room, ell);
    }
    let base = budget / parts.len();
    let extra = budget % parts.len();
    let mut out = String::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.push_str(compact);
        }
        out.push_str(&truncate(part, base + usize::from(i < extra), ell));
    }
    out
}

fn draw_banner(cx: &Cx, buf: &mut Buffer, r: Rect, hits: &mut HitMap) {
    if r.height == 0 {
        return;
    }
    let banners = cx.app.banners();
    let Some(b) = banners.first() else { return };
    let row = Rect::new(r.x, r.y, r.width, 1);
    clear(buf, row, cx.st(SECONDARY, PANEL));
    let (glyph, tok) = if b.loading {
        (cx.t.spinner(cx.app.frame).to_owned(), "text.primary")
    } else {
        let (g, t) = cx.level(b.level);
        (g.to_owned(), t)
    };
    // right block: +N, action, hide
    let mut right: Vec<(String, Style, Option<Target>)> = Vec::new();
    if banners.len() > 1 {
        right.push((format!("+{}", banners.len() - 1), cx.st(MUTED, PANEL), None));
    }
    if let Some((key, label, _)) = &b.action {
        let t = if key.is_empty() {
            label.clone()
        } else {
            format!("{key} {label}")
        };
        right.push((t, cx.st(SECONDARY, PANEL), Some(Target::BannerAction(0))));
    }
    if let Some(i) = b.hide {
        right.push((
            format!("{} hide", cx.t.structure("close")),
            cx.st(MUTED, PANEL),
            Some(Target::BannerHide(i)),
        ));
    }
    let gap = cx.sep();
    let total: usize = right.iter().map(|(s, _, _)| width(s)).sum::<usize>()
        + gap.chars().count() * right.len().saturating_sub(1)
        + 1;
    let mut rx = r.right().saturating_sub(total as u16 + 1);
    let edge = rx;
    for (i, (s, style, target)) in right.iter().enumerate() {
        if i > 0 {
            rx = put(buf, rx, r.y, &gap, cx.st(MUTED, PANEL), r.right() - rx);
        }
        let x1 = put(buf, rx, r.y, s, *style, r.right().saturating_sub(rx));
        if let Some(t) = target {
            hits.add(Rect::new(rx, r.y, x1 - rx, 1), t.clone());
        }
        rx = x1;
    }
    put(buf, r.x + 1, r.y, &glyph, cx.st(tok, PANEL), 2);
    // The first words in the level colour, the rest secondary.
    let room = (edge.saturating_sub(r.x + 4)) as usize;
    let text = truncate(&b.text, room.saturating_sub(2), cx.ell());
    let cut = banner_head(&text);
    let (head, rest) = text.split_at(cut);
    let hx = put(
        buf,
        r.x + 3,
        r.y,
        head,
        cx.st(tok, PANEL).add_modifier(Modifier::BOLD),
        room as u16,
    );
    put(
        buf,
        hx,
        r.y,
        rest,
        cx.st(SECONDARY, PANEL),
        (r.x + 3 + room as u16).saturating_sub(hx),
    );
}

/// Where a banner's lead phrase ends: its first ` · ` or `. `, else its first
/// four words.
fn banner_head(text: &str) -> usize {
    for sep in [" \u{b7} ", ". "] {
        if let Some(i) = text.find(sep) {
            return i;
        }
    }
    let mut words = 0;
    for (i, c) in text.char_indices() {
        if c == ' ' {
            words += 1;
            if words == 4 {
                return i;
            }
        }
    }
    text.len()
}

/// Toasts (D15): top-right under the header (and the banner), the oldest on
/// top, three drawn and `+N more` for the queue. Each is a raised block with
/// the level `▌`, the level glyph, a bold title and `×`; a body line when the
/// text has one. No lifetime hairline. A click opens the full text.
fn draw_toasts(cx: &Cx, buf: &mut Buffer, g: &Regions, hits: &mut HitMap) {
    let toasts = &cx.app.ui.alerts.toasts;
    if toasts.is_empty() {
        return;
    }
    let parts: Vec<(String, String)> = toasts
        .iter()
        .take(crate::ui::SHOWN)
        .map(|t| {
            let (mut title, mut body) = crate::ui::split_title(&t.text);
            if t.count > 1 {
                if body.is_empty() {
                    title = format!("{title} ×{}", t.count)
                } else {
                    body = format!("{body} ×{}", t.count)
                }
            }
            (title, body)
        })
        .collect();
    let longest = parts
        .iter()
        .map(|(t, b)| width(t).max(width(b)) + 8)
        .max()
        .unwrap_or(0);
    let w = paint::toast_width(longest, g.centre.width);
    let x = g.centre.right().saturating_sub(w + 1);
    let bottom = g.timeline.bottom();
    // Below the sticky user band, never over it.
    let mut y = g.timeline.y + cx.app.sticky_rows.get();
    let mut shown = 0;
    for (t, (title, body)) in toasts.iter().zip(&parts) {
        let room = w.saturating_sub(8) as usize;
        let title_lines = text::wrap(title, room);
        let body_lines = if body.is_empty() {
            Vec::new()
        } else {
            text::wrap(body, room)
        };
        let h = (title_lines.len() + body_lines.len()).max(1) as u16;
        if y + h > bottom {
            break;
        }
        let r = Rect::new(x, y, w, h);
        let bg = RAISED;
        let (glyph, tok) = cx.level(t.level);
        clear(buf, r, cx.st(PRIMARY, bg));
        for row in r.y..r.bottom() {
            put(
                buf,
                r.x,
                row,
                cx.t.structure("focus_bar"),
                cx.st(tok, bg),
                1,
            );
        }
        hits.add(r, Target::ToastOpen(t.id));
        put(buf, r.x + 2, r.y, glyph, cx.st(tok, bg), 2);
        let mut row = r.y;
        let title_style = cx.st(PRIMARY, bg).add_modifier(Modifier::BOLD);
        for line in &title_lines {
            put(
                buf,
                r.x + 4,
                row,
                &truncate(line, room, cx.ell()),
                title_style,
                room as u16,
            );
            row += 1;
        }
        for line in &body_lines {
            put(
                buf,
                r.x + 4,
                row,
                &truncate(line, room, cx.ell()),
                cx.st(SECONDARY, bg),
                room as u16,
            );
            row += 1;
        }
        let close = Rect::new(r.right() - 3, r.y, 3, 1);
        hits.add(close, Target::ToastDismiss(t.id));
        put(
            buf,
            r.right() - 2,
            r.y,
            cx.t.structure("close"),
            cx.st(if cx.hovered(close) { PRIMARY } else { MUTED }, bg),
            1,
        );
        y += h + 1;
        shown += 1;
    }
    let hidden = toasts.len() - shown;
    // `y` is one row past the last toast's gap; the tag sits on that gap row.
    if hidden > 0 && shown > 0 && y > g.timeline.y && y - 1 < bottom {
        let tag = format!(" +{hidden} more ");
        let tw = width(&tag) as u16;
        let r = Rect::new((x + w).saturating_sub(tw), y - 1, tw, 1);
        clear(buf, r, cx.st(MUTED, RAISED));
        put(buf, r.x, r.y, &tag, cx.st(MUTED, RAISED), tw);
    }
}

// ============================================================================
// left sidebar
// ============================================================================

/// The sidebar's edge column. The surface step is the edge; only where the
/// surfaces collapse (ANSI-16, monochrome) is a `│` drawn. While the sidebar
/// (or the project rail feeding it) has keyboard focus, the edge is a `│` in
/// `border.focus` on the plain sidebar surface (no tint).
fn draw_sidebar_edge(cx: &Cx, buf: &mut Buffer, x: u16, r: Rect) {
    if r.width <= crate::layout::RAIL_WIDTH {
        let canvas = cx.st(PRIMARY, CANVAS).bg.unwrap_or(Color::Reset);
        for y in r.y..r.bottom() {
            let from = buf[(x.saturating_sub(1), y)].bg;
            let fade = match (from, canvas) {
                (Color::Rgb(r, g, b), Color::Rgb(cr, cg, cb)) => Color::Rgb(
                    ((r as u16 + cr as u16) / 2) as u8,
                    ((g as u16 + cg as u16) / 2) as u8,
                    ((b as u16 + cb as u16) / 2) as u8,
                ),
                _ => canvas,
            };
            put(buf, x, y, " ", Style::default().bg(fade), 1);
        }
        return;
    }
    clear(
        buf,
        Rect::new(x, r.y, 1, r.height),
        cx.st(SECONDARY, SIDEBAR),
    );
    let focused = matches!(cx.app.ui.focus, Focus::Sidebar | Focus::Rail);
    if focused {
        let style = cx.st("border.focus", SIDEBAR);
        for y in r.y..r.bottom() {
            put(buf, x, y, cx.t.structure("rail"), style, 1);
        }
        return;
    }
    if !matches!(
        cx.t.opts.tier,
        crate::theme::Tier::Ansi16 | crate::theme::Tier::Mono
    ) {
        return;
    }
    for y in r.y..r.bottom() {
        put(
            buf,
            x,
            y,
            cx.t.structure("rail"),
            cx.st("border.default", SIDEBAR),
            1,
        );
    }
}

fn draw_left(cx: &Cx, buf: &mut Buffer, r: Rect, hits: &mut HitMap) {
    if r.width < 4 || r.height < 4 {
        return;
    }
    let a = cx.app;
    clear(buf, r, cx.st(SECONDARY, SIDEBAR));
    hits.add(r, Target::Swallow);
    let focused = a.ui.focus == Focus::Sidebar;

    // Docked: the icons are in the header band and the body starts on the
    // first row. A drawer keeps its own icon row.
    let top = if cx.app.narrow() {
        draw_tab_icons(cx, buf, r, hits);
        2
    } else {
        1
    };
    let body = Rect::new(r.x, r.y + top, r.width, r.height.saturating_sub(top + 1));
    match a.ui.tab {
        Tab::Sessions => draw_sessions(cx, buf, body, focused, hits),
        Tab::Files => draw_files(cx, buf, body, focused, hits),
        Tab::Git => draw_project_git(cx, buf, body, focused, hits),
    }
    if false && a.ui.tab == Tab::Sessions && body.width >= 8 && body.height >= 3 {
        let scope = Rect::new(body.right() - 3, body.y, 2, 1);
        if cx.hovered(scope) {
            let label = if a.ui.scope_all {
                "All projects · switch scope"
            } else {
                "Current project · switch scope"
            };
            let w = (width(label) as u16 + 2).min(body.width);
            let tip = Rect::new(body.right() - w, body.y + 1, w, 1);
            clear(buf, tip, cx.st(PRIMARY, RAISED));
            put(
                buf,
                tip.x + 1,
                tip.y,
                label,
                cx.st(PRIMARY, RAISED),
                w.saturating_sub(2),
            );
        }
    }
}

/// The sidebar tabs, in manifest order.
fn tab_icons(cx: &Cx, r: Rect) -> Vec<(Tab, Rect, String, &'static str)> {
    let rail = r.width <= crate::layout::RAIL_WIDTH;
    let mut out = Vec::new();
    if rail {
        return out;
    }
    let y = if cx.app.narrow() {
        r.y
    } else {
        r.y.saturating_sub(1)
    };
    let labels: Vec<(Tab, &'static str, String)> = cx
        .app
        .manifest
        .navigation
        .left_sidebar
        .tab
        .iter()
        .filter_map(|t| Some((Tab::from_id(&t.id)?, t.label.clone())))
        .map(|(tab, label)| {
            let glyph = match tab {
                Tab::Sessions => "tab_sessions",
                Tab::Files | Tab::Git => "tab_files",
            };
            (tab, glyph, label)
        })
        .collect();
    let mut lengths = vec![0; labels.len()];
    let mut available =
        (r.width as usize).saturating_sub(labels.len() * 3 - usize::from(!labels.is_empty()));
    while available > 0 {
        let mut grew = false;
        for (length, (_, _, label)) in lengths.iter_mut().zip(&labels) {
            if available > 0 && *length < label.chars().count() {
                *length += 1;
                available -= 1;
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    let mut x = r.x;
    for ((tab, glyph, label), length) in labels.into_iter().zip(lengths) {
        let head: String = label.chars().take(length).collect();
        let text = format!("[{head}]");
        let w = text.chars().count() as u16;
        let rect = Rect::new(x, y, w, 1);
        x += w + 1;
        if rect.right() <= r.right() && rect.bottom() <= r.bottom() {
            out.push((tab, rect, text, glyph));
        }
    }
    out
}

fn draw_tab_icons(cx: &Cx, buf: &mut Buffer, r: Rect, hits: &mut HitMap) {
    let a = cx.app;
    for (tab, rect, label, _) in tab_icons(cx, r) {
        let active = a.ui.tab == tab;
        let mut style = if active {
            cx.st(PRIMARY, SIDEBAR)
        } else {
            cx.st(MUTED, SIDEBAR)
        };
        if cx.hovered(rect) && !active {
            style = cx.st(SECONDARY, SIDEBAR);
        }
        if active || cx.hovered(rect) {
            clear(buf, rect, style);
        }
        put(buf, rect.x, rect.y, &label, style, rect.width);
        if active && cx.t.mono() {
            buf.set_style(rect, Style::default().add_modifier(Modifier::UNDERLINED));
        }
        hits.add(rect, Target::Tab(tab));
    }
}

/// One rail entry: a project, the pinned add-project control, or Settings.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RailItem {
    Project(usize),
    /// The chevrons shown while the projects overflow: one page up / down.
    ScrollUp,
    ScrollDown,
    Automations,
    Scheduled,
    Recorder,
    Usage,
    Add,
    Settings,
}

/// The corner counters and the label between them, and a separating row.
const RAIL_ITEM: u16 = 4;

/// Rows the rail's bottom buttons need at this height. The newest buttons give way first on a
/// short rail: Automations, then Scheduled, then Usage, keeping Add and Settings last.
/// The footer buttons the rail has room for, top to bottom. Automations and Scheduled appear only
/// when there is something to show; each threshold leaves a row above the buttons and one project
/// tile, so the list never becomes a column of buttons with no projects.
fn rail_footer_items(a: &App, r: Rect) -> Vec<RailItem> {
    // Recorder sits directly above Usage; Settings and Add keep the foot.
    let mut all = vec![
        RailItem::Settings,
        RailItem::Add,
        RailItem::Usage,
        RailItem::Recorder,
    ];
    if a.rail_has_scheduled() {
        all.push(RailItem::Scheduled);
    }
    if a.rail_has_automations() {
        all.push(RailItem::Automations);
    }
    let thresholds = [3u16, 6, 9, 12, 20, 24];
    let shown = all
        .iter()
        .enumerate()
        .take_while(|(i, _)| r.height >= thresholds[*i])
        .count();
    all.truncate(shown);
    all.reverse();
    all
}

fn rail_footer_rows(a: &App, r: Rect) -> u16 {
    rail_footer_items(a, r).len() as u16 * 3
}

/// How many project tiles the rail has room for. When `total` tiles overflow, a row at each end
/// is kept for the ▲ / ▼ chevrons.
pub(crate) fn rail_capacity(a: &App, r: Rect, total: usize) -> usize {
    // One row above the first tile, then the bottom buttons (3 rows each) at the foot.
    let footer = rail_footer_rows(a, r);
    let fits = (r.height.saturating_sub(1 + footer) / RAIL_ITEM) as usize;
    if total <= fits {
        fits
    } else {
        (r.height.saturating_sub(2 + footer) / RAIL_ITEM) as usize
    }
}

/// Whether the projects overflow the rail, so the chevrons are shown.
pub(crate) fn rail_overflows(a: &App, r: Rect, total: usize) -> bool {
    total > (r.height.saturating_sub(1 + rail_footer_rows(a, r)) / RAIL_ITEM) as usize
}

/// A chevron moves the rail by one page: every visible tile but one, so the tile
/// that was last stays on screen as the anchor and a phone-sized rail needs few taps.
pub(crate) fn rail_page(shown: usize) -> usize {
    shown.saturating_sub(1).max(1)
}

/// The first project drawn: the wheel's or a chevron's position, else the one that keeps the
/// current project (or the keyboard cursor) in view.
pub(crate) fn rail_top(a: &App, shown: usize) -> usize {
    let entries = a.rail_project_ids();
    let last = entries.len().saturating_sub(shown);
    if let Some(top) = a.ui.rail_top {
        return top.min(last);
    }
    let current = if a.ui.focus == Focus::Rail {
        a.rail_cursor()
    } else {
        a.current_project()
            .and_then(|id| entries.iter().position(|e| *e == id))
            .unwrap_or(0)
    };
    ((current + 1).saturating_sub(shown)).min(last)
}

pub(crate) fn rail_layout(a: &App, r: Rect) -> Vec<(RailItem, Rect)> {
    let entries = a.rail_project_ids();
    let shown = rail_capacity(a, r, entries.len());
    let top = rail_top(a, shown);
    let footer = rail_footer_rows(a, r);
    let mut out = Vec::new();
    if rail_overflows(a, r, entries.len()) && r.height >= 10 {
        if top > 0 {
            out.push((RailItem::ScrollUp, Rect::new(r.x, r.y, r.width, 1)));
        }
        if top + shown < entries.len() {
            out.push((
                RailItem::ScrollDown,
                Rect::new(r.x, r.bottom() - (footer + 1), r.width, 1),
            ));
        }
    }
    let mut y = r.y.saturating_add(1);
    for i in (top..entries.len()).take(shown) {
        out.push((RailItem::Project(i), Rect::new(r.x, y, r.width, RAIL_ITEM)));
        y += RAIL_ITEM;
    }
    let items = rail_footer_items(a, r);
    let mut y = r.bottom().saturating_sub(items.len() as u16 * 3);
    for item in items {
        out.push((item, Rect::new(r.x, y, r.width, 3)));
        y += 3;
    }
    out
}

/// Dark colours for collided initials, in assignment order.
pub(crate) const RAIL_COLLISION_TOKENS: [&str; 6] = [
    "rail_collision.blue",
    "rail_collision.teal",
    "rail_collision.rose",
    "rail_collision.gold",
    "rail_collision.violet",
    "rail_collision.green",
];
const RAIL_COLLISION_ACTIVE_TOKENS: [&str; 6] = [
    "agent.blue",
    "agent.teal",
    "agent.rose",
    "agent.gold",
    "agent.violet",
    "agent.green",
];

/// One uppercase letter per project: the first alphanumeric character of its display name.
/// Punctuation and emoji are skipped; a name with no letter or digit shows `?`.
pub(crate) fn rail_letter(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .and_then(|c| c.to_uppercase().next())
        .unwrap_or('?')
        .to_string()
}

/// Rail letters in display order, each with a collision colour slot. A letter shared by two or
/// more projects gets a distinct palette slot in that group's rail order, cycling if needed; a
/// unique letter gets `None` and keeps the normal text colour.
pub(crate) fn rail_marks(names: impl IntoIterator<Item = String>) -> Vec<(String, Option<usize>)> {
    let letters: Vec<String> = names.into_iter().map(|name| rail_letter(&name)).collect();
    let mut totals: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for letter in &letters {
        *totals.entry(letter.clone()).or_default() += 1;
    }
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    letters
        .into_iter()
        .map(|letter| {
            let slot = if totals.get(&letter).copied().unwrap_or(0) > 1 {
                let next = seen.entry(letter.clone()).or_insert(0);
                let slot = *next % RAIL_COLLISION_TOKENS.len();
                *next += 1;
                Some(slot)
            } else {
                None
            };
            (letter, slot)
        })
        .collect()
}

fn rail_activity(a: &App, project: &str) -> (usize, f64) {
    let mut running = 0;
    let mut latest: f64 = 0.0;
    for s in a
        .state
        .model
        .sessions
        .values()
        .filter(|s| s.project_id == project)
    {
        if a.is_busy(&s.id) {
            running += 1;
        }
        latest = latest.max(s.updated);
    }
    (running, latest)
}

fn rail_counts(a: &App, project: &str) -> [usize; 4] {
    a.frame_rail_counts(project)
}

fn draw_rail(cx: &Cx, buf: &mut Buffer, r: Rect, hits: &mut HitMap) {
    let a = cx.app;
    clear(buf, r, cx.st(SECONDARY, SIDEBAR));
    hits.add(r, Target::Swallow);
    let entries = a.rail_project_ids();
    let marks = a.rail_marks();
    let inner = r.width;
    let centre = r.x + inner.saturating_sub(1) / 2;
    for (item, band) in rail_layout(a, r) {
        let hovered = cx.hovered(band);
        match item {
            RailItem::ScrollUp | RailItem::ScrollDown => {
                let up = item == RailItem::ScrollUp;
                let glyph = match (cx.t.opts.ascii, up) {
                    (true, true) => "^",
                    (true, false) => "v",
                    (false, true) => "▲",
                    (false, false) => "▼",
                };
                let style = cx.st(if hovered { PRIMARY } else { MUTED }, SIDEBAR);
                put(buf, centre, band.y, glyph, style, 1);
                hits.add(band, Target::RailPage(if up { -1 } else { 1 }));
            }
            RailItem::Automations => {
                let style = cx.st(if hovered { PRIMARY } else { MUTED }, SIDEBAR);
                let glyph = if cx.t.opts.ascii { "*" } else { "⟳" };
                put(buf, centre, band.y + 1, glyph, style, 1);
                hits.add(band, Target::RailAutomations);
            }
            RailItem::Scheduled => {
                let style = cx.st(if hovered { PRIMARY } else { MUTED }, SIDEBAR);
                let glyph = if cx.t.opts.ascii { "@" } else { "◷" };
                put(buf, centre, band.y + 1, glyph, style, 1);
                hits.add(band, Target::RailScheduled);
            }
            RailItem::Recorder => {
                let tone = a.recorder_header_tone();
                let base = match tone {
                    crate::recorder_view::Tone::Error => "status.error",
                    crate::recorder_view::Tone::Warning => "status.warning",
                    crate::recorder_view::Tone::Secondary => MUTED,
                };
                let style = cx.st(if hovered { PRIMARY } else { base }, SIDEBAR);
                let glyph = if cx.t.opts.ascii { "o" } else { "◉" };
                put(buf, centre, band.y + 1, glyph, style, 1);
                hits.add(band, Target::RailRecorder);
            }
            RailItem::Usage => {
                let style = cx.st(if hovered { PRIMARY } else { MUTED }, SIDEBAR);
                let glyph = if cx.t.opts.ascii { "%" } else { "◔" };
                put(buf, centre, band.y + 1, glyph, style, 1);
                hits.add(band, Target::RailUsage);
            }
            RailItem::Add => {
                let style = cx.st(if hovered { PRIMARY } else { MUTED }, SIDEBAR);
                put(buf, centre, band.y + 1, "+", style, 1);
                hits.add(band, Target::AddProject);
            }
            RailItem::Settings => {
                let style = cx.st(if hovered { PRIMARY } else { MUTED }, SIDEBAR);
                let glyph = if cx.t.opts.ascii { "*" } else { "⚙" };
                put(buf, centre, band.y + 1, glyph, style, 1);
                hits.add(band, Target::SettingsEntry);
            }
            RailItem::Project(i) => {
                let Some(p) = entries.get(i).and_then(|id| a.state.model.projects.get(id)) else {
                    continue;
                };
                let selected = a.current_project().as_deref() == Some(p.id.as_str());
                let focused = a.ui.focus == Focus::Rail && a.rail_cursor() == i;
                let dragging = a.ui.rail_drag;
                let is_source = dragging.is_some_and(|d| d.active && d.from == i);
                let is_target = dragging.is_some_and(|d| d.active && !d.cancelled && d.to == i);
                let passive = a.project_status(&p.id) == crate::api::project_status::PASSIVE;
                let (running, latest) = rail_activity(a, &p.id);
                let token = if running > 0 || (latest > 0.0 && now_secs() - latest < 3600.0) {
                    SECONDARY
                } else {
                    MUTED
                };
                let chosen = selected || focused;
                let lifted = chosen || hovered;
                let bg = if chosen {
                    SIDEBAR_SELECTED
                } else if lifted {
                    ACTIVE
                } else {
                    SIDEBAR
                };
                let tile = Rect::new(band.x, band.y, inner, 3).intersection(r);
                if lifted {
                    clear(buf, tile, cx.st(PRIMARY, bg));
                }
                let label_color = marks
                    .get(&p.id)
                    .cloned()
                    .unwrap_or_else(|| ("?".to_owned(), None));
                let (label, colour) = label_color;
                let token = colour
                    .map(|slot| {
                        if running > 0 {
                            RAIL_COLLISION_ACTIVE_TOKENS[slot]
                        } else {
                            RAIL_COLLISION_TOKENS[slot]
                        }
                    })
                    .unwrap_or(if selected { PRIMARY } else { token });
                let mut style = cx.st(token, bg);
                if colour.is_none() && !selected && (token == MUTED || passive || is_source) {
                    style = style.add_modifier(Modifier::DIM);
                }
                if is_target && colour.is_none() {
                    style = cx
                        .st("interactive.focus", RAISED)
                        .add_modifier(Modifier::BOLD);
                }
                if selected {
                    style = cx.st(token, bg).add_modifier(Modifier::BOLD);
                }
                let label = &label;
                let label_width = width(label) as u16;
                let label_x = tile.x + tile.width.saturating_sub(label_width) / 2;
                put(buf, label_x, band.y + 1, label, style, label_width);
                let counts = rail_counts(a, &p.id);
                // One mark at most, at the top right: something waits for you, else something finished unread.
                let mark = if counts[0] > 0 {
                    Some("waiting")
                } else if counts[1] > 0 {
                    Some("unread")
                } else {
                    None
                };
                if let Some(mark) = mark {
                    let (glyph, token) = cx.t.attention(mark);
                    put(
                        buf,
                        tile.right().saturating_sub(2),
                        band.y,
                        glyph,
                        cx.st(token, bg),
                        1,
                    );
                }
                if is_target && dragging.is_some_and(|d| d.from != d.to) {
                    let glyph = if cx.t.opts.ascii { "-" } else { "▔" };
                    put(
                        buf,
                        band.x,
                        band.y,
                        &glyph.repeat(band.width as usize),
                        cx.st("interactive.focus", SIDEBAR),
                        band.width,
                    );
                }
                hits.add(band, Target::RailProject(i));
            }
        }
    }
}

/// The rail card's count lines as `(index into the four counts, text)`, zeros left out.
fn rail_popup_details(counts: [usize; 4]) -> Vec<(usize, String)> {
    ["attention", "unread", "running", "idle"]
        .iter()
        .enumerate()
        .filter(|(i, _)| counts[*i] > 0)
        .map(|(i, label)| (i, format!("{} {label}", counts[i])))
        .collect()
}

/// A path cut at the start so its last components stay visible.
fn tail_path(path: &str, max: usize, ell: &str) -> String {
    if width(path) <= max {
        return path.to_owned();
    }
    let keep = max.saturating_sub(width(ell));
    let mut tail: Vec<char> = Vec::new();
    let mut used = 0;
    for c in path.chars().rev() {
        let cw = width(&c.to_string());
        if used + cw > keep {
            break;
        }
        used += cw;
        tail.push(c);
    }
    format!("{ell}{}", tail.into_iter().rev().collect::<String>())
}

/// The hovered rail project's name, directory and activity, drawn right beside the rail
/// (after everything else, so it is on top).
fn draw_rail_popup(cx: &Cx, buf: &mut Buffer, r: Rect, limit: Rect) {
    let a = cx.app;
    let entries = a.rail_project_ids();
    let keyed = a.ui.focus == Focus::Rail;
    if let Some((_, band)) = rail_layout(a, r)
        .into_iter()
        .find(|(item, band)| *item == RailItem::Usage && cx.hovered(*band))
    {
        draw_usage_preview(cx, buf, r, limit, band);
        return;
    }
    if let Some((_, band)) = rail_layout(a, r)
        .into_iter()
        .find(|(item, band)| *item == RailItem::Recorder && cx.hovered(*band))
    {
        draw_recorder_preview(cx, buf, r, limit, band);
        return;
    }
    let Some((RailItem::Project(i), band)) =
        rail_layout(a, r)
            .into_iter()
            .find(|(item, band)| match item {
                RailItem::Project(i) if keyed => *i == a.rail_cursor(),
                RailItem::Project(_) => cx.hovered(*band),
                _ => false,
            })
    else {
        return;
    };
    let Some(p) = entries.get(i).and_then(|id| a.state.model.projects.get(id)) else {
        return;
    };
    let title = p.name.clone();
    let counts = rail_counts(a, &p.id);
    let max = limit.right().saturating_sub(r.right() + 1).min(60) as usize;
    if max < 10 {
        return;
    }
    let path = tail_path(&short_home(&p.path), max.saturating_sub(4), cx.ell());
    let details = rail_popup_details(counts);
    let w = (width(&title)
        .max(width(&path))
        .max(details.iter().map(|(_, s)| width(s)).max().unwrap_or(0))
        + 4)
    .min(max) as u16;
    let height = (3 + details.len() as u16).min(limit.height);
    let pop = Rect::new(
        r.right(),
        band.y.min(limit.bottom().saturating_sub(height)),
        w,
        height,
    )
    .intersection(limit);
    let bg = RAISED;
    clear(buf, pop, cx.st(PRIMARY, bg));
    put(
        buf,
        pop.x + 2,
        pop.y + 1,
        &truncate(&title, (w - 3) as usize, cx.ell()),
        cx.st(PRIMARY, bg).add_modifier(Modifier::BOLD),
        w - 3,
    );
    put(
        buf,
        pop.x + 2,
        pop.y + 2,
        &truncate(&path, (w - 3) as usize, cx.ell()),
        cx.st(MUTED, bg),
        w - 3,
    );
    for (row, (i, detail)) in details
        .iter()
        .enumerate()
        .take(pop.height.saturating_sub(3) as usize)
    {
        let token = [MULTI, "status.info", "status.success", PRIMARY][*i];
        put(
            buf,
            pop.x + 2,
            pop.y + 3 + row as u16,
            &truncate(detail, (w - 3) as usize, cx.ell()),
            cx.st(token, bg),
            w - 3,
        );
    }
}

/// The rail Recorder button's hover preview: its name, like the Usage preview's title.
fn draw_recorder_preview(cx: &Cx, buf: &mut Buffer, r: Rect, limit: Rect, band: Rect) {
    let label = "Recorder";
    let max = limit.right().saturating_sub(r.right() + 1).min(70) as usize;
    if max < 10 {
        return;
    }
    let w = (width(label) + 4).min(max) as u16;
    let height = 3.min(limit.height);
    let pop = Rect::new(
        r.right(),
        band.y.min(limit.bottom().saturating_sub(height)),
        w,
        height,
    )
    .intersection(limit);
    let bg = RAISED;
    clear(buf, pop, cx.st(PRIMARY, bg));
    put(
        buf,
        pop.x + 2,
        pop.y + 1,
        label,
        cx.st(PRIMARY, bg).add_modifier(Modifier::BOLD),
        w.saturating_sub(3),
    );
}

/// The rail Usage button's hover preview: one line per provider from the cached snapshot.
fn level_token(level: crate::usage::Level) -> &'static str {
    use crate::usage::Level;
    match level {
        Level::Green => "status.success",
        Level::Gray => MUTED,
        Level::Orange => "status.warning",
        Level::Red => "status.error",
    }
}

fn draw_usage_preview(cx: &Cx, buf: &mut Buffer, r: Rect, limit: Rect, band: Rect) {
    let lines: Vec<crate::usage::Preview> = match &cx.app.ui.usage_snapshot {
        Some(usage) => crate::usage::preview(usage, now_secs()),
        None => Vec::new(),
    };
    let empty = if cx.app.ui.usage_snapshot.is_none() {
        "Reading provider usage…"
    } else {
        "No usage reported"
    };
    let label_w = lines.iter().map(|l| width(&l.label)).max().unwrap_or(0);
    let cell_w: [usize; 3] =
        std::array::from_fn(|i| lines.iter().map(|l| width(&l.cells[i])).max().unwrap_or(0));
    let reserve_w = lines
        .iter()
        .filter_map(|l| l.reserve.as_ref().map(|(t, _)| width(t)))
        .max()
        .unwrap_or(0);
    let tail_w = lines.iter().map(|l| width(&l.tail)).max().unwrap_or(0);
    let mut body_w = label_w;
    for cw in cell_w {
        body_w += 2 + cw;
    }
    if reserve_w > 0 {
        body_w += 2 + reserve_w;
    }
    if tail_w > 0 {
        body_w += 2 + tail_w;
    }
    let body_w = body_w.max(width(empty)).max(width("Provider usage"));
    let max = limit.right().saturating_sub(r.right() + 1).min(70) as usize;
    if max < 10 {
        return;
    }
    let w = (body_w + 4).min(max) as u16;
    let height = ((lines.len().max(1) + 3) as u16).min(limit.height);
    let pop = Rect::new(
        r.right(),
        band.y.min(limit.bottom().saturating_sub(height)),
        w,
        height,
    )
    .intersection(limit);
    let bg = RAISED;
    clear(buf, pop, cx.st(PRIMARY, bg));
    put(
        buf,
        pop.x + 2,
        pop.y + 1,
        "Provider usage",
        cx.st(PRIMARY, bg).add_modifier(Modifier::BOLD),
        w - 3,
    );
    if lines.is_empty() {
        put(
            buf,
            pop.x + 2,
            pop.y + 2,
            &truncate(empty, (w - 3) as usize, cx.ell()),
            cx.st(MUTED, bg),
            w - 3,
        );
    }
    for (i, line) in lines
        .iter()
        .enumerate()
        .take(pop.height.saturating_sub(3) as usize)
    {
        let y = pop.y + 2 + i as u16;
        let base = cx.st(if line.error { MUTED } else { PRIMARY }, bg);
        let mut x = pop.x + 2;
        put(
            buf,
            x,
            y,
            &truncate(&line.label, label_w, cx.ell()),
            cx.st(PRIMARY, bg),
            label_w as u16,
        );
        x += label_w as u16;
        for (i, cell) in line.cells.iter().enumerate() {
            x += 2;
            let padded = format!(
                "{:>width$}",
                truncate(cell, cell_w[i], cx.ell()),
                width = cell_w[i]
            );
            put(buf, x, y, &padded, base, cell_w[i] as u16);
            x += cell_w[i] as u16;
            if i == 1 && reserve_w > 0 {
                x += 2;
                if let Some((text, level)) = &line.reserve {
                    let padded = format!(
                        "{:>width$}",
                        truncate(text, reserve_w, cx.ell()),
                        width = reserve_w
                    );
                    put(
                        buf,
                        x,
                        y,
                        &padded,
                        cx.st(level_token(*level), bg),
                        reserve_w as u16,
                    );
                }
                x += reserve_w as u16;
            }
        }
        if tail_w > 0 {
            let room = pop.right().saturating_sub(x + 3);
            put(
                buf,
                x + 2,
                y,
                &truncate(&line.tail, room as usize, cx.ell()),
                base,
                room,
            );
        }
    }
}

/// The one-line reason above a Git read error; Rune's pane says the same words.
fn git_error_summary(error: &str) -> &'static str {
    let lower = error.to_ascii_lowercase();
    if lower.contains("not a git repository") || lower.contains("not inside a git repository") {
        "Not a Git repository"
    } else {
        "Could not read Git status"
    }
}

fn draw_project_git(cx: &Cx, buf: &mut Buffer, r: Rect, focused: bool, hits: &mut HitMap) {
    let app = cx.app;
    let mut y = r.y;
    let line = |buf: &mut Buffer, y: u16, value: &str, role: &str| {
        if y < r.bottom() {
            put(
                buf,
                r.x + 1,
                y,
                value,
                cx.st(role, SIDEBAR),
                r.width.saturating_sub(1),
            );
        }
    };
    line(buf, y, "Git", PRIMARY);
    y += 1;
    let Some((_, data)) = &app.state.project_git else {
        line(buf, y, "Loading Git status…", MUTED);
        return;
    };
    let data = match data {
        Ok(data) => data,
        Err(error) => {
            // Rune's Git pane names the common case and keeps the raw text dimmed below it.
            let summary = git_error_summary(error);
            line(buf, y, summary, SECONDARY);
            line(buf, y + 1, error, MUTED);
            return;
        }
    };
    let worktree = data["worktree"].as_str().unwrap_or("");
    let folder = std::path::Path::new(worktree)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(worktree);
    line(
        buf,
        y,
        &format!("{folder} · {}", data["branch"].as_str().unwrap_or("")),
        PRIMARY,
    );
    y += 1;
    let rows = app.project_git_rows();
    if rows.is_empty() {
        line(buf, y, &app.manifest.ui_text("git.empty", &[]), MUTED);
        return;
    }
    let sum = app.project_git_summary();
    line(
        buf,
        y,
        &app.manifest.ui_text(
            if sum.files == 1 {
                "git.summary.one"
            } else {
                "git.summary.many"
            },
            &[
                ("files", &sum.files.to_string()),
                ("added", &sum.added.to_string()),
                ("removed", &sum.removed.to_string()),
            ],
        ),
        PRIMARY,
    );
    y += 1;
    line(
        buf,
        y,
        &app.manifest.ui_text(
            "git.groups",
            &[
                ("staged", &sum.staged.to_string()),
                ("unstaged", &sum.unstaged.to_string()),
                ("untracked", &sum.untracked.to_string()),
            ],
        ),
        MUTED,
    );
    y += 1;
    let cursor = app.cursor(Tab::Git);
    let visible = r.bottom().saturating_sub(y) as usize;
    let first = (cursor + 1).saturating_sub(visible);
    for (index, entry) in rows.iter().enumerate().skip(first).take(visible) {
        let y = y + (index - first) as u16;
        let rect = Rect::new(r.x, y, r.width, 1);
        let style = row_style(cx, focused && index == cursor, cx.hovered(rect));
        clear(buf, rect, style);
        match entry {
            GitSideRow::Section {
                title, count, open, ..
            } => {
                let text = format!("{} {title}  {count}", cx.t.fold(*open));
                let mut style = style.add_modifier(Modifier::BOLD);
                if let Some(color) = cx.t.color(PRIMARY) {
                    style = style.fg(color);
                }
                put(buf, r.x + 1, y, &text, style, r.width.saturating_sub(1));
            }
            GitSideRow::Folder {
                name,
                depth,
                count,
                open,
                ..
            } => {
                let text = format!(
                    "{} {}",
                    cx.t.fold(*open),
                    app.manifest.ui_text(
                        "git.folder",
                        &[("name", name), ("count", &count.to_string())]
                    )
                );
                let indent = 1 + depth * 2;
                let mut style = style;
                if let Some(color) = cx.t.color(PRIMARY) {
                    style = style.fg(color).add_modifier(Modifier::BOLD);
                }
                put(
                    buf,
                    r.x + indent as u16,
                    y,
                    &text,
                    style,
                    r.width.saturating_sub(indent as u16),
                );
            }
            GitSideRow::File { row, depth } => {
                draw_git_file(cx, buf, r, y, *depth, row, style);
            }
        }
        hits.add(rect, Target::SideRow(index));
    }
}

/// One changed file: its name indented under its folder, then the line counts
/// and its status letter, both right-aligned.
fn draw_git_file(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    y: u16,
    depth: usize,
    row: &crate::app::GitRow,
    style: Style,
) {
    let (letter, token) = git_change_marker(row);
    let status_x = r.right().saturating_sub(2);
    let mut name_style = style;
    if letter == 'D' {
        if let Some(color) = cx.t.color(MUTED) {
            name_style = name_style.fg(color);
        }
    }
    let indent = 1 + depth * 2;
    let mut room = status_x
        .saturating_sub(r.x + indent as u16)
        .saturating_sub(1);
    if row.added + row.removed > 0 {
        let counts = format!("+{} −{}", row.added, row.removed);
        let counts_x = status_x.saturating_sub(width(&counts) as u16 + 1);
        room = counts_x
            .saturating_sub(r.x + indent as u16)
            .saturating_sub(1);
        put(
            buf,
            counts_x,
            y,
            &counts,
            cx.st(MUTED, SIDEBAR),
            width(&counts) as u16,
        );
    }
    let name = row.path.rsplit('/').next().unwrap_or(&row.path);
    put(
        buf,
        r.x + indent as u16,
        y,
        &truncate(name, room as usize, cx.ell()),
        name_style,
        room,
    );
    put(
        buf,
        status_x,
        y,
        &letter.to_string(),
        style.patch(cx.t.fg(token)),
        1,
    );
}

/// The letter and theme token of a changed file's status.
fn git_change_marker(row: &crate::app::GitRow) -> (char, &'static str) {
    let code = row.status.trim();
    if row.group == GitGroup::Untracked || code.starts_with('?') {
        return ('U', "status.success");
    }
    let letter = if row.group == GitGroup::Staged {
        code.chars().next()
    } else {
        code.chars().nth(1).or_else(|| code.chars().next())
    }
    .unwrap_or(' ');
    match letter {
        'M' => ('M', "status.warning"),
        'A' => ('A', "status.success"),
        'D' => ('D', "status.error"),
        'R' => ('R', "status.info"),
        'U' => ('U', "status.success"),
        other => (other, "status.info"),
    }
}

fn draw_files(cx: &Cx, buf: &mut Buffer, r: Rect, focused: bool, hits: &mut HitMap) {
    let a = cx.app;
    let mut top = r.y;
    // The root header has the project name in bold and `⌥ main` muted at the
    // right. With several checkouts it switches between them.
    if let Some(h) = a.files_header() {
        let row = Rect::new(r.x, r.y, r.width, 1);
        clear(buf, row, cx.st(MUTED, SIDEBAR));
        let lead = if h.switchable {
            format!("{} ", cx.t.fold(true))
        } else {
            String::new()
        };
        let branch = h
            .branch
            .as_ref()
            .map(|b| format!("{} {b}", if cx.t.opts.ascii { "~" } else { "\u{2325}" }));
        let branch_w = branch.as_ref().map_or(0, |b| width(b) + 1);
        let room = (r.width as usize).saturating_sub(2 + width(&lead) + branch_w);
        let x = put(
            buf,
            r.x + 1,
            r.y,
            &lead,
            cx.st(MUTED, SIDEBAR),
            r.width.saturating_sub(1),
        );
        put(
            buf,
            x,
            r.y,
            &truncate(&h.name, room, cx.ell()),
            cx.st(PRIMARY, SIDEBAR).add_modifier(Modifier::BOLD),
            room as u16,
        );
        if let Some(b) = branch.filter(|_| room > 6) {
            let bx = r.right().saturating_sub(width(&b) as u16 + 1);
            put(
                buf,
                bx,
                r.y,
                &truncate(&b, branch_w, cx.ell()),
                cx.st(MUTED, SIDEBAR),
                width(&b) as u16,
            );
        }
        if h.switchable {
            hits.add(row, Target::FilesRoot);
        }
        top += 1;
    }
    let watch_notice = match a.file_watch_status.as_str() {
        "polling" => Some("Polling every 3 seconds"),
        "disconnected" => Some("File watching disconnected"),
        _ => None,
    };
    if let Some(notice) = watch_notice.filter(|_| top < r.bottom()) {
        put(
            buf,
            r.x + 1,
            top,
            notice,
            cx.st(MUTED, SIDEBAR),
            r.width.saturating_sub(2),
        );
        top += 1;
    }
    let height = r.bottom().saturating_sub(top);
    let rows = a.file_rows();
    if rows.is_empty() {
        let message = a
            .state
            .file_dirs
            .get("")
            .and_then(|result| result.as_ref().err())
            .map_or(
                if cx.t.opts.ascii {
                    "No files (or loading...)"
                } else {
                    "No files (or loading…)"
                },
                String::as_str,
            );
        put(
            buf,
            r.x + 1,
            top,
            message,
            cx.st(MUTED, SIDEBAR),
            r.width.saturating_sub(1),
        );
        hits.add(
            Rect::new(r.x, top + 1, r.width, r.bottom().saturating_sub(top + 1)),
            Target::FilesBlank,
        );
        return;
    }
    let cursor = a.cursor(Tab::Files);
    let visible = height as usize;
    let first = (cursor + 1).saturating_sub(visible);
    for (index, entry) in rows.iter().enumerate().skip(first).take(visible) {
        let y = top + (index - first) as u16;
        let row = Rect::new(r.x, y, r.width, 1);
        let selected = focused && index == cursor;
        let mut style = row_style(cx, selected, cx.hovered(row));
        if entry.ignored {
            if let Some(color) = cx.t.color(MUTED) {
                style = style.fg(color);
            }
        } else if entry.kind == "directory" {
            if let Some(color) = cx.t.color(PRIMARY) {
                style = style.fg(color).add_modifier(Modifier::BOLD);
            }
        } else if entry.kind == "error" {
            if let Some(color) = cx.t.color("status.error") {
                style = style.fg(color);
            }
        }
        clear(buf, row, style);
        let indent = 1 + entry.depth * 2;
        // One `│` guide per ancestor level, under that folder's marker.
        for level in 0..entry.depth {
            put(
                buf,
                r.x + 1 + level as u16 * 2,
                y,
                cx.t.structure("rail"),
                style.patch(cx.t.fg("border.default")),
                1,
            );
        }
        let marker = match entry.kind.as_str() {
            "directory" => paint::disclosure(entry.expanded, cx.t.opts.ascii),
            "error" => cx.t.status("error").0,
            _ => " ",
        };
        let marker = if entry.kind == "file" || entry.kind == "symlink" {
            " ".to_owned()
        } else {
            marker.to_owned()
        };
        let letter = entry
            .git_status
            .as_deref()
            .and_then(git_marker)
            .filter(|_| entry.kind != "directory" && height > 0 && r.width > 8);
        let room = r
            .width
            .saturating_sub(indent as u16)
            .saturating_sub(if letter.is_some() { 3 } else { 1 });
        let label = format!(
            "{marker} {}",
            truncate(&entry.name, room as usize, cx.ell())
        );
        put(
            buf,
            r.x + indent as u16,
            y,
            &label,
            style,
            room.saturating_add(2),
        );
        if let Some((glyph, token)) = letter {
            put(
                buf,
                r.right().saturating_sub(2),
                y,
                &glyph.to_string(),
                style.patch(cx.t.fg(token)),
                1,
            );
        }
        hits.add(row, Target::SideRow(index));
    }
    let used = top + rows.len().min(visible) as u16;
    hits.add(
        Rect::new(r.x, used, r.width, r.bottom().saturating_sub(used)),
        Target::FilesBlank,
    );
}

/// A compact Git marker for a porcelain status code.
fn git_marker(code: &str) -> Option<(char, &'static str)> {
    let code = code.trim();
    if code.is_empty() {
        return None;
    }
    if code.contains('D') {
        Some(('D', "status.error"))
    } else if code.contains('M') {
        Some(('M', "status.warning"))
    } else if code.contains('?') || code.starts_with("A") || code.starts_with('R') {
        Some((if code.contains('?') { '?' } else { 'A' }, "status.success"))
    } else {
        None
    }
}

/// A one-row floating tooltip, above the hovered control when the screen has
/// room. It is painted last and swallows a click so it cannot activate what it
/// covers.
fn draw_tooltip(cx: &Cx, buf: &mut Buffer, anchor: Rect, label: &str, hits: &mut HitMap) {
    let Some((mx, _)) = cx.app.mouse else {
        return;
    };
    let area = buf.area;
    let width = (width(label) as u16 + 4).min(area.width);
    if width < 5 || area.height == 0 {
        return;
    }
    let y = if anchor.y > area.y {
        anchor.y - 1
    } else {
        (anchor.y + 1).min(area.bottom().saturating_sub(1))
    };
    let x = mx
        .saturating_sub(width / 2)
        .clamp(area.x, area.right().saturating_sub(width).max(area.x));
    let rect = Rect::new(x, y, width, 1);
    clear(buf, rect, cx.st(PRIMARY, RAISED));
    let rail = cx.t.structure("rail");
    put(buf, x, y, rail, cx.st("border.default", RAISED), 1);
    put(
        buf,
        x + 2,
        y,
        &truncate(label, width.saturating_sub(4) as usize, cx.ell()),
        cx.st(PRIMARY, RAISED),
        width.saturating_sub(4),
    );
    put(
        buf,
        x + width.saturating_sub(1),
        y,
        rail,
        cx.st("border.default", RAISED),
        1,
    );
    hits.add(rect, Target::Swallow);
}

/// The image viewer: a caption with the name, pixel size and byte size over
/// the image, centered and fit to the tab. A tiny image keeps its natural size.
fn draw_file_image(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    path: &str,
    data: &Result<crate::file_info::FileImage, String>,
) {
    let base = path.rsplit('/').next().unwrap_or(path);
    let body = Rect::new(
        r.x + 1,
        r.y + 1,
        r.width.saturating_sub(2),
        r.height.saturating_sub(2),
    );
    let hint = format!("{} Open in default app", crate::file_info::OPEN_DEFAULT_KEY);
    let body = Rect::new(body.x, body.y, body.width, body.height.saturating_sub(2));
    match data {
        Ok(image) => {
            let caption =
                crate::file_info::image_caption(base, image.width, image.height, image.size);
            let caption = truncate(&caption, r.width.saturating_sub(2) as usize, cx.ell());
            let x = r.x
                + 1
                + r.width
                    .saturating_sub(2)
                    .saturating_sub(width(&caption) as u16)
                    / 2;
            put(
                buf,
                x,
                r.y,
                &caption,
                cx.st(PRIMARY, CANVAS),
                r.width.saturating_sub(1),
            );
            let mut viewer = cx.app.image_viewer.borrow_mut();
            let font = viewer.font_size();
            let (cols, rows) =
                crate::images::fit_size(image.width, image.height, body.width, body.height, font);
            let rect = Rect::new(
                body.x + body.width.saturating_sub(cols) / 2,
                body.y + body.height.saturating_sub(rows) / 2,
                cols.min(body.width),
                rows.min(body.height),
            );
            let key = format!("file:{path}");
            if let Some(state) = viewer.protocol(&key, &image.data_url) {
                let widget = ratatui_image::StatefulImage::<
                    ratatui_image::protocol::StatefulProtocol,
                >::new()
                .resize(ratatui_image::Resize::Fit(None));
                ratatui::widgets::StatefulWidget::render(widget, rect, buf, state);
            }
        }
        Err(error) => {
            let message = if crate::file_info::message_is_not_found(error) {
                format!("File not found: {base}")
            } else {
                error.clone()
            };
            let x = r.x + (r.width.saturating_sub(width(base) as u16)) / 2;
            put(buf, x, r.y, base, cx.st(PRIMARY, CANVAS), r.width);
            let x = r.x
                + 1
                + r.width
                    .saturating_sub(2)
                    .saturating_sub(width(&message) as u16)
                    / 2;
            let y = body.y + body.height / 2;
            put(
                buf,
                x,
                y,
                &message,
                cx.st("status.error", CANVAS),
                r.width.saturating_sub(2),
            );
        }
    }
    put(
        buf,
        r.x + 1,
        r.bottom().saturating_sub(1),
        &hint,
        cx.st(MUTED, CANVAS),
        r.width.saturating_sub(1),
    );
}

/// Core's `415 not_text` card: the file's facts and the default-app action,
/// centered in the tab instead of handing the file to the OS on its own.
fn draw_file_info(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    path: &str,
    info: &crate::file_info::FileInfo,
) {
    let base = path.rsplit('/').next().unwrap_or(path);
    let card_w = r.width.saturating_sub(4).clamp(20, 64);
    let card_h = r.height.saturating_sub(2).clamp(7, 9);
    let card = crate::paint::modal_rect(r, card_w, card_h);
    clear(buf, card, cx.st(PRIMARY, PANEL));
    let block = ratatui::widgets::Block::default()
        .borders(ratatui::widgets::Borders::ALL)
        .border_style(cx.st("border.default", PANEL))
        .style(cx.st(PRIMARY, PANEL));
    ratatui::widgets::Widget::render(block, card, buf);
    let inner = Rect::new(
        card.x + 2,
        card.y + 1,
        card.width.saturating_sub(4),
        card.height.saturating_sub(2),
    );
    let type_label = info.type_label().to_owned();
    let size_label = info
        .size
        .map(crate::file_info::format_bytes)
        .unwrap_or_else(|| "unknown".into());
    let key = crate::file_info::OPEN_DEFAULT_KEY;
    let rows: [(String, &str); 6] = [
        (base.to_owned(), PRIMARY),
        (String::new(), MUTED),
        (format!("Type  {type_label}"), SECONDARY),
        (format!("Size  {size_label}"), SECONDARY),
        (info.reason_label().to_owned(), PRIMARY),
        (format!("{key}  Open in default app"), MUTED),
    ];
    for (i, (line, token)) in rows.iter().enumerate() {
        let y = inner.y + i as u16;
        if y >= inner.bottom() {
            break;
        }
        let line = truncate(line, inner.width as usize, cx.ell());
        let x = if i == 0 || i == 4 {
            inner.x + inner.width.saturating_sub(width(&line) as u16) / 2
        } else {
            inner.x
        };
        put(buf, x, y, &line, cx.st(token, PANEL), inner.width);
    }
}

/// The file/diff panel. Wide, it sits beside the timeline; narrow, it covers
/// the whole window (the composer included). When it hides a live session's
/// approvals or question, the header says so.
/// The read-only file view (DESIGN_PLAN.md D16), on the page surface: a header
/// row with the `~` path (the basename bold) and the shown line range at the
/// right, a blank row, the numbered text behind a `│` gutter, and a bottom
/// row that holds the search. The text is drawn up to the row above it.
fn draw_file_view(cx: &Cx, buf: &mut Buffer, r: Rect, back: bool, hits: &mut HitMap) {
    clear(buf, r, cx.st(PRIMARY, CANVAS));
    if let Some((project, session, path, data)) = &cx.app.state.file_image {
        if Some(project.clone()) == cx.app.current_project() && session == &cx.app.files_session() {
            draw_file_image(cx, buf, r, path, data);
            return;
        }
    }
    let Some((project, session, path, result)) = &cx.app.state.file else {
        put(
            buf,
            r.x + 1,
            r.y,
            if cx.t.opts.ascii {
                "Loading file..."
            } else {
                "Loading file\u{2026}"
            },
            cx.st(MUTED, CANVAS),
            r.width.saturating_sub(1),
        );
        return;
    };
    if Some(project.clone()) != cx.app.current_project() || session != &cx.app.files_session() {
        return;
    }
    if let Err(error) = result {
        if let Some(info) = &error.info {
            draw_file_info(cx, buf, r, path, info);
            return;
        }
    }
    let display = cx
        .app
        .files_root()
        .map(|root| short_home(&std::path::Path::new(&root).join(path).to_string_lossy()))
        .unwrap_or_else(|| path.clone());
    let content = result
        .as_ref()
        .ok()
        .and_then(|data| data["content"].as_str())
        .unwrap_or("");
    let total = content.lines().count();
    let page = paint::file_page(r.height);
    let scroll = cx.app.ui.file_scroll;
    let text_room = paint::file_text_room(r.width, total);
    let preview = cx.app.file_preview();
    // A Markdown file offers `p source`, or `p preview` back from the source.
    let toggle = cx.app.file_is_markdown().then(|| {
        let key = cx
            .app
            .manifest
            .command("editor.preview")
            .and_then(|c| c.tui_key())
            .unwrap_or("p");
        (
            if preview { "source" } else { "preview" }.to_owned(),
            key.to_owned(),
        )
    });
    let toggle_w = toggle
        .as_ref()
        .map_or(0, |(label, key)| width(key) + 1 + width(label)) as u16;
    let mut right = r.right().saturating_sub(1);
    if let Some((label, key)) = &toggle {
        let tw = width(key) as u16 + 1 + width(label) as u16;
        if right > tw + 2 {
            let x = right.saturating_sub(tw);
            let kx = put(
                buf,
                x,
                r.y,
                key,
                cx.st(ACCENT, CANVAS),
                r.right().saturating_sub(x),
            );
            let lx = put(
                buf,
                kx,
                r.y,
                " ",
                cx.st(MUTED, CANVAS),
                r.right().saturating_sub(kx),
            );
            put(
                buf,
                lx,
                r.y,
                label,
                cx.st(MUTED, CANVAS),
                r.right().saturating_sub(lx),
            );
            hits.add(Rect::new(x, r.y, tw, 1), Target::FilePreview);
            right = x.saturating_sub(2);
        }
    }
    // `lines 1-38 of 38`, right-aligned and muted.
    let range = match result {
        Ok(_) if total == 0 => "empty file".to_owned(),
        Ok(_) if preview => String::new(),
        Ok(_) => format!(
            "lines {}-{} of {total}",
            scroll + 1,
            scroll + paint::file_lines_shown(content, scroll, text_room, page)
        ),
        Err(_) => String::new(),
    };
    let range = match &cx.app.ui.file_edit {
        Some(edit) => edit_status(edit),
        None => range,
    };
    let range_w = width(&range) as u16;
    if range_w > 0 && right > range_w + 2 {
        put(
            buf,
            right.saturating_sub(range_w),
            r.y,
            &range,
            cx.st(MUTED, CANVAS),
            range_w,
        );
    }
    // The panel's back control sits at the start of the title row; the path
    // follows it, in secondary with the basename bold.
    let mut x = r.x + 1;
    if back {
        let label = if cx.t.opts.ascii {
            "< Back"
        } else {
            "\u{2039} Back"
        };
        let w = width(label) as u16;
        x = put(
            buf,
            x,
            r.y,
            label,
            cx.st(ACCENT, CANVAS),
            r.width.saturating_sub(1),
        );
        hits.add(Rect::new(r.x + 1, r.y, w, 1), Target::PanelBack);
        x = put(
            buf,
            x,
            r.y,
            "  ",
            cx.st(MUTED, CANVAS),
            r.right().saturating_sub(x),
        );
    }
    // A long directory is cut in the middle and the basename is kept.
    let room = (r.width as usize)
        .saturating_sub(range_w as usize + toggle_w as usize + (x - r.x) as usize + 4)
        .max(8);
    let (dir, base) = match display.rfind('/') {
        Some(i) => display.split_at(i + 1),
        None => ("", display.as_str()),
    };
    let base = truncate(base, room, cx.ell());
    let dir = truncate_middle(dir, room.saturating_sub(width(&base)), cx.ell());
    let x = put(
        buf,
        x,
        r.y,
        &dir,
        cx.st(SECONDARY, CANVAS),
        r.width.saturating_sub(1),
    );
    put(
        buf,
        x,
        r.y,
        &base,
        cx.st(PRIMARY, CANVAS).add_modifier(Modifier::BOLD),
        r.right().saturating_sub(x),
    );
    if let (Some(edit), false) = (&cx.app.ui.file_edit, preview) {
        draw_file_edit(cx, buf, r, edit, hits);
        return;
    }
    match result {
        Ok(_) => {
            if preview {
                let document = cx.app.file_preview_rows(r.width.saturating_sub(2) as usize);
                let top = r.y + if r.height >= 8 { 2 } else { 1 };
                let scroll = scroll.min(document.lines.len().saturating_sub(page));
                for (i, line) in document.lines.iter().skip(scroll).take(page).enumerate() {
                    buf.set_line(r.x + 1, top + i as u16, line, r.width.saturating_sub(2));
                }
                // Diagrams paint over the blank rows reserved for them; one cut
                // by the top or bottom edge shows its visible part.
                let bottom = top + page as u16;
                let mut viewer = cx.app.image_viewer.borrow_mut();
                for image in &document.images {
                    if image.start + image.rows <= scroll || image.start >= scroll + page {
                        continue;
                    }
                    let x = r.x + 1 + image.column as u16;
                    let w = (image.width as u16).min(r.right().saturating_sub(x + 1));
                    let virtual_top = top as i64 + image.start as i64 - scroll as i64;
                    let y0 = virtual_top.max(top as i64) as u16;
                    let y1 = (virtual_top + image.rows as i64).min(bottom as i64) as u16;
                    if w == 0 || y1 <= y0 {
                        continue;
                    }
                    let rect = Rect::new(x, y0, w, y1 - y0);
                    if let Some(state) = viewer.protocol_for_clip(
                        &image.key,
                        &image.data_url,
                        y0 as i64 != virtual_top || y1 as i64 != virtual_top + image.rows as i64,
                    ) {
                        draw_image_clipped(
                            buf,
                            state,
                            Rect::new(x, 0, w, image.rows as u16),
                            virtual_top,
                            rect,
                        );
                    }
                    hits.add(
                        rect,
                        Target::ImagePreview {
                            name: image.name.clone(),
                            data_url: image.data_url.clone(),
                        },
                    );
                }
                return;
            }
            let query = cx
                .app
                .ui
                .file_search
                .as_ref()
                .map(|search| search.query.to_ascii_lowercase())
                .filter(|query| !query.is_empty());
            let matches = cx.app.file_matches();
            let current = cx
                .app
                .ui
                .file_search
                .as_ref()
                .and_then(|search| search.hit)
                .and_then(|hit| matches.get(hit).copied());
            // line numbers right-aligned in a gutter of at least 3 digits
            let digits = total.to_string().len().max(3);
            let top = r.y + paint::file_text_top(r.height);
            let gutter = format!("{} ", cx.t.structure("rail"));
            let base_x = cx.app.file_source_text_x(r);
            let layout = crate::file_view::Layout::new(content, scroll, text_room, page);
            for row_index in layout.rows.len()..page {
                put(
                    buf,
                    r.x + 1 + digits as u16 + 1,
                    top + row_index as u16,
                    &gutter,
                    cx.st("border.default", CANVAS),
                    r.width.saturating_sub(digits as u16 + 2),
                );
            }
            for (row_index, row) in layout.rows.iter().enumerate() {
                let y = top + row_index as u16;
                let line_range = layout.line(row.line);
                let line = &content[line_range.clone()];
                // The number marks a line's first row; its other rows keep the rail.
                let number = if row.first {
                    format!("{:>digits$} ", row.line + 1)
                } else {
                    " ".repeat(digits + 1)
                };
                let nx = put(
                    buf,
                    r.x + 1,
                    y,
                    &number,
                    cx.st(MUTED, CANVAS),
                    r.width.saturating_sub(1),
                );
                let tx = put(
                    buf,
                    nx,
                    y,
                    &gutter,
                    cx.st("border.default", CANVAS),
                    r.right().saturating_sub(nx),
                );
                debug_assert_eq!(tx, base_x);
                put(
                    buf,
                    base_x,
                    y,
                    &content[row.start..row.end],
                    cx.st(PRIMARY, CANVAS),
                    text_room as u16,
                );
                if let Some(query) = &query {
                    let lower = line.to_ascii_lowercase();
                    let found: Vec<usize> = lower
                        .match_indices(query.as_str())
                        .map(|(at, _)| at)
                        .collect();
                    for (k, &at) in found.iter().enumerate() {
                        // The part of this match on this wrapped row.
                        let from = (line_range.start + at).max(row.start);
                        let to = (line_range.start + at + query.len()).min(row.end);
                        if from >= to
                            || !content.is_char_boundary(from)
                            || !content.is_char_boundary(to)
                        {
                            continue;
                        }
                        let x = base_x + width(&content[row.start..from]) as u16;
                        if x >= r.right() {
                            continue;
                        }
                        let len = (width(&content[from..to]) as u16).min(r.right() - x);
                        let mut style = Style::default().add_modifier(Modifier::UNDERLINED);
                        // the current match (the first on its line) is reversed
                        if current == Some(row.line) && k == 0 {
                            style = style.add_modifier(Modifier::REVERSED);
                        }
                        buf.set_style(Rect::new(x, y, len, 1), style);
                    }
                }
            }
            if let Some(selection) = cx.app.ui.file_select {
                selection.highlight(buf, content, &layout, base_x, top, cx.t);
            }
            // The read-only source's keys share the bottom row with Find.
            if cx.app.ui.file_search.is_none() && r.height >= 3 {
                let hint = format!("ctrl+a select all{}ctrl+c copy", cx.sep());
                put(
                    buf,
                    r.x + 1,
                    r.bottom() - 1,
                    &hint,
                    cx.st(MUTED, CANVAS),
                    r.width.saturating_sub(1),
                );
            }
            // `/ query  3 of 12   n next · N prev · esc end` on the bottom row.
            if let (Some(search), true) = (&cx.app.ui.file_search, r.height >= 3) {
                let y = r.bottom() - 1;
                let found = matches.len();
                let status = match (search.query.is_empty(), found, search.hit) {
                    (true, _, _) => String::new(),
                    (false, 0, _) => "no matches".to_owned(),
                    (false, n, Some(h)) => format!("{} of {n}", h + 1),
                    (false, n, None) => format!("{n} matches"),
                };
                let hints: Vec<(String, String)> = if search.typing {
                    vec![
                        ("enter".into(), "next".into()),
                        ("esc".into(), "end".into()),
                    ]
                } else {
                    vec![
                        ("n".into(), "next".into()),
                        ("N".into(), "prev".into()),
                        ("esc".into(), "end".into()),
                    ]
                };
                let hint_w: usize = hints
                    .iter()
                    .map(|(k, l)| width(k) + 1 + width(l))
                    .sum::<usize>()
                    + width(&cx.sep()) * (hints.len() - 1);
                let x = put(
                    buf,
                    r.x + 1,
                    y,
                    "/ ",
                    cx.st(MUTED, CANVAS),
                    r.width.saturating_sub(1),
                );
                let x = put(
                    buf,
                    x,
                    y,
                    &search.query,
                    cx.st(PRIMARY, CANVAS).add_modifier(Modifier::BOLD),
                    r.right().saturating_sub(x + 1),
                );
                let status_x = x + 2;
                if status_x + width(&status) as u16 + hint_w as u16 + 4 < r.right() {
                    put(
                        buf,
                        status_x,
                        y,
                        &status,
                        cx.st(SECONDARY, CANVAS),
                        r.right().saturating_sub(status_x),
                    );
                    let mut hx = r.right().saturating_sub(hint_w as u16 + 1);
                    for (i, (k, l)) in hints.iter().enumerate() {
                        if i > 0 {
                            hx = put(
                                buf,
                                hx,
                                y,
                                &cx.sep(),
                                cx.st(MUTED, CANVAS),
                                r.right().saturating_sub(hx),
                            );
                        }
                        hx = put(
                            buf,
                            hx,
                            y,
                            k,
                            cx.st(PRIMARY, CANVAS).add_modifier(Modifier::BOLD),
                            r.right().saturating_sub(hx),
                        );
                        hx = put(
                            buf,
                            hx,
                            y,
                            &format!(" {l}"),
                            cx.st(MUTED, CANVAS),
                            r.right().saturating_sub(hx),
                        );
                    }
                }
            }
        }
        Err(error) => {
            let text = if error.is_not_found() {
                format!("File not found: {display}")
            } else {
                error.to_string()
            };
            put(
                buf,
                r.x + 1,
                r.y + 2.min(r.height.saturating_sub(1)),
                &text,
                cx.st("status.error", CANVAS),
                r.width.saturating_sub(1),
            );
        }
    }
}

/// A read-only Git diff in the centre column, like the file view, drawn by
/// `diff.rs`: split at 110 cells and wider, unified below.
fn draw_diff_view(cx: &Cx, buf: &mut Buffer, r: Rect, back: bool, hits: &mut HitMap) {
    clear(buf, r, cx.st(PRIMARY, SIDEBAR));
    let Some((path, group)) = &cx.app.ui.diff_open else {
        return;
    };
    let mut x = r.x + 1;
    if back {
        let label = if cx.t.opts.ascii {
            "< Back"
        } else {
            "\u{2039} Back"
        };
        let w = width(label) as u16;
        x = put(
            buf,
            x,
            r.y,
            label,
            cx.st(ACCENT, SIDEBAR),
            r.width.saturating_sub(1),
        );
        hits.add(Rect::new(r.x + 1, r.y, w, 1), Target::PanelBack);
        x = put(
            buf,
            x,
            r.y,
            "  ",
            cx.st(MUTED, SIDEBAR),
            r.right().saturating_sub(x),
        );
    }
    let title = format!("{path} {} {}", cx.t.structure("separator"), group.label());
    put(
        buf,
        x,
        r.y,
        &truncate_middle(&title, r.right().saturating_sub(x) as usize, cx.ell()),
        cx.st(PRIMARY, SIDEBAR).add_modifier(Modifier::BOLD),
        r.right().saturating_sub(x),
    );
    let note = |buf: &mut Buffer, text: &str, token: &str| {
        put(
            buf,
            r.x + 1,
            r.y + 1,
            text,
            cx.st(token, SIDEBAR),
            r.width.saturating_sub(1),
        );
    };
    let loaded = cx.app.state.diff.as_ref().filter(|(session, p, _)| {
        (Some(session.as_str()) == cx.app.viewed_id()
            || cx
                .app
                .current_project()
                .is_some_and(|id| session == &format!("project:{id}")))
            && p == path
    });
    match loaded {
        None => {
            let text = if cx.t.opts.ascii {
                "Loading diff..."
            } else {
                "Loading diff…"
            };
            return note(buf, text, MUTED);
        }
        Some((_, _, Err(error))) => return note(buf, error, "status.error"),
        Some(_) => {}
    }
    let lines = cx.app.diff_lines();
    if lines.is_empty() {
        return note(buf, "No changes in this part.", MUTED);
    }
    let page = r.height.saturating_sub(2) as usize;
    let width = r.width.saturating_sub(2) as usize;
    let look = crate::diff::Look::from_theme(cx.t);
    let rows = crate::diff::Diff::from_patch(&lines.join("\n")).render(width, &look);
    if rows.is_empty() {
        return note(buf, "No changes in this part.", MUTED);
    }
    let scroll = cx.app.ui.diff_scroll.min(rows.len().saturating_sub(page));
    for (i, row) in rows.iter().enumerate().skip(scroll).take(page) {
        let y = r.y + 1 + (i - scroll) as u16;
        buf.set_line(r.x + 1, y, &Line::from(row.clone()), width as u16);
    }
    let remaining = rows.len().saturating_sub(scroll + page);
    if remaining > 0 && r.height >= 2 {
        put(
            buf,
            r.x + 1,
            r.bottom() - 1,
            &format!("{remaining} more lines · scroll"),
            cx.st(MUTED, SIDEBAR),
            r.width.saturating_sub(1),
        );
    }
}

/// Only the selected fill of a style: its background and (in monochrome) its reverse
/// modifier, no foreground, so it patches under any text style.
fn selected_fill(cx: &Cx) -> Style {
    let s = cx.st(PRIMARY, SELECTED);
    Style {
        bg: s.bg,
        add_modifier: s.add_modifier & Modifier::REVERSED,
        ..Style::default()
    }
}

fn sidebar_selected_fill(cx: &Cx) -> Style {
    let s = cx.st(PRIMARY, SIDEBAR_SELECTED);
    Style {
        bg: s.bg,
        add_modifier: s.add_modifier & Modifier::REVERSED,
        ..Style::default()
    }
}

fn row_style(cx: &Cx, selected: bool, hover: bool) -> Style {
    if selected {
        cx.st(PRIMARY, SELECTED)
    } else if hover {
        cx.st(PRIMARY, SIDEBAR)
    } else {
        cx.st(SECONDARY, SIDEBAR)
    }
}

/// `~/…/leaf` for a path that does not fit: the home-shortened path, else its
/// first and last parts around an ellipsis, else middle-truncated.
fn short_path(path: &str, max: usize, ell: &str) -> String {
    let home = short_home(path);
    if width(&home) <= max {
        return home;
    }
    let leaf = home.rsplit('/').next().unwrap_or("");
    let first = if home.starts_with("~/") { "~" } else { "" };
    let compact = format!("{first}/{ell}/{leaf}");
    if width(&compact) <= max {
        compact
    } else {
        truncate_middle(&compact, max, ell)
    }
}

/// One line of the sessions list.
#[derive(Clone, Copy, PartialEq, Debug)]
enum SRow {
    Project(usize),
    Tree(usize),
    DateHeader(&'static str),
    /// Needs you or Working, with how many sessions it holds.
    StateHeader(&'static str, usize),
    Title(usize),
    Detail(usize),
    Spacer,
    /// The rule between the active sessions and the archived ones.
    Rule,
}

/// Today / Yesterday / Earlier by local calendar date: yesterday is the previous calendar day, not now minus a fixed span.
fn session_date_group(
    date: Option<(i32, u32, u32)>,
    today: Option<(i32, u32, u32)>,
) -> &'static str {
    let (Some(date), Some(today)) = (date, today) else {
        return "Earlier";
    };
    if date == today {
        "Today"
    } else if date == previous_day(today) {
        "Yesterday"
    } else {
        "Earlier"
    }
}

fn previous_day((y, m, d): (i32, u32, u32)) -> (i32, u32, u32) {
    if d > 1 {
        return (y, m, d - 1);
    }
    let (py, pm) = if m > 1 { (y, m - 1) } else { (y - 1, 12) };
    let leap = (py % 4 == 0 && py % 100 != 0) || py % 400 == 0;
    let days = match pm {
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (py, pm, days)
}

#[cfg(test)]
mod sidebar_date_group_tests {
    use super::session_date_group as g;

    #[test]
    fn session_dates_use_today_yesterday_and_earlier_buckets() {
        let today = Some((2026, 12, 19));
        assert_eq!(g(today, today), "Today");
        assert_eq!(g(Some((2026, 12, 18)), today), "Yesterday");
        assert_eq!(g(Some((2026, 12, 17)), today), "Earlier");
        assert_eq!(g(None, today), "Earlier");
    }

    #[test]
    fn yesterday_is_the_previous_calendar_date_at_boundaries() {
        assert_eq!(g(Some((2026, 12, 31)), Some((2027, 1, 1))), "Yesterday");
        assert_eq!(g(Some((2028, 2, 29)), Some((2028, 3, 1))), "Yesterday");
        assert_eq!(g(Some((2027, 2, 28)), Some((2027, 3, 1))), "Yesterday");
        assert_eq!(g(Some((2026, 4, 30)), Some((2026, 5, 1))), "Yesterday");
    }

    #[test]
    fn a_dst_length_day_still_buckets_by_date() {
        assert_eq!(g(Some((2026, 3, 28)), Some((2026, 3, 29))), "Yesterday");
        assert_eq!(g(Some((2026, 10, 24)), Some((2026, 10, 25))), "Yesterday");
    }
}

/// The title of a session row: the shimmer while it runs, an ellipsis when it
/// is clipped.
fn draw_session_title(
    cx: &Cx,
    buf: &mut Buffer,
    pos: (u16, u16),
    room: u16,
    s: &crate::api::Session,
    style: Style,
    bg: Style,
) {
    let a = cx.app;
    let title = if s.title.is_empty() {
        "Untitled"
    } else {
        &s.title
    };
    let shown = truncate(title, room as usize, cx.ell());
    let animate = a.is_busy(&s.id) && !cx.t.opts.reduced_motion && !cx.t.mono();
    let spans = crate::theme::shimmer(
        &shown,
        a.frame,
        animate,
        style,
        cx.st(PRIMARY, SIDEBAR).patch(bg),
    );
    let mut x = pos.0;
    let end = pos.0 + room;
    for span in spans {
        x = put(
            buf,
            x,
            pos.1,
            &span.content,
            span.style,
            end.saturating_sub(x),
        );
    }
}

fn draw_sessions(cx: &Cx, buf: &mut Buffer, r: Rect, focused: bool, hits: &mut HitMap) {
    let a = cx.app;
    if r.height < 3 {
        return;
    }
    let r = if a.ui.sidebar_filter_focused || !a.ui.sidebar_query.is_empty() {
        let filter = Rect::new(r.x, r.y, r.width, 1);
        let filter_text = if a.ui.sidebar_query.is_empty() {
            "Search sessions"
        } else {
            &a.ui.sidebar_query
        };
        let filter_style = cx.st(
            if a.ui.sidebar_filter_focused && focused {
                PRIMARY
            } else {
                MUTED
            },
            SIDEBAR,
        );
        put(
            buf,
            r.x + 1,
            filter.y,
            &truncate(filter_text, r.width.saturating_sub(2) as usize, cx.ell()),
            filter_style,
            r.width.saturating_sub(2),
        );
        hits.add(filter, Target::SidebarFilter);
        Rect::new(r.x, r.y + 1, r.width, r.height.saturating_sub(1))
    } else {
        r
    };
    let new_session = Rect::new(r.x, r.y, r.width, 1);
    if a.ui.general {
        let diamond = if cx.t.opts.ascii { "*" } else { "◆" };
        let style = cx.st(PRIMARY, SIDEBAR).add_modifier(Modifier::BOLD);
        put(buf, r.x + 1, new_session.y, diamond, style, 1);
        put(
            buf,
            r.x + 3,
            new_session.y,
            "General",
            style,
            r.width.saturating_sub(3),
        );
    } else {
        let mut new_style = cx.st(MUTED, SIDEBAR);
        if cx.hovered(new_session) {
            new_style = new_style.patch(cx.st(PRIMARY, SIDEBAR));
            clear(buf, new_session, new_style);
        }
        put(buf, r.x + 1, new_session.y, "+", new_style, 1);
        put(
            buf,
            r.x + 3,
            new_session.y,
            "New session",
            new_style,
            r.width.saturating_sub(3),
        );
        hits.add(new_session, Target::NewSession);
    }
    let search = Rect::new(r.x, r.y + 1, r.width, 1);
    let mut style = cx.st(MUTED, SIDEBAR);
    if cx.hovered(search) {
        style = style.patch(cx.st(PRIMARY, SIDEBAR));
        clear(buf, search, style);
    }
    let glyph = cx.t.control("search");
    put(buf, r.x + 1, search.y, glyph, style, 1);
    let key = a
        .manifest
        .command("session.switch")
        .and_then(|c| c.tui_key())
        .unwrap_or("");
    let kw = width(key) as u16;
    let kx = search.right().saturating_sub(kw + 1);
    // `Search sessions`, or `Search` when the key hint leaves no room for it.
    let room = kx.saturating_sub(r.x + 4) as usize;
    let label = if room >= 15 {
        "Search sessions"
    } else {
        "Search"
    };
    put(
        buf,
        r.x + 3,
        search.y,
        &truncate(label, room, cx.ell()),
        style,
        room as u16,
    );
    put(buf, kx, search.y, key, style, kw);
    hits.add(search, Target::RailSearch);
    if r.height <= 4 {
        return;
    }
    let rule = Rect::new(r.x, r.y + 2, r.width, 1);
    put(
        buf,
        rule.x,
        rule.y,
        &cx.t.structure("rule").repeat(rule.width as usize),
        cx.st("border.default", SIDEBAR),
        rule.width,
    );
    let mut list = Rect::new(r.x, r.y + 3, r.width, r.height - 4);
    list = draw_scheduled_group(cx, buf, list, hits);
    list = draw_subagents_section(cx, buf, list, hits);
    let archive = Rect::new(list.right().saturating_sub(3), list.y, 3, 1);
    let archive_style = if a.ui.show_archived {
        cx.st(MULTI, SIDEBAR).add_modifier(Modifier::BOLD)
    } else {
        cx.st(SECONDARY, SIDEBAR)
    };
    if cx.hovered(archive) {
        clear(buf, archive, cx.st(PRIMARY, SIDEBAR));
    }
    put(
        buf,
        archive.x + 1,
        archive.y,
        cx.t.control("archive"),
        archive_style,
        1,
    );
    hits.add(archive, Target::ArchivedFilter);
    let entries = a.side_entries();
    if entries.is_empty() {
        if !a.ui.show_archived {
            return;
        }
        let msg = "No archived sessions";
        for (i, l) in text::wrap(msg, list.width.saturating_sub(5) as usize)
            .iter()
            .enumerate()
            .take(list.height.saturating_sub(1) as usize)
        {
            put(
                buf,
                list.x + 2,
                list.y + 1 + i as u16,
                l,
                cx.st(MUTED, SIDEBAR),
                list.width - 3,
            );
        }
        return;
    }
    // Headers scroll with their rows; each session is two lines (the second may be blank) and a spacer.
    let mut rows = Vec::new();
    let archived_at = |i: usize| {
        a.state
            .model
            .sessions
            .get(&entries[i].id)
            .is_some_and(|s| s.archived)
    };
    let now = now_secs().max(0.0) as u64;
    let today = crate::app::schedule::local_ymd(now);
    let mut previous_date_group = None;
    for (i, e) in entries.iter().enumerate() {
        if i > 0 && archived_at(i) && !archived_at(i - 1) {
            rows.push(SRow::Rule);
            previous_date_group = None;
        }
        if e.project.is_some() {
            rows.push(SRow::Project(i));
            previous_date_group = None;
        }
        if e.tree.is_some() {
            rows.push(SRow::Tree(i));
        }
        // An entry the model doesn't hold yet (e.g. a just-created row) keeps the current group.
        if let Some(session) = a.state.model.sessions.get(&e.id) {
            let at = session
                .last_user_message_at
                .unwrap_or(session.created)
                .max(0.0) as u64;
            let state = a.session_state_group(session);
            let group = state
                .unwrap_or_else(|| session_date_group(crate::app::schedule::local_ymd(at), today));
            if previous_date_group != Some(group) {
                rows.push(match state {
                    None => SRow::DateHeader(group),
                    Some(_) => SRow::StateHeader(
                        group,
                        entries[i..]
                            .iter()
                            .take_while(|e| i == 0 || e.project.is_none() || e.id == session.id)
                            .filter_map(|e| a.state.model.sessions.get(&e.id))
                            .take_while(|s| a.session_state_group(s) == state)
                            .count(),
                    ),
                });
                previous_date_group = Some(group);
            }
        }
        rows.push(SRow::Title(i));
        rows.push(SRow::Detail(i));
        rows.push(SRow::Spacer);
    }
    let cursor = a.cursor(Tab::Sessions);
    let cur_row = rows
        .iter()
        .position(|v| *v == SRow::Title(cursor))
        .unwrap_or(0);
    let h = list.height as usize;
    let top = (cur_row + 3).saturating_sub(h);
    let viewed = a.viewed_id();
    let muted = cx.st(MUTED, SIDEBAR);
    let inner_right = list.right().saturating_sub(1);
    for (vi, v) in rows.iter().enumerate().skip(top).take(h) {
        let y = list.y + (vi - top) as u16;
        let rr = Rect::new(list.x, y, list.width, 1);
        match *v {
            SRow::Spacer => {}
            SRow::DateHeader(label) => {
                put(
                    buf,
                    rr.x + 2,
                    y,
                    label,
                    muted.add_modifier(Modifier::BOLD),
                    rr.width.saturating_sub(3),
                );
            }
            SRow::StateHeader(label, count) => {
                let style = muted.add_modifier(Modifier::BOLD);
                let x = put(buf, rr.x + 2, y, label, style, rr.width.saturating_sub(3));
                put(
                    buf,
                    x + 1,
                    y,
                    &count.to_string(),
                    muted,
                    inner_right.saturating_sub(x + 1),
                );
            }
            SRow::Rule => {
                put(
                    buf,
                    rr.x,
                    y,
                    &cx.t.structure("rule").repeat(rr.width as usize),
                    cx.st("border.default", SIDEBAR),
                    rr.width,
                );
            }
            SRow::Project(i) => {
                let name = entries[i].project.as_deref().unwrap_or("");
                put(
                    buf,
                    rr.x + 2,
                    y,
                    &truncate(name, rr.width.saturating_sub(4) as usize, cx.ell()),
                    muted.add_modifier(Modifier::BOLD),
                    rr.width.saturating_sub(3),
                );
            }
            SRow::Tree(i) => {
                let Some((label, path)) = entries[i].tree.as_ref() else {
                    continue;
                };
                let branch = if cx.t.opts.ascii { "~" } else { "⌥" };
                let inner = rr.width.saturating_sub(4) as usize;
                let label = format!("{branch} {label}");
                let lw = width(&label).min(inner);
                let left = truncate(&label, inner, cx.ell());
                put(
                    buf,
                    rr.x + 2,
                    y,
                    &left,
                    cx.st(SECONDARY, SIDEBAR),
                    inner as u16,
                );
                let room = inner.saturating_sub(lw + 2);
                if room >= 8 {
                    let p = short_path(path, room, cx.ell());
                    put(
                        buf,
                        inner_right.saturating_sub(width(&p) as u16),
                        y,
                        &p,
                        muted,
                        room as u16,
                    );
                }
            }
            SRow::Title(i) | SRow::Detail(i) => {
                let e = &entries[i];
                let Some(s) = a.state.model.sessions.get(&e.id) else {
                    continue;
                };
                let first = matches!(v, SRow::Title(_));
                let selected = viewed == Some(s.id.as_str());
                let cursor_row = focused && i == cursor;
                // The viewed session always keeps the gray fill (`interactive.sidebar_selected`).
                // While the sidebar has focus, the keyboard cursor takes the focus colour
                // over its text; on the viewed row that is orange text on the gray fill.
                let bg = if selected {
                    sidebar_selected_fill(cx)
                } else {
                    Style::default()
                };
                let focus_text = if cursor_row {
                    cx.t.fg("interactive.focus")
                } else {
                    Style::default()
                };
                clear(buf, rr, cx.st(SECONDARY, SIDEBAR).patch(bg));
                let mut close_hit: Option<(Rect, String)> = None;
                let mut menu_hit: Option<Rect> = None;
                if first {
                    if let Some((glyph, token)) = session_mark(cx, &s.id) {
                        put(buf, rr.x + 1, y, &glyph, cx.st(token, SIDEBAR).patch(bg), 1);
                    }
                    let token = if s.archived {
                        MUTED
                    } else if selected {
                        HIGHLIGHT
                    } else if a.ui.unread_sessions.contains(&s.id) {
                        PRIMARY
                    } else {
                        SECONDARY
                    };
                    let mut style = cx.st(token, SIDEBAR).patch(bg).patch(focus_text);
                    if a.session_mark(&s.id) == Some("unread") {
                        style = style.add_modifier(Modifier::BOLD);
                    }
                    let age = text::age(now_secs(), s.updated);
                    let aw = width(&age) as u16;
                    let inner = rr.width.saturating_sub(4);
                    draw_session_title(
                        cx,
                        buf,
                        (rr.x + 3, y),
                        inner.saturating_sub(aw + 1),
                        s,
                        style,
                        bg,
                    );
                    put(
                        buf,
                        inner_right.saturating_sub(aw),
                        y,
                        &age,
                        muted.patch(bg).patch(focus_text),
                        aw,
                    );
                    // Hovering the session puts its archive and menu controls over the time.
                    let whole = Rect::new(rr.x, y, rr.width, 2);
                    if cx.hovered(whole) {
                        let menu = Rect::new(inner_right.saturating_sub(2), y, 3, 1);
                        let archive = Rect::new(menu.x.saturating_sub(3), y, 3, 1);
                        let mut control = |area: Rect, glyph: &str| {
                            clear(buf, area, cx.st(MUTED, SIDEBAR).patch(bg));
                            let token = if cx.hovered(area) { PRIMARY } else { MUTED };
                            put(
                                buf,
                                area.x + 1,
                                y,
                                glyph,
                                cx.st(token, SIDEBAR).patch(bg),
                                1,
                            );
                        };
                        control(menu, cx.ell());
                        menu_hit = Some(menu);
                        if !s.archived {
                            control(archive, cx.t.control("archive"));
                            close_hit = Some((archive, s.id.clone()));
                        }
                    }
                } else {
                    let base = |token| cx.st(token, SIDEBAR).patch(bg).patch(focus_text);
                    let inner = rr.width.saturating_sub(4) as usize;
                    let agents = a.subagent_count(&s.id).map(|(working, total)| {
                        let arrow = if cx.t.opts.ascii { ">" } else { "↳" };
                        let token = if working > 0 { PRIMARY } else { MUTED };
                        (format!("{arrow} {working}/{total}"), token)
                    });
                    let mw = agents.as_ref().map_or(0, |(text, _)| width(text));
                    let mut budget = inner.saturating_sub(if mw > 0 { mw + 1 } else { 0 });
                    let mut x = rr.x + 3;
                    let end = x + budget as u16;
                    if let Some((name, linked)) = a.row_place(s) {
                        let mark = match (linked, cx.t.opts.ascii) {
                            (true, _) => cx.t.control("worktree"),
                            (false, true) => "~",
                            (false, false) => "⌥",
                        };
                        let place = truncate(&format!("{mark} {name}"), budget, cx.ell());
                        budget = budget.saturating_sub(width(&place));
                        x = put(buf, x, y, &place, base(MUTED), end.saturating_sub(x));
                    }
                    if let Some(snippet) = row_snippet(a, s) {
                        let dot = if cx.t.opts.ascii { "." } else { "·" };
                        let snippet = format!(
                            "{dot} {}",
                            snippet.replace(['[', ']'], "").replace(['\n', '\r'], " ")
                        );
                        let snippet = truncate(&snippet, budget, cx.ell());
                        put(buf, x, y, &snippet, base(MUTED), end.saturating_sub(x));
                    }
                    if let Some((text, token)) = agents.filter(|_| inner >= mw) {
                        put(
                            buf,
                            inner_right - mw as u16,
                            y,
                            &text,
                            base(token),
                            mw as u16,
                        );
                    }
                }
                hits.add(rr, Target::SideRow(i));
                if let Some((x, id)) = close_hit {
                    hits.add(x, Target::ArchiveSession(id));
                }
                if let Some(x) = menu_hit {
                    hits.add(x, Target::SessionRowMenu(i));
                }
            }
        }
    }
}

/// The lines before a nested row's title and before the line under it, two cells per level
/// (`nexus_interface::tree_guides`).
fn tree_prefix(cx: &Cx, guides: &[bool]) -> (String, String) {
    let bar = cx.t.structure("rail");
    let (mut first, mut below) = (String::new(), String::new());
    for (level, open) in guides.iter().enumerate() {
        let under = if *open {
            format!("{bar} ")
        } else {
            "  ".to_owned()
        };
        if level + 1 < guides.len() {
            first.push_str(&under);
        } else {
            first.push_str(cx.t.structure(if *open { "tree_mid" } else { "tree_end" }));
        }
        below.push_str(&under);
    }
    (first, below)
}

/// The Subagents section at the foot of the session list: the viewed tree's direct children (their own children
/// nested below at every level, tied by tree lines), each one line of title and one of status · age, one press to open.
/// Returns the area left for sessions.
fn draw_subagents_section(cx: &Cx, buf: &mut Buffer, list: Rect, hits: &mut HitMap) -> Rect {
    let a = cx.app;
    let rows = a.subagent_rows();
    // Keep room for a few session rows above.
    if rows.is_empty() || list.height < 14 {
        return list;
    }
    let Some(viewed) = a.viewed_id() else {
        return list;
    };
    let active = rows
        .iter()
        .filter(|(_, _, status)| {
            *status != "Finished" && *status != "Failed" && *status != "Disconnected"
        })
        .count();
    let shown = rows.len().min(crate::app::SUBAGENT_SECTION_ROWS);
    let height = (1 + shown * 2) as u16;
    if list.height < height + 2 {
        return list;
    }
    let area = Rect::new(list.x, list.bottom() - height, list.width, height);
    let muted = cx.st(MUTED, SIDEBAR);
    clear(buf, area, cx.st(SECONDARY, SIDEBAR));
    put(
        buf,
        area.x,
        area.y,
        &cx.t.structure("rule").repeat(area.width as usize),
        cx.st("border.default", SIDEBAR),
        area.width,
    );
    // A long tree is cut here; the Subagents popover lists all of it.
    let count = if shown < rows.len() {
        format!("{shown} of {}{}{active} active", rows.len(), cx.sep())
    } else {
        format!("{active} active")
    };
    let depths: Vec<usize> = rows.iter().map(|(_, depth, _)| *depth).collect();
    let guides = nexus_interface::tree_guides(&depths);
    put(
        buf,
        area.x + 2,
        area.y,
        " Subagents ",
        muted.add_modifier(Modifier::BOLD),
        area.width.saturating_sub(3),
    );
    let cw = width(&count) as u16;
    put(
        buf,
        area.right().saturating_sub(cw + 2),
        area.y,
        &count,
        muted,
        cw,
    );
    let sessions = &a.state.model.sessions;
    let title_of = |id: &str| {
        sessions
            .get(id)
            .map(|s| {
                if s.title.trim().is_empty() {
                    "Untitled".to_owned()
                } else {
                    s.title.clone()
                }
            })
            .unwrap_or_default()
    };
    let entries_len = a.side_entries().len();
    let cursor = (a.ui.focus == crate::ui::Focus::Sidebar && a.ui.tab == crate::ui::Tab::Sessions)
        .then(|| a.cursor(crate::ui::Tab::Sessions));
    let now = now_secs();
    let fit = shown;
    for (i, (id, depth, status)) in rows.iter().take(fit).enumerate() {
        let y = area.y + 1 + (i as u16) * 2;
        let rr = Rect::new(area.x, y, area.width, 2);
        let selected = viewed == id;
        let focused_row = cursor == Some(entries_len + i);
        let bg = if selected {
            sidebar_selected_fill(cx)
        } else {
            Style::default()
        };
        let focus_text = if focused_row {
            cx.t.fg("interactive.focus")
        } else {
            Style::default()
        };
        clear(buf, rr, cx.st(SECONDARY, SIDEBAR).patch(bg));
        let indent = (*depth as u16 * 2).min(8);
        let ink = sessions
            .get(id)
            .map(|s| cx.t.agent_style(&s.agent))
            .unwrap_or(muted);
        let (mark, style) = match *status {
            "Working" | "Waiting on child" => (
                cx.t.spinner_kind(a.frame, crate::theme::SpinnerKind::Subagent),
                ink,
            ),
            "Waiting for approval" | "Waiting for answer" => (
                if cx.t.opts.ascii { "*" } else { "◆" },
                cx.t.fg("interactive.focus"),
            ),
            "Failed" => (cx.t.dots_full(), ink),
            "Finished" => (cx.t.dots_full(), ink),
            _ => (cx.t.dots_full(), muted),
        };
        // Two cells of lines per level, under the parent's mark; levels past the fourth share its column.
        let line_style = cx.st("border.strong", SIDEBAR).patch(bg);
        let (branch, below) = tree_prefix(cx, &guides[i][..(indent / 2) as usize]);
        put(buf, rr.x + 1, y, &branch, line_style, indent);
        put(buf, rr.x + 1, y + 1, &below, line_style, indent);
        put(buf, rr.x + 1 + indent, y, mark, style.patch(bg), 1);
        let title_style = cx
            .st(if selected { HIGHLIGHT } else { PRIMARY }, SIDEBAR)
            .patch(bg)
            .patch(focus_text);
        let room = rr.width.saturating_sub(4 + indent);
        put(
            buf,
            rr.x + 3 + indent,
            y,
            &truncate(&title_of(id), room as usize, cx.ell()),
            title_style,
            room,
        );
        if rr.height > 1 {
            let token = match *status {
                "Failed" => "status.error",
                "Waiting for approval" | "Waiting for answer" => "status.warning",
                "Working" | "Waiting on child" => PRIMARY,
                _ => MUTED,
            };
            let age = sessions
                .get(id)
                .map(|s| text::age(now, s.updated))
                .unwrap_or_default();
            let sep = cx.sep();
            let line = format!("{status}{sep}{age}");
            put(
                buf,
                rr.x + 3 + indent,
                y + 1,
                &truncate(&line, room as usize, cx.ell()),
                cx.st(token, SIDEBAR).patch(bg).patch(focus_text),
                room,
            );
        }
        hits.add(rr, Target::SubagentRow(id.clone()));
    }
    Rect::new(list.x, list.y, list.width, list.height - height)
}

/// The Scheduled group above the session list: a header with the count and one dimmed row per
/// pending send of this project. Returns the area left for sessions.
fn draw_scheduled_group(cx: &Cx, buf: &mut Buffer, list: Rect, hits: &mut HitMap) -> Rect {
    let a = cx.app;
    let pending = a.sidebar_scheduled();
    // Leave room for at least a few session rows.
    let shown = pending
        .len()
        .min((list.height as usize).saturating_sub(6).min(5));
    if pending.is_empty() || shown == 0 {
        return list;
    }
    let muted = cx.st(MUTED, SIDEBAR);
    let header = Rect::new(list.x, list.y, list.width, 1);
    if cx.hovered(header) {
        clear(buf, header, muted.patch(cx.st(PRIMARY, SIDEBAR)));
    }
    put(
        buf,
        header.x + 2,
        header.y,
        &truncate(
            &format!("Scheduled ({})", pending.len()),
            header.width.saturating_sub(4) as usize,
            cx.ell(),
        ),
        muted.add_modifier(Modifier::BOLD),
        header.width.saturating_sub(3),
    );
    hits.add(header, Target::SidebarScheduledGroup);
    let now = now_secs() as u64;
    let glyph = if cx.t.opts.ascii { "@" } else { "◷" };
    for (i, entry) in pending.iter().take(shown).enumerate() {
        let y = list.y + 1 + i as u16;
        let rr = Rect::new(list.x, y, list.width, 1);
        if cx.hovered(rr) {
            clear(buf, rr, cx.st(PRIMARY, SIDEBAR));
        }
        let at = entry["deliver_at"]
            .as_str()
            .and_then(crate::app::schedule::parse_rfc3339)
            .map(|at| crate::app::schedule::local_label(at, now))
            .unwrap_or_else(|| "?".into());
        let line = format!(
            "{glyph} {at} {}",
            crate::app::schedule::first_line(entry["text"].as_str().unwrap_or(""))
        );
        put(
            buf,
            rr.x + 1,
            y,
            &truncate(&line, rr.width.saturating_sub(3) as usize, cx.ell()),
            muted,
            rr.width.saturating_sub(2),
        );
        hits.add(rr, Target::SidebarScheduled(i));
    }
    let used = 2 + shown as u16;
    Rect::new(list.x, list.y + used, list.width, list.height - used)
}

/// The mark slot of a session row from its attention data: waiting, error,
/// running (the spinner) or unread, in that order of precedence.
fn session_mark<'t>(cx: &Cx<'t>, id: &str) -> Option<(String, &'t str)> {
    let a = cx.app;
    match a.session_mark(id)? {
        "running" => Some((
            cx.t.spinner_kind(a.frame, crate::theme::SpinnerKind::Session)
                .to_owned(),
            PRIMARY,
        )),
        name => {
            let (glyph, token) = cx.t.attention(name);
            Some((glyph.to_owned(), token))
        }
    }
}

/// The search hit's text for a row whose title does not hold the query itself.
fn row_snippet<'a>(a: &'a App, s: &crate::api::Session) -> Option<&'a str> {
    let query = a.ui.sidebar_query.trim().to_lowercase();
    if s.title.to_lowercase().contains(&query) {
        return None;
    }
    a.sidebar_snippet(&s.id)
}

// ============================================================================
// right sidebar
// ============================================================================

type ContextRow = (String, String, bool);

fn draw_right(cx: &Cx, buf: &mut Buffer, r: Rect, hits: &mut HitMap) -> usize {
    if r.width < 8 || r.height < 4 {
        return 0;
    }
    let a = cx.app;
    clear(buf, r, cx.st(SECONDARY, SIDEBAR));
    hits.add(r, Target::Swallow);
    let y = r.y + 1;
    let mut x = r.x + 1;
    for section in &a.manifest.navigation.right_sidebar.section {
        let inspector = match section.id.as_str() {
            "context" => false,
            "inspector" => true,
            _ => continue,
        };
        let selected = inspector == a.ui.right_inspector;
        let label = format!(" {} ", section.label);
        let w = (width(&label) as u16).min(r.right().saturating_sub(x));
        if w == 0 {
            break;
        }
        let head = Rect::new(x, y, w, 1);
        let style = if selected {
            cx.st(PRIMARY, SELECTED).add_modifier(Modifier::BOLD)
        } else if cx.hovered(head) {
            cx.st(PRIMARY, SIDEBAR)
        } else {
            cx.st(MUTED, SIDEBAR)
        };
        put(buf, x, y, &label, style, w);
        hits.add(
            head,
            if inspector {
                Target::RightInspector
            } else {
                Target::RightContext
            },
        );
        x += w + 1;
    }
    let start = y + 2;
    let page = r.bottom().saturating_sub(start) as usize;
    if a.ui.right_inspector {
        return draw_inspector_panel(cx, buf, r, start, page, hits);
    }
    let mut rows = vec![
        ("Context window".into(), String::new(), true),
        (context_budget(cx, false), String::new(), false),
        ("Remaining".into(), context_remaining(cx, false), false),
    ];
    if context_reading(cx).is_some_and(|(_, _, exact)| !exact) {
        rows.push(("Estimated context".into(), String::new(), false));
    }
    if let Some(id) = a.viewed_id() {
        let v = a.state.context.get(id).unwrap_or(&Value::Null);
        rows.extend(context_usage_rows(v));
    }
    match sidebar_context_rows(cx) {
        Some(details) => rows.extend(details),
        None => rows.push((
            if a.viewed_id().is_some() {
                format!("Loading breakdown{}", cx.ell())
            } else {
                "No context estimate yet.".into()
            },
            String::new(),
            false,
        )),
    }
    let max = rows.len().saturating_sub(page);
    for (i, row) in rows
        .iter()
        .skip(a.ui.right_top.min(max))
        .take(page)
        .enumerate()
    {
        draw_context_row(cx, buf, r, start + i as u16, row, SIDEBAR);
    }
    max
}

/// `0.4s`, `12s`, `1m 05s`, `1h 02m` (Rune's `fmt::duration`).
fn step_duration(s: f64) -> String {
    let s = if s.is_finite() && s >= 0.0 { s } else { 0.0 };
    if s < 9.95 {
        return format!("{s:.1}s");
    }
    let whole = s.round() as u64;
    if s < 59.5 {
        format!("{whole}s")
    } else if s < 3599.5 {
        format!("{}m {:02}s", whole / 60, whole % 60)
    } else {
        format!("{}h {:02}m", whole / 3600, (whole % 3600) / 60)
    }
}

/// The docked Inspector section: model, token and timing stats, the current or last request and the
/// recent steps. Each step row opens the full inspector at that record.
fn draw_inspector_panel(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    start: u16,
    page: usize,
    hits: &mut HitMap,
) -> usize {
    let a = cx.app;
    let Some(id) = a.viewed_id() else {
        put(
            buf,
            r.x + 1,
            start,
            "Open a session to inspect it.",
            cx.st(MUTED, SIDEBAR),
            r.width - 2,
        );
        return 0;
    };
    let unknown = || "Not reported".to_owned();
    let data =
        a.ui.inspector_panel
            .as_ref()
            .filter(|(sid, _)| sid == id)
            .map(|(_, d)| d);
    let model = a
        .viewed()
        .map(|s| a.effective_model(Some(s)))
        .filter(|m| !m.is_empty())
        .map(|m| a.display_ref(&m))
        .unwrap_or_else(unknown);
    let mut rows: Vec<ContextRow> = vec![
        ("Model".into(), model, false),
        (
            "Context".into(),
            a.state
                .context
                .get(id)
                .and_then(|v| v["used"].as_u64())
                .map_or_else(unknown, context_count),
            false,
        ),
    ];
    let steps = a.inspector_panel_steps();
    if let Some(d) = data {
        let cache = &d["cache"];
        rows.push((
            "Input tokens".into(),
            cache["input"].as_u64().map_or_else(unknown, context_count),
            false,
        ));
        rows.push((
            "Cache hit".into(),
            cache["hit_percent"]
                .as_f64()
                .map_or_else(unknown, |p| format!("{p:.0}%")),
            false,
        ));
        let secs: f64 = d["lanes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|l| l["kind"] == "turn")
            .map(|l| l["end"].as_f64().unwrap_or(0.0) - l["start"].as_f64().unwrap_or(0.0))
            .sum();
        rows.push(("Turn time".into(), step_duration(secs), false));
        let request = steps.iter().find(|l| l["kind"] == "model");
        rows.push((
            if request.is_some_and(|l| l["running"] == true) {
                "Current request"
            } else {
                "Last request"
            }
            .into(),
            String::new(),
            true,
        ));
        rows.push((
            request.map_or("No requests yet.".to_owned(), |l| {
                format!(
                    "{} · {}",
                    l["label"].as_str().unwrap_or("request"),
                    l["summary"].as_str().unwrap_or("")
                )
            }),
            String::new(),
            false,
        ));
        rows.push(("Recent steps".into(), String::new(), true));
    } else {
        rows.push((format!("Loading{}", cx.ell()), String::new(), false));
    }
    let fixed = rows.len();
    for (i, row) in rows.iter().take(page).enumerate() {
        draw_context_row(cx, buf, r, start + i as u16, row, SIDEBAR);
    }
    if data.is_some() && steps.is_empty() && fixed < page {
        put(
            buf,
            r.x + 1,
            start + fixed as u16,
            "No steps yet.",
            cx.st(MUTED, SIDEBAR),
            r.width - 2,
        );
    }
    let slots = page.saturating_sub(fixed);
    let max = steps.len().saturating_sub(slots);
    let top = a.ui.right_top.min(max);
    for (i, l) in steps.iter().enumerate().skip(top).take(slots) {
        let y = start + (fixed + i - top) as u16;
        let bg = if a.ui.focus == Focus::Right && a.ui.right_child == i {
            SELECTED
        } else {
            SIDEBAR
        };
        let line = Rect::new(r.x + 1, y, r.width - 2, 1);
        clear(buf, line, cx.st(PRIMARY, bg));
        put(
            buf,
            line.x,
            y,
            &truncate(
                l["summary"].as_str().unwrap_or("step"),
                line.width as usize,
                cx.ell(),
            ),
            cx.st(PRIMARY, bg),
            line.width,
        );
        hits.add(
            line,
            Target::RightStep(l["id"].as_str().unwrap_or_default().to_owned()),
        );
    }
    max
}

fn draw_context_row(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    y: u16,
    (label, value, heading): &ContextRow,
    bg: &str,
) {
    let w = r.width.saturating_sub(2);
    let style = if *heading {
        cx.st(PRIMARY, bg).add_modifier(Modifier::BOLD)
    } else {
        cx.st(SECONDARY, bg)
    };
    let vw = (width(value) as u16).min(w / 2 + 2);
    let lw = w.saturating_sub(if vw == 0 { 0 } else { vw + 1 });
    put(
        buf,
        r.x + 1,
        y,
        &truncate(label, lw as usize, cx.ell()),
        style,
        lw,
    );
    if vw > 0 {
        put(
            buf,
            r.right() - 1 - vw,
            y,
            &truncate_middle(value, vw as usize, cx.ell()),
            cx.st(PRIMARY, bg),
            vw,
        );
    }
}

// ============================================================================
// timeline
// ============================================================================

/// What the page shows when there is no timeline: an optional splash logo, a
/// bold title, muted sentences and key hints.
struct EmptyState {
    /// The splash logo (`paint::LOGO`) above the text: the connecting screen
    /// and the empty workspace.
    logo: bool,
    title: String,
    body: Vec<String>,
    /// `key label` pairs on one row, the key bold.
    hints: Vec<(String, String)>,
}

fn empty_state(cx: &Cx) -> EmptyState {
    let a = cx.app;
    let key = |id: &str, fallback: &str| {
        a.manifest
            .command(id)
            .and_then(|c| c.tui_key())
            .unwrap_or(fallback)
            .to_owned()
    };
    let plain = |title: &str, body: Vec<String>| EmptyState {
        logo: false,
        title: title.to_owned(),
        body,
        hints: Vec::new(),
    };
    match &a.state.connection {
        ConnectionState::Starting => EmptyState {
            logo: true,
            ..plain(
                "Starting Nexus Core",
                vec!["This takes a moment the first time.".into()],
            )
        },
        ConnectionState::Connecting => EmptyState {
            logo: true,
            ..plain("Connecting to Nexus Core", vec![])
        },
        ConnectionState::Reconnecting { .. }
        | ConnectionState::Offline { .. }
        | ConnectionState::AuthFailed { .. }
            if a.state.model.projects.is_empty() =>
        {
            // Nothing was loaded, so "no projects" would be a guess.
            EmptyState {
                logo: true,
                ..plain(
                    "Not connected to Core",
                    vec!["Your projects load when Core is back.".into()],
                )
            }
        }
        _ if a.state.model.projects.is_empty() => EmptyState {
            logo: true,
            hints: vec![
                ("+".into(), "on the rail adds a project".into()),
                (key("palette.open", "ctrl+p"), "commands".into()),
            ],
            ..plain("No projects yet", vec![])
        },
        _ => {
            let project = a
                .current_project()
                .and_then(|p| a.state.model.projects.get(&p));
            if a.viewed().is_some() {
                plain(
                    "No messages yet",
                    vec!["Type below to start the conversation.".into()],
                )
            } else if let Some(p) = project {
                let mut body = vec![format!("Work starts in {}.", p.path)];
                if a.ui.groups.draft_images_lost > 0 {
                    let n = a.ui.groups.draft_images_lost;
                    body.push(format!(
                        "{n} attached image{} not kept across the restart.",
                        if n == 1 { " was" } else { "s were" }
                    ));
                }
                plain(&format!("New session in {}", p.name), body)
            } else {
                plain("New session", vec!["Add a project to start.".into()])
            }
        }
    }
}

/// Tokens the generated system prompt costs before the agent body and the
/// instruction file are added. Only the fallback: Core builds the real starting
/// context (`POST /api/draft/context`, PLAN K4), and these figures show while
/// it has not answered the current draft.
const PROMPT_BASE_TOKENS: u64 = 900;
/// The project's `AGENTS.md` as the preview sees it: size in bytes and its
/// first prose line. Read once per path (the preview redraws every frame);
/// `None` when the file is absent or unreadable (a remote Core's project).
fn instruction_file(path: &str) -> Option<(u64, String)> {
    use std::cell::RefCell;
    use std::collections::HashMap;
    thread_local! {
        static CACHE: RefCell<HashMap<String, Option<(u64, String)>>> =
            RefCell::new(HashMap::new());
    }
    CACHE.with(|cache| {
        cache
            .borrow_mut()
            .entry(path.to_owned())
            .or_insert_with(|| {
                let text = std::fs::read_to_string(path).ok()?;
                let line = text
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("<!--"))
                    .unwrap_or("")
                    .to_owned();
                Some((text.len() as u64, line))
            })
            .clone()
    })
}

/// The instruction file Core loaded for the draft, for its preview modal: the
/// text (read once per path, bounded) or why it is not available.
fn instruction_preview(a: &App) -> String {
    use std::cell::RefCell;
    use std::collections::HashMap;
    thread_local! {
        static CACHE: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
    }
    let info = a.draft_context().map(|d| &d["snapshot"]["instructions"]);
    // Until Core answers the draft, look the way Core does: the project folder,
    // then its parents up to the Git root.
    let local = || {
        let project = a
            .current_project()
            .and_then(|p| a.state.model.projects.get(&p))?;
        let start = std::path::Path::new(&project.path);
        for dir in start.ancestors() {
            let file = dir.join("AGENTS.md");
            if file.is_file() {
                return Some(file.to_string_lossy().into_owned());
            }
            if dir.join(".git").exists() {
                break;
            }
        }
        None
    };
    let path = match info.and_then(|i| i["path"].as_str()) {
        Some(path) => path.to_owned(),
        None => match local() {
            Some(path) => path,
            None => return "No AGENTS.md found in the project folder or its parents up to the Git root.".to_owned(),
        },
    };
    let path = path.as_str();
    if info.is_some_and(|i| i["status"].as_str() != Some("loaded")) {
        return format!(
            "No instructions file was loaded ({}).\nLooked for {path} and its parents up to the Git root.",
            info.and_then(|i| i["status"].as_str()).unwrap_or("missing")
        );
    }
    CACHE.with(|cache| {
        cache
            .borrow_mut()
            .entry(path.to_owned())
            .or_insert_with(|| match std::fs::read_to_string(path) {
                Ok(text) => format!(
                    "{path}\n\n{}",
                    text.lines().take(400).collect::<Vec<_>>().join("\n")
                ),
                Err(e) => format!(
                    "{path}\n\nCore loaded this file, but this client cannot read it ({e})."
                ),
            })
            .clone()
    })
}

/// The sections the next session will start with, estimated on the client.
fn preview_sections(cx: &Cx) -> (Vec<paint::CtxSection>, u64) {
    use paint::{CtxBody, CtxSection};
    let a = cx.app;
    let sep = cx.sep();
    let agent_name = a.current_agent();
    let agent = a
        .state
        .agents
        .iter()
        .find(|ag| ag["name"].as_str() == Some(agent_name.as_str()));
    // Only what the model receives: the agent's prompt body is the system
    // prompt. The description is for the pickers and is never sent.
    let prompt = agent
        .and_then(|ag| ag["prompt"].as_str())
        .unwrap_or("")
        .to_owned();
    let project = a
        .current_project()
        .and_then(|p| a.state.model.projects.get(&p));
    let core = a.draft_context();
    // Core says which file it loaded (the nearest AGENTS.md up to the Git root);
    // the client's own read of the project folder is only the fallback.
    let loaded_by_core = core.map(|d| &d["snapshot"]["instructions"]);
    let file_path = loaded_by_core
        .and_then(|i| i["path"].as_str().map(str::to_owned))
        .or_else(|| project.map(|p| format!("{}/AGENTS.md", p.path.trim_end_matches('/'))));
    let file = match loaded_by_core {
        Some(i) => (i["status"].as_str() == Some("loaded"))
            .then(|| (i["bytes"].as_u64().unwrap_or(0), String::new())),
        None => file_path.as_deref().and_then(instruction_file),
    };
    let file_tokens = file.as_ref().map_or(0, |(bytes, _)| bytes.div_ceil(4));
    let part = |name: &str| core.and_then(|d| d["parts"][name].as_u64());
    let file_tokens = part("instruction_file").unwrap_or(file_tokens);
    let prompt_tokens = part("instructions")
        .unwrap_or(PROMPT_BASE_TOKENS + (prompt.chars().count() as u64).div_ceil(4) + file_tokens);
    let tool_tokens = part("tools");
    let mut sections = vec![CtxSection {
        title: "System prompt".into(),
        tokens: Some(prompt_tokens),
        meta: agent_name.clone(),
        body: CtxBody::None,
    }];
    sections.push(match (&file, &file_path) {
        (Some((_bytes, _line)), Some(path)) => CtxSection {
            title: "AGENTS.md".into(),
            tokens: Some(file_tokens),
            meta: format!("in the system prompt{sep}{}", short_home(path)),
            body: CtxBody::None,
        },
        _ => CtxSection {
            title: "AGENTS.md".into(),
            tokens: None,
            meta: "unavailable or not read".into(),
            body: CtxBody::None,
        },
    });
    sections.push(CtxSection {
        title: "Tools".into(),
        tokens: tool_tokens,
        meta: String::new(),
        body: CtxBody::Inventory(a.context_items_for("Tools")),
    });
    for title in ["Skills", "MCP"] {
        sections.push(CtxSection {
            title: title.into(),
            tokens: part(if title == "Skills" { "skills" } else { "mcp" }),
            meta: a.context_inventory_meta(title),
            body: CtxBody::Inventory(a.context_items_for(title)),
        });
    }
    // The instruction file is part of the system prompt: the total counts the
    // prompt and the tool schemas, as the timeline does after the first turn.
    let total = core
        .and_then(|d| d["used"].as_u64())
        .unwrap_or(prompt_tokens + tool_tokens.unwrap_or(0));
    (sections, total)
}

/// The starting-context rows for the session that does not exist yet, memoized.
///
/// The rows are a pure function of the preview state (Core's draft plan, the
/// catalog, the agent file, the project inventories and the local switches) and
/// the layout; [`App::preview_key`] names exactly those inputs. Assembling them
/// re-cloned all of that on every frame, and this screen redraws on every
/// keystroke and animation tick.
fn preview_rows(
    cx: &Cx,
    layout: &paint::CtxLayout,
    window: Option<u64>,
) -> std::rc::Rc<Vec<paint::CtxRow>> {
    let a = cx.app;
    let key = a.preview_key(layout.width, layout.sep, layout.ell, layout.ascii, window);
    if let Some((cached, rows)) = a.preview_cache.borrow().as_ref() {
        if *cached == key {
            return std::rc::Rc::clone(rows);
        }
    }
    let (sections, total) = preview_sections(cx);
    let mut rows = paint::context_rows(&sections, total, layout);
    if a.context_fixed() {
        // Sent: the fixed header's line, as the started session shows it (plan 48).
        if a.ui.draft.worktree && a.draft_worktree_offer().is_some() {
            rows.push(Vec::new());
            rows.push(vec![(
                "\u{2325} new worktree requested".to_owned(),
                paint::CtxRole::Meta,
            )]);
        }
    } else if a.draft_worktree_offer().is_some() {
        let total = rows.pop().expect("context has a total row");
        rows.extend(paint::worktree_rows(
            a.context_items().len(),
            a.ui.draft.worktree,
            a.draft_context()
                .and_then(|d| d["parts"]["worktree"].as_u64()),
            layout,
        ));
        rows.push(Vec::new());
        rows.push(total);
    }
    let rows = std::rc::Rc::new(rows);
    *a.preview_cache.borrow_mut() = Some((key, std::rc::Rc::clone(&rows)));
    a.preview_builds.set(a.preview_builds.get() + 1);
    rows
}

fn draw_new_session_context(cx: &Cx, buf: &mut Buffer, r: Rect, hits: &mut HitMap) -> usize {
    let a = cx.app;
    if r.height < 4 || r.width < 24 {
        return 0;
    }
    let sep = cx.sep();
    // A draft is the panel box; from the first send the header is fixed and sits on the
    // timeline's background with nothing to switch (plan 48). Padding stays, so nothing jumps.
    let fixed = a.context_fixed();
    let surface = if fixed { CANVAS } else { PANEL };
    let boxed = r;
    let r = Rect::new(
        r.x + 2,
        r.y + 1,
        r.width.saturating_sub(2),
        r.height.saturating_sub(2),
    );
    let end = r.right();

    let window = a
        .draft_context()
        .and_then(|d| d["window"].as_u64())
        .or_else(|| {
            a.state
                .models
                .iter()
                .find(|m| m["ref"].as_str() == Some(a.effective_model(None).as_str()))
                .and_then(|m| m["context"].as_u64())
        });
    let layout = paint::CtxLayout {
        width: (r.width as usize).min(98),
        sep: &sep,
        ell: cx.ell(),
        ascii: cx.t.opts.ascii,
        estimated: true,
        preview: true,
        window,
        columns: true,
    };
    let mut tip: Option<(u16, u16)> = None;
    let agent_prompt = a
        .state
        .agents
        .iter()
        .find(|ag| ag["name"].as_str() == Some(a.current_agent().as_str()))
        .and_then(|ag| ag["prompt"].as_str())
        .unwrap_or("Agent prompt unavailable.");
    let rows = preview_rows(cx, &layout, window);
    let total_rows = rows.len();
    let box_rows = (total_rows + 2).min(boxed.height as usize) as u16;
    clear(
        buf,
        Rect::new(boxed.x, boxed.y, boxed.width, box_rows),
        cx.st(MUTED, surface),
    );
    let top =
        a.ui.scroll
            .top
            .min(total_rows.saturating_sub(r.height as usize));
    for (visible_row, row) in rows.iter().skip(top).take(r.height as usize).enumerate() {
        let y = r.y + visible_row as u16;
        let mut x = r.x;
        let mut hovered_header = false;
        if let Some((title, _)) = row.iter().find(|(_, role)| *role == paint::CtxRole::Title) {
            let content_width: usize = row.iter().map(|(text, _)| width(text)).sum();
            let start = r.x.saturating_sub(1);
            // The hover also covers the chevron that appears after the heading.
            let header = Rect::new(
                start,
                y,
                (content_width as u16 + 4).min(end.saturating_sub(start)),
                1,
            );
            hovered_header = cx.hovered(header);
            if hovered_header {
                clear(buf, header, cx.st(PRIMARY, RAISED));
            }
            let title = title.trim().to_owned();
            let detail = match title.as_str() {
                "System prompt" => format!("Agent prompt preview; the complete system prompt is frozen when the session starts.\n\n{agent_prompt}"),
                "Skills" | "MCP" | "Tools" => a
                    .context_items_for(&title)
                    .iter()
                    .map(|item| format!("[{}] {}", if item.on { "x" } else { " " }, item.label))
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => instruction_preview(a),
            };
            hits.add(
                header,
                Target::ContextPreview {
                    title,
                    text: detail,
                },
            );
        }
        // Each switch is a cell: its `●` marker and name. Only the hovered or
        // selected cell is lifted, not the row.
        let mut cells: Vec<(usize, Rect)> = Vec::new();
        let mut cx_x = r.x;
        let mut marker_x = r.x;
        for (text, role) in row {
            match role {
                paint::CtxRole::ToggleOn(i)
                | paint::CtxRole::ToggleOff(i)
                | paint::CtxRole::ToggleLocked(i) => cells.push((
                    *i,
                    Rect::new(
                        marker_x,
                        y,
                        ((cx_x - marker_x) as usize + width(text) + 2) as u16,
                        1,
                    ),
                )),
                _ => marker_x = cx_x,
            }
            cx_x += width(text) as u16;
        }
        let lifted = |index: usize, rect: Rect| {
            (a.ui.focus == Focus::Timeline && a.ui.context_cursor == index) || cx.hovered(rect)
        };
        for (_, rect) in cells.iter().filter(|(i, rect)| lifted(*i, *rect)) {
            clear(buf, *rect, cx.st(PRIMARY, RAISED));
        }
        let lifted_index = |index: Option<usize>| {
            index.is_some_and(|i| cells.iter().any(|(c, rect)| *c == i && lifted(i, *rect)))
        };
        for (text, role) in row {
            let own = match role {
                paint::CtxRole::ToggleOn(i)
                | paint::CtxRole::ToggleOff(i)
                | paint::CtxRole::ToggleLocked(i) => Some(*i),
                _ => None,
            };
            let on_cell = if own.is_some() {
                lifted_index(own)
            } else {
                // The marker before a switch belongs to its cell.
                cells
                    .iter()
                    .any(|(i, rect)| x >= rect.x && x < rect.right() && lifted(*i, *rect))
            };
            let bg = if on_cell { RAISED } else { surface };
            let mut style = match role {
                paint::CtxRole::Mark
                | paint::CtxRole::Meta
                | paint::CtxRole::Preview
                | paint::CtxRole::Detail => cx.st(MUTED, surface),
                paint::CtxRole::Title | paint::CtxRole::TotalLabel => cx.st(SECONDARY, surface),
                paint::CtxRole::Tokens => cx.st(SECONDARY, surface),
                paint::CtxRole::ToggleOn(_) => cx.st(SECONDARY, bg),
                paint::CtxRole::ToggleOff(_) => {
                    cx.st(MUTED, bg).add_modifier(Modifier::CROSSED_OUT)
                }
                paint::CtxRole::ToggleLocked(_) => cx.st(MUTED, bg),
                paint::CtxRole::TotalFigure => cx.st(SECONDARY, surface),
            };
            if text == "Worktree" && own.is_some() {
                style = cx.st(SECONDARY, bg);
            }
            if hovered_header || on_cell {
                style = style.patch(cx.t.bg(RAISED));
            }
            let start = x;
            x = put(buf, x, y, text, style, end.saturating_sub(x));
            let counts = matches!(role, paint::CtxRole::Tokens | paint::CtxRole::TotalFigure)
                && text.contains('~');
            if counts && cx.hovered(Rect::new(start, y, x - start, 1)) {
                tip = Some((start, y));
            }
        }
        if hovered_header {
            let chevron = if cx.t.opts.ascii { ">" } else { "\u{203a}" };
            put(
                buf,
                x,
                y,
                &format!(" {chevron}"),
                cx.st(PRIMARY, RAISED),
                end.saturating_sub(x),
            );
        }
        let mut detail_x = r.x;
        for (text, role) in row {
            if *role == paint::CtxRole::Detail {
                let rect = Rect::new(detail_x, y, (width(text) + 1) as u16, 1);
                if cx.hovered(rect) {
                    clear(buf, rect, cx.st(PRIMARY, RAISED));
                    put(
                        buf,
                        rect.x,
                        rect.y,
                        text,
                        cx.st(PRIMARY, RAISED),
                        rect.width,
                    );
                }
                let notice = a
                    .draft_worktree_offer()
                    .and_then(|offer| offer["notice"].as_str())
                    .unwrap_or_default();
                hits.add(
                    rect,
                    Target::ContextPreview {
                        title: "Worktree".to_owned(),
                        text: format!(
                            "Turning this on asks the agent to start in a new worktree. Nexus adds this notice to the context before your first message:\n\n{notice}"
                        ),
                    },
                );
            }
            detail_x += width(text) as u16;
        }
        for (index, rect) in &cells {
            if !fixed {
                hits.add(*rect, Target::ContextToggle(*index));
            }
        }
    }
    // Hovering an estimated count says so.
    if let Some((tx, ty)) = tip {
        let label = " estimated: characters ÷ 4 of Core's starting context ";
        let w = (width(label) as u16).min(r.width);
        let tr = Rect::new(tx.min(end.saturating_sub(w)), ty + 1, w, 1);
        if tr.bottom() <= buf.area.bottom() {
            clear(buf, tr, cx.st(SECONDARY, RAISED));
            put(buf, tr.x, tr.y, label, cx.st(SECONDARY, RAISED), tr.width);
        }
    }
    total_rows
}

/// The height a running timeline keeps: its peak, but never more blank room below the content than half the
/// viewport. Without the cap a thought or tool group that collapses by a screenful leaves the viewport blank.
fn peak_with_room(peak: usize, total: usize, viewport: usize) -> usize {
    peak.max(total).min(total + viewport / 2)
}

fn draw_timeline(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    hits: &mut HitMap,
    timeline: &crate::timeline::Timeline,
) -> (usize, usize, Option<usize>, bool) {
    if r.height == 0 || r.width < 4 {
        return (0, 0, None, false);
    }
    let a = cx.app;
    hits.add(r, Target::Timeline);
    let inner = Rect::new(r.x + 1, r.y, r.width - 2, r.height);
    let lines = &timeline.lines;
    if a.pending_first_prompt().is_none()
        && a.viewed_id()
            .and_then(|id| a.ui.pending_messages.get(id))
            .is_none_or(Vec::is_empty)
        && a.viewed().is_some()
        && a.state
            .model
            .selected
            .as_ref()
            .is_some_and(|v| !v.loaded && v.messages.is_empty() && v.starting.is_none())
    {
        let label = "Loading session…";
        let x = inner.x + inner.width.saturating_sub(width(label) as u16) / 2;
        put(
            buf,
            x,
            inner.y + inner.height / 2,
            label,
            cx.st(SECONDARY, CANVAS),
            inner.right().saturating_sub(x),
        );
        return (0, 0, None, false);
    }
    if a.pending_first_prompt().is_some()
        || a.viewed().is_none()
        || (lines.is_empty() && a.messages().is_empty())
    {
        let empty = empty_state(cx);
        let busy = matches!(
            a.state.connection,
            ConnectionState::Starting | ConnectionState::Connecting
        );
        let head = if busy {
            format!("{} {}", cx.t.spinner(a.frame), empty.title)
        } else {
            empty.title.clone()
        };
        // An empty session whose starting context has not loaded shows the same preview.
        let preview = !busy && !a.state.model.projects.is_empty();
        if preview {
            let pending = a.pending_first_prompt();
            let mut sent = Vec::new();
            if let Some(p) = pending {
                sent.extend(p.images.iter().map(|name| format!("[{name}]")));
                sent.extend(text::wrap(&p.text, inner.width.saturating_sub(3) as usize));
                sent.push("sending…".to_owned());
            }
            let reserved = if sent.is_empty() {
                0
            } else {
                (sent.len() + 2).min(inner.height.saturating_sub(4) as usize) as u16
            };
            let show_heading = pending.is_none() && a.viewed().is_none();
            if show_heading {
                // The heading frames the starting context like Rune's new-session view.
                let head_style = cx.st(PRIMARY, CANVAS).add_modifier(Modifier::BOLD);
                put(
                    buf,
                    inner.x + 2,
                    inner.y + 1,
                    &truncate(&head, inner.width.saturating_sub(4) as usize, cx.ell()),
                    head_style,
                    inner.width.saturating_sub(4),
                );
                if let Some(hint) = empty.body.first() {
                    put(
                        buf,
                        inner.x + 2,
                        inner.y + 2,
                        &truncate(hint, inner.width.saturating_sub(4) as usize, cx.ell()),
                        cx.st(MUTED, CANVAS),
                        inner.width.saturating_sub(4),
                    );
                }
            }
            let top = if show_heading { 4 } else { 1 };
            // D10: the context is the view's content; no centred text.
            let total = draw_new_session_context(
                cx,
                buf,
                Rect::new(
                    inner.x,
                    inner.y + top,
                    inner.width,
                    inner.height.saturating_sub(top + reserved),
                ),
                hits,
            );
            if !sent.is_empty() {
                let y = (inner.y + total as u16 + 4).min(inner.bottom().saturating_sub(reserved));
                let bg = cx.t.role_style("user_text");
                for row in y..y + reserved {
                    clear(buf, Rect::new(inner.x, row, inner.width, 1), bg);
                    put(
                        buf,
                        inner.x,
                        row,
                        cx.t.structure("rail"),
                        cx.st(MUTED, PANEL),
                        1,
                    );
                }
                for (i, line) in sent
                    .iter()
                    .take(reserved.saturating_sub(2) as usize)
                    .enumerate()
                {
                    put(
                        buf,
                        inner.x + 3,
                        y + 1 + i as u16,
                        line,
                        cx.st(MUTED, PANEL),
                        inner.width.saturating_sub(3),
                    );
                }
            }
            if a.ui.focus == Focus::Timeline {
                put(
                    buf,
                    r.x,
                    r.y,
                    cx.t.structure("focus_bar"),
                    cx.st("interactive.focus", CANVAS)
                        .add_modifier(Modifier::BOLD),
                    1,
                );
            }
            return (total, r.height.saturating_sub(1) as usize, None, false);
        }
        let wrap_w = (inner.width as usize).saturating_sub(4).max(10);
        let body: Vec<String> = empty
            .body
            .iter()
            .flat_map(|l| text::wrap(l, wrap_w))
            .collect();
        // logo, a blank row, the title, a blank row, then the sentences and hints
        let text_rows = 2 + body.len() as u16 + if empty.hints.is_empty() { 0 } else { 2 };
        let logo_rows = paint::LOGO.len() as u16 + 1;
        let logo = empty.logo && r.height >= logo_rows + text_rows;
        let total = text_rows + if logo { logo_rows } else { 0 };
        let mut y = r.y + r.height.saturating_sub(total) / if logo { 2 } else { 3 };
        if logo {
            // The normal text colour (white on dark); bold is what carries it in monochrome.
            let mut style = cx.st(PRIMARY, CANVAS);
            if cx.t.opts.tier == crate::theme::Tier::Mono {
                style = style.add_modifier(Modifier::BOLD);
            }
            let x0 = inner.x + paint::logo_x(inner.width as usize) as u16;
            for row in paint::LOGO {
                put(buf, x0, y, row, style, inner.right().saturating_sub(x0));
                y += 1;
            }
            y += 1;
        }
        let x0 = |s: &str| inner.x + (inner.width as usize).saturating_sub(width(s)) as u16 / 2;
        put(
            buf,
            x0(&head),
            y,
            &truncate(&head, inner.width as usize, cx.ell()),
            cx.st(PRIMARY, CANVAS).add_modifier(Modifier::BOLD),
            inner.width,
        );
        y += 2;
        for l in &body {
            let l = truncate(l, inner.width as usize, cx.ell());
            put(buf, x0(&l), y, &l, cx.st(MUTED, CANVAS), inner.width);
            y += 1;
        }
        if !empty.hints.is_empty() {
            let sep = cx.sep();
            let total: usize = empty
                .hints
                .iter()
                .map(|(k, l)| width(k) + 1 + width(l))
                .sum::<usize>()
                + width(&sep) * (empty.hints.len() - 1);
            let mut x = inner.x + (inner.width as usize).saturating_sub(total) as u16 / 2;
            for (i, (k, l)) in empty.hints.iter().enumerate() {
                if i > 0 {
                    x = put(buf, x, y, &sep, cx.st(MUTED, CANVAS), inner.right() - x);
                }
                x = put(
                    buf,
                    x,
                    y,
                    k,
                    cx.st(PRIMARY, CANVAS).add_modifier(Modifier::BOLD),
                    inner.right().saturating_sub(x),
                );
                x = put(
                    buf,
                    x,
                    y,
                    &format!(" {l}"),
                    cx.st(MUTED, CANVAS),
                    inner.right().saturating_sub(x),
                );
            }
        }
        if a.ui.focus == Focus::Timeline {
            put(
                buf,
                r.x,
                r.y,
                cx.t.structure("focus_bar"),
                cx.st("interactive.focus", CANVAS)
                    .add_modifier(Modifier::BOLD),
                1,
            );
        }
        return (0, r.height as usize, None, false);
    }
    let h = r.height as usize;
    let mut total = lines.len();
    {
        let id = a.viewed_id();
        let sid = id.map_or(0, |id| {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            id.hash(&mut hasher);
            hasher.finish()
        });
        let running = a.ui.scroll.follow && id.is_some_and(|id| a.is_busy(id));
        let (peak_sid, peak) = a.ui.timeline_peak.get();
        let peak = if running && peak_sid == sid {
            peak_with_room(peak, total, h)
        } else {
            total
        };
        a.ui.timeline_peak
            .set((sid, if running { peak } else { 0 }));
        total = peak;
    }
    // A sent message stays near the top, with one row of the gap above it
    // visible: trailing blank rows make "follow the bottom" equal exactly that
    // anchor while the reply is shorter than the viewport. As the reply grows
    // the spacer shrinks to nothing and the normal tail follows.
    let anchor_row = a.prompt_anchor_row(timeline);
    let anchored = anchor_row.is_some();
    let anchor = anchor_row.map(|start| start.saturating_sub(crate::app::ANCHOR_GAP));
    let mut released = false;
    if let Some(anchor) = anchor {
        let spacer = h.saturating_sub(total.saturating_sub(anchor));
        if spacer == 0 {
            released = true;
        } else {
            total += spacer;
        }
    }
    let max_top = total.saturating_sub(h);
    let mut top = if a.ui.scroll.follow {
        max_top
    } else {
        a.ui.scroll.top.min(max_top)
    };
    // Ease from the old top to the anchor over a few 125 ms ticks.
    let mut easing = false;
    if anchored && a.ui.scroll.follow {
        if let Some(anim) =
            a.ui.anchor_scroll
                .as_ref()
                .filter(|anim| Some(anim.session.as_str()) == a.viewed_id())
        {
            let elapsed = a
                .clock
                .saturating_duration_since(anim.started)
                .as_secs_f64();
            let progress = (elapsed / crate::app::ANCHOR_SCROLL.as_secs_f64()).min(1.0);
            if progress < 1.0 && anim.from != max_top {
                let eased = progress * progress * (3.0 - 2.0 * progress);
                top = (anim.from as f64 + (max_top as f64 - anim.from as f64) * eased)
                    .round()
                    .clamp(0.0, max_top as f64) as usize;
                easing = true;
            }
        }
    }
    let mut paste_hits: Vec<(Rect, Target)> = Vec::new();
    for (i, line) in lines.iter().skip(top).take(h).enumerate() {
        draw_tline(cx, buf, r, inner, r.y + i as u16, line);
        if let Some(paste) = &line.paste {
            let content_width: usize = line.spans.iter().map(|span| width(&span.content)).sum();
            let x = inner.x + line.indent.min(inner.width);
            let rect = Rect::new(
                x,
                r.y + i as u16,
                (content_width as u16).min(inner.right().saturating_sub(x)),
                1,
            );
            paste_hits.push((rect, Target::TimelinePaste(std::rc::Rc::clone(paste))));
        }
        for (start, end, chip) in &line.chips {
            let x = inner
                .x
                .saturating_add(line.indent)
                .saturating_add(*start as u16)
                .min(inner.right());
            let right = inner
                .x
                .saturating_add(line.indent)
                .saturating_add(*end as u16)
                .min(inner.right());
            paste_hits.push((
                Rect::new(x, r.y + i as u16, right.saturating_sub(x), 1),
                Target::TimelinePaste(std::rc::Rc::clone(chip)),
            ));
        }
        for &(index, start, _, end) in &line.context_items {
            let start = inner.x.saturating_add(start as u16).min(inner.right());
            let end = inner.x.saturating_add((end + 2) as u16).min(inner.right());
            let cell = Rect::new(start, r.y + i as u16, end.saturating_sub(start), 1);
            if (a.ui.focus == Focus::Timeline && index == a.ui.context_cursor) || cx.hovered(cell) {
                if let Some(bg) = cx.t.color(RAISED) {
                    for x in cell.x..cell.right() {
                        buf[(x, cell.y)].set_bg(bg);
                    }
                }
            }
        }
        let is_header = line.context_section.is_some()
            || timeline
                .blocks
                .iter()
                .any(|b| b.kind == crate::timeline::BlockKind::Context && b.start == top + i);
        let content_width: usize = line.spans.iter().map(|span| width(&span.content)).sum();
        let chevron = line.context_section.is_some();
        let start = inner.x + 1;
        let header = Rect::new(
            start,
            r.y + i as u16,
            (content_width.saturating_sub(2) as u16 + 2 + if chevron { 2 } else { 0 })
                .min(inner.right().saturating_sub(start)),
            1,
        );
        if is_header && cx.hovered(header) {
            if let Some(bg) = cx.t.color(RAISED) {
                for x in header.x..header.right() {
                    buf[(x, header.y)].set_bg(bg);
                }
            }
            if chevron {
                let chevron = if cx.t.opts.ascii { ">" } else { "\u{203a}" };
                put(
                    buf,
                    inner.x.saturating_add(content_width as u16),
                    r.y + i as u16,
                    &format!(" {chevron}"),
                    cx.st(PRIMARY, RAISED),
                    inner
                        .right()
                        .saturating_sub(inner.x.saturating_add(content_width as u16)),
                );
            }
        }
    }
    // Image previews draw over the blank band rows reserved by the builder.
    // Their clicks are registered after the block targets so a preview wins.
    let mut preview_hits: Vec<(Rect, Target)> = Vec::new();
    if !timeline.previews.is_empty() {
        let mut viewer = cx.app.image_viewer.borrow_mut();
        for preview in &timeline.previews {
            if preview.start >= top + h || preview.start + preview.rows <= top {
                continue;
            }
            let x = inner.x.saturating_add(3 + preview.column as u16);
            let width = (preview.width as u16).min(inner.right().saturating_sub(x));
            if width == 0 {
                continue;
            }
            // The image is laid out over every row the builder reserved, then
            // only the rows inside the viewport are copied: a diagram cut by
            // the top edge shows its lower part, never shifted or rescaled.
            let virtual_top = r.y as i64 + preview.start as i64 - top as i64;
            let y0 = virtual_top.max(r.y as i64) as u16;
            let y1 = (virtual_top + preview.rows as i64).min(r.bottom() as i64) as u16;
            if y1 <= y0 {
                continue;
            }
            let data_url = viewer.preview_url(preview, &cx.app.state.artifacts);
            if let Some(state) = viewer.protocol_for_clip(
                &preview.key,
                data_url,
                y0 as i64 != virtual_top || y1 as i64 != virtual_top + preview.rows as i64,
            ) {
                draw_image_clipped(
                    buf,
                    state,
                    Rect::new(x, 0, width, preview.rows as u16),
                    virtual_top,
                    Rect::new(x, y0, width, y1 - y0),
                );
            }
            preview_hits.push((
                Rect::new(x, y0, width, y1 - y0),
                Target::ImagePreview {
                    name: preview.name.clone(),
                    data_url: data_url.to_owned(),
                },
            ));
        }
    }
    // The rail's dot column is the last cell of `inner`; keep the exclusive band
    // controls clear of it when the rail is drawn.
    let rail_column = a.ui.turn_rail
        && r.height >= 3
        && timeline
            .blocks
            .iter()
            .filter(|b| b.kind == crate::timeline::BlockKind::Turn)
            .count()
            >= 2;
    let band_right = if rail_column {
        inner.right().saturating_sub(1)
    } else {
        inner.right()
    };
    // Every visible block is clickable; a click selects it and (except for a
    // user band's body) toggles it.
    for (bi, b) in timeline.blocks.iter().enumerate() {
        if b.end <= top || b.start >= top + h || b.key.starts_with("chip:") {
            continue;
        }
        let y0 = r.y + (b.start.saturating_sub(top)) as u16;
        let y1 = r.y + (b.end.min(top + h).saturating_sub(top)) as u16;
        let rect = Rect::new(inner.x, y0, inner.width, y1 - y0);
        if b.kind == crate::timeline::BlockKind::Context {
            if b.start >= top && b.start < top + h {
                hits.add(
                    Rect::new(inner.x, y0, inner.width.min(2), 1),
                    Target::Block(bi),
                );
            }
        } else {
            hits.add(rect, Target::Block(bi));
        }
        // The left edge of a user band is its fold control; hovering it lifts
        // the strip and brightens the rail.
        if b.kind == crate::timeline::BlockKind::Turn {
            let indent = lines.get(b.start).map_or(0, |l| l.indent).min(inner.width);
            let toggle = Rect::new(inner.x + indent, y0, 3.min(inner.width - indent), y1 - y0);
            if cx.hovered(toggle) {
                if let Some(bg) = cx.t.color("interactive.hover") {
                    for y in toggle.y..toggle.bottom() {
                        for x in toggle.x..toggle.right() {
                            buf[(x, y)].set_bg(bg);
                        }
                    }
                }
                let rail = cx.t.structure("rail");
                let style = cx
                    .st("interactive.focus", "interactive.hover")
                    .add_modifier(Modifier::BOLD);
                for y in toggle.y..toggle.bottom() {
                    put(buf, toggle.x, y, rail, style, 1);
                }
            }
            hits.add(toggle, Target::BandToggle(bi));
        }
        if b.kind == crate::timeline::BlockKind::Code && b.end > 0 {
            let row = b.end - 1;
            if row >= top && row < top + h {
                let text: String = lines[row]
                    .spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect();
                if text.contains("◇ mermaid · copy source") {
                    hits.add(
                        Rect::new(inner.x, r.y + (row - top) as u16, inner.width, 1),
                        Target::CopyBlock(bi),
                    );
                }
            }
        }
        // A fence's `copy` sits at the right end of its header row, on focus or hover, when the row has room.
        if matches!(
            b.kind,
            crate::timeline::BlockKind::Code | crate::timeline::BlockKind::Table
        ) && b.start >= top
            && inner.width >= 8
            && (cx.hovered(rect)
                || a.copy_control_confirmed(crate::app::CopyControl::Block(bi))
                || (a.ui.focus == Focus::Timeline && a.ui.timeline_sel == Some(bi)))
        {
            let row = &lines[b.start];
            let used = row
                .spans
                .iter()
                .map(|span| crate::text::width(span.content.as_ref()))
                .sum::<usize>()
                + row.indent as usize;
            // A narrow table's own `copy` row above it is blank: the action
            // goes at its right end, as above a wide table in NSH.
            let blank = row.spans.iter().all(|span| span.content.trim().is_empty());
            let x = if b.kind == crate::timeline::BlockKind::Table && (used == 0 || blank) {
                inner.right() - 6
            } else if b.kind == crate::timeline::BlockKind::Table {
                inner
                    .x
                    .saturating_add(used.saturating_add(1) as u16)
                    .min(inner.right() - 6)
            } else {
                inner.right() - 6
            };
            let button = Rect::new(x, y0, 5, 1);
            let empty = (button.x..button.right()).all(|x| buf[(x, y0)].symbol() == " ");
            if empty {
                let label = copy_label(a, crate::app::CopyControl::Block(bi), "copy");
                put(
                    buf,
                    button.x,
                    button.y,
                    &label,
                    cx.st(MUTED, PANEL),
                    button.width,
                );
                hits.add(button, Target::CopyBlock(bi));
            }
        }
        if b.kind == crate::timeline::BlockKind::Footer
            && b.start >= top
            && inner.width >= 8
            && (cx.hovered(rect)
                || a.copy_control_confirmed(crate::app::CopyControl::Turn(bi, false))
                || a.copy_control_confirmed(crate::app::CopyControl::Turn(bi, true))
                || (a.ui.focus == Focus::Timeline && a.ui.timeline_sel == Some(bi)))
        {
            let y = r.y + (b.start - top) as u16;
            let first = Rect::new(inner.x + 1, y, 4, 1);
            let second = if inner.width >= 15 {
                Rect::new(inner.x + 7, y, 8, 1)
            } else if b.start + 1 < top + h {
                Rect::new(inner.x, y + 1, 8, 1)
            } else {
                continue;
            };
            if (first.x..first.right()).all(|x| buf[(x, y)].symbol() == " ")
                && (second.x..second.right()).all(|x| buf[(x, second.y)].symbol() == " ")
            {
                let first_label = copy_label(a, crate::app::CopyControl::Turn(bi, false), "copy");
                put(
                    buf,
                    first.x,
                    y,
                    &first_label,
                    cx.st(MUTED, CANVAS),
                    first.width,
                );
                let all_label = copy_label(a, crate::app::CopyControl::Turn(bi, true), "copy all");
                put(
                    buf,
                    second.x,
                    second.y,
                    &all_label,
                    cx.st(MUTED, CANVAS),
                    second.width,
                );
                hits.add(first, Target::CopyTurn(bi, false));
                hits.add(second, Target::CopyTurn(bi, true));
            }
        }
        // An open user band shows `copy` at the top-right of its top padding
        // row while hovered or focused; the text row below keeps `#n · time`.
        let focused = a.ui.focus == Focus::Timeline && a.ui.timeline_sel == Some(bi);
        if b.kind == crate::timeline::BlockKind::Turn
            && b.end - b.start >= 3
            && (cx.hovered(rect)
                || focused
                || a.copy_control_confirmed(crate::app::CopyControl::Block(bi)))
            && inner.width >= 8
        {
            let row = b.start;
            if row >= top && row < top + h {
                let y = r.y + (row - top) as u16;
                let label = copy_label(a, crate::app::CopyControl::Block(bi), "copy");
                let button = Rect::new(band_right.saturating_sub(4).max(inner.x), y, 4, 1);
                put(
                    buf,
                    button.x,
                    button.y,
                    &label,
                    cx.st(MUTED, PANEL),
                    button.width,
                );
                hits.add(button, Target::CopyBlock(bi));
                if inner.width >= 14 {
                    let fork = Rect::new(band_right.saturating_sub(9).max(inner.x), y, 4, 1);
                    put(
                        buf,
                        fork.x,
                        fork.y,
                        "fork",
                        cx.st(MUTED, RAISED),
                        fork.width,
                    );
                    hits.add(fork, Target::ForkBlock(bi));
                }
            }
        }
    }
    for (rect, target) in preview_hits {
        hits.add(rect, target);
    }
    for (rect, target) in paste_hits {
        hits.add(rect, target);
    }
    for (n, line) in lines.iter().enumerate().take(top + h).skip(top) {
        for (start, end, target) in &line.links {
            let x = inner
                .x
                .saturating_add(line.indent)
                .saturating_add(*start as u16)
                .min(inner.right());
            let right = inner
                .x
                .saturating_add(line.indent)
                .saturating_add(*end as u16)
                .min(inner.right());
            hits.add(
                Rect::new(x, r.y + (n - top) as u16, right.saturating_sub(x), 1),
                Target::MarkdownLink(target.clone()),
            );
        }
    }
    // Section headings open the exact frozen snapshot.
    for b in timeline
        .blocks
        .iter()
        .filter(|b| b.kind == crate::timeline::BlockKind::Context)
    {
        for (n, line) in lines
            .iter()
            .enumerate()
            .take(b.end.min(top + h))
            .skip(b.start.max(top))
        {
            if let Some(title) = &line.context_section {
                hits.add(
                    Rect::new(
                        inner.x + 1,
                        r.y + (n - top) as u16,
                        ((line
                            .spans
                            .iter()
                            .map(|span| width(&span.content))
                            .sum::<usize>()) as u16)
                            .min(inner.width.saturating_sub(1)),
                        1,
                    ),
                    Target::ContextSection(title.clone()),
                );
            }
        }
    }
    a.sticky_rows.set(0);
    draw_sticky(cx, buf, r, inner, hits, timeline, top);
    // The focus location: the selected block's first row, else the top.
    let bar_y = if a.ui.focus == Focus::Timeline {
        a.ui.timeline_sel
            .and_then(|i| timeline.blocks.get(i))
            .filter(|b| b.end > top && b.start < top + h)
            .map_or(r.y, |b| r.y + (b.start.saturating_sub(top)) as u16)
    } else {
        r.y
    };
    if a.ui.focus == Focus::Timeline {
        put(
            buf,
            r.x,
            bar_y,
            cx.t.structure("focus_bar"),
            cx.st("interactive.focus", CANVAS)
                .add_modifier(Modifier::BOLD),
            1,
        );
    }
    draw_turn_rail(cx, buf, r, hits, timeline, top, total, h);
    draw_scroll_bar(cx, buf, r, hits, top, total, h);
    // Blocks wholly below the viewport count for the jump pill, which is
    // drawn on the composer's live row, never over the timeline.
    let behind = (!easing && top < max_top).then(|| {
        timeline
            .blocks
            .iter()
            .filter(|b| b.start >= top + h)
            .count()
    });
    (total, h, behind, released)
}

/// The hover-only scroll bar: a thin line in the right gutter with a heavier
/// thumb, drawn only while the mouse is over that column or while dragging.
/// It never takes a column from the content or a click from the page.
fn draw_scroll_bar(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    hits: &mut HitMap,
    top: usize,
    total: usize,
    h: usize,
) {
    let a = cx.app;
    if !a.ui.scrollbar || total <= h || r.width == 0 || r.height == 0 {
        return;
    }
    let x = r.right() - 1;
    let gutter = Rect::new(x, r.y, 1, r.height);
    if !(cx.hovered(gutter) || a.ui.turn_rail_scrub) {
        return;
    }
    hits.add(gutter, Target::TurnRail(None));
    let track = h as u32;
    let thumb = (track * track).div_ceil(total as u32).max(1).min(track) as u16;
    let max_top = (total - h).max(1) as u32;
    let travel = track.saturating_sub(thumb as u32);
    let offset = ((top as u32) * travel / max_top) as u16;
    let line = cx.t.structure("rail");
    let line_style = cx.st("border.default", CANVAS);
    for y in r.y..r.bottom() {
        put(buf, x, y, line, line_style, 1);
    }
    let thumb_style = cx.st("interactive.scrollbar", CANVAS);
    for y in r.y + offset..r.y + offset + thumb {
        put(buf, x, y, cx.t.structure("rail_heavy"), thumb_style, 1);
    }
}

/// The turn rail (`appearance.turn_rail`): once the session has two user-side
/// inputs, a column of dots one cell left of the scroll bar gives one dot per
/// turn, centred vertically. The turn in view is the largest, strongest dot;
/// neighbours step down, and hovering a dot highlights it and shows the
/// message excerpt only. A dot jumps to its turn. It takes no column from the
/// content.
#[allow(clippy::too_many_arguments)]
fn draw_turn_rail(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    hits: &mut HitMap,
    timeline: &crate::timeline::Timeline,
    top: usize,
    _total: usize,
    h: usize,
) {
    let a = cx.app;
    if !a.ui.turn_rail || r.width < 4 || r.height < 3 {
        return;
    }
    let turns: Vec<(usize, &crate::timeline::Block)> = timeline
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.kind == crate::timeline::BlockKind::Turn)
        .collect();
    if turns.len() < 2 {
        return;
    }
    let x = r.right() - 2;
    let center_line = top + h / 2;
    let current = turns
        .iter()
        .rposition(|(_, b)| b.start <= center_line)
        .unwrap_or(0);
    let (start, end) = crate::rail_groups::window(turns.len(), current, r.height);
    let ys = crate::rail_groups::rows(start, end, r.y, r.height);
    let windowed = end - start < turns.len();
    let ascii = cx.t.opts.ascii;
    for (k, &y) in ys.iter().enumerate() {
        let idx = start + k;
        let Some(&(block_index, b)) = turns.get(idx) else {
            continue;
        };
        let cell = Rect::new(x, y, 1, 1);
        let hovered = cx.hovered(cell);
        let is_current = idx == current;
        let adjacent = idx.abs_diff(current) == 1;
        let faded = windowed && !is_current && (idx == start || idx == end - 1);
        let glyph = if hovered || is_current {
            if ascii {
                "O"
            } else {
                "\u{25cf}"
            }
        } else if adjacent {
            if ascii {
                "o"
            } else {
                "\u{2022}"
            }
        } else if ascii {
            "."
        } else {
            "\u{b7}"
        };
        let style = if hovered {
            cx.st("interactive.accent", CANVAS)
                .add_modifier(Modifier::BOLD)
        } else if is_current {
            cx.st("text.highlight", CANVAS)
        } else if faded {
            cx.st("text.faint", CANVAS).add_modifier(Modifier::DIM)
        } else if adjacent {
            cx.st("text.secondary", CANVAS)
        } else {
            cx.st("text.muted", CANVAS)
        };
        put(buf, x, y, glyph, style, 1);
        hits.add(cell, Target::TurnRail(Some(block_index)));
        if hovered {
            let text: String = b
                .target
                .as_deref()
                .and_then(|id| a.messages().iter().find(|m| m.id == id))
                .map(|m| {
                    m.parts
                        .iter()
                        .filter(|p| p["type"] == "text")
                        .filter_map(|p| p["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            let first = text
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim();
            let label = truncate(first, 48, cx.ell());
            draw_tooltip(cx, buf, cell, &label, hits);
        }
    }
}

/// The jump-to-latest pill (D15): raised, right-aligned on the live row above
/// the composer card, `↓ 3 new · end`. `behind` counts the blocks below the
/// viewport.
fn draw_jump(cx: &Cx, buf: &mut Buffer, composer: Rect, behind: usize, hits: &mut HitMap) {
    if composer.height < 7 {
        return;
    }
    let key = cx
        .app
        .manifest
        .command("session.jump_latest")
        .and_then(|c| c.tui_key())
        .unwrap_or("end");
    let arrow = if cx.t.opts.ascii { "v" } else { "\u{2193}" };
    let count = if behind > 0 {
        format!(" {behind} new")
    } else {
        String::new()
    };
    let s = format!(" {arrow}{count} {} {key} ", cx.t.structure("separator"));
    let rr = paint::pill_rect(composer, width(&s) as u16);
    let mut st = cx.st(SECONDARY, RAISED);
    if cx.hovered(rr) {
        st = st.add_modifier(Modifier::UNDERLINED);
    }
    clear(buf, rr, st);
    put(buf, rr.x, rr.y, &s, st, rr.width);
    put(buf, rr.x + 1, rr.y, arrow, cx.st(ACCENT, RAISED), 1);
    hits.add(rr, Target::JumpLatest);
}

/// One timeline row. User bands and their rails stay inside the page gutters.
fn draw_tline(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    inner: Rect,
    y: u16,
    line: &crate::timeline::TLine,
) {
    let indent = line.indent.min(inner.width);
    let inner = Rect::new(
        inner.x + indent,
        inner.y,
        inner.width - indent,
        inner.height,
    );
    if let Some(bg) = line.bg {
        clear(buf, Rect::new(inner.x, y, inner.width, 1), bg);
    }
    buf.set_line(inner.x, y, &Line::from(line.spans.clone()), inner.width);
    if line.focus && line.rail.is_none() {
        let glyph = if cx.t.opts.ascii {
            cx.t.structure("rail")
        } else {
            cx.t.structure("focus_bar")
        };
        put(buf, r.x, y, glyph, cx.st("interactive.focus", CANVAS), 1);
    }
    if let Some(rail) = line.rail {
        put(buf, inner.x, y, cx.t.structure("rail"), rail, 1);
    }
}

/// Draw `state` as if it had the whole `full` size (its `y` is ignored) with its
/// top row at screen row `virtual_top` (which may be negative), and copy only
/// the cells inside `clip` to `buf`. Cells the image leaves untouched keep what
/// is already there, so the image never draws outside the rows reserved for it.
fn draw_image_clipped(
    buf: &mut Buffer,
    state: &mut ratatui_image::protocol::StatefulProtocol,
    full: Rect,
    virtual_top: i64,
    clip: Rect,
) {
    let scratch_area = Rect::new(0, 0, full.width, full.height);
    let mut scratch = Buffer::empty(scratch_area);
    let widget = ratatui_image::StatefulImage::<ratatui_image::protocol::StatefulProtocol>::new()
        .resize(ratatui_image::Resize::Fit(None));
    ratatui::widgets::StatefulWidget::render(widget, scratch_area, &mut scratch, state);
    let blank = ratatui::buffer::Cell::default();
    for y in clip.y..clip.bottom() {
        let sy = y as i64 - virtual_top;
        if sy < 0 || sy >= full.height as i64 {
            continue;
        }
        for x in clip.x..clip.right().min(full.x + full.width) {
            let cell = &scratch[(x - full.x, sy as u16)];
            if *cell != blank {
                buf[(x, y)] = cell.clone();
            }
        }
    }
}

/// The sticky user header (D04): the pinned copy of the user band whose text
/// has scrolled off the top, with a shade row and the count of this turn's rows
/// above. The next band pushes it up; a click scrolls back to the band.
fn draw_sticky(
    cx: &Cx,
    buf: &mut Buffer,
    r: Rect,
    inner: Rect,
    hits: &mut HitMap,
    timeline: &crate::timeline::Timeline,
    top: usize,
) {
    let bands: Vec<(usize, &crate::timeline::Block)> = timeline
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.kind == crate::timeline::BlockKind::Turn && b.end - b.start >= 3)
        .collect();
    let cards: Vec<(usize, usize, usize, usize)> = bands
        .iter()
        .map(|(_, b)| {
            // Attachments sit above the text; the pin starts after their labels
            // and preview rows, so no image is ever copied into the header.
            let text_start = timeline
                .previews
                .iter()
                .filter(|p| p.start > b.start && p.start < b.end)
                .map(|p| p.start + p.rows)
                .max()
                .unwrap_or(b.start + 1);
            (
                b.start,
                b.end - b.start,
                b.end.saturating_sub(text_start + 1).max(1),
                text_start - b.start,
            )
        })
        .collect();
    let Some(pin) = crate::sticky::select(&cards, top, timeline.lines.len()) else {
        return;
    };
    let (block_index, _) = bands[pin.card];
    let skip = pin.rows - pin.shown;
    let ascii = cx.t.opts.ascii;
    for k in skip..pin.rows {
        let y = r.y + (k - skip) as u16;
        if y >= r.bottom() {
            break;
        }
        if k < pin.body {
            let mut line = crate::timeline::TLine {
                spans: timeline.lines[pin.first + k].spans.clone(),
                bg: timeline.lines[pin.first + k].bg,
                rail: timeline.lines[pin.first + k].rail,
                focus: false,
                context_section: None,
                context_items: Vec::new(),
                paste: timeline.lines[pin.first + k].paste.clone(),
                chips: Vec::new(),
                indent: timeline.lines[pin.first + k].indent,
                links: Vec::new(),
            };
            if pin.clipped && k + 1 == pin.body {
                crate::sticky::ellipsize(&mut line.spans, cx.ell());
            }
            draw_tline(cx, buf, r, inner, y, &line);
        } else {
            let row = Rect::new(inner.x, y, inner.width, 1);
            clear(buf, row, cx.st(MUTED, RAISED));
            let (shade, label) =
                crate::sticky::shade(crate::sticky::above(&pin, top), inner.width as usize, ascii);
            let x = put(
                buf,
                inner.x,
                y,
                &shade,
                cx.st("border.strong", RAISED),
                inner.width,
            );
            put(buf, x, y, &label, cx.st(MUTED, RAISED), inner.width);
            put(
                buf,
                inner.x,
                y,
                cx.t.structure("rail"),
                cx.st(MUTED, RAISED),
                1,
            );
        }
    }
    let shown = Rect::new(
        inner.x,
        r.y,
        inner.width,
        pin.shown.min(r.height as usize) as u16,
    );
    cx.app.sticky_rows.set(shown.height);
    hits.add(shown, Target::StickyUser(block_index));
}

// ============================================================================
// waiting card and composer
// ============================================================================

/// Diff rows the waiting card shows at most (D14).
const WAIT_DIFF_ROWS: usize = 12;
/// Parameter-table rows the card shows at most.
const WAIT_TABLE_ROWS: usize = 6;
/// Rows a parameter value wraps to at most; a longer value ends in `…` (NSH:
/// `WAIT_VALUE_ROWS` in `composer.tsx`).
const WAIT_VALUE_ROWS: usize = 3;
/// Logical prompt-body lines an automation approval shows before summarising the rest.
const WAIT_BODY_LINES: usize = 12;

/// One row of the waiting card, in order. Rows are listed whole, then dropped
/// by priority (diff, blanks, pads, table entries and their value rows,
/// options) until the card fits.
enum WRow {
    Pad,
    Blank,
    Head,
    Sub,
    /// Why the tool asks, above its arguments (the Chrome approval's reason).
    Reason(String),
    /// The action summary above an automation approval's details.
    Summary(String),
    /// A parameter's label and its first value row; `true` when the value
    /// continues but its continuation rows were shed, so it ends in `…`.
    Table(String, String, bool),
    /// A parameter value's continuation row; `true` when the value continues
    /// past this row.
    TableValue(String, bool),
    Diff(Vec<ratatui::text::Span<'static>>),
    DiffNote(String),
    /// A line of the automation's prompt body.
    Body(String),
    BodyNote(String),
    Ask(String),
    /// A muted line under a question (its selection rule or ticked count).
    Note(String),
    /// A review row's answer and whether the question was answered.
    Answer(String, bool),
    Opt(usize, String, bool, bool),
    /// One visible row of the custom answer field: its row in the input and
    /// the text on that row.
    Input(usize, String),
    Choice(usize),
    Hint(usize),
}

struct ApprovalParts {
    table: Vec<(String, String)>,
    diff: Option<crate::diff::Diff>,
    summary: Option<String>,
    body: Option<String>,
}

fn automation_value(raw: &str) -> String {
    let value = raw.trim();
    if value.len() >= 2 {
        let first = value.as_bytes()[0];
        let last = value.as_bytes()[value.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return value[1..value.len() - 1].to_owned();
        }
    }
    value.to_owned()
}

/// An `automation` approval's action line, short key/value rows and prompt body.
fn automation_approval(args: &Value) -> (String, Vec<(String, String)>, Option<String>) {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let mut chars = action.chars();
    let verb = match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    };
    let summary = match (verb.is_empty(), name.is_empty()) {
        (false, false) => format!("{verb} automation {name}"),
        (false, true) => format!("{verb} automation"),
        (true, false) => format!("Automation {name}"),
        (true, true) => "Automation".to_owned(),
    };
    let mut rows = Vec::new();
    let mut prompt = None;
    if let Some(content) = args.get("content").and_then(Value::as_str) {
        let normalized = content.replace("\r\n", "\n");
        let mut lines = normalized.lines();
        let has_frontmatter = lines.next().is_some_and(|l| l.trim() == "---");
        let mut fields = std::collections::BTreeMap::new();
        let mut body = Vec::new();
        if has_frontmatter {
            let mut closed = false;
            for line in lines {
                if !closed {
                    if line.trim() == "---" {
                        closed = true;
                        continue;
                    }
                    if line.starts_with(' ') || line.starts_with('\t') {
                        continue;
                    }
                    let line = line.trim();
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    if let Some((key, value)) = line.split_once(':') {
                        let key = key.trim();
                        if matches!(key, "cron" | "every" | "agent" | "notify") {
                            fields.insert(key.to_owned(), automation_value(value));
                        }
                    }
                } else {
                    body.push(line);
                }
            }
            if !closed {
                fields.clear();
                body = normalized.lines().collect();
            }
        } else {
            body = normalized.lines().collect();
        }
        let field = |key: &str| {
            fields
                .get(key)
                .map(String::as_str)
                .filter(|v| !v.is_empty())
        };
        let mut schedule = Vec::new();
        if let Some(cron) = field("cron") {
            schedule.push(format!("cron {cron}"));
        }
        if let Some(every) = field("every") {
            schedule.push(format!("every {every}"));
        }
        if !schedule.is_empty() {
            rows.push(("Schedule".to_owned(), schedule.join(" · ")));
        }
        if let Some(agent) = field("agent") {
            rows.push(("Agent".to_owned(), agent.to_owned()));
        }
        if let Some(notify) = field("notify") {
            rows.push(("Notify".to_owned(), notify.to_owned()));
        }
        let prompt_text = body.join("\n").trim().to_owned();
        if !prompt_text.is_empty() {
            prompt = Some(prompt_text);
        }
    }
    (summary, rows, prompt)
}

fn ask_lines(text: &str, w: usize, _ell: &str) -> Vec<String> {
    text::wrap(&text.replace('\n', " "), w.max(1))
}

/// Wrap a parameter value to `room` cells, at most `WAIT_VALUE_ROWS` rows; a
/// value with more ends its last row with `ell`.
fn wrap_value(value: &str, room: usize, ell: &str) -> Vec<String> {
    let room = room.max(1);
    let mut lines = text::wrap_line(value, room);
    if lines.len() > WAIT_VALUE_ROWS {
        lines.truncate(WAIT_VALUE_ROWS);
        let last = lines.last_mut().expect("a capped wrap has rows");
        let keep = room.saturating_sub(width(ell));
        *last = format!("{}{ell}", truncate(last, keep, ""));
    }
    lines
}

/// One parameter-value row, ending in `ell` when the rows that follow it were
/// shed and the value does not fit.
fn value_row(text: &str, clipped: bool, room: usize, ell: &str) -> String {
    if !clipped || text.ends_with(ell) {
        return truncate(text, room, ell);
    }
    let keep = room.saturating_sub(width(ell));
    format!("{}{ell}", truncate(text, keep, ""))
}

/// The approval's tool, its parameters and, for edit, write and patch, the diff.
/// A value stays whole here; `wait_rows` wraps it to `WAIT_VALUE_ROWS` rows.
fn approval_parts(app: &App, id: &str) -> ApprovalParts {
    use crate::diff::Diff;
    let Some(p) = app.state.model.approvals.get(id) else {
        return ApprovalParts {
            table: Vec::new(),
            diff: None,
            summary: None,
            body: None,
        };
    };
    let args = match &p.args {
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        other => other.clone(),
    };
    if p.tool == "automation" {
        let (summary, table, body) = automation_approval(&args);
        return ApprovalParts {
            table,
            diff: None,
            summary: Some(summary),
            body,
        };
    }
    let str_of = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| args[*k].as_str())
            .unwrap_or("")
            .to_owned()
    };
    let mut lines_form = false;
    let (diff, skip): (Option<Diff>, &[&str]) = match p.tool.as_str() {
        "edit" | "patch" => {
            let ranges = Diff::from_lines(&args["lines"]);
            let d = match args["patch"].as_str() {
                Some(patch) => Diff::from_patch(patch),
                None => match ranges {
                    Some(d) => {
                        lines_form = true;
                        d
                    }
                    None => Diff::from_replace(
                        &str_of(&["old_string", "old"]),
                        &str_of(&["new_string", "new"]),
                    ),
                },
            };
            (
                Some(d),
                &["patch", "old_string", "new_string", "old", "new", "lines"],
            )
        }
        "write" => (Some(Diff::from_new(&str_of(&["content"]))), &["content"]),
        _ => (None, &[]),
    };
    // A delete-only `lines` edit has headers but no added rows.
    let diff = diff.filter(|d| lines_form || !d.is_empty());
    let mut table = Vec::new();
    match &args {
        Value::Object(m) => {
            for (k, v) in m {
                // The reason is the card's summary line, not a parameter row.
                if k == "reason" || (diff.is_some() && skip.contains(&k.as_str())) {
                    continue;
                }
                let text = json_str(v);
                let mut lines = text.lines();
                let first = lines.next().unwrap_or("").to_owned();
                let more = lines.next().is_some();
                table.push((k.clone(), if more { format!("{first} …") } else { first }));
            }
        }
        Value::Null => {}
        other => table.push(("args".into(), json_str(other))),
    }
    ApprovalParts {
        table,
        diff,
        summary: None,
        body: None,
    }
}

/// The card's heading: Core's `title` when it supplied one, else `Allow {tool}?`.
fn approval_title(app: &App, id: &str) -> String {
    let Some(p) = app.state.model.approvals.get(id) else {
        return String::new();
    };
    p.title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if approval_command(p) {
                "Allow this command?".to_owned()
            } else {
                format!("Allow {}?", p.tool)
            }
        })
}

/// Whether an approval asks to run a shell command.
fn approval_command(p: &crate::api::Approval) -> bool {
    match &p.args {
        Value::String(s) => {
            serde_json::from_str::<Value>(s).is_ok_and(|v| v.get("command").is_some())
        }
        other => other.get("command").is_some(),
    }
}

/// Where an approval's session works: `Runs in ~/code/nexus on main`.
fn approval_place(app: &App, id: &str) -> Option<String> {
    let p = app.state.model.approvals.get(id)?;
    let s = app.state.model.sessions.get(&p.session_id)?;
    if s.directory.is_empty() {
        return None;
    }
    let verb = if approval_command(p) { "Runs in" } else { "In" };
    let branch = app
        .session_worktree(s)
        .and_then(|tree| tree["branch"].as_str())
        .filter(|b| !b.is_empty())
        .map_or(String::new(), |b| format!(" on {b}"));
    Some(format!("{verb} {}{branch}", short_home(&s.directory)))
}

/// Why the approval asks: Core's `reason`, or the `reason` argument when a caller put it there.
fn approval_reason(app: &App, id: &str) -> Option<String> {
    let p = app.state.model.approvals.get(id)?;
    let from_args = match &p.args {
        Value::String(s) => serde_json::from_str::<Value>(s).ok(),
        other => Some(other.clone()),
    }
    .and_then(|v| v["reason"].as_str().map(str::to_owned));
    p.reason
        .clone()
        .or(from_args)
        .map(|r| r.trim().to_owned())
        .filter(|r| !r.is_empty())
}

/// The rows of the focused waiting card for a region `w` cells wide, fitted to
/// `limit` rows (`usize::MAX` for the natural height).
fn wait_rows(app: &App, w: u16, limit: usize, ell: &str) -> Vec<WRow> {
    let Some(item) = app.wait_focused() else {
        return Vec::new();
    };
    // The card's text column: `draw_waiting` starts three cells into the card
    // and stops two cells before its right edge.
    let inner = w.saturating_sub(9) as usize;
    let mut rows = vec![WRow::Pad, WRow::Head, WRow::Sub, WRow::Blank];
    match item.kind {
        WaitKind::Approval => {
            let ApprovalParts {
                table,
                diff,
                summary,
                body,
            } = approval_parts(app, &item.id);
            if let Some(reason) = approval_reason(app, &item.id) {
                for line in text::wrap(&reason.replace('\n', " "), inner) {
                    rows.push(WRow::Reason(line));
                }
                rows.push(WRow::Blank);
            }
            let has_summary = summary.is_some();
            if let Some(summary) = summary {
                rows.push(WRow::Summary(summary));
            }
            // The value's column: `draw_waiting` puts it after the label column
            // and a two-cell gap, and caps the label column at 14 cells.
            let table_w = table
                .iter()
                .map(|(k, _)| width(k))
                .max()
                .unwrap_or(0)
                .min(14);
            let room = inner.saturating_sub(table_w + 2);
            let has_table = !table.is_empty();
            for (k, v) in table.into_iter().take(WAIT_TABLE_ROWS) {
                let mut lines = wrap_value(&v, room, ell).into_iter();
                let first = lines.next().unwrap_or_default();
                rows.push(WRow::Table(k, first, false));
                rows.extend(lines.map(|line| WRow::TableValue(line, false)));
            }
            if let Some(diff) = diff {
                let look = crate::diff::Look::from_theme(&app.theme);
                let all = diff.render(inner, &look);
                rows.push(WRow::Blank);
                let cap = if all.len() > WAIT_DIFF_ROWS {
                    WAIT_DIFF_ROWS - 1
                } else {
                    all.len()
                };
                let more = all.len() - cap;
                rows.extend(all.into_iter().take(cap).map(WRow::Diff));
                if more > 0 {
                    rows.push(WRow::DiffNote(format!("{more} more rows")));
                }
            }
            if let Some(body) = body {
                if has_table || has_summary {
                    rows.push(WRow::Blank);
                }
                let lines: Vec<&str> = body.lines().collect();
                let shown = lines.len().min(WAIT_BODY_LINES);
                for line in &lines[..shown] {
                    for wrapped in text::wrap_line(line, inner.max(1)) {
                        rows.push(WRow::Body(wrapped));
                    }
                }
                if lines.len() > shown {
                    rows.push(WRow::BodyNote(format!(
                        "{} more lines",
                        lines.len() - shown
                    )));
                }
            }
            rows.push(WRow::Blank);
            rows.extend((0..app.wait_choices().len()).map(WRow::Choice));
            rows.push(WRow::Blank);
        }
        WaitKind::Question => {
            if let Some(c) = app.ask_current() {
                if c.review() {
                    for (i, question) in c.questions.iter().enumerate() {
                        let text = format!("{}. {}", i + 1, json_str(&question["question"]));
                        rows.extend(ask_lines(&text, inner, ell).into_iter().map(WRow::Ask));
                        let answer = c.answer(i);
                        for line in ask_lines(
                            &answer.clone().unwrap_or_else(|| "not answered".into()),
                            inner.saturating_sub(4),
                            ell,
                        ) {
                            rows.push(WRow::Answer(line, answer.is_some()));
                        }
                    }
                } else if let Some(question) = c.question() {
                    rows.extend(
                        ask_lines(&json_str(&question["question"]), inner, ell)
                            .into_iter()
                            .map(WRow::Ask),
                    );
                    if c.multiple() && !c.options().is_empty() {
                        let ticked = c.pick().map_or(0, |p| p.chosen.len());
                        rows.push(WRow::Note(if ticked == 0 {
                            "Select all that apply".into()
                        } else {
                            format!("Select all that apply \u{00b7} {ticked} ticked")
                        }));
                    }
                    let option_indent = if c.multiple() { 6 } else { 4 };
                    for (i, option) in c.options().iter().enumerate() {
                        let label = json_str(&option["label"]);
                        for (n, line) in ask_lines(&label, inner.saturating_sub(option_indent), ell)
                            .into_iter()
                            .enumerate()
                        {
                            rows.push(WRow::Opt(i, line, n == 0, false));
                        }
                        if let Some(preview) = option["preview"].as_str() {
                            for line in ask_lines(preview, inner.saturating_sub(option_indent), ell)
                            {
                                rows.push(WRow::Opt(i, line, false, true));
                            }
                        }
                    }
                    if !c.options().is_empty() && !ask_docked(app) {
                        rows.push(WRow::Blank);
                    }
                    if !ask_docked(app) {
                        let field_w = inner.saturating_sub(2);
                        let (lines, (row, _)) = c
                            .pick()
                            .map(|p| p.input.layout(field_w))
                            .unwrap_or_else(|| (vec![String::new()], (0, 0)));
                        let first = visible_first(lines.len(), row, ASK_INPUT_ROWS);
                        let last = (first + ASK_INPUT_ROWS).min(lines.len());
                        for (i, line) in lines.iter().enumerate().take(last).skip(first) {
                            rows.push(WRow::Input(i, line.clone()));
                        }
                    }
                }
            }
            rows.push(WRow::Blank);
        }
    }
    let hint_rows = if item.kind == WaitKind::Question {
        if w < 55 {
            4
        } else if w < 100 {
            2
        } else {
            1
        }
    } else {
        1
    };
    rows.extend((0..hint_rows).map(WRow::Hint));
    rows.push(WRow::Pad);
    if item.kind == WaitKind::Question && limit != usize::MAX {
        let hint_rows = hint_rows.min(limit.saturating_sub(1));
        let available = limit.saturating_sub(hint_rows);
        let scroll = app.ui.asks.get(&item.id).map_or(0, |d| d.scroll);
        let max = rows
            .len()
            .saturating_sub(hint_rows + 1)
            .saturating_sub(available);
        let start = scroll.min(max);
        rows.truncate(rows.len().saturating_sub(hint_rows + 1));
        let mut visible: Vec<WRow> = rows.into_iter().skip(start).take(available).collect();
        visible.extend((0..hint_rows).map(WRow::Hint));
        return visible;
    }
    // Fit: diff first, then blanks, pads, extra answer rows, whole table
    // entries, a table value's continuation rows, option rows, then review
    // answers one at a time. Question headings stay.
    fn drop_last(rows: &mut Vec<WRow>, pick: fn(&WRow) -> bool, keep: usize) -> bool {
        if rows.iter().filter(|r| pick(r)).count() > keep {
            if let Some(i) = rows.iter().rposition(pick) {
                rows.remove(i);
                return true;
            }
        }
        false
    }
    /// Drop the last parameter entry (its label and continuation rows), keeping
    /// at least `keep` entries.
    fn drop_last_table(rows: &mut Vec<WRow>, keep: usize) -> bool {
        let starts: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| matches!(r, WRow::Table(..)).then_some(i))
            .collect();
        if starts.len() <= keep {
            return false;
        }
        let at = *starts.last().expect("more than keep entries");
        let mut end = at + 1;
        while end < rows.len() && matches!(rows[end], WRow::TableValue(..)) {
            end += 1;
        }
        rows.drain(at..end);
        true
    }
    /// Drop the last continuation row of the last parameter, marking the row
    /// before it as clipped; false when every parameter is down to its first row.
    fn drop_table_tail(rows: &mut Vec<WRow>) -> bool {
        let Some(at) = rows.iter().rposition(|r| matches!(r, WRow::Table(..))) else {
            return false;
        };
        let mut end = at + 1;
        while end < rows.len() && matches!(rows[end], WRow::TableValue(..)) {
            end += 1;
        }
        if end == at + 1 {
            return false;
        }
        rows.remove(end - 1);
        if end - 2 == at {
            if let WRow::Table(_, _, clipped) = &mut rows[at] {
                *clipped = true;
            }
        } else if let WRow::TableValue(_, clipped) = &mut rows[end - 2] {
            *clipped = true;
        }
        true
    }
    while rows.len() > limit {
        let done = drop_last(
            &mut rows,
            |r| {
                matches!(
                    r,
                    WRow::Diff(_) | WRow::DiffNote(_) | WRow::Body(_) | WRow::BodyNote(_)
                )
            },
            0,
        ) || drop_last(&mut rows, |r| matches!(r, WRow::Blank), 0)
            || drop_last(&mut rows, |r| matches!(r, WRow::Pad), 0)
            || drop_last(&mut rows, |r| matches!(r, WRow::Input(..)), 1)
            || drop_last_table(&mut rows, 1)
            || drop_table_tail(&mut rows)
            || drop_last(&mut rows, |r| matches!(r, WRow::Opt(..)), 1)
            || {
                let n = rows
                    .iter()
                    .filter(|r| matches!(r, WRow::Answer(..)))
                    .count();
                n > 0 && drop_last(&mut rows, |r| matches!(r, WRow::Answer(..)), n - 1)
            };
        if !done {
            break;
        }
    }
    rows
}

fn waiting_height(app: &App, w: u16) -> u16 {
    wait_rows(app, w, usize::MAX, "\u{2026}").len() as u16
}

/// Key hints as `key label` pairs: the key bold, the label muted. Returns the
/// rect of each pair.
fn hints_at(
    cx: &Cx,
    buf: &mut Buffer,
    (x, y): (u16, u16),
    end: u16,
    hints: &[(String, String)],
) -> Vec<Rect> {
    let key = cx.st(PRIMARY, PANEL).add_modifier(Modifier::BOLD);
    let muted = cx.st(MUTED, PANEL);
    let mut at = x;
    let mut out = Vec::new();
    for (i, (k, label)) in hints.iter().enumerate() {
        if i > 0 {
            at = put(buf, at, y, &cx.sep(), muted, end.saturating_sub(at));
        }
        let start = at;
        at = put(buf, at, y, k, key, end.saturating_sub(at));
        let label = if k.is_empty() {
            label.clone()
        } else {
            format!(" {label}")
        };
        at = put(buf, at, y, &label, muted, end.saturating_sub(at));
        out.push(Rect::new(start, y, at - start, 1));
    }
    out
}

fn mmss(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

const READ_ONLY_CARD: &str = "read-only until Core is connected";

/// The waiting card (D14), docked above the composer on `surface.panel` with a
/// heavy accent rail: the header, the parameters (and the diff, capped at 12
/// rows) or the question, the key-chip choices and the key hints.
fn draw_waiting(cx: &Cx, buf: &mut Buffer, r: Rect, hits: &mut HitMap) {
    if r.height < 3 || r.width < 12 {
        return;
    }
    let a = cx.app;
    let Some(w) = a.wait_focused() else { return };
    let items = a.wait_items();
    let at = a.ui.wait_idx.min(items.len().saturating_sub(1));
    let focused = a.ui.focus == Focus::Waiting;
    let writable = a.writable();
    let ask = a.ask_current();
    let review = ask.as_ref().is_some_and(|c| c.review());
    let multi = ask.as_ref().is_some_and(|c| !c.review() && c.multiple());
    // A multi-select question uses the violet mark; the review page uses the
    // strongest text colour (white in the dark theme) for its rail.
    let mark = match (&w.kind, review, multi) {
        (WaitKind::Question, true, _) => PRIMARY,
        (WaitKind::Question, false, true) => MULTI,
        _ => ACCENT,
    };
    let card = Rect::new(r.x + 2, r.y, r.width.saturating_sub(4), r.height);
    clear(buf, card, cx.st(SECONDARY, PANEL));
    let rail_style = if focused {
        cx.st(mark, PANEL).add_modifier(Modifier::BOLD)
    } else {
        cx.st(mark, PANEL)
    };
    for y in card.y..card.bottom() {
        put(buf, card.x, y, cx.t.structure("rail_heavy"), rail_style, 1);
    }
    let x = card.x + 3;
    let end = card.right().saturating_sub(2);
    let inner_w = end.saturating_sub(x);
    let rows = wait_rows(a, r.width, r.height as usize, cx.ell());
    let (wg, _, wt) = cx.t.status("waiting");
    let head = if w.kind == WaitKind::Question {
        mark
    } else {
        wt
    };
    let marker = if cx.t.opts.ascii { ">" } else { "\u{25b8}" };
    let table_w = rows
        .iter()
        .filter_map(|row| match row {
            WRow::Table(k, ..) => Some(width(k)),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        .min(14);
    // The selected choice: the `▸` marker and bold text, no fill.
    let band_row = |buf: &mut Buffer, y: u16, _fg: &str| {
        put(
            buf,
            card.x + 1,
            y,
            marker,
            cx.st(mark, PANEL).add_modifier(Modifier::BOLD),
            1,
        );
    };
    for (i, row) in rows.iter().enumerate() {
        let y = card.y + i as u16;
        match row {
            WRow::Pad | WRow::Blank => {}
            WRow::Head => {
                let title = match w.kind {
                    WaitKind::Approval => approval_title(a, &w.id),
                    WaitKind::Question => "Nexus asks".to_owned(),
                };
                let tx = put(buf, x, y, wg, cx.st(head, PANEL), 2);
                let right = if items.len() > 1 {
                    let key = a
                        .manifest
                        .command("waiting.next")
                        .and_then(|c| c.tui_key())
                        .map(|k| format!("{}{k} next", cx.sep()))
                        .unwrap_or_default();
                    format!("{} of {}{key}", at + 1, items.len())
                } else {
                    String::new()
                };
                let rw = width(&right) as u16;
                let room = inner_w.saturating_sub(rw + 3) as usize;
                put(
                    buf,
                    tx + 1,
                    y,
                    &truncate(&title, room, cx.ell()),
                    cx.st(PRIMARY, PANEL).add_modifier(Modifier::BOLD),
                    room as u16,
                );
                if rw > 0 {
                    let rx = end.saturating_sub(rw);
                    put(buf, rx, y, &right, cx.st(MUTED, PANEL), rw);
                    hits.add(Rect::new(rx, y, rw, 1), Target::Wait(WaitButton::Next));
                }
            }
            WRow::Sub => {
                let mut sub = if a.ask_current().is_some() {
                    "Waiting for you".to_string()
                } else {
                    let waited = format!("Waiting {}", mmss(a.wait_secs(&w.id)));
                    match approval_place(a, &w.id) {
                        Some(place) => format!("{place}{}{waited}", cx.sep()),
                        None => waited,
                    }
                };
                if let Some(c) = &ask {
                    if c.review() {
                        sub.push_str(&format!(
                            "{}review{}{} question{}",
                            cx.sep(),
                            cx.sep(),
                            c.total,
                            if c.total == 1 { "" } else { "s" }
                        ));
                    } else if c.total > 1 {
                        sub.push_str(&format!(
                            "{}question {} of {}",
                            cx.sep(),
                            c.page + 1,
                            c.total
                        ));
                    }
                }
                if let Some(child) = &w.child {
                    sub.push_str(&format!("{}in child: {child}", cx.sep()));
                }
                put(
                    buf,
                    x,
                    y,
                    &truncate(&sub, inner_w as usize, cx.ell()),
                    cx.st(MUTED, PANEL),
                    inner_w,
                );
            }
            WRow::Reason(reason) => {
                put(buf, x, y, reason, cx.st(PRIMARY, PANEL), inner_w);
            }
            WRow::Summary(summary) => {
                put(
                    buf,
                    x,
                    y,
                    &truncate(summary, inner_w as usize, cx.ell()),
                    cx.st(PRIMARY, PANEL),
                    inner_w,
                );
            }
            WRow::Table(k, v, clipped) => {
                put(
                    buf,
                    x,
                    y,
                    &truncate(k, table_w, cx.ell()),
                    cx.st(MUTED, PANEL),
                    table_w as u16,
                );
                let vx = x + table_w as u16 + 2;
                let room = end.saturating_sub(vx) as usize;
                put(
                    buf,
                    vx,
                    y,
                    &value_row(v, *clipped, room, cx.ell()),
                    cx.st(PRIMARY, PANEL),
                    room as u16,
                );
            }
            WRow::TableValue(v, clipped) => {
                let vx = x + table_w as u16 + 2;
                let room = end.saturating_sub(vx) as usize;
                put(
                    buf,
                    vx,
                    y,
                    &value_row(v, *clipped, room, cx.ell()),
                    cx.st(PRIMARY, PANEL),
                    room as u16,
                );
            }
            WRow::Diff(spans) => {
                buf.set_line(x, y, &Line::from(spans.clone()), inner_w);
            }
            WRow::DiffNote(note) => {
                put(buf, x, y, note, cx.st(MUTED, PANEL), inner_w);
            }
            WRow::Body(line) => {
                put(buf, x, y, line, cx.st(PRIMARY, PANEL), inner_w);
            }
            WRow::BodyNote(note) => {
                put(buf, x, y, note, cx.st(MUTED, PANEL), inner_w);
            }
            WRow::Ask(q) => {
                put(
                    buf,
                    x,
                    y,
                    &truncate(q, inner_w as usize, cx.ell()),
                    cx.st(PRIMARY, PANEL),
                    inner_w,
                );
            }
            WRow::Note(note) => {
                put(buf, x, y, note, cx.st(MUTED, PANEL), inner_w);
            }
            WRow::Answer(text, answered) => {
                let st = if *answered {
                    cx.st(SECONDARY, PANEL)
                } else {
                    cx.st("status.warning", PANEL)
                };
                let head = if *answered {
                    review_arrow(cx)
                } else if cx.t.opts.ascii {
                    "-"
                } else {
                    "\u{00b7}"
                };
                let line = format!("  {head} {text}");
                put(
                    buf,
                    x,
                    y,
                    &truncate(&line, inner_w as usize, cx.ell()),
                    st,
                    inner_w,
                );
            }
            WRow::Opt(i, text, first, preview) => {
                let Some(c) = a.ask_current() else { continue };
                let on = c.pick().is_some_and(|p| p.chosen.contains(i));
                let mark = if c.multiple() {
                    if on {
                        "[x] "
                    } else {
                        "[ ] "
                    }
                } else if on {
                    if cx.t.opts.ascii {
                        "* "
                    } else {
                        "\u{2022} "
                    }
                } else {
                    "  "
                };
                let line = if *first {
                    format!("{mark}{} {text}", (i + 1) % 10)
                } else {
                    let indent = if c.multiple() { "      " } else { "    " };
                    format!("{indent}{text}")
                };
                let mut st = if on {
                    if c.multiple() {
                        cx.st(MULTI, PANEL)
                    } else {
                        cx.st(PRIMARY, PANEL)
                    }
                } else {
                    cx.st(SECONDARY, PANEL)
                };
                if *i == c.pick().map_or(0, |p| p.cursor) {
                    if *first {
                        band_row(buf, y, PRIMARY);
                    }
                    if !preview {
                        // Keep a ticked multi-select violet under the focus band;
                        // the cursor must never hide the answer it is on.
                        let look = if on && c.multiple() { MULTI } else { PRIMARY };
                        st = cx.st(look, PANEL).add_modifier(Modifier::BOLD);
                    }
                }
                if *preview {
                    st = cx.st(MUTED, PANEL);
                }
                put(
                    buf,
                    x,
                    y,
                    &truncate(&line, inner_w as usize, cx.ell()),
                    st,
                    inner_w,
                );
                if writable {
                    let lw = width(&line).min(inner_w as usize) as u16;
                    hits.add(Rect::new(x, y, lw, 1), Target::WaitOption(*i));
                }
            }
            WRow::Input(_, text) => {
                let active = ask
                    .as_ref()
                    .is_some_and(|c| !c.sent && !c.review() && c.field());
                // The answer line, not a selected row: no filled background.
                clear(buf, Rect::new(x, y, inner_w, 1), cx.st(MUTED, PANEL));
                put(
                    buf,
                    x,
                    y,
                    marker,
                    cx.st(if active { mark } else { MUTED }, PANEL),
                    1,
                );
                let tx = x + 2;
                let tw = inner_w.saturating_sub(2);
                if text.is_empty() {
                    let placeholder = if ask.as_ref().is_some_and(|c| c.options().is_empty()) {
                        "Type your answer\u{2026}".replace('\u{2026}', cx.ell())
                    } else {
                        "Add context\u{2026}".replace('\u{2026}', cx.ell())
                    };
                    put(
                        buf,
                        tx,
                        y,
                        &truncate(&placeholder, tw as usize, cx.ell()),
                        cx.st(MUTED, PANEL),
                        tw,
                    );
                } else {
                    put(
                        buf,
                        tx,
                        y,
                        text,
                        cx.st(if active { PRIMARY } else { SECONDARY }, PANEL),
                        tw,
                    );
                }
                if writable && !ask.as_ref().is_some_and(|c| c.sent) {
                    hits.add(Rect::new(x, y, inner_w, 1), Target::WaitInput);
                }
            }
            WRow::Choice(n) => {
                let choices = a.wait_choices();
                let Some(choice) = choices.get(*n) else {
                    continue;
                };
                let label = choice.label;
                let cmd = choice.command;
                let target = match cmd {
                    "waiting.allow_once" => Some(WaitButton::Allow),
                    "waiting.allow_session" => Some(WaitButton::AllowSession),
                    "waiting.deny" => Some(WaitButton::Deny),
                    "waiting.deny_note" => Some(WaitButton::DenyNote),
                    _ => None,
                };
                let enabled = writable;
                let selected = enabled && a.ui.wait_choice == *n;
                let bg = if selected {
                    band_row(buf, y, PRIMARY);
                    PANEL
                } else {
                    PANEL
                };
                let key = a
                    .manifest
                    .command(cmd)
                    .and_then(|c| c.tui_key())
                    .unwrap_or("");
                let chip = format!(" {key} ");
                let chip_style = if enabled {
                    cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD)
                } else {
                    cx.st(MUTED, RAISED)
                };
                let cw = (width(&chip) as u16).max(3);
                put(buf, x, y, &chip, chip_style, cw);
                let lx = x + cw + 1;
                let mut label_style = if enabled {
                    cx.st(PRIMARY, bg)
                } else {
                    cx.st(MUTED, bg)
                };
                if selected {
                    label_style = label_style.add_modifier(Modifier::BOLD);
                }
                let lend = put(buf, lx, y, label, label_style, end.saturating_sub(lx));
                let reason = if !writable { READ_ONLY_CARD } else { "" };
                if !reason.is_empty() {
                    let rx = lend + 2;
                    put(
                        buf,
                        rx,
                        y,
                        &truncate(reason, end.saturating_sub(rx) as usize, cx.ell()),
                        cx.st(MUTED, bg),
                        end.saturating_sub(rx),
                    );
                }
                if let (Some(t), true) = (target, enabled) {
                    hits.add(
                        Rect::new(card.x + 1, y, card.width.saturating_sub(1), 1),
                        Target::Wait(t),
                    );
                }
            }
            WRow::Hint(hint_line) => {
                let key = |id: &str, fallback: &str| {
                    a.manifest
                        .command(id)
                        .and_then(|c| c.tui_key().map(str::to_owned))
                        .unwrap_or_else(|| fallback.to_owned())
                };
                let mut hints: Vec<(String, String)> = Vec::new();
                let mut submit = None;
                match (&w.kind, ask.as_ref()) {
                    (WaitKind::Question, Some(c)) if focused || c.sent => {
                        (hints, submit) = ask_hint_list(cx, c, focused, inner_w);
                    }
                    (_, _) if !focused => {
                        hints.push((key("waiting.focus", "alt+w"), "answer".into()));
                    }
                    _ => {
                        hints.push((updown(cx).to_owned(), "choose".into()));
                        hints.push(("enter".into(), "confirm".into()));
                    }
                }
                let mut line = 0;
                let mut used = 0;
                let mut start = 0;
                for (i, (key, label)) in hints.iter().enumerate() {
                    let width =
                        text::width(key) + text::width(label) + usize::from(!key.is_empty());
                    let sep = if used > 0 { text::width(&cx.sep()) } else { 0 };
                    if used > 0 && used + sep + width > end.saturating_sub(x) as usize {
                        if line == *hint_line {
                            break;
                        }
                        line += 1;
                        used = 0;
                        start = i;
                    }
                    used += if used > 0 { text::width(&cx.sep()) } else { 0 };
                    used += width;
                }
                let mut count = 0;
                let mut width = 0;
                for (key, label) in &hints[start..] {
                    let next = text::width(key)
                        + text::width(label)
                        + usize::from(!key.is_empty())
                        + if count > 0 { text::width(&cx.sep()) } else { 0 };
                    if count > 0 && width + next > end.saturating_sub(x) as usize {
                        break;
                    }
                    width += next;
                    count += 1;
                }
                let rects = if line == *hint_line {
                    hints_at(cx, buf, (x, y), end, &hints[start..start + count])
                } else {
                    Vec::new()
                };
                submit = submit.and_then(|i| i.checked_sub(start));
                if let (Some(i), true) = (submit, writable) {
                    if let Some(rc) = rects.get(i) {
                        hits.add(*rc, Target::Wait(WaitButton::Submit));
                    }
                }
            }
        }
    }
}

/// The key hints of a question: `key label` pairs and the index of the one that submits.
fn ask_hint_list(
    cx: &Cx,
    c: &crate::app::AskCurrent,
    focused: bool,
    inner_w: u16,
) -> (Vec<(String, String)>, Option<usize>) {
    let a = cx.app;
    let mut hints: Vec<(String, String)> = Vec::new();
    let mut submit = None;
    if c.sent {
        hints.push((String::new(), "sending the answers...".into()));
        return (hints, submit);
    }
    if focused && a.ui.asks.get(&c.wait.id).is_some_and(|d| d.scroll_max > 0) {
        hints.push(("pgup/dn".into(), "scroll".into()));
    }
    if c.review() {
        if c.total > 0 {
            hints.push((leftright(cx).to_owned(), "pages".into()));
        }
        submit = Some(hints.len());
        hints.push(("enter".into(), "submit".into()));
        hints.push(("esc".into(), "stop".into()));
        return (hints, submit);
    }
    let field = c.field();
    let options = !c.options().is_empty();
    let ticked = c.pick().map_or(0, |p| {
        p.chosen.iter().filter(|i| **i < c.options().len()).count()
    });
    let typed = c
        .pick()
        .is_some_and(|p| !p.input.expanded_text().trim().is_empty());
    let enter_tick = c.multiple() && options && ticked == 0 && !typed;
    if options && !field {
        hints.push((updown(cx).to_owned(), "move".into()));
        if c.multiple() {
            hints.push(("space".into(), "tick".into()));
        }
    }
    if options && field {
        hints.push(("esc".into(), "options".into()));
    }
    if c.total > 1 {
        hints.push((format!("alt+{}", leftright(cx)), "pages".into()));
    }
    submit = None;
    // A single choice's Space goes on as Enter does; a multi-select's Space only ticks.
    let go_on = if options && !field && !c.multiple() {
        "space/enter"
    } else {
        "enter"
    };
    hints.push((
        go_on.into(),
        if enter_tick {
            "tick"
        } else if c.total == 1 {
            "send"
        } else if c.page + 1 < c.total {
            "next"
        } else {
            "review"
        }
        .into(),
    ));
    // Esc is the manifest's global chain: on the options it stops the turn.
    if inner_w >= 60 && !(options && field) {
        hints.push(("esc".into(), "stop".into()));
    }
    (hints, submit)
}

/// A pending question uses the regular composer as its details field.
pub fn ask_docked(app: &App) -> bool {
    app.ask_current().is_some()
}

/// Display parts of a `provider/id` model reference. The catalog name wins over
/// the id; the id is the fallback for a model the catalog no longer lists.
fn model_parts(app: &App, reference: &str) -> (String, String, String) {
    let (provider, id) = reference
        .split_once('/')
        .map_or(("codex", reference), |(p, i)| (p, i));
    let name = app
        .state
        .models
        .iter()
        .find(|m| m["ref"].as_str() == Some(reference))
        .and_then(|m| m["name"].as_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(id);
    (
        app.provider_display(provider).to_owned(),
        name.to_owned(),
        id.to_owned(),
    )
}

fn model_name_for_id(app: &App, id: &str) -> String {
    app.state
        .models
        .iter()
        .find(|m| {
            m["ref"]
                .as_str()
                .and_then(|r| r.rsplit('/').next())
                .is_some_and(|listed| listed == id)
        })
        .and_then(|m| m["name"].as_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(id)
        .to_owned()
}

/// A dollar amount: cents normally, more digits for the sub-cent costs of small sessions.
fn money(usd: f64) -> String {
    if usd >= 0.01 || usd == 0.0 {
        format!("${usd:.2}")
    } else {
        format!("${usd:.4}")
    }
}

fn percent(used: u64, limit: u64) -> String {
    format!("{:0.1}%", 100.0 * used as f64 / limit as f64)
}

/// A pending model change keeps `(next call)`; names shorten first so the
/// marker is never what falls off the row.
fn pending_model_label(old: &str, new: &str, arrow: &str, room: usize, ell: &str) -> String {
    const SUFFIX: &str = "(next call)";
    let fixed = width(SUFFIX) + width(arrow) + 3; // three single spaces
    if room > fixed + 2 {
        let names = room - fixed;
        let left = names / 2;
        return format!(
            "{} {arrow} {} {SUFFIX}",
            truncate(old, left, ell),
            truncate(new, names - left, ell)
        );
    }
    truncate(&format!("{old} {arrow} {new} {SUFFIX}"), room, ell)
}

/// Compact context figures printed on the composer.
struct ComposerUsage {
    /// `23%` when the window is known, otherwise `80 tok`.
    summary: String,
    /// Fill against the first tier until it is reached, then against the window.
    fraction: Option<f64>,
}

/// Core's context reading for the viewed session (or the draft starting
/// context): the same source Rune's composer meter reads.
fn composer_usage(cx: &Cx, session: Option<&crate::api::Session>) -> Option<ComposerUsage> {
    let (input, window, exact) = match session {
        Some(session) => {
            let reading = cx.app.state.context.get(&session.id)?;
            (
                reading["used"].as_u64()?,
                reading["window"].as_u64().unwrap_or(0),
                reading["exact"].as_bool().unwrap_or(true),
            )
        }
        None => {
            let reading = cx.app.draft_context()?;
            (
                reading["used"].as_u64()?,
                reading["window"].as_u64().unwrap_or(0),
                false,
            )
        }
    };
    if input == 0 {
        return None;
    }
    let model = cx.app.effective_model(session);
    let entry = cx
        .app
        .state
        .models
        .iter()
        .find(|m| m["ref"].as_str() == Some(model.as_str()));
    let window = (window > 0).then_some(window);
    let mut tiers: Vec<u64> = entry
        .and_then(|m| m["tiers"].as_array())
        .map(|tiers| tiers.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    tiers.retain(|&tier| tier > 0 && Some(tier) != window);
    tiers.sort_unstable();
    tiers.dedup();
    let fraction = tiers
        .first()
        .filter(|&&tier| input < tier)
        .map(|&tier| input as f64 / tier as f64)
        .or_else(|| window.map(|window| input as f64 / window as f64));
    let prefix = if exact { "" } else { "~" };
    let summary = match window {
        Some(window) => format!(
            "{prefix}{:.0}%",
            (100.0 * input as f64 / window as f64).round()
        ),
        None => format!("{prefix}{} tok", text::count(input)),
    };
    Some(ComposerUsage { summary, fraction })
}

/// The card's half-row edge (`▄` above, `▀` below, in the panel colour over
/// the canvas); mono and ASCII draw a `─` rule instead (DESIGN_PLAN.md D11).
/// The edge takes the card's fill `bg`, focused or not, so an unfocused card has no dark line; only
/// where colour is unavailable does an unfocused edge fall back to a `text.muted` rule.
fn card_edge(cx: &Cx, buf: &mut Buffer, panel: Rect, y: u16, glyph: &str, focused: bool, bg: &str) {
    let plain = cx.t.opts.ascii || cx.t.mono();
    let (style, half) = match (cx.t.color(bg), cx.t.color(CANVAS)) {
        (Some(fg), Some(canvas)) if !plain => (Style::default().fg(fg).bg(canvas), true),
        _ if focused => (cx.st("border.default", CANVAS), !plain),
        _ => (cx.st(MUTED, bg), false),
    };
    let glyph = if style.bg.is_some() && half {
        glyph
    } else {
        cx.t.structure("rule")
    };
    for x in panel.x..panel.right() {
        put(buf, x, y, glyph, style, 1);
    }
}

/// The right-aligned activity on the location strip, with Working shimmering.
fn draw_working(cx: &Cx, buf: &mut Buffer, start: u16, y: u16, end: u16) {
    let a = cx.app;
    let started = a.state.model.selected.as_ref().and_then(|view| {
        view.messages
            .iter()
            .rev()
            .find(|m| m.role == "user")
            .map(|m| m.created)
    });
    let mut tail = String::new();
    if let Some(started) = started {
        tail.push_str(&format!(
            "{}{}",
            cx.sep(),
            crate::timeline::fmt_duration(now_secs() - started)
        ));
    }
    if let Some(tps) = a
        .state
        .model
        .selected
        .as_ref()
        .and_then(|view| view.live_speed())
    {
        tail.push_str(&format!("{}{} tok/s", cx.sep(), tps.round() as u64));
    }
    let mut x = end
        .saturating_sub((width("Working") + width(&tail)) as u16)
        .max(start);
    clear(
        buf,
        Rect::new(
            x.saturating_sub(1).max(start),
            y,
            end.saturating_sub(x.saturating_sub(1).max(start)),
            1,
        ),
        cx.st(MUTED, CANVAS),
    );
    let animate = !cx.t.opts.reduced_motion && !cx.t.mono();
    let spans = crate::theme::shimmer(
        "Working",
        a.frame,
        animate,
        if animate {
            cx.st(SECONDARY, CANVAS)
        } else {
            cx.st(PRIMARY, CANVAS)
        },
        cx.st("text.highlight", CANVAS),
    );
    for span in spans {
        x = put(buf, x, y, &span.content, span.style, end.saturating_sub(x));
    }
    put(
        buf,
        x,
        y,
        &tail,
        cx.st(MUTED, CANVAS),
        end.saturating_sub(x),
    );
}
/// Schedule mode's strip above the new-session composer: the project, the send-at choice, the
/// resolved local time, any error, and the `×` that leaves the mode (plan 83). It wraps onto a
/// second row when the centre is narrow.
fn draw_schedule_strip(cx: &Cx, buf: &mut Buffer, r: Rect, s: &ScheduleCompose, hits: &mut HitMap) {
    if r.height == 0 || r.width < 8 {
        return;
    }
    let app = cx.app;
    clear(buf, r, cx.st(SECONDARY, CANVAS));
    let end = r.right().saturating_sub(2);
    let sep = cx.sep();
    let gap = format!(" {sep} ");
    let ascii = cx.t.opts.ascii;
    let (open, close) = if ascii {
        ("<", ">")
    } else {
        ("\u{2039}", "\u{203a}")
    };
    let cancel_x = end.saturating_sub(1);
    put(
        buf,
        cancel_x,
        r.y,
        if ascii { "x" } else { "\u{00d7}" },
        cx.st(PRIMARY, CANVAS),
        1,
    );
    hits.add(Rect::new(cancel_x, r.y, 1, 1), Target::ScheduleCancel);

    let primary = cx.st(PRIMARY, CANVAS);
    let focused_style = cx.st(PRIMARY, SELECTED).add_modifier(Modifier::BOLD);
    let mut parts: Vec<(String, ratatui::style::Style, Option<Target>)> = Vec::new();
    parts.push((
        "Schedule".to_owned(),
        cx.st(ACCENT, CANVAS).add_modifier(Modifier::BOLD),
        None,
    ));
    let project = format!(
        "Project {open} {} {close}",
        app.schedule_project_label(&s.project)
    );
    parts.push((
        project,
        if s.focused && s.field == ScheduleField::Project {
            focused_style
        } else {
            primary
        },
        Some(Target::ScheduleProject),
    ));
    let choice = match s.preset {
        SchedulePreset::UsageReset => app
            .schedule_usage_reset()
            .map(|(_, provider)| format!("When {provider} usage resets"))
            .unwrap_or_else(|| crate::app::schedule::preset_name(s.preset).to_owned()),
        preset => crate::app::schedule::preset_name(preset).to_owned(),
    };
    parts.push((
        format!("Send at: {open} {choice} {close}"),
        if s.focused && s.field == ScheduleField::SendAt {
            focused_style
        } else {
            primary
        },
        Some(Target::ScheduleSendAt),
    ));
    if s.preset == SchedulePreset::Custom {
        let typed = s.custom.text();
        let text = if typed.is_empty() {
            "YYYY-MM-DD HH:MM or HH:MM".to_owned()
        } else {
            typed
        };
        parts.push((
            format!("When: {text}"),
            if s.focused && s.field == ScheduleField::Custom {
                focused_style
            } else if s.custom.is_empty() {
                cx.st(MUTED, CANVAS)
            } else {
                primary
            },
            Some(Target::ScheduleCustom),
        ));
    }
    // The resolved local time, or the error that replaced it; without a concrete model the strip
    // says what to choose first.
    let model = app.effective_model(None);
    let (text, tone) = if let Some(error) = &s.error {
        (error.clone(), "status.error")
    } else if model.is_empty() {
        ("Choose a model first".to_owned(), "status.warning")
    } else {
        match app.schedule_resolved() {
            Ok(at) => (at, SECONDARY),
            Err(error) => (error, "status.error"),
        }
    };
    parts.push((text, cx.st(tone, CANVAS), None));

    // Lay the parts out in reading order, wrapping once when the strip has a second row.
    let mut row = 0u16;
    let mut x = r.x + 2;
    let flow_end = end.saturating_sub(2);
    for (index, (text, style, target)) in parts.into_iter().enumerate() {
        let text_w = width(&text) as u16;
        let gap_w = if index == 0 { 0 } else { width(&gap) as u16 };
        if index > 0 && x + gap_w + text_w > flow_end && row + 1 < r.height {
            row += 1;
            x = r.x + 2;
        } else if index > 0 {
            x = put(
                buf,
                x,
                r.y + row,
                &gap,
                cx.st(MUTED, CANVAS),
                flow_end.saturating_sub(x),
            );
        }
        let start = x;
        x = put(buf, x, r.y + row, &text, style, flow_end.saturating_sub(x));
        if let Some(target) = target {
            hits.add(
                Rect::new(start, r.y + row, x.saturating_sub(start), 1),
                target,
            );
        }
    }
    if s.focused {
        let hint = format!("\u{2190}/\u{2192} change {sep} esc back");
        let hint = if ascii {
            format!("left/right change {sep} esc back")
        } else {
            hint
        };
        let hint_w = width(&hint) as u16;
        let hint_x = end.saturating_sub(2 + hint_w);
        let hint_row = r.y + r.height.saturating_sub(1);
        if hint_x > r.x + 2 {
            put(buf, hint_x, hint_row, &hint, cx.st(MUTED, CANVAS), hint_w);
        }
    }
}

/// for every image, wrapping when the width runs out.
fn draw_composer_images(
    cx: &Cx,
    buf: &mut Buffer,
    strip: Rect,
    images: &[crate::images::Image],
    hits: &mut HitMap,
) {
    if images.is_empty() || strip.height == 0 || strip.width < 8 {
        return;
    }
    let gap = 2u16;
    let cols = crate::images::COMPOSER_THUMB_COLS as u16;
    let rows = crate::images::COMPOSER_THUMB_ROWS as u16;
    let available = strip.width.saturating_sub(6);
    let per_line = (available + gap)
        .checked_div(cols + gap)
        .unwrap_or(0)
        .max(1) as usize;
    let mut viewer = cx.app.image_viewer.borrow_mut();
    for (i, image) in images.iter().enumerate() {
        let x = strip.x + 3 + (i % per_line) as u16 * (cols + gap);
        let y = strip.y + (i / per_line) as u16 * (1 + rows);
        if y + 1 + rows > strip.bottom() {
            break;
        }
        put(
            buf,
            x,
            y,
            &truncate(&image.name, (cols + gap - 1) as usize, cx.ell()),
            cx.st(MUTED, CANVAS),
            cols + gap - 1,
        );
        let rect = Rect::new(x, y + 1, cols, rows);
        if let Some(state) = viewer.protocol(&format!("composer:{i}"), &image.data_url) {
            let picture =
                ratatui_image::StatefulImage::<ratatui_image::protocol::StatefulProtocol>::new()
                    .resize(ratatui_image::Resize::Fit(None));
            ratatui::widgets::StatefulWidget::render(picture, rect, buf, state);
        }
        hits.add(rect, Target::ComposerImage(i));
    }
}

/// Shown in place of the composer for an archived Manager session.
pub(crate) const ARCHIVED_MANAGER_NOTE: &str = "Archived Manager session";

fn draw_composer(cx: &Cx, buf: &mut Buffer, r: Rect, hits: &mut HitMap) {
    if cx.app.viewing_archived_manager() {
        put(
            buf,
            r.x + 2,
            r.y + 1,
            ARCHIVED_MANAGER_NOTE,
            cx.st(MUTED, PANEL),
            r.width.saturating_sub(4),
        );
        return;
    }
    // Schedule mode puts its strip in the rows above the card (plan 83).
    let mut r = r;
    if let Some(schedule) = cx.app.schedule_mode() {
        let strip = if schedule.error.is_some() {
            3
        } else if r.width < 100 {
            2
        } else {
            1
        }
        .min(r.height);
        draw_schedule_strip(cx, buf, Rect::new(r.x, r.y, r.width, strip), schedule, hits);
        r = Rect::new(r.x, r.y + strip, r.width, r.height.saturating_sub(strip));
    }
    let inputs = cx.app.pending_inputs();
    let composer = composer_without_pending(r, inputs.len());
    let extra = composer.y - r.y;
    if extra > 0 {
        let visible = (extra - 2) as usize;
        let selected = cx
            .app
            .ui
            .pending_selected
            .unwrap_or(inputs.len() - 1)
            .min(inputs.len() - 1);
        let start = selected
            .saturating_add(1)
            .saturating_sub(visible)
            .min(inputs.len().saturating_sub(visible));
        let held = cx
            .app
            .viewed_id()
            .and_then(|id| cx.app.state.inputs.get(id))
            .is_some_and(|v| v["held"] == true);
        // One filled card, aligned with the composer panel below it.
        let card = Rect::new(r.x + 2, r.y, r.width.saturating_sub(4), extra);
        clear(buf, card, cx.st(MUTED, PANEL));
        // The `Q`/`S` marker sits one cell in from the card edge, one cell of air before the text.
        let mark_x = composer_inner_with(composer, cx.app.composer_ref().images.len()).x - 1;
        let input_x = mark_x + 2;
        let end = card.right().saturating_sub(2);
        if held && card.width >= 15 {
            let label = "Send next";
            let x = end.saturating_sub(width(label) as u16);
            let button = Rect::new(x, r.y, width(label) as u16, 1);
            let enabled = !cx.app.question_pending() && cx.app.writable();
            put(
                buf,
                x,
                r.y,
                label,
                cx.st(
                    if enabled && cx.hovered(button) {
                        PRIMARY
                    } else {
                        MUTED
                    },
                    PANEL,
                ),
                button.width,
            );
            if enabled {
                hits.add(button, Target::PendingNext);
            }
        }
        let queued: Vec<usize> = inputs
            .iter()
            .enumerate()
            .filter(|(_, item)| item["mode"] == "queue")
            .map(|(i, _)| i)
            .collect();
        let up_glyph = cx.t.control("up");
        let down_glyph = if cx.t.opts.ascii { "v" } else { "↓" };
        let remove_glyph = cx.t.structure("close");
        for (line, (idx, item)) in inputs
            .iter()
            .enumerate()
            .skip(start)
            .take(visible)
            .enumerate()
        {
            let text: String = item["parts"]
                .as_array()
                .and_then(|parts| parts.iter().find(|p| p["type"] == "text"))
                .map(|p| {
                    if p["collapsed"] == true {
                        crate::timeline::paste_marker(p["text"].as_str().unwrap_or(""))
                    } else {
                        p["text"].as_str().unwrap_or("").to_owned()
                    }
                })
                .unwrap_or_else(|| "[image]".to_owned());
            let first_line = text.lines().next().unwrap_or("");
            let label = match crate::timeline::origin_tag(item["origin"].as_str()) {
                Some(origin) => format!("{origin}{}{first_line}", cx.sep()),
                None => first_line.to_owned(),
            };
            let queued_row = item["mode"] == "queue";
            let mode = if queued_row { "Q" } else { "S" };
            let selected = cx.app.ui.pending_selected == Some(idx);
            let y = r.y + 1 + line as u16;
            let row_rect = Rect::new(mark_x, y, end.saturating_sub(mark_x), 1);
            let hot = cx.hovered(row_rect);
            let show_actions = selected || hot;
            put(buf, mark_x, y, mode, cx.st(PRIMARY, PANEL), 1);
            let held_suffix = if held { " held" } else { "" };
            let hint = if !selected {
                ""
            } else if queued_row && held {
                "  n send next · enter edit · backspace remove · s steer · shift+↑/↓ move"
            } else if held {
                "  n send next · enter edit · backspace remove · i interrupt · shift+↑/↓ move"
            } else if queued_row {
                "  enter edit · backspace remove · s steer · shift+↑/↓ move"
            } else {
                "  enter edit · backspace remove · i interrupt · shift+↑/↓ move"
            };
            let action_items: Vec<(&str, PendingAction, bool)> = if queued_row {
                let position = queued.iter().position(|i| *i == idx).unwrap_or(0);
                vec![
                    ("Edit", PendingAction::Edit, true),
                    (up_glyph, PendingAction::Up, position > 0),
                    (down_glyph, PendingAction::Down, position + 1 < queued.len()),
                    ("Steer", PendingAction::Steer, true),
                    (remove_glyph, PendingAction::Remove, true),
                ]
            } else {
                vec![
                    ("Edit", PendingAction::Edit, true),
                    ("Interrupt", PendingAction::Interrupt, true),
                    (remove_glyph, PendingAction::Remove, true),
                ]
            };
            let actions_w: usize = action_items
                .iter()
                .map(|(label, _, _)| width(label))
                .sum::<usize>()
                + action_items.len().saturating_sub(1);
            let reserved = width(held_suffix) + if show_actions { actions_w + 2 } else { 0 };
            let text_end = end.saturating_sub(reserved as u16).max(input_x);
            let mut x = put(
                buf,
                input_x,
                y,
                &label,
                cx.st(if selected || hot { PRIMARY } else { MUTED }, PANEL),
                text_end.saturating_sub(input_x),
            );
            x = put(
                buf,
                x,
                y,
                held_suffix,
                cx.st(MUTED, PANEL),
                text_end.saturating_sub(x),
            );
            let hint_end = if show_actions {
                end.saturating_sub(actions_w as u16 + 1)
            } else {
                end
            };
            put(
                buf,
                x,
                y,
                hint,
                cx.st(MUTED, PANEL),
                hint_end.saturating_sub(x),
            );
            if show_actions {
                let mut ax = end.saturating_sub(actions_w as u16);
                for (label, action, enabled) in action_items {
                    let label_w = width(label).max(1) as u16;
                    let rect = Rect::new(ax, y, label_w, 1);
                    let icon_hot = enabled && cx.hovered(rect);
                    let style = if !enabled {
                        cx.st(MUTED, PANEL).add_modifier(Modifier::DIM)
                    } else if icon_hot {
                        cx.st(PRIMARY, PANEL).add_modifier(Modifier::BOLD)
                    } else {
                        cx.st(SECONDARY, PANEL)
                    };
                    put(buf, ax, y, label, style, label_w);
                    if enabled {
                        hits.add(rect, Target::PendingAction(idx, action));
                    }
                    ax += label_w + 1;
                }
            }
        }
    }
    let r = composer;
    if r.height < 8 || r.width < 8 {
        return;
    }
    draw_activity_line(cx, buf, r);
    // A pending start (plan 37): the strip says nothing came back after 10 s and offers Retry; a
    // refusal shows its reason here, not only in a toast.
    let viewed = cx.app.viewed_id().map(str::to_owned);
    let slow = viewed
        .as_deref()
        .and_then(|id| cx.app.ui.pending_turns.get(id))
        .filter(|p| p.key.is_some() && !p.queued && !p.accepted)
        .filter(|p| cx.app.clock.saturating_duration_since(p.started) >= crate::app::PENDING_SLOW);
    let refused = viewed
        .as_deref()
        .and_then(|id| cx.app.ui.pending_failed.get(id))
        .cloned();
    if slow.is_some() || refused.is_some() {
        let (text, tone) = match (&refused, slow) {
            (Some(reason), _) => (
                format!("Continue refused {} {reason}", cx.t.structure("separator")),
                "status.error",
            ),
            (None, _) => ("No answer from Core yet".to_owned(), "status.warning"),
        };
        // A refusal has no Retry beside it, so it may use the whole strip.
        let available = r
            .width
            .saturating_sub(if refused.is_some() { 4 } else { 28 });
        put(
            buf,
            r.x + 2,
            r.y,
            &truncate(
                &format!("{} {text}", if refused.is_some() { "×" } else { "!" }),
                available as usize,
                cx.ell(),
            ),
            cx.st(tone, CANVAS),
            available,
        );
        if refused.is_none() {
            let x = r.right().saturating_sub(24);
            put(buf, x, r.y, "Retry", cx.st(SECONDARY, CANVAS), 5);
            hits.add(Rect::new(x, r.y, 5, 1), Target::Continue);
        }
    } else if let Some((text, tone)) = {
        let running = cx.app.viewed_id().is_some_and(|id| cx.app.is_busy(id));
        cx.app
            .state
            .model
            .selected
            .as_ref()
            .and_then(|v| crate::timeline::session_outcome(v, running))
    } {
        {
            let label = format!("{} {text}", if tone == "error" { "×" } else { "!" });
            let available = r.width.saturating_sub(28);
            if !text.is_empty() {
                put(
                    buf,
                    r.x + 2,
                    r.y,
                    &truncate(&label, available as usize, cx.ell()),
                    cx.st(
                        if tone == "error" {
                            "status.error"
                        } else {
                            "status.warning"
                        },
                        CANVAS,
                    ),
                    available,
                );
            }
            let x = r.right().saturating_sub(24);
            if cx
                .app
                .manifest
                .command("session.continue")
                .is_some_and(|c| cx.app.availability(c).is_ok())
            {
                put(buf, x, r.y, "/continue", cx.st(SECONDARY, CANVAS), 9);
                hits.add(
                    Rect::new(x, r.y, 9, 1),
                    Target::Command("session.continue".into()),
                );
            }
            put(buf, x + 11, r.y, "Inspect", cx.st(SECONDARY, CANVAS), 7);
            hits.add(
                Rect::new(x + 11, r.y, 7, 1),
                Target::Command("app.open_inspector".into()),
            );
        }
    }
    let full_r = r;
    let r = composer_content(r);
    let a = cx.app;
    let ask = a.ask_current().filter(|_| ask_docked(a));
    let typing_here = (a.ui.focus == Focus::Composer
        || (a.ui.focus == Focus::Waiting && ask.is_some()))
        && !a.schedule_mode().is_some_and(|s| s.focused);
    let card_bg = if typing_here {
        PANEL
    } else {
        "surface.composer_unfocused"
    };
    let base = cx.st(PRIMARY, card_bg);
    let comp_view = match ask.as_ref() {
        Some(c) => std::borrow::Cow::Owned(a.ask_input_view(c)),
        None => a.composer_view(),
    };
    let comp = &*comp_view;
    let card = composer_card(r, comp.images.len());
    // Rows: the pill/attachment row, the top padding, the input, a blank row,
    // the control row, the bottom edge and the project strip.
    let panel = Rect::new(
        card.x + 2,
        card.y + 1,
        card.width.saturating_sub(4),
        card.height - 2,
    );
    clear(buf, panel, base);
    hits.add(
        panel,
        if ask.is_some() {
            Target::WaitInput
        } else {
            Target::Composer
        },
    );
    card_edge(
        cx,
        buf,
        panel,
        panel.bottom() - 1,
        cx.t.structure("card_bottom"),
        typing_here,
        card_bg,
    );
    let inner = composer_inner_with(full_r, comp.images.len());
    let input_height = inner.height as usize;
    let cy = r.bottom() - 3;
    // The prompt bar at the card's left edge, only where colour cannot carry
    // focus (ANSI-16 and mono; DESIGN_PLAN D11). Away from the composer it
    // stays as a quiet `text.muted` edge.
    if ask.is_none()
        && matches!(
            cx.t.opts.tier,
            crate::theme::Tier::Ansi16 | crate::theme::Tier::Mono
        )
    {
        let style = if a.ui.focus == Focus::Composer {
            cx.st("interactive.focus", card_bg)
        } else {
            cx.st(MUTED, card_bg)
        };
        for y in inner.y..=cy {
            put(buf, panel.x, y, cx.t.structure("focus_bar"), style, 1);
        }
    }

    // The square attachment thumbnails, with their names above.
    draw_composer_images(
        cx,
        buf,
        Rect::new(r.x, r.y, r.width, card.y.saturating_sub(r.y)),
        &comp.images,
        hits,
    );
    let listening = a.composer_dictation_phase() == crate::dictation::Phase::Recording;
    if listening && comp.is_empty() && a.ui.dictation.preview.trim().is_empty() {
        put(
            buf,
            inner.x,
            inner.y,
            "Listening…",
            cx.st(MUTED, card_bg),
            inner.width,
        );
    }
    // input
    if comp.is_empty() && !listening {
        let ph = if !a.writable() {
            match a.state.connection {
                // The draft is kept and goes out once Core is back (D18).
                ConnectionState::Reconnecting { .. } | ConnectionState::Offline { .. } => {
                    "Reconnecting to Core\u{2026} your draft is kept".replace('\u{2026}', cx.ell())
                }
                ConnectionState::Starting | ConnectionState::Connecting => {
                    "Connecting to Core\u{2026} your draft is kept".replace('\u{2026}', cx.ell())
                }
                _ => format!("Disconnected {} read-only", cx.t.structure("separator")),
            }
        } else if ask.is_some() {
            "Add more details here".to_owned()
        } else if a.viewed_id().is_some_and(|id| a.handing_off(id)) {
            COMPACTING_LOCK.to_owned()
        } else if a.question_pending() {
            QUESTION_LOCK.to_owned()
        } else if a.viewed().is_none() {
            "Message to start a new session".to_owned()
        } else if a.viewed_id().is_some_and(|id| a.is_busy(id)) {
            "Type a message\u{2026} Enter steer \u{b7} Tab queue \u{b7} Alt+Enter interrupt"
                .replace('\u{2026}', cx.ell())
                .replace('\u{b7}', cx.t.structure("separator"))
        } else {
            "Type a message\u{2026}".replace('\u{2026}', cx.ell())
        };
        put(
            buf,
            inner.x,
            inner.y,
            &ph,
            cx.st(MUTED, card_bg),
            inner.width,
        );
    } else if !comp.is_empty() {
        let (rows, (cr, _)) = comp.display_rows(inner.width as usize);
        let first = a.ui.composer_drag.map_or_else(
            || visible_first(rows.len(), cr, input_height),
            |(_, top)| top,
        );
        for (i, row) in rows.iter().skip(first).take(input_height).enumerate() {
            let mut x = inner.x;
            for (text, selected) in row {
                let style = if *selected {
                    base.add_modifier(Modifier::REVERSED)
                } else {
                    base
                };
                x = put(
                    buf,
                    x,
                    inner.y + i as u16,
                    text,
                    style,
                    inner.right().saturating_sub(x),
                );
            }
        }
        if rows.len() > input_height {
            let track = input_height as u32;
            let total = rows.len() as u32;
            let thumb = (track * track).div_ceil(total).clamp(1, track);
            let max_top = (total - track).max(1);
            let travel = track - thumb;
            let offset = (first as u32).min(max_top) * travel / max_top;
            let x = panel.right().saturating_sub(2);
            for y in 0..thumb {
                put(
                    buf,
                    x,
                    inner.y + (offset + y) as u16,
                    cx.t.structure("rail"),
                    cx.st(MUTED, card_bg),
                    1,
                );
            }
        }
    }
    // Selectors and the meter share the control row; each has its own hit
    // target. The right block is sized first: the left side gives way in the
    // order effort → provider → meter → truncated names.
    let avail = panel.width.saturating_sub(6) as usize;
    let busy = a.viewed_id().is_some_and(|i| a.is_busy(i));
    let interrupted = a.term("session.interrupted").unwrap_or(false);
    let session = a.viewed();
    let usage = composer_usage(cx, session);
    let request_model = a
        .state
        .model
        .selected
        .as_ref()
        .and_then(|view| view.latest_request_model())
        .map(|m| m.rsplit('/').next().unwrap_or(&m).to_owned());
    let mut effort_on = true;
    let mut provider_on = true;
    // A new session starts with the build agent until one is chosen.
    let agent_owned = a.current_agent();
    let agent_name = agent_owned.as_str();
    let manager_session = a.viewing_manager_session();
    // `!` is plain text for the Manager, never a shell command.
    let shell_mode = comp.text().starts_with('!') && !manager_session;
    let mut agent_label = if shell_mode {
        "Shell".to_owned()
    } else if manager_session {
        "Manager".to_owned()
    } else {
        text::capitalize(agent_name)
    };
    let reference = a.effective_model(session);
    // Until the catalog reports Core's default, the model is not known yet.
    let (provider, model_name, model_id) = if reference.is_empty() {
        (String::new(), "Select a model".to_owned(), String::new())
    } else {
        model_parts(a, &reference)
    };
    let pending = busy
        .then_some(request_model)
        .flatten()
        .filter(|used| !model_id.is_empty() && used.rsplit('/').next() != Some(model_id.as_str()));
    let mut model_label = match &pending {
        Some(used) => format!(
            "{} {} {} (next call)",
            model_name_for_id(a, used),
            cx.t.structure("arrow"),
            model_name
        ),
        None => model_name.clone(),
    };
    let effort_owned = a.current_effort();
    let effort = if effort_owned.is_empty() {
        "default"
    } else {
        effort_owned.as_str()
    };
    // Right block: `continue`, else the context meter when Core has a reading.
    let (summary, fraction) = usage.as_ref().map_or_else(
        || (String::new(), None),
        |u| (u.summary.clone(), u.fraction),
    );
    let action = if interrupted && !busy {
        Some(("continue", Target::Continue))
    } else {
        None
    };
    use crate::dictation::Phase;
    let dictation = a.composer_dictation_phase();
    let dictation_actions = matches!(
        dictation,
        Phase::Recording | Phase::Stopping | Phase::Transcribing
    );
    let stop_label = if dictation == Phase::Recording {
        "[Stop]"
    } else {
        ""
    };
    let send_label = "[Send]";
    // Labeled, state-aware send actions (Send idle; Interrupt, Queue, Steer while busy) once there is
    // something to send. Their keys come from the manifest; a click runs the same command.
    let send_actions: Vec<(&str, &str)> = if action.is_none()
        && !dictation_actions
        && !shell_mode
        && a.viewed_id().is_some()
        && a.writable()
        && !a.question_pending()
        && (comp.has_text() || !comp.images.is_empty())
    {
        if !busy {
            vec![("[Send]", "session.send")]
        } else if manager_session {
            Vec::new()
        } else {
            vec![
                ("[Interrupt]", "composer.interrupt_send"),
                ("[Queue]", "composer.queue"),
                ("[Steer]", "composer.steer"),
            ]
        }
    } else {
        Vec::new()
    };
    let send_actions_width = send_actions
        .iter()
        .map(|(label, _)| width(label))
        .sum::<usize>()
        + send_actions.len().saturating_sub(1);
    let dictation_width =
        width(stop_label) + usize::from(!stop_label.is_empty()) + width(send_label);
    // In schedule mode (`/schedule`) the new-session composer says what enter does.
    let schedule_hint =
        (a.viewed_id().is_none() && a.schedule_mode().is_some()).then_some("enter schedule");
    let hint_extra = schedule_hint.map_or(0, |hint| width(hint) + 2)
        + if send_actions.is_empty() {
            0
        } else {
            send_actions_width + 2
        };
    let mut meter_on = false;
    let base_right_width = |meter_on: bool| {
        if dictation_actions {
            return dictation_width;
        }
        match action {
            Some((label, _)) => width(label),
            None => {
                width(&summary)
                    + if meter_on {
                        METER_CELLS as usize + 2
                    } else {
                        0
                    }
            }
        }
    };
    let right_width = |meter_on: bool| base_right_width(meter_on) + hint_extra;
    loop {
        let left_width = width(&agent_label)
            + width(&cx.sep())
            + width(&model_label)
            + if effort_on {
                width(&cx.sep()) + width(effort)
            } else {
                0
            }
            + if provider_on && pending.is_none() && !model_id.is_empty() && !provider.is_empty() {
                width(&cx.sep()) + width(&provider)
            } else {
                0
            };
        if left_width + 2 + right_width(meter_on) <= avail {
            break;
        }
        if effort_on {
            effort_on = false;
        } else if provider_on && pending.is_none() && !model_id.is_empty() && !provider.is_empty() {
            provider_on = false;
        } else if meter_on {
            meter_on = false;
        } else {
            // Last resort: keep the agent and the figure, shorten the model.
            let room = avail
                .saturating_sub(width(&agent_label) + width(&cx.sep()) + 2 + right_width(false));
            model_label = match pending.as_deref() {
                Some(used) => pending_model_label(
                    &model_name_for_id(a, used),
                    &model_name,
                    cx.t.structure("arrow"),
                    room,
                    cx.ell(),
                ),
                None => truncate(&model_label, room, cx.ell()),
            };
            if width(&agent_label) + width(&cx.sep()) + width(&model_label) + 2 + right_width(false)
                > avail
            {
                let room = avail.saturating_sub(
                    width(&model_label) + width(&cx.sep()) + 2 + right_width(false),
                );
                agent_label = truncate(&agent_label, room.max(1), cx.ell());
            }
            break;
        }
    }
    let end = panel.right().saturating_sub(2);
    let rw = base_right_width(meter_on) as u16;
    let right_x = end.saturating_sub(rw + hint_extra as u16);
    let summary_x = end.saturating_sub(rw);
    if let Some(hint) = schedule_hint {
        put(
            buf,
            right_x,
            cy,
            hint,
            cx.st(MUTED, card_bg),
            width(hint) as u16,
        );
    }
    if dictation_actions {
        let stop = dictation == Phase::Recording;
        let send = !a.ui.dictation.send_after;
        for (x, label, enabled, target) in [
            (summary_x, stop_label, stop, Target::DictationStop),
            (
                summary_x + width(stop_label) as u16 + u16::from(!stop_label.is_empty()),
                send_label,
                send,
                Target::DictationSend,
            ),
        ] {
            let w = width(label) as u16;
            put(
                buf,
                x,
                cy,
                label,
                cx.st(if enabled { PRIMARY } else { MUTED }, card_bg),
                w,
            );
            if enabled {
                hits.add(Rect::new(x, cy, w, 1), target);
            }
        }
    } else if let Some((label, target)) = action {
        put(buf, summary_x, cy, label, cx.st(MUTED, card_bg), rw);
        hits.add(Rect::new(summary_x, cy, rw, 1), target);
    } else {
        let mut x = summary_x;
        if let (true, Some(fraction)) = (meter_on, fraction) {
            let filled = cx.st(PRIMARY, card_bg).patch(cx.t.agent_style(agent_name));
            crate::paint::meter(
                cx.t,
                buf,
                (x, cy),
                METER_CELLS,
                fraction,
                filled,
                cx.st("border.default", card_bg),
            );
            x += METER_CELLS + 2;
        }
        put(
            buf,
            x,
            cy,
            &summary,
            cx.st(MUTED, card_bg),
            end.saturating_sub(x),
        );
        if usage.is_some() {
            let rect = Rect::new(summary_x, cy, rw, 1);
            hits.add(rect, Target::ComposerContext);
        }
    }
    if !send_actions.is_empty() {
        let mut x = right_x + schedule_hint.map_or(0, |hint| width(hint) + 2) as u16;
        for (label, command) in &send_actions {
            let w = width(label) as u16;
            let rect = Rect::new(x, cy, w, 1);
            let style = if cx.hovered(rect) {
                cx.st(PRIMARY, card_bg).add_modifier(Modifier::BOLD)
            } else {
                cx.st(PRIMARY, card_bg)
            };
            put(buf, x, cy, label, style, w);
            hits.add(rect, Target::Command((*command).to_owned()));
            x += w + 1;
        }
    }
    let selector_end = right_x.saturating_sub(2).max(inner.x);
    // Recording: a red square blinks left of the agent name, which does not move.
    if matches!(
        a.ui.dictation.phase,
        crate::dictation::Phase::Recording | crate::dictation::Phase::Stopping
    ) {
        let lit = cx.t.opts.reduced_motion || (a.frame / 4).is_multiple_of(2);
        let style = cx.st("status.error", card_bg);
        let style = if lit {
            style
        } else {
            style.add_modifier(Modifier::DIM)
        };
        let mark = if cx.t.opts.ascii { "#" } else { "■" };
        put(buf, panel.x, cy, mark, style, 1);
    }
    let mut x = inner.x;
    {
        let show_provider =
            provider_on && pending.is_none() && !model_id.is_empty() && !provider.is_empty();
        let fields: Vec<(String, Target, &str)> = vec![
            (
                agent_label,
                Target::ComposerAgent,
                if manager_session && !shell_mode {
                    "agent.violet"
                } else {
                    PRIMARY
                },
            ),
            (
                model_label,
                Target::ComposerModel,
                if model_id.is_empty() { ACCENT } else { PRIMARY },
            ),
            (effort.to_owned(), Target::ComposerEffort, SECONDARY),
        ];
        let mut first = true;
        for (index, (label, target, token)) in fields.into_iter().enumerate() {
            if shell_mode && index != 0 {
                continue;
            }
            if index == 2 && !effort_on {
                continue;
            }
            if x >= selector_end {
                break;
            }
            if !first {
                x = put(
                    buf,
                    x,
                    cy,
                    &cx.sep(),
                    cx.st(MUTED, card_bg),
                    selector_end - x,
                );
            }
            first = false;
            let start = x;
            let room = selector_end.saturating_sub(x);
            let label = if index == 1 {
                if let (Some(used), true) = (pending.as_deref(), width(&label) > room as usize) {
                    pending_model_label(
                        &model_name_for_id(a, used),
                        &model_name,
                        cx.t.structure("arrow"),
                        room as usize,
                        cx.ell(),
                    )
                } else {
                    truncate(&label, room as usize, cx.ell())
                }
            } else {
                truncate(&label, room as usize, cx.ell())
            };
            let style = if shell_mode {
                cx.st("status.warning", card_bg)
                    .add_modifier(Modifier::BOLD)
            } else if target == Target::ComposerAgent && manager_session {
                cx.st(token, card_bg)
            } else if target == Target::ComposerAgent {
                cx.st(token, card_bg).patch(cx.t.agent_style(agent_name))
            } else {
                cx.st(token, card_bg)
            };
            x = put(buf, x, cy, &label, style, room);
            // The provider is a muted suffix of the same model control: no separate label, and the
            // whole `model · provider` run is one hit target.
            if index == 1 && show_provider && x < selector_end {
                x = put(
                    buf,
                    x,
                    cy,
                    &cx.sep(),
                    cx.st(MUTED, card_bg),
                    selector_end - x,
                );
                x = put(
                    buf,
                    x,
                    cy,
                    &provider,
                    cx.st(MUTED, card_bg),
                    selector_end - x,
                );
            }
            if x > start {
                hits.add(Rect::new(start, cy, x - start, 1), target);
            }
        }
    }
    draw_strip(cx, buf, r, inner.x, hits);
    if busy {
        draw_working(
            cx,
            buf,
            r.x + 2,
            r.bottom() - 1,
            panel.right().saturating_sub(2),
        );
    }
}

/// The old Nexus bottom rule shows context occupancy at rest and activity while running.
fn draw_activity_line(cx: &Cx, buf: &mut Buffer, r: Rect) {
    let y = r.bottom() - 1;
    if let Some(progress) = &cx.app.ui.dictation.download {
        let percent = progress
            .bytes_done
            .saturating_mul(100)
            .checked_div(progress.bytes_total)
            .map(|value| format!("{}%", value.min(100)));
        let line = match percent {
            Some(percent) => format!(
                "Downloading speech model · {percent} · {} / {}",
                human_bytes(progress.bytes_done),
                human_bytes(progress.bytes_total)
            ),
            None => "Downloading speech model …".into(),
        };
        put(
            buf,
            r.x + 2,
            y,
            &line,
            cx.st(ACCENT, CANVAS),
            r.width.saturating_sub(4),
        );
        return;
    }
    let start = r.x + 3;
    let width = r.width.saturating_sub(6);
    let busy = cx.app.viewed_id().is_some_and(|id| cx.app.is_busy(id));
    let usage = composer_usage(cx, cx.app.viewed());
    let fill = usage
        .and_then(|usage| usage.fraction)
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let length = (width as usize / 5).max(1);
    let travel = (width as usize).saturating_sub(length);
    let tick = if cx.t.opts.reduced_motion {
        45
    } else {
        cx.app.frame % 90
    };
    let phase = tick as f64 / 90.0;
    // Fractional head position with a soft-edged (smoothstep) pulse, so the
    // sweep glides between cells instead of stepping a whole cell per frame.
    let pos = travel as f64 * (1.0 - (phase * std::f64::consts::TAU).cos()) / 2.0;
    let accent = cx
        .st(PRIMARY, CANVAS)
        .patch(cx.t.agent_style(&cx.app.current_agent()));
    let rest = cx.st(PANEL, CANVAS);
    let soft = !cx.t.mono();
    let half = length as f64 / 2.0;
    let centre = pos + half;
    for i in 0..width as usize {
        let weight = if busy {
            let near = (1.0 - ((i as f64 + 0.5 - centre).abs() / (half + 1.5))).clamp(0.0, 1.0);
            if soft {
                near * near * (3.0 - 2.0 * near)
            } else if near > 0.0 && (i as f64 + 0.5 - centre).abs() <= half {
                1.0
            } else {
                0.0
            }
        } else if (i as f64) < fill * width as f64 {
            1.0
        } else {
            0.0
        };
        let active = weight > 0.5;
        let glyph = if cx.t.opts.ascii {
            if active && cx.t.mono() {
                "="
            } else {
                "-"
            }
        } else if cx.t.mono() && !active {
            "─"
        } else {
            "━"
        };
        put(
            buf,
            start + i as u16,
            y,
            glyph,
            match (rest.fg, accent.fg) {
                (Some(Color::Rgb(r0, g0, b0)), Some(Color::Rgb(r1, g1, b1))) if busy => {
                    let mix = |a: u8, b: u8| {
                        (f64::from(a) + (f64::from(b) - f64::from(a)) * weight).round() as u8
                    };
                    accent.fg(Color::Rgb(mix(r0, r1), mix(g0, g1), mix(b0, b1)))
                }
                _ if active => accent,
                _ => rest,
            },
            1,
        );
    }
}

fn human_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!("{:.0} MB", bytes as f64 / 1_000_000.0)
    } else if bytes >= 1_000 {
        format!("{:.0} KB", bytes as f64 / 1_000.0)
    } else {
        format!("{bytes} B")
    }
}

/// Cells in the context meter (DESIGN_PLAN.md D11).
const METER_CELLS: u16 = 10;

/// The location strip under the card: a muted icon only for a linked
/// worktree, then path and branch (DESIGN_PLAN.md screenshot refinements).
fn draw_strip(cx: &Cx, buf: &mut Buffer, r: Rect, start: u16, hits: &mut HitMap) {
    let a = cx.app;
    if a.viewing_manager_session() {
        // General has no directory.
        return;
    }
    let project = a.current_project();
    let directory = a.viewed().map(|s| s.directory.clone()).or_else(|| {
        project
            .as_ref()
            .and_then(|p| a.state.model.projects.get(p).map(|p| p.path.clone()))
    });
    let Some(directory) = directory else {
        // No project: keep the row, saying so quietly, rather than leave a blank line.
        put(
            buf,
            start,
            r.bottom() - 1,
            "No project selected",
            cx.st(MUTED, CANVAS),
            r.right().saturating_sub(start).saturating_sub(2),
        );
        return;
    };
    let listing = a
        .viewed()
        .and_then(|s| a.state.worktrees.get(&s.id))
        .or_else(|| {
            project
                .as_ref()
                .and_then(|p| a.state.project_worktrees.get(p))
        });
    let directory = directory.as_str();
    let path = short_home(directory);
    let worktree = listing
        .filter(|listing| {
            listing["session_directory"]
                .as_str()
                .is_none_or(|root| root == directory)
        })
        .and_then(|listing| listing["worktrees"].as_array())
        .and_then(|trees| {
            trees
                .iter()
                .filter(|tree| {
                    tree["path"]
                        .as_str()
                        .is_some_and(|root| std::path::Path::new(directory).starts_with(root))
                })
                .max_by_key(|tree| tree["path"].as_str().map_or(0, str::len))
        });
    let branch = worktree
        .and_then(|tree| tree["branch"].as_str())
        .filter(|b| !b.is_empty() && !crate::app::main_branch(b))
        .map(|b| truncate(b, 24, cx.ell()));
    let linked = worktree.is_some_and(|tree| tree["main"].as_bool() == Some(false));
    let y = r.bottom() - 1;
    let end = r.right().saturating_sub(2);
    let icon = cx.t.control("worktree");
    // Each indicator is absent when its corresponding resource count is zero.
    let (kernels, jobs) = a.resource_counts();
    let tabs = a.browser_tab_count();
    let mut parts = Vec::new();
    let glyph = |unicode: &'static str, ascii: &'static str| {
        if cx.t.opts.ascii {
            ascii
        } else {
            unicode
        }
    };
    if kernels > 0 {
        parts.push((
            format!("{} {kernels}", glyph("λ", "k")),
            "Kernels".to_owned(),
            Target::ComposerResources,
        ));
    }
    if jobs > 0 {
        parts.push((
            format!("$ {jobs}"),
            "Shells".to_owned(),
            Target::ComposerShells,
        ));
    }
    if tabs > 0 {
        parts.push((
            format!("{} {tabs}", glyph("◫", "#")),
            "Browser tabs".to_owned(),
            Target::ComposerBrowserTabs,
        ));
    }
    let subagents = a.view_subagents();
    let total = subagents.len();
    if total > 0 {
        let working = subagents
            .iter()
            .filter(|(_, _, status, _)| crate::app::subagent_active(status))
            .count();
        parts.push((
            format!("{} {working}/{total}", glyph("↳", ">")),
            format!("Subagents, {working} of {total} working"),
            Target::ComposerSubagents,
        ));
    }
    // An icon and a number each, three cells apart, with the word on hover.
    const PART_GAP: u16 = 3;
    let chip_w = parts
        .iter()
        .map(|(label, _, _)| width(label) as u16)
        .sum::<u16>()
        + PART_GAP * (parts.len() as u16).saturating_sub(1);
    let available = end.saturating_sub(start);
    let show_chip = chip_w > 0 && available > chip_w.saturating_add(8);
    let chip_x = start + available.saturating_sub(chip_w) / 2;
    let left_end = if show_chip {
        chip_x.saturating_sub(2)
    } else {
        end
    };
    let icon_w = width(icon).max(1) as u16;
    let reserved = branch.as_ref().map_or(0, |b| width(b) + 2)
        + if linked { usize::from(icon_w) + 1 } else { 0 };
    let room = (left_end.saturating_sub(start) as usize).saturating_sub(reserved);
    let mut path_x = start;
    if linked && start.saturating_add(icon_w) <= left_end {
        let icon_rect = Rect::new(start, y, icon_w, 1);
        let hot = cx.hovered(icon_rect);
        put(
            buf,
            start,
            y,
            icon,
            cx.st(if hot { PRIMARY } else { MUTED }, CANVAS),
            icon_w,
        );
        hits.add(icon_rect, Target::ComposerWorktreeInfo);
        if hot && a.ui.overlay.is_none() && a.ui.dialog.is_none() && a.ui.edit.is_none() {
            draw_tooltip(cx, buf, icon_rect, "Worktree session", hits);
        }
        path_x += icon_w + 1;
    }
    let mut x = put(
        buf,
        path_x,
        y,
        &crate::text::truncate_path_tail(&path, room, cx.ell()),
        cx.st(MUTED, CANVAS),
        left_end.saturating_sub(path_x),
    );
    if a.viewed().is_some() && x > path_x {
        hits.add(
            Rect::new(path_x, y, x - path_x, 1),
            Target::ComposerDirectory,
        );
    }
    if let Some(branch) = &branch {
        let begin = x;
        x = put(
            buf,
            x,
            y,
            &format!("  {branch}"),
            cx.st(SECONDARY, CANVAS),
            left_end.saturating_sub(x),
        );
        if x > begin {
            hits.add(Rect::new(begin, y, x - begin, 1), Target::ComposerWorktree);
        }
    }
    if show_chip {
        let mut x = chip_x;
        let quiet = a.ui.overlay.is_none() && a.ui.dialog.is_none() && a.ui.edit.is_none();
        for (label, help, target) in &parts {
            let area = Rect::new(x, y, width(label) as u16, 1);
            let hot = cx.hovered(area);
            let token = if hot { PRIMARY } else { SECONDARY };
            put(buf, x, y, label, cx.st(token, CANVAS), area.width);
            hits.add(area, target.clone());
            if hot && quiet {
                draw_tooltip(cx, buf, area, help, hits);
            }
            x += area.width + PART_GAP;
        }
    }
}

/// The completion popup: an overlay on the raised surface, as wide as the
/// composer card and left-aligned with it, its bottom edge on the card's top
/// edge. It is drawn after the composer so it covers the timeline without
/// taking layout rows from it. At most eight rows; the selected row takes the
/// selection band and the `▌` focus bar. Command rows are name then muted
/// help; file rows are the name, then the directory muted. The last row is the
/// footer: key hints on the left, `i of N` on the right.
fn draw_completion(cx: &Cx, buf: &mut Buffer, g: &Regions, hits: &mut HitMap) {
    let Some(rows) = cx.app.completion_rows() else {
        return;
    };
    let r = g.composer;
    if r.height < 7 || r.width < 8 {
        return;
    }
    // The block ends where the card's top edge row begins.
    let bottom = r.y + 1;
    let room = bottom.saturating_sub(g.centre.y);
    // One row of the room goes to the footer.
    let shown = (rows.len().min(COMPLETION_ROWS) as u16).min(room.saturating_sub(1));
    if shown == 0 {
        return;
    }
    let height = shown + 1;
    let area = Rect::new(r.x + 2, bottom - height, r.width.saturating_sub(4), height);
    clear(buf, area, cx.st(PRIMARY, RAISED));
    let selected = cx.app.ui.completion.index.min(rows.len() - 1);
    let file = rows
        .first()
        .is_some_and(|row| row.help.is_empty() && !row.value.starts_with('/'));
    let split = |value: &str| -> (String, String) {
        if !file {
            return (value.to_owned(), String::new());
        }
        let trimmed = value.trim_end_matches('/');
        match trimmed.rfind('/') {
            Some(at) => (value[at + 1..].to_owned(), value[..=at].to_owned()),
            None => (value.to_owned(), String::new()),
        }
    };
    let name_width = rows
        .iter()
        .map(|row| width(&split(&row.value).0))
        .max()
        .unwrap_or(0)
        .min(24)
        + 3;
    let start = selected.saturating_sub(shown as usize - 1);
    let band = cx.st(PRIMARY, SELECTED).bg.unwrap_or_default();
    for (offset, (i, row)) in rows
        .iter()
        .enumerate()
        .skip(start)
        .take(shown as usize)
        .enumerate()
    {
        let y = area.y + offset as u16;
        let line = Rect::new(area.x, y, area.width, 1);
        let on = i == selected;
        let base = if on {
            cx.st(PRIMARY, RAISED).bg(band)
        } else {
            cx.st(PRIMARY, RAISED)
        };
        clear(buf, line, base);
        let muted = base.patch(cx.t.fg(MUTED));
        let (name, dir) = split(&row.value);
        let name_style = if row.reason.is_some() {
            muted
        } else if on {
            base.add_modifier(Modifier::BOLD)
        } else {
            base
        };
        let x = put(
            buf,
            area.x + 3,
            y,
            &truncate(&name, name_width - 3, cx.ell()),
            name_style,
            area.width.saturating_sub(3),
        );
        let help_x = area.x + 3 + name_width as u16;
        let help = match &row.reason {
            Some(reason) => format!("{}{}{reason}", row.help, cx.sep()),
            None => row.help.clone(),
        };
        let help = if file { dir } else { help };
        let room = area.right().saturating_sub(help_x + 2) as usize;
        if x < help_x && room > 0 {
            let text = if file {
                truncate_middle(&help, room, cx.ell())
            } else {
                truncate(&help, room, cx.ell())
            };
            put(buf, help_x, y, &text, muted, room as u16);
        }
        hits.add(line, Target::CompletionRow(i));
    }
    // Footer: hints left, position right.
    let y = area.bottom() - 1;
    let key = cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD);
    let muted = cx.st(MUTED, RAISED);
    let end = area.right().saturating_sub(2);
    let count = format!("{} of {}", selected + 1, rows.len());
    let count_x = end.saturating_sub(width(&count) as u16).max(area.x + 3);
    let stop = count_x.saturating_sub(1);
    let mut x = area.x + 3;
    for (i, (k, label)) in [
        ("\u{2191}\u{2193}", "move"),
        (if file { "tab/enter" } else { "tab" }, "accept"),
        ("esc", "close"),
    ]
    .iter()
    .enumerate()
    {
        if i > 0 {
            x = put(buf, x, y, &cx.sep(), muted, stop.saturating_sub(x));
        }
        x = put(buf, x, y, k, key, stop.saturating_sub(x));
        x = put(
            buf,
            x,
            y,
            &format!(" {label}"),
            muted,
            stop.saturating_sub(x),
        );
    }
    put(buf, count_x, y, &count, muted, end.saturating_sub(count_x));
}

/// The inline agent / model / effort list: the completion popup's place, look and footer, with a
/// header (title, filter, match count) and the selected row's detail lines under the rows.
fn draw_inline_list(cx: &Cx, buf: &mut Buffer, g: &Regions, hits: &mut HitMap) {
    let Some(list) = cx.app.inline_list() else {
        return;
    };
    let r = g.composer;
    if r.height < 7 || r.width < 8 {
        return;
    }
    let bottom = r.y + 1;
    let room = bottom.saturating_sub(g.centre.y);
    let total = list.rows.len();
    let selected = cx.app.ui.completion.index.min(total.saturating_sub(1));
    let detail: &[String] = list.rows.get(selected).map_or(&[], |row| &row.detail);
    // Header and footer always; the detail lines go first when the room is short.
    let detail_rows = (detail.len() as u16).min(room.saturating_sub(3));
    let list_room = room.saturating_sub(2 + detail_rows);
    let shown = (total.clamp(1, COMPLETION_ROWS) as u16).min(list_room);
    if shown == 0 {
        return;
    }
    let height = shown + detail_rows + 2;
    let area = Rect::new(r.x + 2, bottom - height, r.width.saturating_sub(4), height);
    clear(buf, area, cx.st(PRIMARY, RAISED));
    hits.add(area, Target::Swallow);
    let base = cx.st(PRIMARY, RAISED);
    let muted = cx.st(MUTED, RAISED);
    let end = area.right().saturating_sub(2);

    // Header: title, `filter: <query>`, `N matches`.
    let matches = format!("{total} {}", if total == 1 { "match" } else { "matches" });
    let matches_x = end.saturating_sub(width(&matches) as u16).max(area.x + 3);
    let mut x = put(
        buf,
        area.x + 3,
        area.y,
        list.kind.title(),
        muted.add_modifier(Modifier::BOLD),
        matches_x.saturating_sub(area.x + 3),
    );
    if !list.query.is_empty() {
        x = put(
            buf,
            x + 2,
            area.y,
            &format!("filter: {}", list.query),
            base,
            matches_x.saturating_sub(x + 3),
        );
    }
    let _ = x;
    put(
        buf,
        matches_x,
        area.y,
        &matches,
        muted,
        end.saturating_sub(matches_x),
    );

    let first = (selected + 1).saturating_sub(shown as usize);
    let first = first.min(total.saturating_sub(shown as usize));
    let model = list.kind == crate::app::InlineKind::Model;
    let band = cx.st(PRIMARY, SELECTED).bg.unwrap_or_default();
    let current_band = cx.st(PRIMARY, PANEL).bg.unwrap_or_default();
    if total == 0 {
        let note = if list.query.is_empty() {
            "Nothing to choose from.".to_owned()
        } else {
            format!("Nothing matches \u{201c}{}\u{201d}.", list.query)
        };
        put(
            buf,
            area.x + 3,
            area.y + 1,
            &note,
            muted,
            area.width.saturating_sub(5),
        );
    }
    let name_width = list
        .rows
        .iter()
        .map(|row| width(&row.label))
        .max()
        .unwrap_or(0)
        .min(32);
    for (offset, (i, row)) in list
        .rows
        .iter()
        .enumerate()
        .skip(first)
        .take(shown as usize)
        .enumerate()
    {
        let y = area.y + 1 + offset as u16;
        let line = Rect::new(area.x, y, area.width, 1);
        let on = i == selected;
        let style = if on {
            base.bg(band)
        } else if row.current {
            base.bg(current_band)
        } else {
            base
        };
        clear(buf, line, style);
        let hint_style = style.patch(cx.t.fg(MUTED));
        let mut x = area.x + 3;
        if model {
            let star = if row.favorite {
                if cx.t.opts.ascii {
                    "+"
                } else {
                    "\u{2605}"
                }
            } else {
                " "
            };
            x = put(buf, x, y, star, style, 1) + 1;
        }
        let hint_w = width(&row.hint) as u16;
        // A model row reads `Model  provider`: the provider follows the name instead of sitting at
        // the right edge, like the composer's `model · provider` control.
        let provider_inline = model && hint_w > 0;
        let hint_x = end.saturating_sub(hint_w).max(x + 1);
        let label_room = if provider_inline {
            (end.saturating_sub(x + 1 + hint_w + 2)).max(1)
        } else {
            (name_width as u16).min(hint_x.saturating_sub(x + 1))
        };
        let label_end = put(
            buf,
            x,
            y,
            &truncate(&row.label, label_room as usize, cx.ell()),
            if on {
                style.add_modifier(Modifier::BOLD)
            } else {
                style
            },
            label_room,
        );
        if provider_inline {
            let hint_room = end.saturating_sub(label_end + 2);
            if hint_room > 0 {
                put(
                    buf,
                    label_end + 2,
                    y,
                    &truncate(&row.hint, hint_room as usize, cx.ell()),
                    hint_style,
                    hint_room,
                );
            }
        } else {
            let hint_room = end.saturating_sub(hint_x);
            if hint_room > 0 {
                put(
                    buf,
                    hint_x,
                    y,
                    &truncate(&row.hint, hint_room as usize, cx.ell()),
                    hint_style,
                    hint_room,
                );
            }
        }
        hits.add(line, Target::CompletionRow(i));
    }
    for (n, text) in detail.iter().take(detail_rows as usize).enumerate() {
        let y = area.y + 1 + shown + n as u16;
        put(
            buf,
            area.x + 3,
            y,
            &truncate(text, area.width.saturating_sub(5) as usize, cx.ell()),
            muted,
            area.width.saturating_sub(5),
        );
    }

    // Footer: hints left, position right.
    let y = area.bottom() - 1;
    let key = base.add_modifier(Modifier::BOLD);
    let count = format!("{} of {}", if total == 0 { 0 } else { selected + 1 }, total);
    let count_x = end.saturating_sub(width(&count) as u16).max(area.x + 3);
    let stop = count_x.saturating_sub(1);
    let mut hints = vec![("\u{2191}\u{2193}", "move"), ("tab/enter", "accept")];
    if model {
        hints.push(("ctrl+f", "favorite"));
    }
    hints.push(("esc", "close"));
    let mut x = area.x + 3;
    for (i, (k, label)) in hints.iter().enumerate() {
        if i > 0 {
            x = put(buf, x, y, &cx.sep(), muted, stop.saturating_sub(x));
        }
        x = put(buf, x, y, k, key, stop.saturating_sub(x));
        x = put(
            buf,
            x,
            y,
            &format!(" {label}"),
            muted,
            stop.saturating_sub(x),
        );
    }
    put(buf, count_x, y, &count, muted, end.saturating_sub(count_x));
}

/// Completion rows the overlay lists before it scrolls.
const COMPLETION_ROWS: usize = 8;

// ============================================================================
// settings view
// ============================================================================

fn on_off(on: bool) -> String {
    if on { "on" } else { "off" }.into()
}

/// One segmented Settings value, fitted to the cells left of the row's label.
struct Segments {
    labels: Vec<String>,
    selected: usize,
    draft: Option<usize>,
    total: u16,
}

/// The row's segmented control, or `None` when it is not a choice/switch or the
/// options cannot fit. Padded options are preferred; bare ones keep small
/// terminals usable.
fn segment_view(cx: &Cx, row: &crate::manifest::Row, room: u16) -> Option<Segments> {
    let (options, current) = cx.app.settings_segments(row)?;
    if options.len() < 2 {
        return None;
    }
    let selected = options
        .iter()
        .position(|option| *option == current)
        .unwrap_or(0);
    let draft = cx
        .app
        .ui
        .settings_edit
        .as_ref()
        .filter(|edit| edit.row == row.id)
        .map(|edit| edit.draft.min(options.len() - 1));
    for padded in [true, false] {
        let labels: Vec<String> = options
            .iter()
            .map(|option| {
                if padded {
                    format!(" {option} ")
                } else {
                    (*option).to_owned()
                }
            })
            .collect();
        let total: usize = labels.iter().map(|label| width(label)).sum();
        if total <= room as usize {
            return Some(Segments {
                labels,
                selected,
                draft,
                total: total as u16,
            });
        }
    }
    None
}

/// Draw the segments, selected one on the NSH selection band, one click per option.
fn draw_segments(
    cx: &Cx,
    buf: &mut Buffer,
    x: u16,
    y: u16,
    seg: &Segments,
    row: usize,
    hits: &mut HitMap,
) {
    let mut x = x;
    for (option, label) in seg.labels.iter().enumerate() {
        let w = width(label) as u16;
        let selected = option == seg.selected;
        let draft = seg.draft == Some(option);
        let mut style = cx.st(
            if selected || draft {
                PRIMARY
            } else {
                SECONDARY
            },
            if selected { SELECTED } else { PANEL },
        );
        if selected {
            style = style.add_modifier(Modifier::BOLD);
        }
        put(buf, x, y, label, style, w);
        if draft {
            let text = label.trim();
            let offset = width(label) - width(label.trim_start());
            put(
                buf,
                x + offset as u16,
                y,
                text,
                style.add_modifier(Modifier::UNDERLINED),
                width(text) as u16,
            );
        }
        hits.add(
            Rect::new(x, y, w, 1),
            Target::SettingsSegment { row, option },
        );
        x = x.saturating_add(w);
    }
}

/// The value shown for a settings row, and whether it is live (wired).
fn manager_text_count(text: Option<&crate::api::ManagerText>) -> String {
    match text {
        None => "loading\u{2026}".into(),
        Some(text) if text.text.is_empty() => "Empty".into(),
        Some(text) => format!(
            "{} characters",
            crate::app::thousands(text.text.chars().count())
        ),
    }
}

fn settings_value(cx: &Cx, row: &crate::manifest::Row) -> (String, bool) {
    let a = cx.app;
    if let Some(n) =
        a.ui.settings_edit
            .as_ref()
            .filter(|e| e.row == row.id)
            .and_then(|e| e.number)
    {
        let shown = if row.id == "context.handoff_percent" && n == 0 {
            "off".to_owned()
        } else if row.id == "context.handoff_percent" {
            format!("{n}%")
        } else {
            n.to_string()
        };
        return (format!("\u{2039} {shown} \u{203a}"), true);
    }
    let live = match row.id.as_str() {
        "tools.defaults" => {
            let disabled: Vec<&str> = a
                .state
                .config
                .as_ref()
                .and_then(|c| c["values"]["tools"]["disabled"].as_array())
                .map(|list| list.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            let off = crate::app::TOOLS
                .iter()
                .filter(|name| disabled.contains(name))
                .count();
            Some(if off == 0 {
                "all on".to_owned()
            } else {
                format!("{off} off")
            })
        }
        "tools.ripgrep_status" => a.ripgrep_status_line(),
        "tools.ripgrep_copy" => Some("enter".into()),
        id if id.starts_with("tools.lsp_copy:") || id.starts_with("tools.lsp_stop:") => {
            Some("enter".into())
        }
        id if id == "lsp.enabled" || id.starts_with("tools.lsp_server:") => {
            a.settings_segments(row).map(|(_, current)| current)
        }
        "tools.lsp_servers" => Some(String::new()),
        "tools.search_status" => a.search_status_lines().into_iter().next(),
        "tools.pwa" => a.settings_segments(row).map(|(_, current)| current),
        "tools.pwa_status" => a.pwa_status_lines().into_iter().next(),
        "browser.status" => a.browser_status_lines().into_iter().next(),
        "browser.chromium" => Some(a.browser_chromium_line()),
        "browser.download" | "browser.clear" => Some("enter".into()),
        "tools.search_start" => Some("enter".into()),
        "manager.enabled" | "manager.mode" | "manager.duplex_url" | "manager.live_warm"
        | "manager.effort" | "manager.model" => a.manager_setting_value(&row.id),
        "manager.privacy" => Some("enter".into()),
        "manager.memory" => Some(manager_text_count(a.ui.manager_memory.as_ref())),
        "manager.soul" => Some(manager_text_count(a.ui.manager_soul.as_ref())),
        "dictation.option_key" => Some(on_off(a.ui.option_key)),
        "about.inspector" | "about.onboarding" => Some("enter".into()),
        "appearance.theme" if a.theme_system => Some("system".into()),
        "appearance.theme" => Some(match a.theme.opts.mode {
            crate::theme::Mode::Dark => "dark".into(),
            crate::theme::Mode::Light => "light".into(),
        }),
        "appearance.monochrome" => Some(on_off(a.theme.mono())),
        "appearance.animations" => Some(on_off(!a.theme.opts.reduced_motion)),
        "notifications.sound" => Some(on_off(a.ui.sound)),
        "notifications.terminal" => Some(a.ui.notify.label().into()),
        "appearance.sidebar" => Some(if a.ui.left_open { "full" } else { "rail" }.into()),
        "appearance.scrollbar" => Some(on_off(a.ui.scrollbar)),
        "appearance.anchor_prompt" => Some(on_off(a.ui.anchor_prompt)),
        "appearance.turn_rail" => Some(on_off(a.ui.turn_rail)),
        "appearance.details" => Some(on_off(a.ui.right_open)),
        "appearance.timeline_detail" => Some(a.ui.detail.label().into()),
        "appearance.time_format" => Some(
            a.state
                .config
                .as_ref()
                .and_then(|c| c["values"]["ui"]["time_format"].as_str())
                .filter(|v| matches!(*v, "12h" | "system"))
                .unwrap_or("24h")
                .into(),
        ),
        "appearance.session_scope" => Some(
            if a.ui.scope_all {
                "all projects"
            } else {
                "this project"
            }
            .into(),
        ),
        "appearance.show_archived" => Some(
            if a.ui.show_archived {
                "shown"
            } else {
                "hidden"
            }
            .into(),
        ),
        "appearance.show_automation_runs" => Some(
            if a.ui.show_automation_runs {
                "shown"
            } else {
                "running only"
            }
            .into(),
        ),
        "mcp.full_definitions" => a
            .state
            .config
            .as_ref()
            .and_then(|c| c["values"]["mcp"]["full_definitions"].as_bool())
            .map(on_off),
        "browser.always_allow_user" => a
            .state
            .config
            .as_ref()
            .and_then(|c| c["values"]["browser"]["always_allow_user"].as_bool())
            .map(on_off),
        "dictation.tts_voice" => Some(crate::text::capitalize(
            a.state
                .config
                .as_ref()
                .and_then(|c| c["values"]["speech"]["voice"].as_str())
                .unwrap_or("default"),
        )),
        "browser.engine"
        | "browser.user_browser"
        | "browser.user_browser_path"
        | "browser.user_browser_profile" => a
            .state
            .config
            .as_ref()
            .and_then(|c| {
                c["values"]["browser"][row.id.split('.').nth(1).unwrap_or_default()].as_str()
            })
            .map(str::to_owned),
        "browser.show_window" => a
            .state
            .config
            .as_ref()
            .and_then(|c| c["values"]["browser"]["show_window"].as_bool())
            .map(on_off),
        "workers.antigravity" => a.state.config.as_ref().map(|c| {
            if c["values"]["workers"]["antigravity"].as_bool() == Some(true) {
                "ACP".to_owned()
            } else {
                "off".to_owned()
            }
        }),
        "context.title_models" => a.state.config.as_ref().map(|c| {
            let list: Vec<&str> = c["values"]["context"]["title_models"]
                .as_array()
                .map(|l| l.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            if list.is_empty() {
                "none · first words".to_owned()
            } else {
                list.join(", ")
            }
        }),
        "context.usage_refresh_minutes" => a
            .state
            .config
            .as_ref()
            .and_then(|c| c["values"]["usage"]["refresh_minutes"].as_u64())
            .map(|value| value.to_string()),
        "context.handoff_percent" => a
            .state
            .config
            .as_ref()
            .and_then(|c| c["values"]["context"]["handoff_percent"].as_u64())
            .map(|value| {
                if value == 0 {
                    "off".to_owned()
                } else {
                    format!("{value}%")
                }
            }),
        "mcp.max_listed_tools" => a
            .state
            .config
            .as_ref()
            .and_then(|c| c["values"]["mcp"]["max_listed_tools"].as_u64())
            .map(|value| value.to_string()),
        "about.versions" => {
            let core = a.state.core.as_ref();
            Some(format!(
                "client {} {sep} Core {} {sep} API {}",
                env!("CARGO_PKG_VERSION"),
                core.map_or("-".into(), |c| c.version.clone()),
                core.and_then(|c| c.api_version)
                    .map_or("unreported".into(), |v| format!("{}.{}", v.major, v.minor)),
                sep = cx.t.structure("separator"),
            ))
        }
        "about.daemon" => Some(a.state.core.as_ref().map_or("-".into(), |c| {
            format!("pid {}{}{}", c.pid, cx.sep(), c.home)
        })),
        "keybindings.list" => Some("enter".into()),
        "providers.page" => Some(a.page_summary("providers")),
        "agents.page" => Some(a.page_summary("agents")),
        "mcp.page" => Some(a.page_summary("mcp")),
        "agents.default_effort" | "agents.default_root" | "tools.default_permission" => {
            let key = match row.id.as_str() {
                "agents.default_root" => "agent",
                "tools.default_permission" => "permission",
                _ => "effort",
            };
            Some(
                a.state
                    .config
                    .as_ref()
                    .and_then(|c| c["values"]["defaults"][key].as_str())
                    .filter(|v| !v.is_empty())
                    .unwrap_or("automatic")
                    .into(),
            )
        }
        "dictation.stt_model" => Some(a.voice_info_value(crate::actions::VoiceTarget::Stt)),
        "dictation.tts_model" => Some(a.voice_info_value(crate::actions::VoiceTarget::Tts)),
        "dictation.stt_download"
        | "dictation.stt_remove"
        | "dictation.tts_download"
        | "dictation.tts_remove" => Some("enter".into()),
        _ => None,
    };
    match live {
        Some(v) => (v, true),
        None => {
            let v = match &row.default {
                Some(toml::Value::String(s)) => s.clone(),
                Some(toml::Value::Boolean(b)) => on_off(*b),
                Some(v) => v.to_string(),
                None => row.options.first().cloned().unwrap_or_default(),
            };
            (v, false)
        }
    }
}

/// Selected Settings rows fill their entire hit area with a neutral gray band.
fn row_band(cx: &Cx, buf: &mut Buffer, r: Rect, token: &str, _focused: bool) -> Style {
    let style = cx.st(token, SELECTED).add_modifier(Modifier::BOLD);
    clear(buf, r, style);
    style
}

/// Settings: a search row, a section rail on the left and the selected
/// section, provider list or agent page on the right. Both clients use the
/// same two-pane structure.
fn draw_settings(cx: &Cx, buf: &mut Buffer, area: Rect, hits: &mut HitMap) {
    use crate::app::{PageLine, SettingsItem, Tone};
    let a = cx.app;
    hits.add(area, Target::Scrim);
    let r = settings_box(area);
    if r.width < 20 || r.height < 8 {
        return;
    }
    let page = a.settings_open_page();
    let title = match page.as_deref() {
        Some(p) => {
            if let Some(kind) = p.strip_prefix("manager/") {
                let label = crate::ui::ManagerTextKind::from_key(kind)
                    .map(|k| k.title())
                    .unwrap_or(kind);
                format!("Settings \u{203a} Manager \u{203a} {label}")
            } else if let Some(name) = p.strip_prefix("agents/") {
                format!("Settings \u{203a} Agents \u{203a} {name}")
            } else {
                let label = a
                    .manifest
                    .settings
                    .section
                    .iter()
                    .find(|s| s.id == p)
                    .map_or(p.to_owned(), |s| s.label.clone());
                format!("Settings \u{203a} {label}")
            }
        }
        None => "Settings".into(),
    };
    let m = modal(cx, buf, area, r, &title, hits);
    let (x, w) = (m.x, m.w);
    let query = a.ui.settings_search.text();
    let search = a.ui.settings_search_active;
    let sy = m.body.y;
    let shortcut = &a.manifest.settings.navigation.search_key;
    let action = if search { "Clear" } else { shortcut };
    let action_w = width(action) as u16;
    let text_w = w.saturating_sub(action_w + 4);
    hits.add(Rect::new(x, sy, w, 1), Target::SettingsSearch);
    if search {
        hits.add(
            Rect::new(x + w - action_w, sy, action_w, 1),
            Target::SettingsSearchClear,
        );
    }
    put(buf, x, sy, "\u{2315}", cx.st(MUTED, RAISED), 1);
    put(
        buf,
        x + w - action_w,
        sy,
        action,
        cx.st(SECONDARY, RAISED),
        action_w,
    );
    let (label, token) = if query.is_empty() {
        ("Search settings\u{2026}", MUTED)
    } else {
        (query.as_str(), PRIMARY)
    };
    let before = a.ui.settings_search.before_cursor();
    let leading = text::truncate_start(before, text_w.saturating_sub(1) as usize, cx.ell());
    let label = if query.is_empty() || !search {
        truncate(label, text_w as usize, cx.ell())
    } else {
        truncate(
            &format!("{leading}{}", &query[before.len()..]),
            text_w as usize,
            cx.ell(),
        )
    };
    put(buf, x + 2, sy, &label, cx.st(token, RAISED), text_w);
    if search && text_w > 0 {
        let at = x + 2 + width(&leading).min(text_w as usize - 1) as u16;
        if let Some(cell) = buf.cell_mut((at, sy)) {
            cell.set_style(cx.st(PRIMARY, RAISED).add_modifier(Modifier::REVERSED));
        }
    }
    for hx in x..x + w {
        put(
            buf,
            hx,
            sy + 1,
            cx.t.structure("rule"),
            cx.st(if search { PRIMARY } else { "border.default" }, RAISED),
            1,
        );
    }
    if search {
        let results = a.settings_search_results();
        let list_y = sy + 3;
        let lines = usize::from(m.hint_y.saturating_sub(list_y + 1));
        let rows = (lines / 2).max(1);
        let selected =
            a.ui.settings_search_row
                .min(results.len().saturating_sub(1));
        let top = (selected + 1).saturating_sub(rows);
        let heading = if query.trim().is_empty() {
            "Type a setting or value to search."
        } else if results.is_empty() {
            "No settings match."
        } else {
            "Search results"
        };
        put(buf, x, list_y - 1, heading, cx.st(MUTED, RAISED), w);
        for (i, result) in results.iter().enumerate().skip(top).take(rows) {
            let y = list_y + ((i - top) * 2) as u16;
            let rect = Rect::new(x, y, w, 2);
            let selected_style = if i == selected {
                Some(row_band(cx, buf, rect, PRIMARY, true))
            } else {
                None
            };
            let style = selected_style.unwrap_or(cx.st(PRIMARY, RAISED));
            let row_item = result
                .row
                .as_deref()
                .and_then(|id| a.settings_row_by_id(id));
            let description = match &row_item {
                Some(row) if !row.note.trim().is_empty() => {
                    format!("{} \u{b7} {}", result.section_label, row.note.trim())
                }
                _ => result.section_label.clone(),
            };
            let value = row_item
                .as_ref()
                .map(|row| settings_value(cx, row).0)
                .unwrap_or_default();
            let value_w = (width(&value) as u16).min(w / 3);
            let label_w = w.saturating_sub(value_w + 5);
            put(
                buf,
                x + 2,
                y,
                &truncate(&result.label, label_w as usize, cx.ell()),
                style,
                label_w,
            );
            if value_w > 0 {
                let value_style = cx.st(SECONDARY, if i == selected { SELECTED } else { RAISED });
                put(
                    buf,
                    x + w - value_w - 1,
                    y,
                    &truncate(&value, value_w as usize, cx.ell()),
                    value_style,
                    value_w,
                );
            }
            let desc_w = w.saturating_sub(4);
            let desc_style = cx.st(SECONDARY, if i == selected { SELECTED } else { RAISED });
            put(
                buf,
                x + 2,
                y + 1,
                &truncate(&description, desc_w as usize, cx.ell()),
                desc_style,
                desc_w,
            );
            hits.add(rect, Target::SettingsSearchResult(i));
        }
        hint_row(
            cx,
            buf,
            &m,
            &[(updown(cx), "result"), ("enter", "jump"), ("esc", "back")],
        );
        return;
    }

    let main_top = sy + 2;
    // At narrow widths the rail would leave too little room for descriptions
    // and values, so it collapses to a single section selector row above the pane.
    let narrow = m.w < 90;
    let nav_w = if narrow {
        0
    } else {
        22u16.min(m.w.saturating_sub(24))
    };
    let content_x = if narrow { m.x } else { m.x + nav_w + 2 };
    let content_w = if narrow {
        m.w
    } else {
        m.w.saturating_sub(nav_w + 2)
    };
    let pad = 2u16;
    let usable = content_w.saturating_sub(pad * 2);
    let page_lines = page.as_deref().map(|_| a.settings_page_lines());
    let page_items = page.as_deref().map(|_| a.settings_page_items());

    // Every row shows its own note beneath its label; only extra runtime detail
    // for the selected row (a disabled reason, status) sits above the key hints.
    let details: Vec<String> = match (&page, &page_lines) {
        (Some(_), Some(_)) => a
            .settings_page_detail()
            .map(|d| vec![d])
            .unwrap_or_default(),
        _ => {
            let items = a.settings_items();
            let rows = a.settings_rows();
            let sel = a.ui.settings_row.min(rows.len().saturating_sub(1));
            rows.get(sel)
                .and_then(|index| items.get(*index))
                .and_then(|item| match item {
                    SettingsItem::Row {
                        row,
                        section_reason,
                    } => Some(
                        a.settings_details(row, section_reason.as_deref())
                            .into_iter()
                            .filter(|line| line.trim() != row.note.trim())
                            .collect(),
                    ),
                    SettingsItem::Heading(_) | SettingsItem::Note(_) => None,
                })
                .unwrap_or_default()
        }
    }
    .into_iter()
    .flat_map(|line| text::wrap(&line, usable as usize))
    .collect::<Vec<_>>();
    let mut details = details;
    let list_top = if narrow { main_top + 1 } else { main_top };
    let available = m.hint_y.saturating_sub(list_top) as usize;
    // Keep status details above the footer and leave the scrolling pane room.
    let max_details = available.saturating_sub(4).min(8);
    if details.len() > max_details {
        if max_details >= 2 {
            let hidden = details.len() - (max_details - 1);
            details.truncate(max_details - 1);
            details.push(format!("\u{2026} {hidden} more lines"));
        } else {
            details.clear();
        }
    }
    let details_h = details.len() as u16;
    let detail_start = m.hint_y.saturating_sub(details_h);
    // One blank row keeps the pane from touching the details or the footer.
    let list_bottom = detail_start.saturating_sub(1).max(list_top);
    let list = Rect::new(m.x, list_top, m.w, list_bottom.saturating_sub(list_top));
    let list_h = list.height as usize;

    let sections = a.settings_sections();
    let nav_sel = a.settings_section_index();
    if narrow {
        // Phone-style compact section selector instead of the left rail.
        let label = a
            .settings_section()
            .map_or("Settings".to_owned(), |s| s.label);
        let rect = Rect::new(content_x, main_top, content_w, 1);
        let style = if a.ui.settings_nav_focus {
            row_band(cx, buf, rect, PRIMARY, true)
        } else {
            cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD)
        };
        let left = if cx.t.opts.ascii { "<" } else { "\u{2039}" };
        let right = if cx.t.opts.ascii { ">" } else { "\u{203a}" };
        let room = content_w.saturating_sub(pad * 2);
        let arrow_w = 2u16;
        let label_room = room.saturating_sub(arrow_w * 2 + 2);
        put(
            buf,
            content_x + pad,
            main_top,
            left,
            cx.st(MUTED, RAISED),
            1,
        );
        put(
            buf,
            content_x + pad + arrow_w,
            main_top,
            &truncate(&label, label_room as usize, cx.ell()),
            style,
            label_room,
        );
        put(
            buf,
            content_x + content_w - pad - 1,
            main_top,
            right,
            cx.st(MUTED, RAISED),
            1,
        );
        hits.add(rect, Target::SettingsSection(nav_sel));
        let total = sections.len();
        if total > 1 {
            hits.add(
                Rect::new(content_x + pad, main_top, arrow_w, 1),
                Target::SettingsSection((nav_sel + total - 1) % total),
            );
            hits.add(
                Rect::new(content_x + content_w - pad - 1, main_top, 1, 1),
                Target::SettingsSection((nav_sel + 1) % total),
            );
        }
    } else {
        // Left: group headings are visual only; hit targets keep the section index.
        let mut rail = Vec::new();
        for group in &a.manifest.settings.rail {
            let members: Vec<_> = sections
                .iter()
                .enumerate()
                .filter(|(_, s)| group.sections.contains(&s.id))
                .collect();
            if members.is_empty() {
                continue;
            }
            if !rail.is_empty() {
                rail.push((None, String::new()));
            }
            if !group.label.is_empty() {
                rail.push((None, group.label.to_uppercase()));
            }
            rail.extend(members.into_iter().map(|(i, s)| (Some(i), s.label.clone())));
        }
        let selected_line = rail
            .iter()
            .position(|(i, _)| *i == Some(nav_sel))
            .unwrap_or(0);
        let nav_top = (selected_line + 1).saturating_sub(list_h);
        for (line, (index, label)) in rail.iter().enumerate().skip(nav_top).take(list_h) {
            let y = list.y + (line - nav_top) as u16;
            let rect = Rect::new(x, y, nav_w, 1);
            let (indent, style) = match index {
                Some(i) if *i == nav_sel && a.ui.settings_nav_focus => {
                    (2, row_band(cx, buf, rect, PRIMARY, true))
                }
                Some(i) if *i == nav_sel => {
                    (2, cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD))
                }
                Some(_) => (2, cx.st(SECONDARY, RAISED)),
                None => (1, cx.st(MUTED, RAISED).add_modifier(Modifier::BOLD)),
            };
            let room = nav_w.saturating_sub(indent + 1);
            put(
                buf,
                x + indent,
                y,
                &truncate(label, room as usize, cx.ell()),
                style,
                room,
            );
            if let Some(i) = index {
                hits.add(rect, Target::SettingsSection(*i));
            }
        }
        // A rule between the rail and the pane.
        let border = cx.t.border_set();
        for y in main_top..m.hint_y.saturating_sub(1) {
            put(
                buf,
                m.x + nav_w,
                y,
                border.vertical_left,
                cx.st("border.default", RAISED),
                1,
            );
        }
    }

    if let Some(edit) = a.ui.manager_edit.as_ref() {
        let note = a.manager_editor_note(edit.kind);
        let (note_lines, buffer_area, status_y) =
            manager_editor_parts(&m, list_top, content_x, usable, &note);
        put(
            buf,
            content_x,
            list_top,
            &truncate(edit.kind.title(), usable as usize, cx.ell()),
            cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD),
            usable,
        );
        for (n, line) in note_lines.iter().enumerate() {
            put(
                buf,
                content_x,
                list_top + 1 + n as u16,
                &truncate(line, usable as usize, cx.ell()),
                cx.st(MUTED, RAISED),
                usable,
            );
        }
        edit.buf.render(buf, buffer_area, cx.t);
        let count = edit.buf.text().chars().count();
        let over = count > edit.limit;
        let prefix = format!(
            "{} / {}",
            crate::app::thousands(count),
            crate::app::thousands(edit.limit)
        );
        let rest = format!(
            " \u{b7} {} \u{b7} ctrl+s save \u{b7} esc back",
            edit.kind.applies_text(&edit.applies)
        );
        let px = put(
            buf,
            content_x,
            status_y,
            &truncate(&prefix, content_w as usize, cx.ell()),
            cx.st(if over { "status.warning" } else { MUTED }, RAISED),
            content_w,
        );
        let remaining = content_w.saturating_sub(px.saturating_sub(content_x));
        put(
            buf,
            px,
            status_y,
            &truncate(&rest, remaining as usize, cx.ell()),
            cx.st(MUTED, RAISED),
            remaining,
        );
        return;
    }

    // Right: the section title and note, then the selected section or page.
    let section = a.settings_section();
    let mut header: Vec<(String, &str, bool)> = Vec::new();
    if let Some(section) = section.as_ref() {
        if !narrow {
            header.push((section.label.clone(), PRIMARY, true));
        }
        if !section.note.trim().is_empty() {
            let wrapped = text::wrap(section.note.trim(), usable as usize);
            header.extend(wrapped.into_iter().take(3).map(|l| (l, MUTED, false)));
        }
        if !header.is_empty() {
            header.push((String::new(), MUTED, false));
        }
    }
    let header_h = (header.len() as u16).min(list.height.saturating_sub(3));
    for (n, (line, token, bold)) in header.iter().take(header_h as usize).enumerate() {
        let mut style = cx.st(token, RAISED);
        if *bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        put(
            buf,
            content_x,
            list.y + n as u16,
            &truncate(line, usable as usize, cx.ell()),
            style,
            usable,
        );
    }
    let list = Rect::new(
        list.x,
        list.y + header_h,
        list.width,
        list.height - header_h,
    );
    let list_h = list.height as usize;
    if let (Some(_), Some(lines), Some(items)) = (&page, &page_lines, &page_items) {
        let sel = items
            .get(a.ui.settings_page_row.min(items.len().saturating_sub(1)))
            .copied();
        let mut display: Vec<Option<usize>> = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            if matches!(line, PageLine::Heading(_) | PageLine::Title(..)) && i > 0 {
                display.push(None);
            }
            display.push(Some(i));
        }
        let sel_row = sel
            .and_then(|i| display.iter().position(|l| *l == Some(i)))
            .unwrap_or(0);
        // A selectable item can own the muted second line below it; keep both on screen.
        let sel_h = sel
            .and_then(|i| {
                lines
                    .get(i + 1)
                    .map(|next| 1 + usize::from(matches!(next, PageLine::Sub(_))))
            })
            .unwrap_or(1);
        let top = (sel_row + sel_h).saturating_sub(list_h);
        let tone = |t: Tone| match t {
            Tone::Muted => MUTED,
            Tone::Secondary => SECONDARY,
            Tone::Warning => "status.warning",
            Tone::Error => "status.error",
        };
        for (li, row) in display.iter().enumerate().skip(top).take(list_h) {
            let y = list.y + (li - top) as u16;
            let Some(i) = row else { continue };
            match &lines[*i] {
                PageLine::Heading(label) => {
                    put(
                        buf,
                        content_x,
                        y,
                        &truncate(&label.to_uppercase(), usable as usize, cx.ell()),
                        cx.st(MUTED, RAISED).add_modifier(Modifier::BOLD),
                        usable,
                    );
                }
                PageLine::Title(label, detail) => {
                    put(
                        buf,
                        content_x,
                        y,
                        &truncate(&label.to_uppercase(), usable as usize, cx.ell()),
                        cx.st(MUTED, RAISED).add_modifier(Modifier::BOLD),
                        usable,
                    );
                    let dw = (width(detail) as u16).min(usable / 2);
                    put(
                        buf,
                        content_x + content_w - pad - dw,
                        y,
                        &truncate(detail, dw as usize, cx.ell()),
                        cx.st(MUTED, RAISED),
                        dw,
                    );
                }
                PageLine::Text(text, t) => {
                    put(
                        buf,
                        content_x,
                        y,
                        &truncate(text, usable as usize, cx.ell()),
                        cx.st(tone(*t), RAISED),
                        usable,
                    );
                }
                PageLine::Sub(text) => {
                    let owner = i.checked_sub(1).and_then(|p| {
                        matches!(lines.get(p), Some(PageLine::Item { .. })).then(|| {
                            let position = items.iter().position(|it| *it == p).unwrap_or(0);
                            (p, position)
                        })
                    });
                    let selected = owner.is_some_and(|(p, _)| Some(p) == sel);
                    let style = cx.st(
                        if selected { SECONDARY } else { MUTED },
                        if selected {
                            "interactive.row_selected"
                        } else {
                            RAISED
                        },
                    );
                    if selected {
                        clear(buf, Rect::new(content_x, y, content_w, 1), style);
                    }
                    let sw = (width(text) as u16).min(usable);
                    put(
                        buf,
                        content_x + content_w - pad - sw,
                        y,
                        &truncate(text, sw as usize, cx.ell()),
                        style,
                        sw,
                    );
                    if let Some((_, position)) = owner {
                        hits.add(
                            Rect::new(content_x, y, content_w, 1),
                            Target::SettingsPageRow(position),
                        );
                    }
                }
                PageLine::Item {
                    label,
                    value,
                    tone: t,
                    action,
                } => {
                    let selected = !a.ui.settings_nav_focus && Some(*i) == sel;
                    let position = items.iter().position(|p| p == i).unwrap_or(0);
                    let (value, disabled) = match action {
                        crate::app::PageAction::Setting(row) => {
                            let reason = a.settings_reason(row, None);
                            let shown = if reason.is_some() {
                                String::new()
                            } else {
                                settings_value(cx, row).0
                            };
                            (shown, reason.is_some())
                        }
                        _ => (value.clone(), false),
                    };
                    let is_link = matches!(action, crate::app::PageAction::OpenUrl(_));
                    let token = if disabled { MUTED } else { PRIMARY };
                    let mut style = if selected {
                        row_band(
                            cx,
                            buf,
                            Rect::new(content_x, y, content_w, 1),
                            token,
                            !a.ui.settings_nav_focus,
                        )
                    } else {
                        cx.st(token, RAISED)
                    };
                    if is_link {
                        style = style.add_modifier(Modifier::UNDERLINED);
                    }
                    let mut vstyle = cx.st(
                        if disabled { MUTED } else { tone(*t) },
                        if selected {
                            "interactive.row_selected"
                        } else {
                            RAISED
                        },
                    );
                    if is_link {
                        vstyle = vstyle.add_modifier(Modifier::UNDERLINED);
                    }
                    if selected {
                        vstyle = vstyle.add_modifier(Modifier::BOLD);
                    }
                    let lw = usable;
                    let vw = (width(&value) as u16).min(lw.saturating_sub(12));
                    put(
                        buf,
                        content_x + pad,
                        y,
                        &truncate(label, (lw - vw).saturating_sub(2) as usize, cx.ell()),
                        style,
                        (lw - vw).saturating_sub(2),
                    );
                    if vw > 0 {
                        put(
                            buf,
                            content_x + content_w - pad - vw,
                            y,
                            &truncate(&value, vw as usize, cx.ell()),
                            vstyle,
                            vw,
                        );
                    }
                    hits.add(
                        Rect::new(content_x, y, content_w, 1),
                        Target::SettingsPageRow(position),
                    );
                }
            }
        }
        draw_modal_scroll_bar(
            cx,
            buf,
            Rect::new(
                content_x + content_w.saturating_sub(1),
                list.y,
                1,
                list.height,
            ),
            top,
            display.len(),
        );
    } else {
        let items = a.settings_items();
        let rows = a.settings_rows();
        let sel = a.ui.settings_row.min(rows.len().saturating_sub(1));
        let sel_item = rows.get(sel).copied();
        let section_label = section.as_ref().map(|s| s.label.as_str());
        let note_w = usable as usize;
        // Lay every item out as a block of lines first, so scrolling can keep
        // the whole selected block (label + note) visible.
        let mut blocks: Vec<(usize, usize, usize)> = Vec::new(); // (item, top, height)
        let mut notes: Vec<Vec<String>> = Vec::new();
        let mut stacked: Vec<Option<String>> = Vec::new();
        let mut at = 0usize;
        for (i, item) in items.iter().enumerate() {
            let (lines, gap) = match item {
                SettingsItem::Heading(label) if Some(label.as_str()) == section_label => {
                    notes.push(Vec::new());
                    stacked.push(None);
                    continue;
                }
                SettingsItem::Heading(_) => (1, 1),
                SettingsItem::Note(_) => (1, 0),
                SettingsItem::Row {
                    row,
                    section_reason,
                } => {
                    let mut wrapped = if row.note.trim().is_empty() {
                        Vec::new()
                    } else {
                        text::wrap(row.note.trim(), note_w)
                    };
                    if row.id == "tools.pwa_status"
                        && a.ui
                            .pwa_service
                            .as_ref()
                            .is_some_and(|s| s["state"] == "running")
                    {
                        if let Some(note) =
                            a.ui.pwa_service
                                .as_ref()
                                .and_then(|s| s["note"].as_str())
                                .filter(|s| !s.is_empty())
                        {
                            wrapped.extend(text::wrap(note, note_w));
                        }
                        if a.ui
                            .pwa_service
                            .as_ref()
                            .and_then(|s| s["url"].as_str())
                            .is_some_and(|url| !url.is_empty())
                        {
                            wrapped.push("Enter copies the URL".into());
                        }
                    }
                    // At narrow widths a long status (repo · state · size) gets its
                    // own line under the note, as Rune's wide rows do.
                    let (value, _wired) = settings_value(cx, row);
                    let disabled = a.settings_reason(row, section_reason.as_deref()).is_some();
                    let shown = if disabled { String::new() } else { value };
                    let fits_inline = shown.is_empty()
                        || (!disabled && segment_view(cx, row, usable).is_some())
                        || (width(&row.label) as u16 + width(&shown) as u16 + 4 <= usable);
                    let stacked_value = (narrow && !fits_inline).then_some(shown);
                    let n = 1 + wrapped.len() + usize::from(stacked_value.is_some());
                    notes.push(wrapped);
                    stacked.push(stacked_value);
                    blocks.push((i, at, n));
                    at += n + 1;
                    continue;
                }
            };
            notes.push(Vec::new());
            stacked.push(None);
            blocks.push((i, at, lines));
            at += lines + gap;
        }
        let sel_block = sel_item.and_then(|i| blocks.iter().find(|b| b.0 == i).copied());
        let top = sel_block.map_or(0, |(_, t, h)| (t + h).saturating_sub(list_h));
        if items.is_empty() {
            put(
                buf,
                content_x,
                list.y,
                if query.is_empty() {
                    "This section has no settings."
                } else {
                    "No settings match."
                },
                cx.st(MUTED, RAISED),
                content_w,
            );
        }
        let (view_top, view_end) = (top, top + list_h);
        for (i, btop, bh) in blocks.iter().copied() {
            if btop + bh <= view_top || btop >= view_end {
                continue;
            }
            // Screen row of line `n` of this block, if it is on screen.
            let line_y = |n: usize| -> Option<u16> {
                let l = btop + n;
                (l >= view_top && l < view_end).then(|| list.y + (l - view_top) as u16)
            };
            match &items[i] {
                SettingsItem::Heading(label) => {
                    if let Some(y) = line_y(0) {
                        put(
                            buf,
                            content_x,
                            y,
                            &truncate(label, usable as usize, cx.ell()),
                            cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD),
                            usable,
                        );
                    }
                }
                SettingsItem::Note(text) => {
                    if let Some(y) = line_y(0) {
                        put(
                            buf,
                            content_x,
                            y,
                            &truncate(text, usable as usize, cx.ell()),
                            cx.st("status.warning", RAISED),
                            usable,
                        );
                    }
                }
                SettingsItem::Row {
                    row,
                    section_reason,
                } => {
                    let position = rows.iter().position(|p| p == &i).unwrap_or(0);
                    let selected = !a.ui.settings_nav_focus && Some(i) == sel_item;
                    let disabled = a.settings_reason(row, section_reason.as_deref()).is_some();
                    let (value, wired) = settings_value(cx, row);
                    let token = if disabled || !wired { MUTED } else { PRIMARY };
                    let bg = if selected {
                        "interactive.row_selected"
                    } else {
                        RAISED
                    };
                    let mut style = cx.st(token, RAISED);
                    for n in 0..bh {
                        let Some(y) = line_y(n) else { continue };
                        let rect = Rect::new(content_x, y, content_w, 1);
                        if selected {
                            let band = row_band(cx, buf, rect, token, true);
                            if n == 0 {
                                style = band;
                            }
                        }
                        // The whole block takes a click; segments drawn
                        // after the label line win over their own cells.
                        hits.add(rect, Target::SettingsRow(position));
                    }
                    for (n, line) in notes[i].iter().enumerate() {
                        if let Some(y) = line_y(n + 1) {
                            put(
                                buf,
                                content_x + pad,
                                y,
                                &truncate(line, note_w, cx.ell()),
                                cx.st(if selected { SECONDARY } else { MUTED }, bg),
                                note_w as u16,
                            );
                        }
                    }
                    let Some(y) = line_y(0) else { continue };
                    let lw = usable;
                    let segments = if disabled {
                        None
                    } else {
                        segment_view(cx, row, lw)
                    };
                    if let Some(seg) = segments {
                        let label_room = lw.saturating_sub(seg.total + 2);
                        put(
                            buf,
                            content_x + pad,
                            y,
                            &truncate(&row.label, label_room as usize, cx.ell()),
                            style,
                            label_room,
                        );
                        draw_segments(
                            cx,
                            buf,
                            content_x + content_w - pad - seg.total,
                            y,
                            &seg,
                            position,
                            hits,
                        );
                    } else {
                        let mut vstyle = cx.st(
                            if row.id == "tools.pwa_status"
                                && a.ui
                                    .pwa_service
                                    .as_ref()
                                    .is_some_and(|s| s["state"] == "failed")
                            {
                                "status.error"
                            } else if wired && !disabled {
                                SECONDARY
                            } else {
                                MUTED
                            },
                            bg,
                        );
                        if selected {
                            vstyle = vstyle.add_modifier(Modifier::BOLD);
                        }
                        if let Some(value) = stacked.get(i).cloned().flatten() {
                            put(
                                buf,
                                content_x + pad,
                                y,
                                &truncate(&row.label, lw as usize, cx.ell()),
                                style,
                                lw,
                            );
                            let value_line = 1 + notes[i].len();
                            if let Some(vy) = line_y(value_line) {
                                let vw = (width(&value) as u16).min(lw);
                                put(
                                    buf,
                                    content_x + pad,
                                    vy,
                                    &truncate(&value, vw as usize, cx.ell()),
                                    vstyle,
                                    vw,
                                );
                            }
                        } else {
                            let value = if disabled { String::new() } else { value };
                            let vw = (width(&value) as u16).min(lw.saturating_sub(12));
                            put(
                                buf,
                                content_x + pad,
                                y,
                                &truncate(
                                    &row.label,
                                    (lw - vw).saturating_sub(2) as usize,
                                    cx.ell(),
                                ),
                                style,
                                (lw - vw).saturating_sub(2),
                            );
                            if vw > 0 {
                                put(
                                    buf,
                                    content_x + content_w - pad - vw,
                                    y,
                                    &truncate(&value, vw as usize, cx.ell()),
                                    vstyle,
                                    vw,
                                );
                            }
                        }
                    }
                }
            }
        }
        draw_modal_scroll_bar(
            cx,
            buf,
            Rect::new(
                content_x + content_w.saturating_sub(1),
                list.y,
                1,
                list.height,
            ),
            top,
            blocks.last().map_or(0, |(_, t, h)| t + h),
        );
    }

    for (offset, line) in details.iter().enumerate() {
        put(
            buf,
            content_x,
            detail_start + offset as u16,
            &truncate(line, usable as usize, cx.ell()),
            cx.st(MUTED, RAISED),
            usable,
        );
    }
    let arrows = if cx.t.opts.ascii { ">" } else { "\u{2192}" };
    let both = if cx.t.opts.ascii {
        "<>"
    } else {
        "\u{2190}\u{2192}"
    };
    let left = if cx.t.opts.ascii { "<" } else { "\u{2190}" };
    let hints: Vec<(&str, &str)> = if a.ui.settings_nav_focus {
        vec![
            (updown(cx), "section"),
            ("enter", "focus"),
            ("esc", "close"),
        ]
    } else if let Some(edit) = a.ui.settings_edit.as_ref() {
        if edit.tools {
            vec![(both, "tool"), ("enter", "toggle"), ("esc", "done")]
        } else {
            vec![(both, "choose"), ("enter", "set"), ("esc", "cancel")]
        }
    } else if let Some(page) = page.as_deref() {
        if page.starts_with("agents/") {
            vec![
                ("enter", "select"),
                (arrows, "effort"),
                ("d", "remove"),
                ("K/J", "reorder"),
                (left, "sections"),
                ("esc", "back"),
            ]
        } else if page == "agents" || page == "providers" || page == "mcp" {
            vec![("enter", "open"), ("esc", "back")]
        } else {
            vec![("enter", "select"), ("esc", "back")]
        }
    } else {
        vec![(updown(cx), "move"), ("enter", "change"), ("esc", "back")]
    };
    hint_row(cx, buf, &m, &hints);
    let count = format!("{} sections", sections.len());
    put(
        buf,
        r.right().saturating_sub(width(&count) as u16 + 2),
        m.hint_y,
        &count,
        cx.st(MUTED, RAISED),
        width(&count) as u16,
    );
    if a.ui.provider_connect_picker {
        draw_provider_connect_picker(cx, buf, area, hits);
    }
    if let Some(id) = a.ui.provider_detail.as_deref() {
        draw_provider_detail(cx, buf, area, hits, id);
    }
    if let Some(key) = a.ui.mcp_detail.as_ref() {
        draw_mcp_detail(cx, buf, area, hits, key);
    }
}

/// The picker of providers not yet connected, over Settings. Choosing one opens
/// that provider's detail modal.
fn draw_provider_connect_picker(cx: &Cx, buf: &mut Buffer, area: Rect, hits: &mut HitMap) {
    use crate::app::{PageLine, Tone};
    let a = cx.app;
    let lines = a.provider_connect_lines();
    let items = a.provider_connect_items();
    let height = (lines.len() as u16 + 6).clamp(10, 22);
    let r = modal_box(area, MODAL_MEDIUM, height);
    if r.width < 20 || r.height < 8 {
        return;
    }
    hits.add(area, Target::Scrim);
    let m = modal(cx, buf, area, r, "Connect provider", hits);
    let sel = items
        .get(a.ui.provider_connect_row.min(items.len().saturating_sub(1)))
        .copied();
    let list_h = m.hint_y.saturating_sub(m.body.y).saturating_sub(1) as usize;
    let sel_row = sel
        .and_then(|i| items.iter().position(|p| *p == i))
        .unwrap_or(0);
    let top = (sel_row + 1).saturating_sub(list_h.max(1));
    let tone = |t: Tone| match t {
        Tone::Muted => MUTED,
        Tone::Secondary => SECONDARY,
        Tone::Warning => "status.warning",
        Tone::Error => "status.error",
    };
    for (li, line) in lines.iter().enumerate().skip(top).take(list_h) {
        let y = m.body.y + (li - top) as u16;
        match line {
            PageLine::Text(text, t) => {
                put(
                    buf,
                    m.x,
                    y,
                    &truncate(text, m.w as usize, cx.ell()),
                    cx.st(tone(*t), RAISED),
                    m.w,
                );
            }
            PageLine::Item {
                label,
                value,
                tone: t,
                ..
            } => {
                let selected = sel == Some(li);
                let style = if selected {
                    row_band(cx, buf, Rect::new(m.x, y, m.w, 1), PRIMARY, true)
                } else {
                    cx.st(PRIMARY, RAISED)
                };
                let mut vstyle = cx.st(
                    tone(*t),
                    if selected {
                        "interactive.row_selected"
                    } else {
                        RAISED
                    },
                );
                if selected {
                    vstyle = vstyle.add_modifier(Modifier::BOLD);
                }
                let lw = m.w.saturating_sub(2);
                let vw = (width(value) as u16).min(lw.saturating_sub(12));
                put(
                    buf,
                    m.x + 2,
                    y,
                    &truncate(label, (lw - vw).saturating_sub(2) as usize, cx.ell()),
                    style,
                    (lw - vw).saturating_sub(2),
                );
                put(
                    buf,
                    m.x + m.w - vw,
                    y,
                    &truncate(value, vw as usize, cx.ell()),
                    vstyle,
                    vw,
                );
                let position = items.iter().position(|p| *p == li).unwrap_or(0);
                hits.add(
                    Rect::new(m.x, y, m.w, 1),
                    Target::ProviderConnectRow(position),
                );
            }
            _ => {}
        }
    }
    hint_row(cx, buf, &m, &[("enter", "select"), ("esc", "close")]);
}

/// One provider's connection and sign-in actions, over Settings. Each provider
/// row on the Providers page opens this modal; the page itself stays a list.
fn draw_provider_detail(cx: &Cx, buf: &mut Buffer, area: Rect, hits: &mut HitMap, id: &str) {
    use crate::app::{PageLine, Tone};
    let a = cx.app;
    let label = a
        .state
        .providers
        .iter()
        .find(|p| p["id"].as_str() == Some(id))
        .and_then(|p| p["label"].as_str())
        .unwrap_or(id);
    let lines = a.provider_detail_lines(id);
    let items = a.provider_detail_items(id);
    let height = (lines.len() as u16 + 6).clamp(10, 22);
    let r = modal_box(area, MODAL_MEDIUM, height);
    if r.width < 20 || r.height < 8 {
        return;
    }
    hits.add(area, Target::Scrim);
    let m = modal(cx, buf, area, r, label, hits);
    let sel = items
        .get(a.ui.provider_detail_row.min(items.len().saturating_sub(1)))
        .copied();
    let mut display: Vec<Option<usize>> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if matches!(line, PageLine::Heading(_) | PageLine::Title(..)) && i > 0 {
            display.push(None);
        }
        display.push(Some(i));
    }
    let list_h = m.hint_y.saturating_sub(m.body.y).saturating_sub(1) as usize;
    let sel_row = sel
        .and_then(|i| display.iter().position(|l| *l == Some(i)))
        .unwrap_or(0);
    let top = (sel_row + 1).saturating_sub(list_h.max(1));
    let tone = |t: Tone| match t {
        Tone::Muted => MUTED,
        Tone::Secondary => SECONDARY,
        Tone::Warning => "status.warning",
        Tone::Error => "status.error",
    };
    for (li, row) in display.iter().enumerate().skip(top).take(list_h) {
        let y = m.body.y + (li - top) as u16;
        let Some(i) = row else { continue };
        match &lines[*i] {
            PageLine::Heading(text) => {
                put(
                    buf,
                    m.x,
                    y,
                    &truncate(&text.to_uppercase(), m.w as usize, cx.ell()),
                    cx.st(MUTED, RAISED).add_modifier(Modifier::BOLD),
                    m.w,
                );
            }
            PageLine::Title(text, detail) => {
                put(
                    buf,
                    m.x,
                    y,
                    &truncate(&text.to_uppercase(), m.w as usize, cx.ell()),
                    cx.st(MUTED, RAISED).add_modifier(Modifier::BOLD),
                    m.w,
                );
                let dw = (width(detail) as u16).min(m.w / 2);
                put(
                    buf,
                    m.x + m.w - dw,
                    y,
                    &truncate(detail, dw as usize, cx.ell()),
                    cx.st(MUTED, RAISED),
                    dw,
                );
            }
            PageLine::Text(text, t) => {
                put(
                    buf,
                    m.x,
                    y,
                    &truncate(text, m.w as usize, cx.ell()),
                    cx.st(tone(*t), RAISED),
                    m.w,
                );
            }
            PageLine::Sub(text) => {
                put(
                    buf,
                    m.x + 2,
                    y,
                    &truncate(text, m.w.saturating_sub(2) as usize, cx.ell()),
                    cx.st(MUTED, RAISED),
                    m.w.saturating_sub(2),
                );
            }
            PageLine::Item {
                label,
                value,
                tone: t,
                action,
            } => {
                let selected = Some(*i) == sel;
                let position = items.iter().position(|p| p == i).unwrap_or(0);
                let is_link = matches!(action, crate::app::PageAction::OpenUrl(_));
                let mut style = if selected {
                    row_band(cx, buf, Rect::new(m.x, y, m.w, 1), PRIMARY, true)
                } else {
                    cx.st(PRIMARY, RAISED)
                };
                if is_link {
                    style = style.add_modifier(Modifier::UNDERLINED);
                }
                let mut vstyle = cx.st(
                    tone(*t),
                    if selected {
                        "interactive.row_selected"
                    } else {
                        RAISED
                    },
                );
                if is_link {
                    vstyle = vstyle.add_modifier(Modifier::UNDERLINED);
                }
                if selected {
                    vstyle = vstyle.add_modifier(Modifier::BOLD);
                }
                let lw = m.w.saturating_sub(2);
                let vw = (width(value) as u16).min(lw.saturating_sub(12));
                put(
                    buf,
                    m.x + 2,
                    y,
                    &truncate(label, (lw - vw).saturating_sub(2) as usize, cx.ell()),
                    style,
                    (lw - vw).saturating_sub(2),
                );
                put(
                    buf,
                    m.x + m.w - vw,
                    y,
                    &truncate(value, vw as usize, cx.ell()),
                    vstyle,
                    vw,
                );
                hits.add(
                    Rect::new(m.x, y, m.w, 1),
                    Target::ProviderDetailRow(position),
                );
            }
        }
    }
    hint_row(cx, buf, &m, &[("enter", "select"), ("esc", "close")]);
}

/// One MCP server's actions, over Settings. Each server on the MCP page opens this modal (NSH: `McpDetailModal`).
fn draw_mcp_detail(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    hits: &mut HitMap,
    key: &crate::app::McpKey,
) {
    use crate::app::{PageLine, Tone};
    let a = cx.app;
    let label = key.name.as_str();
    let lines = a.mcp_detail_lines(key);
    let items = a.mcp_detail_items(key);
    let height = (lines.len() as u16 + 6).clamp(10, 22);
    let r = modal_box(area, MODAL_MEDIUM, height);
    if r.width < 20 || r.height < 8 {
        return;
    }
    hits.add(area, Target::Scrim);
    let m = modal(cx, buf, area, r, label, hits);
    let sel = items
        .get(a.ui.mcp_detail_row.min(items.len().saturating_sub(1)))
        .copied();
    let mut display: Vec<Option<usize>> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if matches!(line, PageLine::Heading(_) | PageLine::Title(..)) && i > 0 {
            display.push(None);
        }
        display.push(Some(i));
    }
    let list_h = m.hint_y.saturating_sub(m.body.y).saturating_sub(1) as usize;
    let sel_row = sel
        .and_then(|i| display.iter().position(|l| *l == Some(i)))
        .unwrap_or(0);
    let top = (sel_row + 1).saturating_sub(list_h.max(1));
    let tone = |t: Tone| match t {
        Tone::Muted => MUTED,
        Tone::Secondary => SECONDARY,
        Tone::Warning => "status.warning",
        Tone::Error => "status.error",
    };
    for (li, row) in display.iter().enumerate().skip(top).take(list_h) {
        let y = m.body.y + (li - top) as u16;
        let Some(i) = row else { continue };
        match &lines[*i] {
            PageLine::Heading(text) => {
                put(
                    buf,
                    m.x,
                    y,
                    &truncate(&text.to_uppercase(), m.w as usize, cx.ell()),
                    cx.st(MUTED, RAISED).add_modifier(Modifier::BOLD),
                    m.w,
                );
            }
            PageLine::Title(text, detail) => {
                put(
                    buf,
                    m.x,
                    y,
                    &truncate(&text.to_uppercase(), m.w as usize, cx.ell()),
                    cx.st(MUTED, RAISED).add_modifier(Modifier::BOLD),
                    m.w,
                );
                let dw = (width(detail) as u16).min(m.w / 2);
                put(
                    buf,
                    m.x + m.w - dw,
                    y,
                    &truncate(detail, dw as usize, cx.ell()),
                    cx.st(MUTED, RAISED),
                    dw,
                );
            }
            PageLine::Text(text, t) => {
                put(
                    buf,
                    m.x,
                    y,
                    &truncate(text, m.w as usize, cx.ell()),
                    cx.st(tone(*t), RAISED),
                    m.w,
                );
            }
            PageLine::Sub(text) => {
                put(
                    buf,
                    m.x + 2,
                    y,
                    &truncate(text, m.w.saturating_sub(2) as usize, cx.ell()),
                    cx.st(MUTED, RAISED),
                    m.w.saturating_sub(2),
                );
            }
            PageLine::Item {
                label,
                value,
                tone: t,
                action,
            } => {
                let selected = Some(*i) == sel;
                let position = items.iter().position(|p| p == i).unwrap_or(0);
                let is_link = matches!(action, crate::app::PageAction::OpenUrl(_));
                let mut style = if selected {
                    row_band(cx, buf, Rect::new(m.x, y, m.w, 1), PRIMARY, true)
                } else {
                    cx.st(PRIMARY, RAISED)
                };
                if is_link {
                    style = style.add_modifier(Modifier::UNDERLINED);
                }
                let mut vstyle = cx.st(
                    tone(*t),
                    if selected {
                        "interactive.row_selected"
                    } else {
                        RAISED
                    },
                );
                if is_link {
                    vstyle = vstyle.add_modifier(Modifier::UNDERLINED);
                }
                if selected {
                    vstyle = vstyle.add_modifier(Modifier::BOLD);
                }
                let lw = m.w.saturating_sub(2);
                let vw = (width(value) as u16).min(lw.saturating_sub(12));
                put(
                    buf,
                    m.x + 2,
                    y,
                    &truncate(label, (lw - vw).saturating_sub(2) as usize, cx.ell()),
                    style,
                    (lw - vw).saturating_sub(2),
                );
                put(
                    buf,
                    m.x + m.w - vw,
                    y,
                    &truncate(value, vw as usize, cx.ell()),
                    vstyle,
                    vw,
                );
                hits.add(Rect::new(m.x, y, m.w, 1), Target::McpDetailRow(position));
            }
        }
    }
    hint_row(cx, buf, &m, &[("enter", "select"), ("esc", "close")]);
}

/// One modal: the scrim over everything drawn so far, then a borderless
/// `surface.raised` block (DESIGN_PLAN.md D13) with 2 cells of padding left
/// and right and 1 row top and bottom. Inside: the bold title row, a blank
/// row, the body, a blank row, and the key-hint row (including Esc).
struct Modal {
    /// The whole block, padding included.
    r: Rect,
    /// Left edge and width of the content inside the padding.
    x: u16,
    w: u16,
    /// Body rows: after the title and its blank row, before the hint row's
    /// blank row.
    body: Rect,
    /// The key-hint row (the last row inside).
    hint_y: u16,
}

impl Modal {
    fn of(r: Rect) -> Self {
        Self {
            r,
            x: r.x + 2,
            w: r.width.saturating_sub(4),
            body: Rect::new(
                r.x + 2,
                r.y + 3,
                r.width.saturating_sub(4),
                r.height.saturating_sub(6),
            ),
            hint_y: r.bottom().saturating_sub(2),
        }
    }

    /// A bordered popup anchored above a location-line chip.
    fn popup(r: Rect) -> Self {
        Self {
            r,
            x: r.x + 2,
            w: r.width.saturating_sub(4),
            body: Rect::new(
                r.x + 2,
                r.y + 1,
                r.width.saturating_sub(4),
                r.height.saturating_sub(3),
            ),
            hint_y: r.bottom().saturating_sub(2),
        }
    }
}

fn modal(cx: &Cx, buf: &mut Buffer, area: Rect, r: Rect, title: &str, hits: &mut HitMap) -> Modal {
    paint::scrim(cx.t, buf, area);
    clear(buf, r, cx.st(PRIMARY, RAISED));
    hits.add(r, Target::Swallow);
    let m = Modal::of(r);
    let tw = m.w;
    put(
        buf,
        m.x,
        r.y + 1,
        &truncate(title, tw as usize, cx.ell()),
        cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD),
        tw,
    );
    m
}

/// A selected modal row: bold text on the full-width gray fill, no left bar.
fn band(cx: &Cx, buf: &mut Buffer, m: &Modal, y: u16, token: &str) -> Style {
    let rr = Rect::new(m.r.x + 1, y, m.r.width.saturating_sub(2), 1);
    let style = cx.st(token, SELECTED).add_modifier(Modifier::BOLD);
    clear(buf, rr, style);
    style
}

/// A section heading inside a modal: UPPERCASE, bold, muted.
fn heading(cx: &Cx, buf: &mut Buffer, m: &Modal, y: u16, label: &str) {
    put(
        buf,
        m.x,
        y,
        &truncate(&label.to_uppercase(), m.w as usize, cx.ell()),
        cx.st(MUTED, RAISED).add_modifier(Modifier::BOLD),
        m.w,
    );
}

/// Key hints on the modal's last row: bold key, muted label, `·` between.
/// When the row is narrow, lower-priority middle hints are dropped whole; the
/// first hint and the last one (`esc back` / `esc close`) always stay.
fn hint_row(cx: &Cx, buf: &mut Buffer, m: &Modal, hints: &[(&str, &str)]) -> u16 {
    let muted = cx.st(MUTED, RAISED);
    let key = cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD);
    let sep = cx.sep();
    let sep_w = width(&sep);
    let hint_w = |(k, label): (&str, &str)| width(k) + 1 + width(label);
    let avail = m.w as usize;
    let total: usize =
        hints.iter().map(|h| hint_w(*h)).sum::<usize>() + sep_w * hints.len().saturating_sub(1);
    let fitted: Vec<(&str, &str)> = if total <= avail || hints.len() <= 1 {
        hints.to_vec()
    } else {
        // The last hint (`esc back` / `esc close`) always stays. Middle hints
        // are dropped whole, lowest priority first (composite mode hints, then
        // single-key toggles, then named actions), widest first within a tier,
        // until the row fits; the first hint is dropped only if it cannot
        // share the row with the last one.
        let priority = |(k, _): (&str, &str)| {
            if k.contains('/') || k.chars().any(|c| c.is_ascii_digit()) {
                0
            } else if k.len() == 1 || k == "space" {
                1
            } else {
                2
            }
        };
        let mut drop = vec![false; hints.len()];
        let mut total = total;
        while total > avail {
            let lowest = (1..hints.len() - 1).filter(|&i| !drop[i]).min_by_key(|&i| {
                (
                    priority(hints[i]),
                    std::cmp::Reverse(hint_w(hints[i])),
                    std::cmp::Reverse(i),
                )
            });
            let Some(i) = lowest else { break };
            drop[i] = true;
            total = total.saturating_sub(hint_w(hints[i]) + sep_w);
        }
        let last = hints[hints.len() - 1];
        if total > avail && hint_w(last) + sep_w + hint_w(hints[0]) > avail {
            drop[0] = true;
        }
        hints
            .iter()
            .enumerate()
            .filter_map(|(i, h)| (!drop[i]).then_some(*h))
            .collect()
    };
    let mut x = m.x;
    for (i, (k, label)) in fitted.iter().enumerate() {
        if i > 0 {
            x = put(
                buf,
                x,
                m.hint_y,
                &sep,
                muted,
                m.r.right().saturating_sub(x + 2),
            );
        }
        x = put(buf, x, m.hint_y, k, key, m.r.right().saturating_sub(x + 2));
        x = put(
            buf,
            x,
            m.hint_y,
            &format!(" {label}"),
            muted,
            m.r.right().saturating_sub(x + 2),
        );
    }
    x
}

fn updown(cx: &Cx) -> &'static str {
    if cx.t.opts.ascii {
        "up/down"
    } else {
        "\u{2191}\u{2193}"
    }
}

fn leftright(cx: &Cx) -> &'static str {
    if cx.t.opts.ascii {
        "left/right"
    } else {
        "\u{2190}\u{2192}"
    }
}

fn review_arrow(cx: &Cx) -> &'static str {
    if cx.t.opts.ascii {
        "->"
    } else {
        "\u{2192}"
    }
}

/// The block for a modal of `width` and `height` cells: centred, within 2
/// cells of each edge and at most 70% of the frame high.
const MODAL_SMALL: u16 = 60;
const MODAL_MEDIUM: u16 = 72;
const MODAL_LARGE: u16 = 88;

fn modal_box(area: Rect, width: u16, height: u16) -> Rect {
    paint::modal_rect(area, width, height)
}

pub(crate) fn settings_box(area: Rect) -> Rect {
    paint::modal_rect_capped(area, 120, 100, 90)
}

fn palette_box(area: Rect) -> Rect {
    modal_box(area, MODAL_MEDIUM, 22)
}

/// The `(x, width)` of a Resources popup: left edge on the clicked chip;
/// if that would overflow the right edge, right edge on the chip's right edge,
/// clamped into the screen.
fn resources_popup_geometry(area: Rect, anchor: Rect) -> (u16, u16) {
    let base = 70.min(area.width.saturating_sub(2)).max(1);
    let max_x = area.right().saturating_sub(base).max(area.x);
    let x = if anchor.x + base <= area.right() {
        anchor.x
    } else {
        anchor.right().saturating_sub(base)
    };
    (x.clamp(area.x, max_x), base)
}

/// Content width of a Resources list: the centred modal or the chip popup.
fn resources_inner_width(area: Rect, anchor: Option<Rect>, switches: bool) -> usize {
    let frame_w = match anchor {
        Some(anchor) => resources_popup_geometry(area, anchor).1,
        None => modal_box(area, MODAL_LARGE, 10).width,
    };
    (frame_w.saturating_sub(4) as usize)
        .saturating_sub(entry_indent(switches))
        .max(1)
}

/// Body rows shown in a Resources popup before it scrolls.
fn resources_popup_page(area: Rect, anchor: Rect) -> usize {
    (anchor.y.saturating_sub(area.y).min(40))
        .saturating_sub(3)
        .max(1) as usize
}

/// Draws the shared raised bordered popover frame with a bold title line.
fn draw_popup_frame(
    cx: &Cx,
    buf: &mut Buffer,
    b: Rect,
    title: &str,
    title_note: Option<&str>,
    hits: &mut HitMap,
) {
    clear(buf, b, cx.st(PRIMARY, RAISED));
    hits.add(b, Target::Swallow);
    let border = cx.t.border_set();
    let style = cx.st("border.default", RAISED);
    for x in b.x + 1..b.right().saturating_sub(1) {
        put(buf, x, b.y, border.horizontal_top, style, 1);
        put(buf, x, b.bottom() - 1, border.horizontal_bottom, style, 1);
    }
    for y in b.y + 1..b.bottom().saturating_sub(1) {
        put(buf, b.x, y, border.vertical_left, style, 1);
        put(buf, b.right() - 1, y, border.vertical_right, style, 1);
    }
    for (x, y, glyph) in [
        (b.x, b.y, border.top_left),
        (b.right() - 1, b.y, border.top_right),
        (b.x, b.bottom() - 1, border.bottom_left),
        (b.right() - 1, b.bottom() - 1, border.bottom_right),
    ] {
        put(buf, x, y, glyph, style, 1);
    }
    let room = b.width.saturating_sub(4);
    let end = b.x + 2 + room;
    let x = put(
        buf,
        b.x + 2,
        b.y,
        &truncate(&format!(" {title} "), room as usize, cx.ell()),
        cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD),
        room,
    );
    if let Some(note) = title_note {
        if x < end {
            put(
                buf,
                x,
                b.y,
                &truncate(&format!("{note} "), (end - x) as usize, cx.ell()),
                cx.st(MUTED, RAISED).add_modifier(Modifier::BOLD),
                end - x,
            );
        }
    }
}

/// The bordered frame of a Resources popup, anchored above a chip.
#[allow(clippy::too_many_arguments)] // Popup layout needs the frame, anchor, title, row count and hit map.
fn resource_popup_frame(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    anchor: Rect,
    title: &str,
    title_note: Option<&str>,
    rows: usize,
    hits: &mut HitMap,
) -> Option<Rect> {
    let bottom = anchor.y.min(area.bottom());
    let max_h = bottom.saturating_sub(area.y);
    if max_h < 4 {
        return None;
    }
    let (x, w) = resources_popup_geometry(area, anchor);
    let h = ((rows + 3) as u16).clamp(6, 40).min(max_h);
    let b = Rect::new(x, bottom - h, w, h);
    draw_popup_frame(cx, buf, b, title, title_note, hits);
    Some(b)
}

/// The anchored Turn details popover: right-aligned with the footer, placed
/// above or below as space allows, without a scrim or layout shift.
fn draw_turn_details(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    hits: &mut HitMap,
    timeline: &crate::timeline::Timeline,
) -> Option<(Rect, Rect)> {
    let a = cx.app;
    let popover = a.ui.turn_details.as_ref()?;
    if a.viewed_id() != Some(popover.session_id.as_str()) {
        return None;
    }
    let bi = timeline
        .blocks
        .iter()
        .position(|b| b.key == popover.block_key)?;
    let anchor = hits.rect_of(&Target::Block(bi))?;
    let mut lines = popover.text.lines();
    let title = lines
        .next()
        .unwrap_or("Turn details")
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let rows: Vec<&str> = lines.collect();
    let hints = [("c", "copy"), ("esc", "close")];
    let sep_w = width(&cx.sep());
    let hint_w = width("c copy") + sep_w + width("esc close");
    let content_w = rows
        .iter()
        .map(|row| width(row))
        .chain([width(&title)])
        .max()
        .unwrap_or(0)
        .max(hint_w);
    let w = (content_w + 4).min(usize::from(area.width.saturating_sub(2).max(1))) as u16;
    let desired = ((rows.len() + 3) as u16).clamp(4, 40);
    let above = anchor.y.saturating_sub(area.y);
    let below = area.bottom().saturating_sub(anchor.bottom());
    let (y, h) = if above >= desired {
        (anchor.y - desired, desired)
    } else if below >= desired {
        (anchor.bottom(), desired)
    } else if above >= below && above >= 4 {
        (anchor.y - above, desired.min(above))
    } else if below >= 4 {
        (anchor.bottom(), desired.min(below))
    } else {
        return None;
    };
    let x = anchor
        .right()
        .saturating_sub(w)
        .clamp(area.x, area.right().saturating_sub(w).max(area.x));
    let rect = Rect::new(x, y, w, h);
    draw_popup_frame(cx, buf, rect, &title, None, hits);
    let m = Modal::popup(rect);
    for (i, row) in rows.iter().take(m.body.height as usize).enumerate() {
        put(
            buf,
            m.x,
            m.body.y + i as u16,
            &truncate(row, m.w as usize, cx.ell()),
            cx.st(PRIMARY, RAISED),
            m.w,
        );
    }
    hint_row(cx, buf, &m, &hints);
    Some((anchor, rect))
}

// ============================================================================
// overlays and dialogs
// ============================================================================

fn draw_overlay(cx: &Cx, buf: &mut Buffer, area: Rect, o: &Overlay, hits: &mut HitMap) {
    let context_target = hits.rect_of(&Target::ComposerContext);
    hits.add(area, Target::Scrim);
    if matches!(
        o.kind,
        OverlayKind::Resources {
            anchor: Some(_),
            ..
        }
    ) {
        // The location-line chips stay clickable above the scrim so they can
        // switch or close the popup.
        let chips: Vec<_> = hits
            .all()
            .iter()
            .filter(|(_, t)| {
                matches!(
                    t,
                    Target::ComposerResources
                        | Target::ComposerShells
                        | Target::ComposerBrowserTabs
                        | Target::ComposerSubagents
                )
            })
            .cloned()
            .collect();
        for (rect, target) in chips {
            hits.add(rect, target);
        }
    }
    match &o.kind {
        OverlayKind::Inspector(i) => draw_inspector(cx, buf, area, i, hits),
        OverlayKind::Recorder => draw_recorder(cx, buf, area, hits),
        OverlayKind::Palette(p) => {
            let anchor = match p.mode {
                PaletteMode::RowMenu if cx.app.ui.scheduled_menu.is_some() => cx
                    .app
                    .ui
                    .scheduled_menu
                    .as_ref()
                    .map(|(_, x, y)| Rect::new(*x, y.saturating_sub(1), 5, 1)),
                PaletteMode::RowMenu => match cx.app.ui.files_blank_menu {
                    Some((x, y)) => Some(Rect::new(x, y.saturating_sub(1), 5, 1)),
                    None => hits.rect_of(&Target::SideRow(cx.app.cursor(cx.app.ui.tab))),
                },
                PaletteMode::GroupMenu => {
                    hits.rect_of(&Target::GroupMenu(cx.app.ui.groups.layout.focused))
                }
                _ => None,
            };
            match anchor {
                Some(row) => draw_row_menu(cx, buf, area, row, p, hits),
                None => draw_palette(cx, buf, area, p, hits),
            }
        }
        OverlayKind::LearnChecklist(checklist) => {
            draw_learn_checklist(cx, buf, area, checklist, hits)
        }
        OverlayKind::Notifications { selected } => {
            draw_notifications(cx, buf, area, *selected, hits)
        }
        OverlayKind::Help { top } => draw_help(cx, buf, area, *top, hits),
        OverlayKind::ContextDetail { title, text, top } => {
            if cx.app.ui.btw.is_some() {
                draw_btw_modal(cx, buf, area, *top, hits)
            } else {
                draw_context_detail(cx, buf, area, title, text, *top, hits)
            }
        }
        OverlayKind::ContextDoc { title, text, top } => {
            draw_context_doc(cx, buf, area, title, text, *top, hits)
        }
        OverlayKind::SubagentDone {
            session_id,
            agent,
            title,
            model,
            duration,
            state,
            text,
            top,
        } => draw_subagent_done(
            cx, buf, area, session_id, agent, title, model, duration, state, text, *top, hits,
        ),
        OverlayKind::ContextEntries {
            title,
            entries,
            cursor,
            open,
            top,
        } => draw_context_entries(cx, buf, area, title, entries, *cursor, *open, *top, hits),
        OverlayKind::ImagePreview { name, data_url } => {
            draw_image_preview(cx, buf, area, name, data_url, hits)
        }
        OverlayKind::Annotate(annotation) => draw_annotate(cx, buf, area, annotation, hits),
        OverlayKind::AlertDetail { id, top, .. } => {
            draw_alert_detail(cx, buf, area, *id, *top, hits)
        }
        OverlayKind::Usage { rows, top } => draw_usage(cx, buf, area, rows, *top, hits),
        OverlayKind::BuildFolders { folders, cursor } => {
            draw_build_folders(cx, buf, area, folders.as_ref(), *cursor, hits)
        }
        OverlayKind::Resources {
            top,
            kind,
            selected,
            open,
            anchor,
        } => draw_resources(cx, buf, area, *top, *kind, *selected, *open, *anchor, hits),
        OverlayKind::Automations {
            all,
            selected,
            open,
            top,
        } => draw_automations(cx, buf, area, *all, *selected, *open, *top, hits),
        OverlayKind::Scheduled { selected, top } => {
            draw_scheduled(cx, buf, area, *selected, *top, hits)
        }
        OverlayKind::Projects(o) => draw_projects_overview(cx, buf, area, o, hits),
        OverlayKind::WorktreeInfo(info) => draw_worktree_info(cx, buf, area, info, hits),
        OverlayKind::ContextMeter => {
            if let Some(rect) = context_target {
                hits.add(rect, Target::ComposerContext);
            }
            draw_context_meter(cx, buf, area, context_target, hits)
        }
    }
}

fn context_count(n: u64) -> String {
    if (100_000..1_000_000).contains(&n) {
        format!("{:.0}K", (n as f64 / 1000.0).round())
    } else {
        text::count(n)
    }
}

fn context_reading(cx: &Cx) -> Option<(u64, u64, bool)> {
    let a = cx.app;
    let reading = match a.viewed_id() {
        Some(id) => a.state.context.get(id),
        None => a.draft_context(),
    }?;
    Some((
        reading["used"].as_u64()?,
        reading["window"].as_u64().unwrap_or(0),
        a.viewed_id().is_some() && reading["exact"].as_bool().unwrap_or(true),
    ))
}

fn context_remaining(cx: &Cx, mark_estimate: bool) -> String {
    let Some((used, window, exact)) = context_reading(cx).filter(|&(_, w, _)| w > 0) else {
        return "Not reported".into();
    };
    format!(
        "{}{}",
        if mark_estimate && !exact { "~" } else { "" },
        context_count(window.saturating_sub(used))
    )
}

fn context_budget(cx: &Cx, mark_estimate: bool) -> String {
    let Some((used, window, exact)) = context_reading(cx) else {
        return "Not reported".into();
    };
    let approx = if mark_estimate && !exact { "~" } else { "" };
    let used_text = context_count(used);
    if window == 0 {
        return format!("{approx}{used_text} tok{}window unknown", cx.sep());
    }
    let pct = (100.0 * used as f64 / window as f64).round();
    format!(
        "{approx}{used_text} / {}{}{pct:.0}%",
        context_count(window),
        cx.sep()
    )
}

fn cached_input(totals: &Value) -> String {
    match (totals["input"].as_u64(), totals["cached"].as_u64()) {
        (Some(input), Some(cached)) if input > 0 && cached <= input => percent(cached, input),
        _ => "Not reported".into(),
    }
}

fn context_cost(totals: &Value) -> String {
    totals["cost"]["total"]
        .as_f64()
        .map(money)
        .unwrap_or_else(|| "Not reported".into())
}

fn context_usage_rows(v: &Value) -> Vec<ContextRow> {
    let totals = &v["totals"];
    let mut rows = vec![
        (String::new(), String::new(), false),
        ("Usage".into(), String::new(), true),
        ("Cached input".into(), cached_input(totals), false),
    ];
    for (key, label) in [
        ("input", "Input"),
        ("cached", "Cached"),
        ("output", "Output"),
        ("reasoning", "Reasoning"),
    ] {
        if let Some(n) = totals[key]
            .as_u64()
            .filter(|&n| n > 0 || key != "reasoning")
        {
            rows.push((label.into(), context_count(n), false));
        }
    }
    rows.push(("Cost".into(), context_cost(totals), false));
    let stats = &v["stats"];
    if let (Some(since), Some(created)) = (stats["usage_since"].as_f64(), stats["created"].as_f64())
    {
        if since > created + 60.0 {
            if let Some(date) = crate::timeline::local_date(since) {
                rows.push((format!("Usage since {date}"), String::new(), false));
            }
        }
    }
    rows
}

fn context_quick_lines(cx: &Cx) -> Vec<String> {
    let mut lines = vec![context_budget(cx, true)];
    let a = cx.app;
    if let Some((used, window, exact)) = context_reading(cx) {
        let model = a.effective_model(a.viewed());
        let mut tiers = a
            .state
            .models
            .iter()
            .find(|m| m["ref"].as_str() == Some(model.as_str()))
            .and_then(|m| m["tiers"].as_array())
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .filter(|&tier| tier > 0 && tier != window)
            .collect::<Vec<_>>();
        tiers.sort_unstable();
        tiers.dedup();
        if !tiers.is_empty() {
            let detail = tiers
                .iter()
                .map(|&tier| format!("{} at {}", percent(used, tier), context_count(tier)))
                .collect::<Vec<_>>()
                .join(&cx.sep());
            lines.push(format!("Price tiers: {detail}"));
        }
        lines.push(
            if exact {
                "Provider usage"
            } else {
                "Estimated context"
            }
            .into(),
        );
    }
    lines.push(format!("Remaining: {}", context_remaining(cx, true)));
    if let Some(id) = a.viewed_id() {
        let totals = a
            .state
            .context
            .get(id)
            .map(|v| &v["totals"])
            .unwrap_or(&Value::Null);
        if let (Some(input), Some(cached), Some(output)) = (
            totals["input"].as_u64(),
            totals["cached"].as_u64(),
            totals["output"].as_u64(),
        ) {
            let sep = cx.sep();
            lines.push(format!(
                "Session: {} in ({} cached){sep}{} out{sep}{} total",
                context_count(input),
                context_count(cached),
                context_count(output),
                context_count(input.saturating_add(output))
            ));
        }
        lines.push(format!("Cached input: {}", cached_input(totals)));
        lines.push(format!("Cost: {}", context_cost(totals)));
        let cost = &totals["cost"];
        if let (Some(input), Some(cached), Some(output)) = (
            cost["input"].as_f64(),
            cost["cached"].as_f64(),
            cost["output"].as_f64(),
        ) {
            let sep = cx.sep();
            lines.push(format!(
                "Input {}{sep}cached {}{sep}output {}",
                money(input),
                money(cached),
                money(output)
            ));
        }
    }
    lines
}

fn sidebar_context_rows(cx: &Cx) -> Option<Vec<ContextRow>> {
    let session = cx.app.viewed_id();
    let v = match session {
        Some(id) => cx.app.state.context.get(id),
        None => cx.app.draft_context(),
    }
    .filter(|v| v.get("parts").is_some())?;
    let mut rows = Vec::new();
    let stats = &v["stats"];
    let section = |rows: &mut Vec<ContextRow>, label: &str| {
        rows.push((String::new(), String::new(), false));
        rows.push((label.to_owned(), String::new(), true));
    };
    section(&mut rows, "Breakdown");
    let parts = &v["parts"];
    for (key, label) in [
        ("instructions", "System prompt"),
        ("instruction_file", "AGENTS.md"),
        ("tools", "Tool definitions"),
        ("skills", "Skills"),
        ("mcp", "MCP"),
        ("conversation", "Conversation"),
        ("tool_history", "Tool calls & results"),
        ("messages", "Conversation & tools"),
    ] {
        if key == "messages" && parts.get("conversation").is_some() {
            continue;
        }
        if let Some(n) = parts[key].as_u64() {
            rows.push((label.to_owned(), context_count(n), false));
        }
    }
    rows.push(("Breakdown is estimated".into(), String::new(), false));
    if session.is_some() {
        section(&mut rows, "Session");
        if let Some(s) = cx.app.viewed() {
            rows.push(("Agent".into(), s.agent.clone(), false));
            let model = cx.app.display_ref(&cx.app.effective_model(Some(s)));
            rows.push(("Model".into(), model, false));
            rows.push((
                "Effort".into(),
                s.extra["effort"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("default")
                    .into(),
                false,
            ));
        }
        if let Some(created) = stats["created"].as_f64() {
            let age = text::ago(crate::app::now_secs(), created);
            let clock = crate::timeline::local_clock(created)
                .map(|v| format!(" · {v}"))
                .unwrap_or_default();
            rows.push(("Started".to_owned(), format!("{age}{clock}"), false));
        }
        for (key, label) in [
            ("turns", "Turns"),
            ("tool_calls", "Tool calls"),
            ("requests", "Requests"),
        ] {
            if let Some(n) = stats[key].as_u64() {
                rows.push((label.to_owned(), n.to_string(), false));
            }
        }
        if let Some(s) = cx.app.viewed() {
            rows.push(("Id".into(), s.id.clone(), false));
            rows.push(("Directory".into(), s.directory.clone(), false));
        }
    }
    Some(rows)
}

/// The composer context meter's click-only popover.
fn draw_context_meter(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    anchor: Option<Rect>,
    hits: &mut HitMap,
) {
    let right = anchor.map_or(area.right(), |r| r.right()).min(area.right());
    let bottom = cx.app.regions.composer.y.min(area.bottom());
    let w = 62.min(right.saturating_sub(area.x));
    let available = bottom.saturating_sub(area.y);
    if w < 12 || available < 5 {
        return;
    }
    let lines = context_quick_lines(cx)
        .into_iter()
        .flat_map(|line| text::wrap(&line, (w - 4) as usize))
        .collect::<Vec<_>>();
    let h = (lines.len().min(usize::from(available - 4)) as u16) + 4;
    let b = Rect::new(right - w, bottom - h, w, h);
    // A wide glyph may start outside the panel and occupy its first cell.
    // Likewise a glyph starting at the last cell can extend outside it.
    for y in b.y..b.bottom() {
        if b.x > area.x && width(buf[(b.x - 1, y)].symbol()) > 1 {
            buf[(b.x - 1, y)].reset();
        }
        if b.right() < area.right() && width(buf[(b.right() - 1, y)].symbol()) > 1 {
            buf[(b.right(), y)].reset();
        }
    }
    clear(buf, b, cx.st(PRIMARY, RAISED));
    hits.add(b, Target::Swallow);
    let border = cx.t.border_set();
    let style = cx.st("border.default", RAISED);
    for x in b.x + 1..b.right() - 1 {
        put(buf, x, b.y, border.horizontal_top, style, 1);
        put(buf, x, b.bottom() - 1, border.horizontal_bottom, style, 1);
    }
    for y in b.y + 1..b.bottom() - 1 {
        put(buf, b.x, y, border.vertical_left, style, 1);
        put(buf, b.right() - 1, y, border.vertical_right, style, 1);
    }
    for (x, y, glyph) in [
        (b.x, b.y, border.top_left),
        (b.right() - 1, b.y, border.top_right),
        (b.x, b.bottom() - 1, border.bottom_left),
        (b.right() - 1, b.bottom() - 1, border.bottom_right),
    ] {
        put(buf, x, y, glyph, style, 1);
    }
    let m = Modal::of(b);
    put(
        buf,
        m.x,
        b.y + 1,
        "Context",
        cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD),
        m.w,
    );
    for (i, line) in lines.iter().take((h - 4) as usize).enumerate() {
        put(
            buf,
            m.x,
            b.y + 2 + i as u16,
            line,
            cx.st(SECONDARY, RAISED),
            m.w,
        );
    }
    let more = Rect::new(m.x, b.bottom() - 2, m.w.min(8), 1);
    put(
        buf,
        more.x,
        more.y,
        "[ More ]",
        cx.st(PRIMARY, SELECTED).add_modifier(Modifier::BOLD),
        more.width,
    );
    hits.add(more, Target::ContextMore);
    put(
        buf,
        more.right() + 1,
        more.y,
        "Enter",
        cx.st(MUTED, RAISED),
        m.w.saturating_sub(more.width + 1),
    );
}

/// One body row of the worktree modal, in scroll order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum WorktreeRow {
    Body(String),
    Blank,
    Label(WorktreeCopy, String),
    Value(WorktreeCopy, String),
}

fn worktree_content_width(area: Rect) -> u16 {
    MODAL_SMALL
        .min(area.width.saturating_sub(4))
        .max(1)
        .saturating_sub(4)
        .max(1)
}

/// Every row the worktree modal needs. The values wrap at the modal's content
/// width and are never truncated; the body scrolls when they do not fit.
fn worktree_rows(info: &WorktreeInfo, width: u16) -> Vec<WorktreeRow> {
    let mut rows: Vec<WorktreeRow> =
        text::wrap("This session is in a worktree.", width.max(1) as usize)
            .into_iter()
            .map(WorktreeRow::Body)
            .collect();
    rows.push(WorktreeRow::Blank);
    let sections = [
        (WorktreeCopy::Path, "Worktree path", &info.path),
        (WorktreeCopy::Branch, "Branch", &info.branch),
        (WorktreeCopy::Main, "Main checkout", &info.main),
    ];
    for (which, label, value) in sections {
        rows.push(WorktreeRow::Label(which, label.to_owned()));
        let value = if value.is_empty() { "—" } else { value };
        rows.extend(
            text::wrap(value, width.max(1) as usize)
                .into_iter()
                .map(|line| WorktreeRow::Value(which, line)),
        );
    }
    rows
}

/// Rows the worktree modal can scroll past.
pub(crate) fn worktree_scroll_max(area: Rect, info: &WorktreeInfo) -> usize {
    let rows = worktree_rows(info, worktree_content_width(area));
    let body = modal_box(area, MODAL_SMALL, rows.len() as u16 + 6)
        .height
        .saturating_sub(6) as usize;
    rows.len().saturating_sub(body)
}

/// The compact worktree modal: the body sentence, then the full worktree path,
/// branch and main checkout. Each value wraps in full and copies on a click;
/// Up/Down and Page Up/Down scroll when the body is taller than the modal.
fn draw_worktree_info(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    info: &WorktreeInfo,
    hits: &mut HitMap,
) {
    let rows = worktree_rows(info, worktree_content_width(area));
    let b = modal_box(area, MODAL_SMALL, rows.len() as u16 + 6);
    let m = modal(cx, buf, area, b, "Worktree", hits);
    let height = m.body.height as usize;
    let max = rows.len().saturating_sub(height);
    let top = info.top.min(max);
    for (offset, row) in rows.iter().skip(top).take(height).enumerate() {
        let y = m.body.y + offset as u16;
        let line = Rect::new(m.x, y, m.w, 1);
        match row {
            WorktreeRow::Body(text) => {
                put(buf, m.x, y, text, cx.st(PRIMARY, RAISED), m.w);
            }
            WorktreeRow::Blank => {}
            WorktreeRow::Label(which, label) => {
                // The row target includes the copy glyph one cell past the body.
                let line = Rect::new(m.x, y, m.w.saturating_add(1), 1);
                let hot = cx.hovered(line);
                put(buf, m.x, y, label, cx.st(MUTED, RAISED), m.w);
                let copy = cx.t.control("copy");
                put(
                    buf,
                    m.r.right().saturating_sub(2),
                    y,
                    copy,
                    cx.st(if hot { PRIMARY } else { MUTED }, RAISED),
                    1,
                );
                hits.add(line, Target::WorktreeCopy(*which));
            }
            WorktreeRow::Value(which, text) => {
                put(buf, m.x, y, text, cx.st(PRIMARY, RAISED), m.w);
                hits.add(line, Target::WorktreeCopy(*which));
            }
        }
    }
    let mut hints: Vec<(&str, &str)> = Vec::new();
    if max > 0 {
        hints.push((updown(cx), "scroll"));
    }
    hints.push(("enter", "copy path"));
    hints.push(("esc", "close"));
    hint_row(cx, buf, &m, &hints);
}

/// The projects overview: every project in its saved order, with its active
/// sessions as a tree, an archived toggle per project, and inactive projects
/// in their own group.
fn draw_projects_overview(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    o: &crate::ui::ProjectsOverview,
    hits: &mut HitMap,
) {
    use crate::app::OverviewRow;
    let a = cx.app;
    let rows = a.overview_rows(o);
    let b = modal_box(area, MODAL_LARGE, area.height.saturating_sub(4).min(44));
    let m = modal(cx, buf, area, b, "Projects", hits);
    let height = m.body.height as usize;
    let top = o.top.min(rows.len().saturating_sub(height));
    let muted = cx.st(MUTED, RAISED);
    let secondary = cx.st(SECONDARY, RAISED);
    let bold = cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD);
    let branch = if cx.t.opts.ascii { "|-" } else { "├" };
    let last = if cx.t.opts.ascii { "`-" } else { "└" };
    let open = if cx.t.opts.ascii { "v" } else { "▾" };
    let closed = if cx.t.opts.ascii { ">" } else { "▸" };
    for (offset, row) in rows.iter().skip(top).take(height).enumerate() {
        let index = top + offset;
        let y = m.body.y + offset as u16;
        let rect = Rect::new(m.r.x + 1, y, m.r.width.saturating_sub(2), 1);
        let selected = index == o.cursor;
        let mut line: Vec<Span<'static>> = Vec::new();
        match row {
            OverviewRow::Group(title) => {
                line.push(Span::styled(
                    title.to_string(),
                    cx.st(MUTED, RAISED).add_modifier(Modifier::BOLD),
                ));
            }
            OverviewRow::Project(id) => {
                let name = a
                    .state
                    .model
                    .projects
                    .get(id)
                    .map_or(id.as_str(), |p| p.name.as_str())
                    .to_owned();
                let status = a.project_status(id);
                let label = match status {
                    crate::api::project_status::PASSIVE => "Passive",
                    crate::api::project_status::INACTIVE => "Inactive",
                    _ => "Current",
                };
                let tone = if status == crate::api::project_status::PASSIVE {
                    muted
                } else {
                    bold
                };
                line.push(Span::styled(name, tone));
                line.push(Span::styled(format!("  · {label}"), muted));
                if status == crate::api::project_status::INACTIVE {
                    line.push(Span::styled("  · r restore", secondary));
                }
            }
            OverviewRow::Empty(_) => {
                line.push(Span::styled(format!("  {last} No active sessions"), muted));
            }
            OverviewRow::Session(id, archived) => {
                let is_last = rows
                    .iter()
                    .skip(index + 1)
                    .take_while(|r| !matches!(r, OverviewRow::Project(_) | OverviewRow::Group(_)))
                    .next()
                    .is_none();
                let title = a
                    .state
                    .model
                    .sessions
                    .get(id)
                    .map_or(id.as_str(), |s| s.title.as_str())
                    .to_owned();
                let state = if *archived {
                    "archived"
                } else {
                    a.session_state(id)
                };
                let state_tone = match state {
                    "running" => cx.st("status.info", RAISED),
                    "needs input" => cx.st(MULTI, RAISED),
                    "failed" => cx.st("status.error", RAISED),
                    "finished" => cx.st("status.success", RAISED),
                    "archived" => muted,
                    _ => secondary,
                };
                line.push(Span::styled(
                    if is_last {
                        format!("  {last} ")
                    } else {
                        format!("  {branch} ")
                    },
                    muted,
                ));
                line.push(Span::styled(title, if *archived { muted } else { bold }));
                line.push(Span::styled(format!(" · {state}"), state_tone));
            }
            OverviewRow::ArchivedToggle(id, count) => {
                let expanded = o.archived.contains(id);
                line.push(Span::styled(
                    format!(
                        "  {} {} {count} archived",
                        if expanded { branch } else { last },
                        if expanded { open } else { closed }
                    ),
                    muted,
                ));
            }
        }
        if selected {
            clear(buf, rect, cx.st(PRIMARY, SELECTED));
            for span in line.iter_mut() {
                span.style = span.style.add_modifier(Modifier::BOLD);
                span.style = span.style.patch(selected_fill(cx));
            }
        }
        draw_spans(cx, buf, m.x, y, &line, m.w);
        hits.add(rect, Target::OverviewRow(index));
    }
    if rows.is_empty() {
        put(buf, m.x, m.body.y, "No projects yet.", muted, m.w);
    }
    let hints = [
        (updown(cx), "select"),
        ("a", "archived"),
        ("1/2/3", "current/passive/inactive"),
        ("r", "restore"),
        ("enter", "open"),
        ("esc", "back"),
    ];
    hint_row(cx, buf, &m, &hints);
}

fn usage_box(area: Rect, rows: &[crate::usage::Row]) -> Rect {
    let want = (rows.len() + 6).clamp(9, u16::MAX as usize) as u16;
    paint::modal_rect_capped(area, MODAL_LARGE, want, 100)
}

/// `/usage`: provider groups and aligned limit-window table.
pub(crate) fn usage_scroll_max(area: Rect, rows: &[crate::usage::Row]) -> usize {
    let b = usage_box(area, rows);
    let body = Modal::of(b).body.height as usize;
    let header = usize::from(matches!(rows.first(), Some(crate::usage::Row::Header)));
    rows.len()
        .saturating_sub(header)
        .saturating_sub(body.saturating_sub(header))
}

fn draw_build_folders(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    folders: Option<&Result<Vec<(String, u64)>, String>>,
    cursor: usize,
    hits: &mut HitMap,
) {
    let rows = folders
        .and_then(|f| f.as_ref().ok())
        .map_or(1, |l| l.len().max(1));
    let w = area.width.saturating_sub(4).min(100);
    let h = (rows as u16 + 6).min(area.height.saturating_sub(2));
    let r = Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    let m = modal(cx, buf, area, r, "Large build folders", hits);
    let note = match folders {
        None => Some("Measuring build folders\u{2026}".to_owned()),
        Some(Err(e)) => Some(format!("Could not read the folders: {e}")),
        Some(Ok(l)) if l.is_empty() => Some("Core found no build folders.".to_owned()),
        Some(Ok(_)) => None,
    };
    if let Some(note) = note {
        let note = truncate(&note, m.w as usize, cx.ell());
        put(buf, m.x, m.body.y, &note, cx.st(SECONDARY, RAISED), m.w);
    } else if let Some(Ok(list)) = folders {
        let shown = m.body.height as usize;
        let top = cursor.saturating_sub(shown.saturating_sub(1));
        for (i, (path, size)) in list.iter().enumerate().skip(top).take(shown) {
            let y = m.body.y + (i - top) as u16;
            let style = if i == cursor {
                band(cx, buf, &m, y, PRIMARY)
            } else {
                cx.st(PRIMARY, RAISED)
            };
            let size = format!("{:>9}  ", crate::status::bytes(*size));
            // The end of a path names the folder, so a long one loses its start.
            let room = (m.w as usize).saturating_sub(width(&size));
            let mut shown_path = path.clone();
            if width(path) > room {
                let mut tail = path.as_str();
                while !tail.is_empty() && width(tail) + width(cx.ell()) > room {
                    let mut chars = tail.chars();
                    chars.next();
                    tail = chars.as_str();
                }
                shown_path = format!("{}{tail}", cx.ell());
            }
            put(buf, m.x, y, &format!("{size}{shown_path}"), style, m.w);
            hits.add(Rect::new(m.x, y, m.w, 1), Target::FolderCopy(i));
        }
    }
    hint_row(cx, buf, &m, &[("enter", "copy path"), ("esc", "close")]);
}

fn draw_usage(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    rows: &[crate::usage::Row],
    top: usize,
    hits: &mut HitMap,
) {
    use crate::usage::Row;
    let b = usage_box(area, rows);
    let m = modal(cx, buf, area, b, "Provider usage", hits);
    let label_w = m.w.saturating_sub(48);
    let bx = m.x + label_w;
    let lx = bx + 12;
    let rx = bx + 20;
    let ox = bx + 29;
    let ex = bx + 39;
    let header = usize::from(matches!(rows.first(), Some(Row::Header)));
    let top = top.min(usage_scroll_max(area, rows));
    for (i, row) in rows
        .iter()
        .take(header)
        .chain(rows.iter().skip(header + top))
        .take(m.body.height as usize)
        .enumerate()
    {
        let y = m.body.y + i as u16;
        match row {
            Row::Gap => {}
            Row::Header => {
                for (x, text, width) in [
                    (m.x, "Window", label_w),
                    (bx, "Progress", 10),
                    (lx, "  Left", 6),
                    (rx, "Reserve", 7),
                    (ox, "Runs out", 8),
                    (ex, "Expires", 7),
                ] {
                    let available = (m.x + m.w).saturating_sub(x).min(width);
                    put(
                        buf,
                        x,
                        y,
                        &truncate(text, available as usize, cx.ell()),
                        cx.st(MUTED, RAISED),
                        available,
                    );
                }
            }
            Row::Resets { text, url } => {
                let shown = truncate(text, m.w.saturating_sub(2) as usize, cx.ell());
                let x = put(
                    buf,
                    m.x + 2,
                    y,
                    &shown,
                    cx.st("status.success", RAISED),
                    m.w,
                );
                if !url.is_empty() {
                    let arrow = if cx.t.opts.ascii { " ->" } else { " ↗" };
                    let end = put(buf, x, y, arrow, cx.st(ACCENT, RAISED), 3);
                    hits.add(
                        Rect::new(m.x + 2, y, end - m.x - 2, 1),
                        Target::OpenUrl(url.clone()),
                    );
                }
            }
            Row::Provider { name, plan, url } => {
                let mut x = put(
                    buf,
                    m.x,
                    y,
                    name,
                    cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD),
                    m.w,
                );
                if !url.is_empty() {
                    let start = m.x;
                    let arrow = if cx.t.opts.ascii { " ->" } else { " ↗" };
                    x = put(buf, x, y, arrow, cx.st(ACCENT, RAISED), 3);
                    hits.add(
                        Rect::new(start, y, x - start, 1),
                        Target::OpenUrl(url.clone()),
                    );
                }
                if !plan.is_empty() {
                    put(
                        buf,
                        x,
                        y,
                        &format!("  {plan}"),
                        cx.st(MUTED, RAISED),
                        m.x + m.w - x,
                    );
                }
            }
            Row::Note(text) => {
                put(
                    buf,
                    m.x,
                    y,
                    &truncate(text, m.w as usize, cx.ell()),
                    cx.st(MUTED, RAISED),
                    m.w,
                );
            }
            Row::Window {
                label,
                used,
                cells,
                left,
                reserve,
                level,
                runs_out,
                expires,
                ..
            } => {
                let end = m.x + m.w;
                let width = label_w.saturating_sub(2);
                put(
                    buf,
                    m.x + 2,
                    y,
                    &truncate(label, width as usize, cx.ell()),
                    cx.st(PRIMARY, RAISED),
                    width,
                );
                let tone = if used.is_some_and(|u| u >= 90) {
                    "status.error"
                } else if used.is_some_and(|u| u >= 70) {
                    "status.warning"
                } else {
                    "status.success"
                };
                for (i, cell) in cells.iter().enumerate() {
                    let x = bx + i as u16;
                    if x < end {
                        put(
                            buf,
                            x,
                            y,
                            cx.t.usage_glyph(*cell),
                            cx.st(if *cell == 0 { MUTED } else { tone }, RAISED),
                            1,
                        );
                    }
                }
                let reserve_tone = level_token(*level);
                for (x, text, width, tone) in [
                    (
                        lx,
                        format!("{left:>6}"),
                        6,
                        if left == "—" { MUTED } else { PRIMARY },
                    ),
                    (rx, format!("{reserve:>7}"), 7, reserve_tone),
                    (
                        ox,
                        format!("{runs_out:<8}"),
                        8,
                        if runs_out == "—" { MUTED } else { PRIMARY },
                    ),
                ] {
                    let available = end.saturating_sub(x).min(width);
                    put(
                        buf,
                        x,
                        y,
                        &truncate(&text, available as usize, cx.ell()),
                        cx.st(tone, RAISED),
                        available,
                    );
                }
                let available = end.saturating_sub(ex);
                put(
                    buf,
                    ex,
                    y,
                    &truncate(expires, available as usize, cx.ell()),
                    cx.st(if expires == "—" { MUTED } else { PRIMARY }, RAISED),
                    available,
                );
            }
        }
    }
    hint_row(
        cx,
        buf,
        &m,
        &[("r", "refresh"), (updown(cx), "scroll"), ("esc", "close")],
    );
    hits.add(
        Rect::new(m.x, m.hint_y, m.w.min(9), 1),
        Target::UsageRefresh,
    );
}

/// `/learn`'s candidate checklist. It uses the shared borderless modal and keeps
/// one row per skill, with installed candidates visibly marked for replacement.
fn draw_learn_checklist(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    checklist: &crate::ui::LearnChecklist,
    hits: &mut HitMap,
) {
    let visible = checklist
        .skills
        .len()
        .min(area.height.saturating_sub(12) as usize)
        .max(1);
    let r = modal_box(area, MODAL_LARGE, visible.saturating_add(8) as u16);
    if r.width < 24 || r.height < 9 {
        return;
    }
    let title = format!("Choose skills · {}", checklist.source);
    let m = modal(cx, buf, area, r, &title, hits);
    let source = format!("From {}/{}", checklist.scope, checklist.source);
    put(
        buf,
        m.x,
        m.body.y,
        &truncate(&source, m.w as usize, cx.ell()),
        cx.st(MUTED, RAISED),
        m.w,
    );
    let list_y = m.body.y + 1;
    let list_height = m.hint_y.saturating_sub(1).saturating_sub(list_y) as usize;
    let top = checklist
        .cursor
        .saturating_add(1)
        .saturating_sub(list_height.max(1));
    let selected_new = checklist
        .skills
        .iter()
        .zip(&checklist.selected)
        .filter(|(skill, selected)| **selected && !skill.installed)
        .count();
    let replacing = checklist
        .skills
        .iter()
        .zip(&checklist.selected)
        .filter(|(skill, selected)| **selected && skill.installed)
        .count();
    let footer = format!("{selected_new} new, {replacing} will be replaced");
    put(
        buf,
        m.x,
        m.hint_y.saturating_sub(1),
        &truncate(&footer, m.w as usize, cx.ell()),
        cx.st(MUTED, RAISED),
        m.w,
    );
    for (i, skill) in checklist
        .skills
        .iter()
        .enumerate()
        .skip(top)
        .take(list_height)
    {
        let y = list_y + (i - top) as u16;
        let rr = Rect::new(r.x + 1, y, r.width.saturating_sub(2), 1);
        let active = checklist.cursor == i;
        let selected = checklist.selected.get(i).copied().unwrap_or(false);
        let base = if active {
            band(cx, buf, &m, y, PRIMARY)
        } else {
            cx.st(PRIMARY, RAISED)
        };
        let marker = if selected { "[x]" } else { "[ ]" };
        put(buf, m.x, y, marker, base, 3);
        let installed = if skill.installed { "installed" } else { "" };
        let tag_width = width(installed) as u16;
        if tag_width > 0 {
            put(
                buf,
                rr.right().saturating_sub(tag_width + 1),
                y,
                installed,
                cx.st(MUTED, RAISED),
                tag_width,
            );
        }
        let label_x = m.x + 5;
        let label_w = rr
            .right()
            .saturating_sub(label_x + tag_width + u16::from(tag_width > 0));
        let name_w = (width(&skill.name) as u16).min(label_w / 2).max(1);
        put(
            buf,
            label_x,
            y,
            &truncate(&skill.name, name_w as usize, cx.ell()),
            base.add_modifier(Modifier::BOLD),
            name_w,
        );
        let desc_x = label_x + name_w + 1;
        let desc_w = rr
            .right()
            .saturating_sub(desc_x + tag_width + u16::from(tag_width > 0));
        put(
            buf,
            desc_x,
            y,
            &truncate(&skill.description, desc_w as usize, cx.ell()),
            cx.st(MUTED, RAISED),
            desc_w,
        );
        hits.add(rr, Target::LearnSkill(i));
    }
    hint_row(
        cx,
        buf,
        &m,
        &[
            ("↑/↓", "move"),
            ("space", "toggle"),
            ("a", "all"),
            ("n", "none"),
            ("i", "invert"),
            ("enter", "install"),
            ("esc", "cancel"),
        ],
    );
}

/// The `.` row menu: a small raised popover beside the focused sidebar row,
/// one item per row with its key on the right; Delete is in `status.error`.
fn draw_row_menu(cx: &Cx, buf: &mut Buffer, area: Rect, row: Rect, p: &Palette, hits: &mut HitMap) {
    let items = cx.app.palette_items();
    let want = items
        .iter()
        .map(|it| width(&it.label) + width(&it.hint) + 6)
        .max()
        .unwrap_or(0)
        .max(24) as u16;
    let w = want.min(area.width);
    let h = (items.len() as u16).max(1).min(area.height);
    let x = row
        .right()
        .saturating_sub(5)
        .min(area.right().saturating_sub(w));
    let y = (row.y + 1).min(area.bottom().saturating_sub(h));
    let b = Rect::new(x, y, w, h);
    clear(buf, b, cx.st(PRIMARY, RAISED));
    hits.add(b, Target::Swallow);
    if items.is_empty() {
        put(
            buf,
            b.x + 2,
            b.y,
            "Nothing matches.",
            cx.st(MUTED, RAISED),
            w - 2,
        );
    }
    for (i, it) in items.iter().enumerate().take(h as usize) {
        let rr = Rect::new(b.x, b.y + i as u16, w, 1);
        let selected = i == p.selected;
        let danger = matches!(&it.kind, PaletteKind::Command(id) if id.ends_with(".delete"));
        let token = if it.reason.is_some() {
            MUTED
        } else if danger {
            "status.error"
        } else {
            PRIMARY
        };
        let surface = if selected { SELECTED } else { RAISED };
        let mut style = cx.st(token, surface);
        let hint = cx.st(MUTED, surface);
        if selected {
            style = style.add_modifier(Modifier::BOLD);
            clear(buf, rr, cx.st(PRIMARY, SELECTED));
        }
        let hw = width(&it.hint) as u16;
        put(
            buf,
            rr.right().saturating_sub(hw + 2),
            rr.y,
            &it.hint,
            hint,
            hw,
        );
        let room = w.saturating_sub(hw + 6) as usize;
        put(
            buf,
            rr.x + 2,
            rr.y,
            &truncate(&it.label, room, cx.ell()),
            style,
            room as u16,
        );
        hits.add(rr, Target::PaletteItem(i));
    }
}

fn draw_palette(cx: &Cx, buf: &mut Buffer, area: Rect, p: &Palette, hits: &mut HitMap) {
    let b = palette_box(area);
    let title = match p.mode {
        PaletteMode::Commands => "Command palette",
        PaletteMode::ProviderLogin => "Sign in to a provider",
        PaletteMode::ProviderLogout => "Sign out of a provider",
        PaletteMode::Sessions if cx.app.ui.scope_all => "Search sessions · Global",
        PaletteMode::Sessions => "Search sessions · Project",
        PaletteMode::Projects => "Switch project",
        PaletteMode::Models => "Change model",
        PaletteMode::PoolModels => "Add a model",
        PaletteMode::OnboardingModels => "Choose a model",
        PaletteMode::AgentEfforts => "Reasoning effort",
        PaletteMode::Agents => "Change agent",
        PaletteMode::Efforts => "Reasoning effort",
        PaletteMode::Export => "Export session",
        PaletteMode::LearnScope => "Install skills for",
        PaletteMode::Turns => "Go to turn",
        PaletteMode::History => "Prompt history",
        PaletteMode::RowMenu => "Actions",
        PaletteMode::GroupMenu => "Group actions",
    };
    let m = modal(cx, buf, area, b, title, hits);
    let base = cx.st(PRIMARY, RAISED);
    // search row: the glyph, then the query or its placeholder
    let sy = m.body.y;
    put(buf, m.x, sy, "\u{2315}", cx.st(MUTED, RAISED), 1);
    let q = p.query.text();
    if q.is_empty() {
        let ph = match p.mode {
            PaletteMode::Commands => "type to filter commands",
            PaletteMode::ProviderLogin | PaletteMode::ProviderLogout => "choose a provider",
            PaletteMode::Sessions => "type to find a session",
            PaletteMode::Projects => "type to find a project",
            PaletteMode::Models | PaletteMode::PoolModels | PaletteMode::OnboardingModels => {
                "type to filter models"
            }
            PaletteMode::Agents => "type to filter agents",
            PaletteMode::AgentEfforts => "type to filter efforts",
            PaletteMode::Efforts => "type to filter efforts",
            PaletteMode::Export => "choose a format and scope",
            PaletteMode::LearnScope => "choose where the skills go",
            PaletteMode::Turns => "type to find a turn",
            PaletteMode::History => "type to find an earlier prompt",
            PaletteMode::RowMenu | PaletteMode::GroupMenu => "choose an action",
        };
        put(
            buf,
            m.x + 2,
            sy,
            ph,
            cx.st(MUTED, RAISED),
            m.w.saturating_sub(2),
        );
    } else {
        put(
            buf,
            m.x + 2,
            sy,
            &q.replace('\n', " "),
            base,
            m.w.saturating_sub(2),
        );
    }
    for x in m.x..m.x + m.w {
        put(
            buf,
            x,
            sy + 1,
            cx.t.structure("rule"),
            cx.st("border.default", RAISED),
            1,
        );
    }
    let items = cx.app.palette_items();
    let info_height = if p.mode == PaletteMode::Models && p.model_info {
        4
    } else {
        0
    };
    let list = Rect::new(
        b.x + 1,
        sy + 2,
        b.width - 2,
        m.body.height.saturating_sub(2 + info_height),
    );
    if items.is_empty() {
        put(
            buf,
            m.x + 2,
            list.y,
            "Nothing matches.",
            cx.st(MUTED, RAISED),
            m.w.saturating_sub(2),
        );
    }
    let h = list.height as usize;
    // Display rows: the command palette, unfiltered, is grouped (D13) with an
    // UPPERCASE muted heading before each group and a blank row between them.
    let grouped = p.mode == PaletteMode::Commands && q.is_empty();
    let mut rows: Vec<(Option<String>, usize)> = Vec::new();
    let mut last: Option<String> = None;
    for (i, it) in items.iter().enumerate() {
        if grouped {
            let g = paint::palette_group(&it.category);
            if last.as_ref() != Some(&g) {
                if last.is_some() {
                    rows.push((None, usize::MAX));
                }
                rows.push((Some(g.clone()), usize::MAX));
                last = Some(g);
            }
        }
        rows.push((None, i));
    }
    let at = rows.iter().position(|r| r.1 == p.selected).unwrap_or(0);
    let top = if at < h { 0 } else { at + 1 - h };
    for (di, (head, i)) in rows.iter().enumerate().skip(top).take(h) {
        let (head, i) = (head, *i);
        let y = list.y + (di - top) as u16;
        if i == usize::MAX {
            if let Some(g) = head {
                heading(cx, buf, &m, y, g);
            }
            continue;
        }
        let it = &items[i];
        let rr = Rect::new(list.x, y, list.width, 1);
        let selected = i == p.selected;
        let token = if it.reason.is_some() { MUTED } else { PRIMARY };
        let mut style = cx.st(token, RAISED);
        let mut quiet = cx.st(MUTED, RAISED);
        if selected {
            style = band(cx, buf, &m, y, token);
            quiet = cx.st(MUTED, RAISED);
        } else if cx.hovered(rr) {
            let hover = Style::default();
            style = style.patch(hover);
            quiet = quiet.patch(hover);
            clear(buf, rr, style);
        }
        let mark = match &it.kind {
            PaletteKind::Session(id) => Some(session_glyph(
                cx,
                id,
                RAISED,
                crate::theme::SpinnerKind::Default,
            )),
            PaletteKind::Model { favorite, .. } => {
                Some((if *favorite { "★" } else { " " }.into(), style))
            }
            _ => None,
        };
        let hw = width(&it.hint) as u16;
        let mark_w = mark.as_ref().map_or(0, |(g, _)| width(g) as u16 + 1);
        let hx = (m.x + m.w).saturating_sub(hw);
        // A model row reads `Model  provider`: the provider follows the name instead of sitting at
        // the right edge, like the composer's `model · provider` control.
        let provider_inline = matches!(
            &it.kind,
            PaletteKind::Model { reference, .. } if !reference.is_empty()
        ) && hw > 0;
        if let Some((g, gs)) = &mark {
            put(buf, m.x + 2, y, g, *gs, width(g) as u16);
        }
        if hw > 0 && !provider_inline {
            put(buf, hx, y, &it.hint, quiet, hw);
        }
        let label_x = m.x + 2 + mark_w;
        let room = if provider_inline {
            ((m.x + m.w).saturating_sub(label_x) as usize)
                .saturating_sub(hw as usize + 2)
                .max(1)
        } else {
            hx.saturating_sub(label_x + 1) as usize
        };
        let mut label_style = style;
        if let PaletteKind::Agent(name) = &it.kind {
            label_style = label_style.patch(cx.t.agent_style(name));
        }
        let x1 = put(
            buf,
            label_x,
            y,
            &truncate(&it.label, room, cx.ell()),
            label_style,
            room as u16,
        );
        if provider_inline {
            let prm = (m.x + m.w).saturating_sub(x1 + 2) as usize;
            if prm > 4 {
                put(
                    buf,
                    x1 + 2,
                    y,
                    &truncate(&it.hint, prm, cx.ell()),
                    quiet,
                    prm as u16,
                );
            }
        }
        if let Some(reason) = &it.reason {
            let rrm = (hx.saturating_sub(x1 + 3)) as usize;
            if rrm > 8 {
                put(
                    buf,
                    x1 + 2,
                    y,
                    &truncate(
                        &format!("{} {reason}", cx.t.structure("separator")),
                        rrm,
                        cx.ell(),
                    ),
                    quiet,
                    rrm as u16,
                );
            }
        }
        hits.add(rr, Target::PaletteItem(i));
    }
    let explain = items.get(p.selected).is_some_and(|i| i.reason.is_some());
    if info_height > 0 && m.body.height >= 6 {
        let panel = Rect::new(
            b.x,
            m.body.bottom().saturating_sub(info_height),
            b.width,
            info_height,
        );
        clear(buf, panel, cx.st(PRIMARY, RAISED));
        if let Some(PaletteItem {
            kind: PaletteKind::Model { reference, .. },
            ..
        }) = items.get(p.selected)
        {
            if let Some(model) = cx
                .app
                .state
                .models
                .iter()
                .find(|m| m["ref"].as_str() == Some(reference.as_str()))
            {
                let context = model["context"]
                    .as_u64()
                    .map(|n| format!("{n} tokens"))
                    .unwrap_or_else(|| "unknown".into());
                let efforts = model["efforts"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join(" / ")
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "none listed".into());
                put(
                    buf,
                    panel.x + 2,
                    panel.y,
                    &truncate(reference, panel.width.saturating_sub(4) as usize, cx.ell()),
                    cx.st(PRIMARY, RAISED),
                    panel.width.saturating_sub(4),
                );
                put(
                    buf,
                    panel.x + 2,
                    panel.y + 1,
                    &format!("Context: {context}"),
                    cx.st(MUTED, RAISED),
                    panel.width.saturating_sub(4),
                );
                put(
                    buf,
                    panel.x + 2,
                    panel.y + 2,
                    &format!("Efforts: {efforts}"),
                    cx.st(MUTED, RAISED),
                    panel.width.saturating_sub(4),
                );
            }
        }
    }
    let mut hints = vec![];
    if p.mode == PaletteMode::Models {
        hints.push(("m", "info"));
        hints.push(("tab", "favorite"));
    }
    if p.mode == PaletteMode::Sessions {
        hints.push(("tab", "scope"));
    }
    hints.extend_from_slice(&[
        (updown(cx), "move"),
        (
            "enter",
            if explain {
                "explain why it is off"
            } else {
                "run"
            },
        ),
        ("esc", "close"),
    ]);
    hint_row(cx, buf, &m, &hints);
    let count = format!(
        "{} of {}",
        if items.is_empty() { 0 } else { p.selected + 1 },
        items.len()
    );
    put(
        buf,
        m.x + m.w - width(&count) as u16,
        m.hint_y,
        &count,
        cx.st(MUTED, RAISED),
        width(&count) as u16,
    );
}

/// The recorder modal: source and three independent status rows, the durable
/// transcript with one provisional tail, then the action row and key hints.
/// The Recent page replaces the status block and transcript in the same modal.
fn draw_recorder(cx: &Cx, buf: &mut Buffer, area: Rect, hits: &mut HitMap) {
    use crate::recorder_view::{Page, TranscriptRowKind};

    let max_height = area.height.saturating_sub(2).max(8);
    let height = ((u32::from(area.height) * 7 / 10) as u16).clamp(8, max_height);
    let b = modal_box(area, MODAL_LARGE, height);
    let page = cx.app.ui.recorder.page;
    let title_key = if page == Page::Recent {
        "recorder.library.title"
    } else {
        "recorder.title"
    };
    // The detail page's first line is its own `← name`, so it has no modal title.
    let title = if page == Page::Detail {
        String::new()
    } else {
        cx.app.manifest.ui_text(title_key, &[])
    };
    let m = modal(cx, buf, area, b, &title, hits);
    let tier = if m.w >= 72 {
        crate::recorder_view::Width::Wide
    } else {
        crate::recorder_view::Width::Compact
    };
    let view = cx.app.recorder_view(tier);

    let value = cx.st(PRIMARY, RAISED);
    let muted = cx.st(MUTED, RAISED);
    let action_y = m.hint_y.saturating_sub(2);

    if page == Page::Recent {
        if let Some(recent) = view.recent.as_ref() {
            let dot_y = m.hint_y.saturating_sub(3);
            let label_y = m.hint_y.saturating_sub(2);
            let list_bottom = dot_y.saturating_sub(1);
            let mut y = m.body.y;
            let selected_index = cx
                .app
                .ui
                .recorder
                .focus
                .strip_prefix("recent.")
                .and_then(|n| n.parse::<usize>().ok());
            let visible = list_bottom.saturating_sub(y) as usize / 2;
            let mut top = (selected_index.unwrap_or(0) + 1).saturating_sub(visible);
            if let Some(selected) = selected_index {
                if selected < top {
                    top = selected;
                }
            }
            let rename = cx.app.ui.recorder.rename.clone();
            for (i, item) in recent.items.iter().enumerate().skip(top) {
                if y + 1 >= list_bottom {
                    break;
                }
                let row = Rect::new(m.x, y, m.w, 2);
                let selected = cx.app.ui.recorder.focus == format!("recent.{i}");
                let editing = rename.as_ref().filter(|rename| rename.id == item.id);
                let controls = editing.is_none() && (selected || cx.hovered(row));
                let title_style = if selected {
                    band(cx, buf, &m, y, "interactive.row_selected");
                    band(cx, buf, &m, y + 1, "interactive.row_selected");
                    cx.st(PRIMARY, SELECTED).add_modifier(Modifier::BOLD)
                } else {
                    value
                };
                let text_w = if controls { m.w.saturating_sub(4) } else { m.w };
                let label = match editing {
                    Some(rename) => format!("{}\u{258f}", rename.title),
                    None => item.label.clone(),
                };
                put(
                    buf,
                    m.x,
                    y,
                    &truncate(&label, text_w as usize, cx.ell()),
                    title_style,
                    text_w,
                );
                put(
                    buf,
                    m.x,
                    y + 1,
                    &truncate(&item.subtitle, m.w as usize, cx.ell()),
                    if selected {
                        cx.st(MUTED, SELECTED)
                    } else {
                        muted
                    },
                    m.w,
                );
                hits.add(row, Target::RecorderRecent(i));
                if controls {
                    let more = "\u{22ef}";
                    let delete = "\u{2715}";
                    let delete_x = m.x + m.w.saturating_sub(1);
                    let more_x = delete_x.saturating_sub(2);
                    let control_style = if selected {
                        cx.st(PRIMARY, SELECTED).add_modifier(Modifier::BOLD)
                    } else {
                        muted
                    };
                    put(buf, more_x, y, more, control_style, 1);
                    put(
                        buf,
                        delete_x,
                        y,
                        delete,
                        cx.st("status.error", if selected { SELECTED } else { RAISED }),
                        1,
                    );
                    hits.add(Rect::new(more_x, y, 1, 1), Target::RecorderRowMenu(i));
                    hits.add(Rect::new(delete_x, y, 1, 1), Target::RecorderRowDelete(i));
                }
                y += 2;
            }
            if let Some(empty) = recent.empty.as_deref() {
                put(buf, m.x, m.body.y, empty, muted, m.w);
            }
            if let Some(notice) = recent.notice.as_deref() {
                put(buf, m.x, list_bottom, notice, muted, m.w);
            }

            if let Some(menu_id) = cx.app.ui.recorder.menu.as_deref() {
                if let Some(index) = recent.items.iter().position(|item| item.id == menu_id) {
                    let ids = [
                        "recorder.copy_transcript",
                        "recorder.rename",
                        "recorder.export_audio",
                        "recorder.export_transcript",
                    ];
                    let labels: Vec<String> = ids
                        .iter()
                        .map(|id| {
                            let key = match *id {
                                "recorder.copy_transcript" => "recorder.action.copy_transcript",
                                "recorder.rename" => "recorder.library.rename",
                                "recorder.export_audio" => "recorder.library.export_audio",
                                "recorder.export_transcript" => {
                                    "recorder.library.export_transcript"
                                }
                                _ => id,
                            };
                            cx.app.manifest.ui_text(key, &[])
                        })
                        .collect();
                    let menu_w = labels
                        .iter()
                        .map(|label| width(label) as u16 + 4)
                        .max()
                        .unwrap_or(24)
                        .max(14)
                        .min(m.w);
                    let menu_h = (labels.len() as u16).saturating_add(2);
                    let row_y = (m.body.y + (index.saturating_sub(top) as u16) * 2)
                        .min(list_bottom.saturating_sub(2));
                    // Directly under the row's `⋯`, right-aligned to it.
                    let more_right = m.x + m.w.saturating_sub(2);
                    let menu_x = more_right.saturating_sub(menu_w).max(m.x);
                    let menu_y = (row_y + 1)
                        .min(list_bottom.saturating_sub(menu_h))
                        .max(m.r.y + 1);
                    let menu = Rect::new(menu_x, menu_y, menu_w, menu_h);
                    clear(buf, menu, cx.st(PRIMARY, RAISED));
                    let block = ratatui::widgets::Block::default()
                        .borders(ratatui::widgets::Borders::ALL)
                        .border_style(cx.st("border.strong", RAISED))
                        .style(cx.st(PRIMARY, RAISED));
                    ratatui::widgets::Widget::render(block, menu, buf);
                    hits.add(menu, Target::Swallow);
                    for (i, label) in labels.iter().enumerate() {
                        let rect = Rect::new(
                            menu.x + 1,
                            menu.y + 1 + i as u16,
                            menu.width.saturating_sub(2),
                            1,
                        );
                        let selected = i == cx.app.ui.recorder.menu_index;
                        if selected {
                            clear(buf, rect, cx.st(PRIMARY, SELECTED));
                        }
                        put(
                            buf,
                            rect.x + 1,
                            rect.y,
                            &truncate(label, rect.width.saturating_sub(1) as usize, cx.ell()),
                            if selected {
                                cx.st(PRIMARY, SELECTED).add_modifier(Modifier::BOLD)
                            } else {
                                value
                            },
                            rect.width.saturating_sub(1),
                        );
                        hits.add(rect, Target::RecorderMenuItem(i));
                    }
                }
            }

            // The list page's footer is the one action: a red record dot with
            // its label beneath, centred in the modal.
            let new_label = cx.app.manifest.ui_text("recorder.library.new", &[]);
            let dot = "\u{25cf}";
            let focused = cx.app.ui.recorder.focus == "recorder.start";
            let dot_style = cx
                .st("status.error", if focused { SELECTED } else { RAISED })
                .add_modifier(Modifier::BOLD);
            let label_style = if focused {
                cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD)
            } else {
                value
            };
            let dot_w = width(dot) as u16;
            let label_w = width(&new_label) as u16;
            let dot_x = m.x + m.w.saturating_sub(dot_w) / 2;
            let label_x = m.x + m.w.saturating_sub(label_w) / 2;
            put(buf, dot_x, dot_y, dot, dot_style, dot_w);
            put(
                buf,
                label_x,
                label_y,
                &truncate(&new_label, m.w as usize, cx.ell()),
                label_style,
                m.w,
            );
            let hit_x = dot_x.min(label_x);
            let hit_w = dot_w.max(label_w);
            hits.add(
                Rect::new(hit_x, dot_y, hit_w, 2),
                Target::RecorderButton("recorder.start".into()),
            );
        }
    } else if page == Page::Detail {
        if let Some(detail) = view.detail.as_ref() {
            let title_style = cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD);
            let top_y = m.r.y + 1;
            let back = "\u{2190}";
            let back_focused = cx.app.ui.recorder.focus == "detail.back";
            put(
                buf,
                m.x,
                top_y,
                back,
                if back_focused {
                    cx.st(ACCENT, SELECTED).add_modifier(Modifier::BOLD)
                } else {
                    cx.st(PRIMARY, RAISED)
                },
                1,
            );
            hits.add(Rect::new(m.x, top_y, 2, 1), Target::RecorderDetailBack);
            put(
                buf,
                m.x + 2,
                top_y,
                &truncate(&detail.title, m.w.saturating_sub(2) as usize, cx.ell()),
                title_style,
                m.w.saturating_sub(2),
            );

            // One row of peaks resampled to the modal's inner width: played
            // columns in the accent, upcoming muted, the playhead in full text.
            let wave_y = top_y + 1;
            let columns = m.w as usize;
            let peaks = crate::recorder_view::waveform_columns(&detail.peaks, columns);
            let playhead = if detail.samples > 0 {
                ((detail.position_samples as u128 * columns as u128 / detail.samples as u128)
                    as usize)
                    .min(columns.saturating_sub(1))
            } else {
                0
            };
            for (column, value) in peaks.iter().enumerate() {
                let style = if column < playhead {
                    cx.st(ACCENT, RAISED)
                } else if column == playhead {
                    cx.st(PRIMARY, RAISED).add_modifier(Modifier::REVERSED)
                } else {
                    muted
                };
                let glyph = crate::recorder_view::waveform_glyph(*value).to_string();
                put(buf, m.x + column as u16, wave_y, &glyph, style, 1);
                hits.add(
                    Rect::new(m.x + column as u16, wave_y, 1, 1),
                    Target::RecorderDetailWave(column as u16),
                );
            }

            let play_y = top_y + 2;
            let play = if detail.playing {
                "\u{23f8}"
            } else {
                "\u{25b6}"
            };
            let enabled = detail.loaded && detail.audio_error.is_none();
            let play_focused = cx.app.ui.recorder.focus == "detail.play";
            put(
                buf,
                m.x,
                play_y,
                play,
                if !enabled {
                    muted
                } else if play_focused {
                    cx.st(ACCENT, SELECTED).add_modifier(Modifier::BOLD)
                } else {
                    cx.st(PRIMARY, RAISED)
                },
                1,
            );
            if enabled {
                hits.add(Rect::new(m.x, play_y, 2, 1), Target::RecorderDetailPlay);
            }
            let time = format!("{} / {}", detail.position, detail.duration);
            put(buf, m.x + 2, play_y, &time, muted, m.w.saturating_sub(2));
            if let Some(loading) = detail.loading.as_deref() {
                let x = m.x + 2 + width(&time) as u16 + 2;
                if x < m.x + m.w {
                    put(
                        buf,
                        x,
                        play_y,
                        &truncate(loading, (m.x + m.w - x) as usize, cx.ell()),
                        muted,
                        m.x + m.w - x,
                    );
                }
            }

            let notice_y = play_y + 1;
            let transcript_top = notice_y + 1;
            let transcript_bottom = action_y.saturating_sub(1);
            let rows_fit = (transcript_bottom.saturating_sub(transcript_top) / 2) as usize;
            let anchor = cx
                .app
                .ui
                .recorder
                .focus
                .strip_prefix("detail.segment.")
                .and_then(|n| n.parse::<usize>().ok())
                .or(detail.active);
            let auto_top = anchor
                .map(|anchor| anchor.saturating_sub(rows_fit.saturating_sub(1) / 2))
                .unwrap_or(0)
                .min(detail.rows.len().saturating_sub(rows_fit));
            cx.app.ui.recorder.detail_auto_top.set(auto_top);
            cx.app.ui.recorder.detail_viewport.set(rows_fit);
            let top = cx
                .app
                .recorder_detail_top(std::time::Instant::now(), auto_top)
                .min(detail.rows.len().saturating_sub(rows_fit));
            hits.add(
                Rect::new(
                    m.x,
                    transcript_top,
                    m.w,
                    transcript_bottom.saturating_sub(transcript_top),
                ),
                Target::RecorderDetailTranscript,
            );
            for (line, (index, row)) in detail
                .rows
                .iter()
                .enumerate()
                .skip(top)
                .take(rows_fit)
                .enumerate()
            {
                let y = transcript_top + line as u16 * 2;
                let active = detail.active == Some(index);
                let focused = cx.app.ui.recorder.focus == format!("detail.segment.{index}");
                let bar = if active { "\u{258c}" } else { " " };
                put(
                    buf,
                    m.x,
                    y,
                    &format!("{bar}{}", row.timestamp),
                    if active { cx.st(ACCENT, RAISED) } else { muted },
                    m.w,
                );
                let style = if active {
                    cx.st(ACCENT, RAISED).add_modifier(Modifier::BOLD)
                } else if focused {
                    cx.st(PRIMARY, SELECTED)
                } else {
                    muted
                };
                put(
                    buf,
                    m.x,
                    y + 1,
                    &truncate(&format!("{bar}{}", row.text), m.w as usize, cx.ell()),
                    style,
                    m.w,
                );
                hits.add(
                    Rect::new(m.x, y, m.w, 2),
                    Target::RecorderDetailSegment(index),
                );
            }
            if let Some(empty) = detail.empty.as_deref() {
                if rows_fit > 0 {
                    put(
                        buf,
                        m.x,
                        transcript_top,
                        &truncate(empty, m.w as usize, cx.ell()),
                        muted,
                        m.w,
                    );
                }
            }

            let copy = format!(
                "[ {} ]",
                cx.app
                    .manifest
                    .ui_text("recorder.action.copy_transcript", &[])
            );
            let copy_w = width(&copy) as u16;
            let copy_focused = cx.app.ui.recorder.focus == "detail.copy";
            put(
                buf,
                m.x,
                action_y,
                &truncate(&copy, m.w as usize, cx.ell()),
                if copy_focused {
                    cx.st(ACCENT, SELECTED).add_modifier(Modifier::BOLD)
                } else {
                    value
                },
                m.w,
            );
            hits.add(
                Rect::new(m.x, action_y, copy_w.min(m.w), 1),
                Target::RecorderButton("recorder.copy_transcript".into()),
            );

            let notice = detail.audio_error.as_deref().or(cx
                .app
                .ui
                .recorder
                .detail
                .as_ref()
                .and_then(|detail| detail.notice.as_deref()));
            if let Some(notice) = notice {
                put(
                    buf,
                    m.x,
                    notice_y,
                    &truncate(notice, m.w as usize, cx.ell()),
                    if detail.audio_error.is_some() {
                        cx.st("status.warning", RAISED)
                    } else {
                        muted
                    },
                    m.w,
                );
            }
        }
    } else {
        let mut y = m.body.y;
        if let Some(source) = view.source.as_deref() {
            put(
                buf,
                m.x,
                y,
                &truncate(source, m.w as usize, cx.ell()),
                muted,
                m.w,
            );
            y += 1;
        }
        let label_w = 12.min(m.w);
        status_line(
            cx,
            buf,
            &m,
            y,
            label_w,
            "Capture",
            view.capture.as_deref(),
            value,
        );
        if let Some(level) = view.level {
            draw_level(cx, buf, &m, y, level);
        }
        y += 1;
        status_line(
            cx,
            buf,
            &m,
            y,
            label_w,
            "Audio",
            view.audio.as_deref(),
            value,
        );
        y += 1;
        if let Some(detail) = view.audio_detail.as_deref() {
            put(
                buf,
                m.x + label_w,
                y,
                &truncate(detail, m.w.saturating_sub(label_w) as usize, cx.ell()),
                muted,
                m.w.saturating_sub(label_w),
            );
            y += 1;
        }
        if let Some(warning) = view.audio_warning.as_deref() {
            put(
                buf,
                m.x + label_w,
                y,
                &truncate(warning, m.w.saturating_sub(label_w) as usize, cx.ell()),
                cx.st("status.warning", RAISED),
                m.w.saturating_sub(label_w),
            );
            y += 1;
        }
        status_line(
            cx,
            buf,
            &m,
            y,
            label_w,
            "Transcript",
            view.transcript_status.as_deref(),
            value,
        );
        y += 1;
        if let Some(detail) = view.transcript_detail.as_deref() {
            put(
                buf,
                m.x + label_w,
                y,
                &truncate(detail, m.w.saturating_sub(label_w) as usize, cx.ell()),
                muted,
                m.w.saturating_sub(label_w),
            );
            y += 1;
        }

        // Divider, transcript viewport, then the action row's divider.
        let rule = cx.st("border.default", RAISED);
        let transcript_top = (y + 1).min(action_y.saturating_sub(2));
        put(
            buf,
            m.x,
            transcript_top.saturating_sub(1),
            &cx.t.structure("separator").repeat(m.w as usize),
            rule,
            m.w,
        );
        put(
            buf,
            m.x,
            action_y.saturating_sub(1),
            &cx.t.structure("separator").repeat(m.w as usize),
            rule,
            m.w,
        );
        let viewport = action_y.saturating_sub(1).saturating_sub(transcript_top) as usize;
        let id = cx.app.ui.recorder.shown_id().unwrap_or_default();
        let back = cx
            .app
            .ui
            .recorder
            .scroll_back
            .get(&id)
            .copied()
            .unwrap_or(0);
        let max_top = view.rows.len().saturating_sub(viewport);
        let top = if back == 0 {
            max_top
        } else {
            max_top.saturating_sub(back)
        };
        for (line, row) in view.rows.iter().skip(top).take(viewport).enumerate() {
            let style = match row.kind {
                TranscriptRowKind::Final => value,
                TranscriptRowKind::Provisional => {
                    cx.st(MUTED, RAISED).add_modifier(Modifier::ITALIC)
                }
                TranscriptRowKind::Pending | TranscriptRowKind::Earlier => muted,
                TranscriptRowKind::Error => cx.st("status.warning", RAISED),
            };
            put(
                buf,
                m.x,
                transcript_top + line as u16,
                &truncate(&row.label, m.w as usize, cx.ell()),
                style,
                m.w,
            );
        }
        if view.rows.is_empty() {
            let capturing = cx
                .app
                .ui
                .recorder
                .owner
                .as_ref()
                .is_some_and(|owner| owner.active());
            let text = if capturing {
                cx.app
                    .manifest
                    .ui_text("recorder.transcript.listening", &[])
            } else {
                String::new()
            };
            if !text.is_empty() {
                put(
                    buf,
                    m.x,
                    transcript_top,
                    &truncate(&text, m.w as usize, cx.ell()),
                    muted,
                    m.w,
                );
            }
        }
        if view.jump_live && viewport > 0 {
            let chip = format!("[ {} ]", cx.app.manifest.ui_text("recorder.jump_live", &[]));
            let chip_w = width(&chip) as u16;
            let focused = cx.app.ui.recorder.focus == "jump_live";
            let style = if focused {
                cx.st(PRIMARY, SELECTED).add_modifier(Modifier::BOLD)
            } else {
                cx.st(SECONDARY, RAISED)
            };
            let y = transcript_top + viewport as u16 - 1;
            let x = m.x + m.w.saturating_sub(chip_w);
            put(buf, x, y, &chip, style, chip_w);
            hits.add(Rect::new(x, y, chip_w, 1), Target::RecorderJumpLive);
        }
    }

    // Action row: enabled buttons first, then disabled ones (muted, no focus).
    // The recordings list replaces it with its New recording footer.
    let mut x = m.x;
    let mut draw_button = |x: u16, button: &crate::recorder_view::RecorderButton| {
        let label = format!("[ {} ]", button.label);
        let w = width(&label) as u16;
        if x + w > m.x + m.w {
            return x;
        }
        let focused = button.enabled && cx.app.ui.recorder.focus == button.id;
        let token = if button.enabled { PRIMARY } else { MUTED };
        let style = if focused {
            cx.st(token, SELECTED).add_modifier(Modifier::BOLD)
        } else if button.enabled {
            cx.st(token, RAISED)
        } else {
            muted
        };
        put(buf, x, action_y, &label, style, w);
        if button.enabled {
            hits.add(
                Rect::new(x, action_y, w, 1),
                Target::RecorderButton(button.id.clone()),
            );
        }
        x + w + 1
    };
    if page == Page::Recorder {
        for button in &view.buttons {
            x = draw_button(x, button);
        }
        for button in &view.disabled {
            x = draw_button(x, button);
        }
    }
    // Esc closes the list modal, so the list's hint says close rather than back.
    let hint = if page == Page::Recent {
        view.hint.replace("esc back", "esc close")
    } else {
        view.hint.clone()
    };
    put(
        buf,
        m.x,
        m.hint_y,
        &truncate(&hint, m.w as usize, cx.ell()),
        muted,
        m.w,
    );

    if let Some(dialog) = cx.app.ui.recorder.dialog.as_ref() {
        draw_recorder_dialog(cx, buf, area, dialog, hits);
    }
}

#[allow(clippy::too_many_arguments)]
fn status_line(
    cx: &Cx,
    buf: &mut Buffer,
    m: &Modal,
    y: u16,
    label_w: u16,
    name: &str,
    text: Option<&str>,
    style: Style,
) {
    put(buf, m.x, y, name, cx.st(MUTED, RAISED), label_w);
    if let Some(text) = text {
        put(
            buf,
            m.x + label_w,
            y,
            &truncate(text, m.w.saturating_sub(label_w) as usize, cx.ell()),
            style,
            m.w.saturating_sub(label_w),
        );
    }
}

/// The compact 8-cell level meter; it is drawn only while this client records.
fn draw_level(cx: &Cx, buf: &mut Buffer, m: &Modal, y: u16, level: f64) {
    const CELLS: [&str; 8] = [
        "\u{2581}", "\u{2582}", "\u{2583}", "\u{2584}", "\u{2585}", "\u{2586}", "\u{2587}",
        "\u{2588}",
    ];
    const ASCII: [&str; 8] = [".", ":", "-", "=", "+", "*", "#", "%"];
    let glyphs = if cx.t.opts.ascii { &ASCII } else { &CELLS };
    let lit = (level.clamp(0.0, 1.0) * 8.0).ceil() as usize;
    let s: String = (0..8)
        .map(|i| if i < lit { glyphs[i] } else { glyphs[0] })
        .collect();
    let style = cx.st("status.error", RAISED);
    let w = width(&s) as u16;
    put(buf, m.x + m.w.saturating_sub(w), y, &s, style, w);
}

fn draw_recorder_dialog(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    dialog: &crate::ui::RecorderDialog,
    hits: &mut HitMap,
) {
    let (title, body, buttons, focus) = match dialog {
        crate::ui::RecorderDialog::Quit { button } => (
            cx.app.manifest.ui_text("recorder.quit.title", &[]),
            cx.app.manifest.ui_text("recorder.quit.body", &[]),
            vec![
                (cx.app.manifest.ui_text("recorder.quit.confirm", &[]), true),
                (cx.app.manifest.ui_text("recorder.quit.cancel", &[]), false),
            ],
            *button,
        ),
        crate::ui::RecorderDialog::Delete { button, .. } => (
            cx.app.manifest.ui_text("recorder.delete.title", &[]),
            cx.app.manifest.ui_text("recorder.delete.body", &[]),
            vec![
                (
                    cx.app.manifest.ui_text("recorder.delete.confirm", &[]),
                    true,
                ),
                (
                    cx.app.manifest.ui_text("recorder.delete.cancel", &[]),
                    false,
                ),
            ],
            *button,
        ),
    };
    let b = modal_box(area, MODAL_SMALL, 10.min(area.height.saturating_sub(2)));
    let m = modal(cx, buf, area, b, &title, hits);
    // A stray click outside the confirmation must not dismiss the recorder.
    hits.add(area, Target::Swallow);
    let rows = text::wrap(&body, m.w as usize);
    for (i, line) in rows.iter().take(3).enumerate() {
        put(
            buf,
            m.x,
            m.body.y + i as u16,
            &truncate(line, m.w as usize, cx.ell()),
            cx.st(PRIMARY, RAISED),
            m.w,
        );
    }
    let by = m.body.y + 3;
    let total: u16 = buttons
        .iter()
        .map(|(label, _)| width(label) as u16 + 6)
        .sum::<u16>()
        .saturating_sub(2);
    let mut x = m.x + m.w.saturating_sub(total);
    for (i, (label, danger)) in buttons.iter().enumerate() {
        let s = format!("[ {label} ]");
        let w = width(&s) as u16;
        let token = if *danger { "status.error" } else { PRIMARY };
        let style = if i == focus {
            cx.st(token, SELECTED).add_modifier(Modifier::BOLD)
        } else {
            cx.st(token, RAISED)
        };
        let x1 = put(buf, x, by, &s, style, w);
        hits.add(Rect::new(x, by, x1 - x, 1), Target::RecorderDialogButton(i));
        x = x1 + 2;
    }
    hint_row(
        cx,
        buf,
        &m,
        &[
            ("left/right", "choose"),
            ("enter", "confirm"),
            ("esc", "cancel"),
        ],
    );
}

/// The notification history: the modal recipe, one entry per two rows at most.
fn draw_notifications(cx: &Cx, buf: &mut Buffer, area: Rect, selected: usize, hits: &mut HitMap) {
    let b = modal_box(area, MODAL_MEDIUM, 30);
    let m = modal(cx, buf, area, b, "Notifications", hits);
    hint_row(
        cx,
        buf,
        &m,
        &[(updown(cx), "move"), ("enter", "open"), ("esc", "close")],
    );
    let hist = &cx.app.ui.alerts.history;
    if hist.is_empty() {
        put(
            buf,
            m.x,
            m.body.y,
            "Nothing yet. Toasts and alerts are kept here.",
            cx.st(MUTED, RAISED),
            m.w,
        );
        return;
    }
    let mut y = m.body.y;
    for (i, n) in hist.iter().enumerate() {
        let shown_text = if n.count > 1 {
            format!("{} ×{}", n.text, n.count)
        } else {
            n.text.clone()
        };
        let rows = text::wrap(&shown_text, m.w.saturating_sub(3) as usize);
        let h = rows.len().min(2) as u16;
        if y + h > m.body.bottom() {
            break;
        }
        let rr = Rect::new(b.x + 1, y, b.width - 2, h);
        let mut style = cx.st(PRIMARY, RAISED);
        let mut bg = Style::default();
        if i == selected {
            band(cx, buf, &m, y, PRIMARY);
            style = cx.st(PRIMARY, RAISED);
            bg = Style::default();
        }
        let (g, tok) = cx.level(n.level);
        put(buf, m.x, y, g, cx.st(tok, RAISED).patch(bg), 2);
        for (j, l) in rows.iter().take(2).enumerate() {
            put(buf, m.x + 3, y + j as u16, l, style, m.w.saturating_sub(3));
        }
        hits.add(rr, Target::NoticeItem(i));
        y += h;
    }
}

/// The full text of one alert: the modal recipe, the title from the alert,
/// the whole text wrapped and scrollable (D15).
/// Text width and visible rows of the inspector overlay.
pub fn inspector_metrics(area: Rect) -> (usize, usize) {
    let b = modal_box(area, MODAL_LARGE, 40);
    (
        b.width.saturating_sub(4) as usize,
        (b.height as usize).saturating_sub(6).max(4),
    )
}

/// The native inspector: a fixed header (views, live state, filters, sessions), a
/// scrolling body whose selected row is bold, and the key hints.
fn draw_inspector(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    i: &crate::inspector::Inspector,
    hits: &mut HitMap,
) {
    let (width, _) = inspector_metrics(area);
    let parts = i.parts(width, crate::app::now_secs());
    let b = modal_box(area, MODAL_LARGE, 40);
    let m = modal(cx, buf, area, b, "Session inspector", hits);
    let mut y = m.body.y;
    for (n, line) in parts.fixed.iter().enumerate() {
        let style = if n == 2 {
            if line.starts_with('○') {
                cx.st("status.error", RAISED)
            } else if line.starts_with('‖') {
                cx.st("status.warning", RAISED)
            } else {
                cx.st("status.success", RAISED)
            }
        } else if n == 1 {
            cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD)
        } else {
            cx.st(SECONDARY, RAISED)
        };
        put(buf, m.x, y, line, style, m.w);
        y += 1;
    }
    for (row, col, w, id) in &parts.tree_hits {
        let at = m.body.y + *row as u16;
        if at < y && *col < m.w as usize {
            hits.add(
                Rect::new(m.x + *col as u16, at, (*w as u16).min(m.w), 1),
                Target::InspectorSession(id.clone()),
            );
        }
    }
    let h = (m.body.y + m.body.height).saturating_sub(y) as usize;
    let top = i.page().top.min(parts.body.len().saturating_sub(h));
    let bold = cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD);
    for (k, row) in parts.body.iter().skip(top).take(h).enumerate() {
        let style = if Some(top + k) == parts.cursor {
            bold
        } else if row.starts_with("Omitted") || row.starts_with("Error") {
            cx.st("status.warning", RAISED)
        } else if row.starts_with(' ') || row.starts_with("…") {
            cx.st(SECONDARY, RAISED)
        } else {
            cx.st(PRIMARY, RAISED)
        };
        put(buf, m.x, y + k as u16, row, style, m.w);
    }
    for (line, id) in &parts.row_hits {
        if *line >= top && *line < top + h {
            hits.add(
                Rect::new(m.x, y + (*line - top) as u16, m.w, 1),
                Target::InspectorRow(id.clone()),
            );
        }
    }
    hint_row(
        cx,
        buf,
        &m,
        &[
            ("1-6", "view"),
            ("j/k", "select"),
            ("enter", "expand"),
            ("/", "search"),
            ("esc", "close"),
        ],
    );
}

/// The pasted-text modal fills most of the frame: 90% of its width and 85%
/// of its height.
fn context_detail_box(area: Rect) -> Rect {
    let width = (u32::from(area.width) * 90 / 100) as u16;
    let height = (u32::from(area.height) * 85 / 100) as u16;
    paint::modal_rect_capped(area, width, height, 85)
}

/// This modal puts its title on the first row and the text directly beneath it:
/// no blank rows at the top, and the key hints on the last row.
fn context_detail_modal_of(rect: Rect) -> Modal {
    let mut m = Modal::of(rect);
    m.body = Rect::new(m.x, rect.y + 1, m.w, rect.height.saturating_sub(2));
    m.hint_y = rect.bottom().saturating_sub(1);
    m
}

fn context_detail_rows(text: &str, width: usize) -> Vec<String> {
    text.split('\n')
        .flat_map(|line| {
            if line.is_empty() {
                vec![String::new()]
            } else {
                text::wrap(line, width.max(1))
            }
        })
        .collect()
}

fn context_detail_layout(area: Rect, text: &str) -> (Rect, Vec<String>) {
    let rect = context_detail_box(area);
    let body = context_detail_modal_of(rect).body;
    let width = body.width as usize;
    let mut rows = context_detail_rows(text, width);
    // A scroll bar needs the last body cell, so rewrap inside it when the
    // text overflows.
    if rows.len() > body.height as usize && width > 1 {
        rows = context_detail_rows(text, width - 1);
    }
    (rect, rows)
}

fn draw_image_preview(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    name: &str,
    data_url: &str,
    hits: &mut HitMap,
) {
    let wide = MODAL_LARGE;
    let high = (area.height as u32 * 80 / 100)
        .clamp(10, area.height.saturating_sub(4).max(10) as u32) as u16;
    let b = modal_box(area, wide, high);
    let m = modal(cx, buf, area, b, name, hits);
    if m.body.width == 0 || m.body.height == 0 {
        return;
    }
    let key = format!("full:{name}");
    if let Some(state) = cx.app.image_viewer.borrow_mut().protocol(&key, data_url) {
        let image =
            ratatui_image::StatefulImage::<ratatui_image::protocol::StatefulProtocol>::new()
                .resize(ratatui_image::Resize::Fit(None));
        ratatui::widgets::StatefulWidget::render(image, m.body, buf, state);
    }
    hint_row(cx, buf, &m, &[("esc", "close")]);
}

/// The drawing modal: the picture, the pen colours and actions, then the keys.
fn draw_annotate(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    annotation: &crate::annotate::Annotation,
    hits: &mut HitMap,
) {
    use crate::annotate::{fit, PixelRect};
    let wide = MODAL_LARGE;
    let high = (area.height as u32 * 80 / 100)
        .clamp(12, area.height.saturating_sub(4).max(12) as u32) as u16;
    let b = modal_box(area, wide, high);
    let m = modal(
        cx,
        buf,
        area,
        b,
        &format!("Mark up {}", annotation.name),
        hits,
    );
    if m.body.width == 0 || m.body.height < 3 {
        return;
    }
    let tools_y = m.body.bottom() - 1;
    let picture = Rect::new(m.body.x, m.body.y, m.body.width, m.body.height - 2);
    let live = cx.app.annotate_live.borrow().supported();
    if live {
        let mut state = cx.app.annotate_live.borrow_mut();
        // Zooming the terminal changes the cell size; the kernel knows it.
        if let Ok(size) = crossterm::terminal::window_size() {
            if size.columns > 0 && size.rows > 0 && size.width > 0 && size.height > 0 {
                state.set_font((size.width / size.columns, size.height / size.rows));
            }
        }
        let (cell_w, cell_h) = state.font();
        let (cell_w, cell_h) = (u32::from(cell_w), u32::from(cell_h));
        let room = PixelRect {
            x: u32::from(picture.x) * cell_w,
            y: u32::from(picture.y) * cell_h,
            width: u32::from(picture.width) * cell_w,
            height: u32::from(picture.height) * cell_h,
        };
        if let Some(natural) = annotation.natural {
            let rect = fit(natural, room);
            annotation.canvas.set(rect);
            state.sync(annotation, rect);
        }
    } else {
        let url = annotation
            .flattened
            .as_deref()
            .unwrap_or(&annotation.data_url);
        let (cell_w, cell_h) = cx.app.annotate_live.borrow().font();
        let (cell_w, cell_h) = (u32::from(cell_w), u32::from(cell_h));
        let mut viewer = cx.app.image_viewer.borrow_mut();
        if let Some(state) = viewer.protocol("annotate", url) {
            let resize = ratatui_image::Resize::Fit(None);
            let shown = state.size_for(resize.clone(), picture);
            let target = Rect::new(
                picture.x + picture.width.saturating_sub(shown.width) / 2,
                picture.y + picture.height.saturating_sub(shown.height) / 2,
                shown.width.min(picture.width),
                shown.height.min(picture.height),
            );
            annotation.canvas.set(PixelRect {
                x: u32::from(target.x) * cell_w,
                y: u32::from(target.y) * cell_h,
                width: u32::from(target.width) * cell_w,
                height: u32::from(target.height) * cell_h,
            });
            let image =
                ratatui_image::StatefulImage::<ratatui_image::protocol::StatefulProtocol>::new()
                    .resize(resize);
            ratatui::widgets::StatefulWidget::render(image, target, buf, state);
            if annotation.drawing {
                draw_annotate_cells(annotation, target, buf);
            }
        }
    }
    draw_annotate_tools(cx, buf, &m, tools_y, annotation, hits);
    hint_row(
        cx,
        buf,
        &m,
        &[
            ("1-4", "colour"),
            ("u", "undo"),
            ("x", "clear"),
            ("enter", "done"),
            ("esc", "cancel"),
        ],
    );
}

/// The stroke in progress where the terminal cannot draw it live.
fn draw_annotate_cells(annotation: &crate::annotate::Annotation, shown: Rect, buf: &mut Buffer) {
    let Some(stroke) = annotation.strokes.last() else {
        return;
    };
    let ink = Color::Rgb(stroke.color[0], stroke.color[1], stroke.color[2]);
    let cell = |point: &[f32; 2]| {
        (
            f32::from(shown.x) + point[0] * f32::from(shown.width.saturating_sub(1)),
            f32::from(shown.y) + point[1] * f32::from(shown.height.saturating_sub(1)),
        )
    };
    let mut mark = |x: f32, y: f32| {
        if let Some(cell) = buf.cell_mut((x.round() as u16, y.round() as u16)) {
            cell.set_skip(false);
            cell.set_symbol(" ");
            cell.set_bg(ink);
        }
    };
    let mut previous: Option<(f32, f32)> = None;
    for point in &stroke.points {
        let (x, y) = cell(point);
        if let Some((from_x, from_y)) = previous {
            // Sample so a fast drag still leaves a connected line of cells.
            let steps = (x - from_x).abs().max((y - from_y).abs()).ceil().max(1.0);
            for step in 1..=steps as u32 {
                let t = step as f32 / steps;
                mark(from_x + (x - from_x) * t, from_y + (y - from_y) * t);
            }
        } else {
            mark(x, y);
        }
        previous = Some((x, y));
    }
}

/// The row under the picture: pen colours on the left, actions on the right.
fn draw_annotate_tools(
    cx: &Cx,
    buf: &mut Buffer,
    m: &Modal,
    y: u16,
    annotation: &crate::annotate::Annotation,
    hits: &mut HitMap,
) {
    let inks = crate::theme::annotation_inks();
    let mut x = m.x;
    for (i, ink) in inks.iter().enumerate() {
        let selected = annotation.ink == i;
        let bracket = cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD);
        put(buf, x, y, if selected { "[" } else { " " }, bracket, 1);
        put(
            buf,
            x + 1,
            y,
            "  ",
            Style::default().bg(Color::Rgb(ink[0], ink[1], ink[2])),
            2,
        );
        put(buf, x + 3, y, if selected { "]" } else { " " }, bracket, 1);
        hits.add(Rect::new(x, y, 4, 1), Target::AnnotateInk(i));
        x += 5;
    }
    let has_strokes = !annotation.strokes.is_empty();
    let actions = [
        ("Undo", Target::AnnotateUndo, has_strokes),
        ("Clear", Target::AnnotateClear, has_strokes),
        ("Done", Target::AnnotateDone, true),
    ];
    let width: u16 = actions
        .iter()
        .map(|(label, _, _)| label.len() as u16 + 2)
        .sum();
    let mut action_x = (m.x + m.w).saturating_sub(width).max(x);
    for (label, target, enabled) in actions {
        let style = if enabled {
            cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD)
        } else {
            cx.st(MUTED, RAISED)
        };
        let end = put(buf, action_x, y, label, style, label.len() as u16);
        if enabled {
            hits.add(Rect::new(action_x, y, label.len() as u16, 1), target);
        }
        action_x = end + 2;
    }
}

pub(crate) fn context_detail_max(area: Rect, text: &str) -> usize {
    let (rect, rows) = context_detail_layout(area, text);
    rows.len()
        .saturating_sub(context_detail_modal_of(rect).body.height as usize)
}

fn draw_context_detail(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    title: &str,
    text: &str,
    top: usize,
    hits: &mut HitMap,
) {
    let (b, rows) = context_detail_layout(area, text);
    paint::scrim(cx.t, buf, area);
    clear(buf, b, cx.st(PRIMARY, RAISED));
    hits.add(b, Target::Swallow);
    let m = context_detail_modal_of(b);
    put(
        buf,
        m.x,
        b.y,
        &truncate(title, m.w as usize, cx.ell()),
        cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD),
        m.w,
    );
    let h = m.body.height as usize;
    let top = top.min(rows.len().saturating_sub(h));
    // The same body text as a user's timeline message.
    let style = cx.t.role_style("user_text");
    for (i, row) in rows.iter().skip(top).take(h).enumerate() {
        put(buf, m.x, m.body.y + i as u16, row, style, m.w);
    }
    draw_modal_scroll_bar(cx, buf, m.body, top, rows.len());
    hint_row(
        cx,
        buf,
        &m,
        &[("c", "copy"), (updown(cx), "scroll"), ("esc", "close")],
    );
}

/// A quiet scroll bar in a modal body's last column while the text overflows.
fn draw_modal_scroll_bar(cx: &Cx, buf: &mut Buffer, body: Rect, top: usize, total: usize) {
    let h = body.height as usize;
    if total <= h || body.width == 0 || h == 0 {
        return;
    }
    let track = h as u32;
    let thumb = (track * track).div_ceil(total as u32).max(1).min(track) as u16;
    let max_top = (total - h) as u32;
    let travel = track.saturating_sub(thumb as u32);
    let offset = ((top.min(total - h) as u32) * travel / max_top.max(1)) as u16;
    let style = cx.st("interactive.scrollbar", RAISED);
    for y in body.y + offset..body.y + offset + thumb {
        put(
            buf,
            body.right() - 1,
            y,
            cx.t.structure("rail_heavy"),
            style,
            1,
        );
    }
}

/// The `Subagent done` modal: fixed facts, then the exact notice text the model
/// received (wrapped, not re-rendered), scrollable; Enter opens the child.
fn subagent_done_text_rows(area: Rect, text: &str) -> (Rect, Vec<String>) {
    let wide = MODAL_LARGE;
    let inner = modal_box(area, wide, 10).width.saturating_sub(4) as usize;
    let rows: Vec<String> = text
        .split('\n')
        .flat_map(|line| {
            if line.is_empty() {
                vec![String::new()]
            } else {
                text::wrap(line, inner.max(1))
            }
        })
        .collect();
    (
        modal_box(area, wide, (rows.len() + 9).clamp(10, 40) as u16),
        rows,
    )
}

pub(crate) fn subagent_done_max(area: Rect, text: &str) -> usize {
    let (rect, rows) = subagent_done_text_rows(area, text);
    let body = Modal::of(rect).body.height.saturating_sub(3) as usize;
    rows.len().saturating_sub(body)
}

#[allow(clippy::too_many_arguments)]
fn draw_subagent_done(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    session_id: &str,
    agent: &str,
    title: &str,
    model: &str,
    duration: &str,
    state: &str,
    text: &str,
    top: usize,
    hits: &mut HitMap,
) {
    let (b, rows) = subagent_done_text_rows(area, text);
    let m = modal(cx, buf, area, b, "Subagent done", hits);
    if m.body.height < 4 {
        hint_row(cx, buf, &m, &[("esc", "close")]);
        return;
    }
    let sep = cx.sep();
    let agent_style = cx
        .st(PRIMARY, RAISED)
        .patch(cx.t.agent_style(agent))
        .add_modifier(Modifier::BOLD);
    let mut x = put(
        buf,
        m.x,
        m.body.y,
        &crate::text::capitalize(agent),
        agent_style,
        m.w,
    );
    if !title.is_empty() {
        let rest = format!("{sep}{title}");
        put(
            buf,
            x,
            m.body.y,
            &truncate(&rest, m.r.right().saturating_sub(x) as usize, cx.ell()),
            cx.st(SECONDARY, RAISED),
            m.r.right().saturating_sub(x),
        );
    }
    let mut meta: Vec<&str> = Vec::new();
    if !model.is_empty() {
        meta.push(model);
    }
    if !duration.is_empty() {
        meta.push(duration);
    }
    let meta_line = meta.join(&sep);
    x = put(
        buf,
        m.x,
        m.body.y + 1,
        &truncate(&meta_line, m.w as usize, cx.ell()),
        cx.st(MUTED, RAISED),
        m.w,
    );
    if state == "failed" || state == "interrupted" {
        let tail = format!("{sep}{state}");
        put(
            buf,
            x,
            m.body.y + 1,
            &truncate(&tail, m.r.right().saturating_sub(x) as usize, cx.ell()),
            cx.st("status.error", RAISED),
            m.r.right().saturating_sub(x),
        );
    }
    let body = m.body.height.saturating_sub(3) as usize;
    let top = top.min(rows.len().saturating_sub(body));
    for (i, row) in rows.iter().skip(top).take(body).enumerate() {
        put(
            buf,
            m.x,
            m.body.y + 3 + i as u16,
            row,
            cx.st(PRIMARY, RAISED),
            m.w,
        );
    }
    let mut hints: Vec<(&str, &str)> = Vec::new();
    if subagent_done_max(area, text) > 0 {
        hints.push((updown(cx), "scroll"));
    }
    if cx.app.state.model.sessions.contains_key(session_id) {
        hints.push(("enter", "open session"));
    }
    hints.push(("esc", "close"));
    hint_row(cx, buf, &m, &hints);
}

/// One entry of an entry list (Tools, Skills, MCP, kernels and shells): a name
/// line, one description line cut to the width, and its details under it when
/// it is open.
struct ListEntry {
    /// The switch column (`● `, `○ `, or blank when locked); `None` in lists
    /// without switches.
    marker: Option<&'static str>,
    toggle: Option<Target>,
    name: String,
    meta: Vec<Span<'static>>,
    description: String,
    /// A right-aligned action on the name line, such as a shell's `[stop]`.
    action: Option<(&'static str, Target)>,
    /// A second action left of `action`, such as a browser tab's `[front]`.
    action_extra: Option<(&'static str, Target)>,
    target: Target,
}

#[allow(clippy::large_enum_variant)]
enum ListBlock {
    Heading(String),
    Note(Span<'static>),
    Entry(ListEntry),
}

/// One drawn row of an entry list: its entry and index, whether it is the
/// entry's name line, and its spans.
type ListRow<'a> = (
    Option<&'a ListEntry>,
    Option<usize>,
    bool,
    Vec<Span<'static>>,
);

/// Cells before an entry's name: the switch column, then the fold glyph.
fn entry_indent(switches: bool) -> usize {
    if switches {
        4
    } else {
        2
    }
}

/// The width of an open entry's details, which start under its name.
fn entry_list_inner(area: Rect, switches: bool) -> usize {
    (modal_box(area, MODAL_LARGE, 10).width.saturating_sub(4) as usize)
        .saturating_sub(entry_indent(switches))
        .max(1)
}

/// Rows of an open entry's details the list shows before the arrows scroll them.
fn entry_page(area: Rect) -> usize {
    (area.height as usize)
        .clamp(10, 40)
        .saturating_sub(10)
        .max(1)
}

/// Verbatim text wrapped at `inner` cells.
fn plain_rows(text: &str, inner: usize) -> Vec<Vec<Span<'static>>> {
    text.lines()
        .flat_map(|line| {
            paint::wrap_ranges(line, inner.max(1))
                .into_iter()
                .map(|range| vec![Span::raw(line[range].to_owned())])
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The shared list modal: the cursor entry is banded, Enter opens its details
/// under it (`body`, scrolled by `top`), and the list scrolls to keep it in view.
#[allow(clippy::too_many_arguments)]
fn draw_entry_list(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    title: &str,
    title_note: Option<&str>,
    blocks: &[ListBlock],
    cursor: usize,
    open: Option<usize>,
    body: &[Vec<Span<'static>>],
    top: usize,
    hints: &[(&str, &str)],
    image: Option<&EntryImage>,
    anchor: Option<Rect>,
    hits: &mut HitMap,
) {
    let quiet = cx.st(MUTED, RAISED);
    let section = quiet.add_modifier(Modifier::BOLD);
    // The row (in `rows`, possibly above the first one drawn) where the open entry's image begins.
    let mut image_row: Option<i64> = None;
    let room = resources_inner_width(area, anchor, false);
    let mut rows: Vec<ListRow> = Vec::new();
    let (mut cursor_start, mut cursor_end) = (0, 0);
    let mut index = 0;
    let mut heading_at = None;
    for block in blocks {
        match block {
            ListBlock::Heading(text) => {
                if !rows.is_empty() {
                    rows.push((None, None, false, Vec::new()));
                }
                heading_at = Some(rows.len());
                rows.push((None, None, false, vec![Span::styled(text.clone(), section)]));
            }
            ListBlock::Note(span) => {
                heading_at = None;
                rows.push((None, None, false, vec![span.clone()]));
            }
            ListBlock::Entry(entry) => {
                let i = index;
                index += 1;
                let start = rows.len();
                let pad = entry.marker.map_or(0, width);
                let mut line = Vec::new();
                if let Some(marker) = entry.marker {
                    line.push(Span::styled(marker, quiet));
                }
                line.push(Span::styled(
                    format!("{} ", cx.t.fold(open == Some(i))),
                    quiet,
                ));
                let name = cx.st(PRIMARY, RAISED);
                line.push(Span::styled(
                    entry.name.clone(),
                    if i == cursor {
                        name.add_modifier(Modifier::BOLD)
                    } else {
                        name
                    },
                ));
                line.extend(entry.meta.iter().cloned());
                rows.push((Some(entry), Some(i), true, line));
                let description = entry
                    .description
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                if !description.is_empty() {
                    rows.push((
                        Some(entry),
                        Some(i),
                        false,
                        vec![Span::styled(
                            format!(
                                "{}{}",
                                " ".repeat(pad + 2),
                                truncate(&description, room.saturating_sub(pad + 2), cx.ell())
                            ),
                            quiet,
                        )],
                    ));
                }
                if open == Some(i) {
                    let rail = format!("{}{} ", " ".repeat(pad), cx.t.structure("rail"));
                    if let Some(image) = image {
                        image_row = Some(rows.len() as i64 + image.at as i64 - top as i64);
                    }
                    for row in body.iter().skip(top) {
                        let mut spans = vec![Span::styled(rail.clone(), quiet)];
                        spans.extend(row.iter().cloned());
                        rows.push((None, None, false, spans));
                    }
                }
                if i == cursor {
                    // The first entry of a section brings its heading into view.
                    cursor_start = heading_at.unwrap_or(start);
                    cursor_end = rows.len();
                }
                heading_at = None;
            }
        }
    }
    if blocks.is_empty() {
        rows.push((
            None,
            None,
            false,
            vec![Span::styled("Nothing here.", quiet)],
        ));
    }
    let m = match anchor {
        Some(anchor) => {
            let Some(b) =
                resource_popup_frame(cx, buf, area, anchor, title, title_note, rows.len(), hits)
            else {
                return;
            };
            Modal::popup(b)
        }
        None => {
            let b = modal_box(area, MODAL_LARGE, (rows.len() + 6).clamp(10, 40) as u16);
            modal(cx, buf, area, b, title, hits)
        }
    };
    let h = m.body.height as usize;
    let first = cursor_end.saturating_sub(h).min(cursor_start);
    let selected_bg = cx.st(PRIMARY, SELECTED).bg;
    for (row, (entry, i, head, spans)) in rows.iter().skip(first).take(h).enumerate() {
        let y = m.body.y + row as u16;
        let Some(entry) = entry else {
            draw_spans(cx, buf, m.x, y, spans, m.w);
            continue;
        };
        let banded = *i == Some(cursor);
        if banded {
            band(cx, buf, &m, y, PRIMARY);
        }
        let action = entry.action.as_ref().filter(|_| *head);
        let action_w = action.map_or(0, |(label, _)| width(label) as u16);
        let room =
            m.w.saturating_sub(if action_w > 0 { action_w + 1 } else { 0 });
        let surface = cx.st(PRIMARY, RAISED);
        let mut at = m.x;
        for span in spans {
            if at >= m.x + room {
                break;
            }
            let mut style = surface.patch(span.style);
            if let (true, Some(bg)) = (banded, selected_bg) {
                style = style.bg(bg);
            }
            at = put(buf, at, y, span.content.as_ref(), style, m.x + room - at);
        }
        hits.add(Rect::new(m.x, y, room, 1), entry.target.clone());
        if let (true, Some(toggle)) = (*head, entry.toggle.as_ref()) {
            hits.add(Rect::new(m.x, y, 2, 1), toggle.clone());
        }
        if let (true, Some((label, target))) = (*head, entry.action_extra.as_ref()) {
            let w = width(label) as u16;
            let x = m.x + m.w - action_w - 1 - w;
            let mut style = cx.st("status.info", RAISED);
            if let (true, Some(bg)) = (banded, selected_bg) {
                style = style.bg(bg);
            }
            put(buf, x, y, label, style, w);
            hits.add(Rect::new(x, y, w, 1), target.clone());
        }
        if let Some((label, target)) = action {
            let x = m.x + m.w - action_w;
            let mut style = cx.st("status.warning", RAISED);
            if let (true, Some(bg)) = (banded, selected_bg) {
                style = style.bg(bg);
            }
            put(buf, x, y, label, style, action_w);
            hits.add(Rect::new(x, y, action_w, 1), target.clone());
        }
    }
    if let (Some(image), Some(first_row)) = (image, image_row) {
        let x = m.x + 2;
        let w = m.w.saturating_sub(2).min(image.width);
        let virtual_top = m.body.y as i64 + first_row - first as i64;
        let y0 = virtual_top.max(m.body.y as i64);
        let y1 = (virtual_top + image.rows as i64).min(m.body.bottom() as i64);
        if w > 0 && y1 > y0 {
            let mut viewer = cx.app.image_viewer.borrow_mut();
            if let Some(state) = viewer.protocol_for_clip(
                &image.key,
                &image.data_url,
                y0 != virtual_top || y1 != virtual_top + image.rows as i64,
            ) {
                draw_image_clipped(
                    buf,
                    state,
                    Rect::new(x, 0, w, image.rows as u16),
                    virtual_top,
                    Rect::new(x, y0 as u16, w, (y1 - y0) as u16),
                );
            }
        }
    }
    hint_row(cx, buf, &m, hints);
}

/// A picture under an open entry's details: `rows` blank body rows start at body row `at`.
struct EntryImage {
    key: String,
    data_url: String,
    at: usize,
    rows: usize,
    width: u16,
}

/// The rows a browser tab's screenshot preview takes under its details.
const TAB_PREVIEW_ROWS: usize = 10;

fn kernel_variables(kernel: &Value) -> Vec<String> {
    kernel["variables"]
        .as_array()
        .map(|variables| {
            variables
                .iter()
                .map(|variable| {
                    let name = variable["name"].as_str().unwrap_or("?");
                    let kind = variable["type"].as_str().unwrap_or("?");
                    let repr = variable["repr"].as_str().unwrap_or("");
                    format!("{name}: {kind} = {repr}")
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Everything known about a kernel or a shell, shown when its entry is open.
pub(crate) fn resource_details(
    app: &App,
    kind: crate::ui::ResourceKind,
    index: usize,
) -> Option<String> {
    let (kernels, jobs) = app.resource_entries(kind);
    let owner = |id: &Value| {
        id.as_str()
            .map(|id| session_label(app, id))
            .unwrap_or_else(|| "unknown session".to_owned())
    };
    if let Some(kernel) = kernels.get(index) {
        let id = kernel["id"].as_str().unwrap_or("kernel");
        let fetched = app.state.kernel_details.get(id);
        let data = match fetched {
            Some(Ok(v)) => v,
            _ => kernel,
        };
        let busy = kernel["busy"].as_bool() == Some(true) || data["busy"].as_bool() == Some(true);
        let mut lines = vec![format!(
            "Kernel {id} · {}",
            if busy { "busy" } else { "idle" }
        )];
        if let Some(created) = data["created"].as_f64().filter(|c| *c > 0.0) {
            lines.push(format!(
                "Created: {} ago",
                crate::timeline::fmt_duration((now_secs() - created).max(0.0))
            ));
        }
        // Core also reports a wall-clock `last_used_at`; `last_used` is monotonic.
        match data["last_used_at"].as_f64().filter(|t| *t > 0.0) {
            Some(at) => lines.push(format!(
                "Last used: {} ago",
                crate::timeline::fmt_duration((now_secs() - at).max(0.0))
            )),
            None => lines.push("Last used: Not reported".to_owned()),
        }
        let creator = data["created_by"].as_str().unwrap_or("unknown");
        lines.push(format!("Created by: {}", owner(&data["created_by"])));
        let others: Vec<String> = data["users"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|u| *u != creator)
            .map(|u| session_label(app, u))
            .collect();
        lines.push(format!(
            "Also used by: {}",
            if others.is_empty() {
                "No other sessions".to_owned()
            } else {
                others.join(", ")
            }
        ));
        let variables = kernel_variables(data);
        if variables.is_empty() {
            lines.push("Variables: None".to_owned());
        } else {
            lines.push("Variables:".to_owned());
            lines.extend(variables.into_iter().map(|v| format!("  {v}")));
        }
        let count = data["cell_count"].as_u64().unwrap_or(0);
        let clipped = data["cells_clipped"].as_u64().unwrap_or(0);
        lines.push(format!(
            "Cells: {count}{}",
            if clipped > 0 {
                format!(
                    " · {clipped} earlier {} not retained",
                    if clipped == 1 { "cell" } else { "cells" }
                )
            } else {
                String::new()
            }
        ));
        match fetched {
            None => lines.push("Recent cells: Loading…".to_owned()),
            Some(Err(e)) => lines.push(format!("Could not read the kernel: {e}")),
            Some(Ok(v)) => {
                let cells = v["cells"].as_array().cloned().unwrap_or_default();
                if cells.is_empty() {
                    lines.push(
                        if clipped > 0 || count > 0 {
                            "Recent cells: No retained cells."
                        } else {
                            "Recent cells: No cells yet."
                        }
                        .to_owned(),
                    );
                } else {
                    lines.push("Recent cells:".to_owned());
                    for cell in cells.iter().rev().take(4).rev() {
                        let number = cell["number"].as_u64().unwrap_or(0);
                        let error = cell["error"].as_str().filter(|e| !e.trim().is_empty());
                        let duration = cell["duration_s"].as_f64();
                        let status = if error.is_some() {
                            "error"
                        } else if duration.is_some() {
                            "ok"
                        } else {
                            "running"
                        };
                        let dur = duration
                            .map(|d| format!(" {}", crate::timeline::fmt_duration(d.max(0.0))))
                            .unwrap_or_default();
                        lines.push(format!("  In [{number}] {status}{dur}"));
                        let first = cell["code"]
                            .as_str()
                            .unwrap_or("")
                            .lines()
                            .map(str::trim)
                            .find(|l| !l.is_empty())
                            .unwrap_or("");
                        lines.push(format!("    {first}"));
                        if let Some(err) = error {
                            lines.push(format!("    {}", err.lines().next().unwrap_or("").trim()));
                        }
                    }
                }
            }
        }
        return Some(lines.join("\n"));
    }
    let Some(job) = jobs.get(index.checked_sub(kernels.len())?) else {
        let tab = *app
            .resource_tabs(kind)
            .get(index.checked_sub(kernels.len() + jobs.len())?)?;
        return Some(format!(
            "URL: {}\nSession: {}\nBrowser: {}",
            tab["url"].as_str().unwrap_or(""),
            owner(&tab["session"]),
            tab_browser_label(tab)
        ));
    };
    let mut lines = vec![
        format!("$ {}", job["command"].as_str().unwrap_or("")),
        format!("Session: {}", owner(&job["session_id"])),
    ];
    if let Some(directory) = job["directory"].as_str().filter(|d| !d.is_empty()) {
        lines.push(format!("Directory: {directory}"));
    }
    let chars = job["output_chars"].as_u64().unwrap_or(0);
    let dropped = job["dropped_chars"].as_u64().unwrap_or(0);
    let mut output = format!(
        "Output: {chars} {}",
        if chars == 1 { "char" } else { "chars" }
    );
    if dropped > 0 {
        output.push_str(&format!(" · {dropped} dropped"));
    }
    lines.push(output);
    if let Some(timeout) = job["timeout"].as_f64() {
        lines.push(format!(
            "Timeout: {}",
            crate::timeline::fmt_duration(timeout)
        ));
    }
    Some(lines.join("\n"))
}

/// How far the arrows scroll inside an open kernel or shell before moving on.
pub(crate) fn resource_overflow(
    app: &App,
    area: Rect,
    kind: crate::ui::ResourceKind,
    index: usize,
    anchor: Option<Rect>,
) -> usize {
    let (kernels, jobs) = app.resource_entries(kind);
    let preview = if index >= kernels.len() + jobs.len() {
        TAB_PREVIEW_ROWS + 1
    } else {
        0
    };
    let page = match anchor {
        Some(anchor) => resources_popup_page(area, anchor),
        None => entry_page(area),
    };
    resource_details(app, kind, index).map_or(0, |text| {
        (plain_rows(&text, resources_inner_width(area, anchor, false)).len() + preview)
            .saturating_sub(page)
    })
}

/// The subagents popover's time: how long a working or waiting child has been running
/// (`2m 05s`), or how long since an idle, finished or failed child's last activity
/// (`3m ago`, `just now`).
pub(crate) fn subagent_when(
    live: bool,
    ses: Option<&crate::api::Session>,
    now: f64,
) -> Option<String> {
    let ses = ses?;
    if live {
        let start = crate::timeline::child_run_start(ses);
        if start <= 0.0 {
            return None;
        }
        Some(crate::timeline::fmt_duration((now - start).max(0.0)))
    } else {
        let when = text::ago(now, ses.updated);
        (!when.is_empty()).then_some(when)
    }
}

/// Live kernels and background shells of the viewed session tree, as an entry
/// list: Enter opens an entry's details under it; `s` stops a running shell.
#[allow(clippy::too_many_arguments)]
fn draw_resources(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    top: usize,
    kind: crate::ui::ResourceKind,
    selected: usize,
    open: Option<usize>,
    anchor: Option<Rect>,
    hits: &mut HitMap,
) {
    use crate::ui::ResourceKind;
    let (kernels, jobs) = cx.app.resource_entries(kind);
    let quiet = cx.st(MUTED, RAISED);
    let mut blocks = Vec::new();
    if let Some(error) = &cx.app.state.resources_error {
        blocks.push(ListBlock::Note(Span::styled(
            format!("Could not refresh: {error}"),
            cx.st("status.warning", RAISED),
        )));
    }
    if matches!(kind, ResourceKind::All | ResourceKind::Kernels) {
        if anchor.is_none() {
            blocks.push(ListBlock::Heading(format!("Kernels ({})", kernels.len())));
        }
        if kernels.is_empty() {
            blocks.push(ListBlock::Note(Span::styled("No live kernels.", quiet)));
        }
        for (index, kernel) in kernels.iter().enumerate() {
            let id = kernel["id"].as_str().unwrap_or("kernel").to_owned();
            let busy = kernel["busy"].as_bool() == Some(true);
            let cells = kernel["cell_count"].as_u64().unwrap_or(0);
            blocks.push(ListBlock::Entry(ListEntry {
                marker: None,
                toggle: None,
                name: id.clone(),
                meta: vec![
                    Span::styled(" · ", quiet),
                    Span::styled(
                        if busy { "busy" } else { "idle" },
                        if busy {
                            cx.st("status.warning", RAISED)
                        } else {
                            quiet
                        },
                    ),
                    Span::styled(
                        format!(" · {cells} {}", if cells == 1 { "cell" } else { "cells" }),
                        quiet,
                    ),
                ],
                description: kernel_variables(kernel).join(" · "),
                action: (open == Some(index))
                    .then(|| ("[delete]", Target::ResourceKernelDelete(id.clone()))),
                action_extra: None,
                target: Target::ResourceEntry(index),
            }));
        }
    }
    if matches!(kind, ResourceKind::All | ResourceKind::Shells) {
        let running = jobs
            .iter()
            .filter(|job| job["status"].as_str() == Some("running"))
            .count();
        if anchor.is_none() {
            blocks.push(ListBlock::Heading(format!(
                "Background shells ({running} live, {} kept)",
                jobs.len()
            )));
        }
        if jobs.is_empty() {
            blocks.push(ListBlock::Note(Span::styled(
                "No background shells.",
                quiet,
            )));
        }
        for (index, job) in jobs.iter().enumerate() {
            let id = job["id"].as_str().unwrap_or("job");
            let status = job["status"].as_str().unwrap_or("unknown");
            let token = match status {
                "running" => "status.info",
                "done" => "status.success",
                "timeout" | "killed" => "status.warning",
                "error" => "status.error",
                _ => MUTED,
            };
            let mut meta = vec![
                Span::styled(" · ", quiet),
                Span::styled(status.to_owned(), cx.st(token, RAISED)),
            ];
            if let Some(exit) = job["exit_code"].as_i64() {
                meta.push(Span::styled(format!(" · exit {exit}"), quiet));
            }
            let duration = job["duration_s"].as_f64().unwrap_or(0.0);
            meta.push(Span::styled(
                format!(" · {}", crate::timeline::fmt_duration(duration)),
                quiet,
            ));
            blocks.push(ListBlock::Entry(ListEntry {
                marker: None,
                toggle: None,
                name: id.to_owned(),
                meta,
                description: format!("$ {}", job["command"].as_str().unwrap_or("")),
                action: (status == "running")
                    .then(|| ("[stop]", Target::ResourceStop(id.to_owned()))),
                action_extra: None,
                target: Target::ResourceEntry(kernels.len() + index),
            }));
        }
    }
    let subagents = if kind == ResourceKind::Subagents {
        cx.app.view_subagents()
    } else {
        Vec::new()
    };
    let working = subagents
        .iter()
        .filter(|(_, _, status, _)| {
            matches!(
                *status,
                "Working" | "Waiting on child" | "Waiting for approval" | "Waiting for answer"
            )
        })
        .count();
    if kind == ResourceKind::Subagents {
        let heading = if working > 0 {
            format!("Subagents ({}) · {working} working", subagents.len())
        } else {
            format!("Subagents ({})", subagents.len())
        };
        if anchor.is_none() {
            blocks.push(ListBlock::Heading(heading));
        }
        if subagents.is_empty() {
            blocks.push(ListBlock::Note(Span::styled("No subagents.", quiet)));
        }
        let now = now_secs();
        let depths: Vec<usize> = subagents.iter().map(|(_, depth, _, _)| *depth).collect();
        let guides = nexus_interface::tree_guides(&depths);
        for (index, (id, _, status, carried)) in subagents.iter().enumerate() {
            let (branch, below) = tree_prefix(cx, &guides[index]);
            let ses = cx.app.state.model.sessions.get(id);
            let title = ses
                .map(|s| {
                    if s.title.trim().is_empty() {
                        s.id.clone()
                    } else {
                        s.title.clone()
                    }
                })
                .unwrap_or_else(|| id.clone());
            let agent = ses.map(|s| s.agent.clone()).unwrap_or_default();
            let model = ses
                .map(|s| cx.app.display_ref(&cx.app.effective_model(Some(s))))
                .unwrap_or_default();
            let live = matches!(
                *status,
                "Working" | "Waiting on child" | "Waiting for approval" | "Waiting for answer"
            );
            let mut detail = vec![agent, model];
            if *carried {
                detail.push(cx.app.manifest.ui_text("subagent.carried", &[]));
            }
            if let Some(when) = subagent_when(live, ses, now) {
                detail.push(when);
            }
            detail.retain(|p| !p.is_empty());
            let token = match *status {
                "Failed" => "status.error",
                "Waiting for approval" | "Waiting for answer" => "status.warning",
                "Working" | "Waiting on child" => PRIMARY,
                _ => MUTED,
            };
            blocks.push(ListBlock::Entry(ListEntry {
                marker: None,
                toggle: None,
                name: format!("{branch}{title}"),
                meta: vec![
                    Span::styled(" · ", quiet),
                    Span::styled(status.to_string(), cx.st(token, RAISED)),
                ],
                description: format!("{below}{}", detail.join(&format!(" {}", cx.sep()))),
                action: None,
                action_extra: None,
                target: Target::ResourceEntry(index),
            }));
            let _ = live;
        }
    }
    let tabs = cx.app.resource_tabs(kind);
    if matches!(kind, ResourceKind::All | ResourceKind::Browser) {
        if anchor.is_none() {
            blocks.push(ListBlock::Heading(format!("Browser tabs ({})", tabs.len())));
        }
        if tabs.is_empty() {
            blocks.push(ListBlock::Note(Span::styled("No browser tabs.", quiet)));
        }
        for (index, tab) in tabs.iter().enumerate() {
            let id = tab["id"].as_str().unwrap_or("tab");
            let url = tab["url"].as_str().unwrap_or("");
            let title = tab["title"]
                .as_str()
                .filter(|t| !t.is_empty())
                .unwrap_or(url);
            blocks.push(ListBlock::Entry(ListEntry {
                marker: None,
                toggle: None,
                name: title.to_owned(),
                meta: vec![
                    Span::styled(" · ", quiet),
                    Span::styled(tab_browser_label(tab), quiet),
                ],
                description: url.to_owned(),
                action: Some(("[close]", Target::ResourceTabClose(id.to_owned()))),
                action_extra: Some(("[front]", Target::ResourceTabFront(id.to_owned()))),
                target: Target::ResourceEntry(kernels.len() + jobs.len() + index),
            }));
        }
    }
    let total = kernels.len() + jobs.len() + tabs.len() + subagents.len();
    let mut hints = Vec::new();
    if total > 0 {
        hints.push((updown(cx), "move"));
        hints.push((
            "enter",
            if kind == ResourceKind::Subagents {
                "open"
            } else {
                "details"
            },
        ));
    }
    if !kernels.is_empty() {
        hints.push(("d", "delete kernel"));
    }
    if !jobs.is_empty() {
        hints.push(("s", "stop"));
    }
    if !tabs.is_empty() {
        hints.push(("x", "close tab"));
        hints.push(("f", "front"));
    }
    hints.push(("esc", "close"));
    let mut body = open
        .and_then(|index| resource_details(cx.app, kind, index))
        .map(|text| plain_rows(&text, resources_inner_width(area, anchor, false)))
        .unwrap_or_default();
    // An open browser tab shows its latest screenshot under its details.
    let mut image = None;
    if let Some(tab) = open
        .and_then(|index| index.checked_sub(kernels.len() + jobs.len()))
        .and_then(|index| tabs.get(index))
    {
        let id = tab["id"].as_str().unwrap_or("");
        let at = body.len();
        match cx.app.state.tab_previews.get(id) {
            Some(Ok(url)) => {
                body.extend(std::iter::repeat_n(Vec::new(), TAB_PREVIEW_ROWS));
                image = Some(EntryImage {
                    key: format!("tab:{id}"),
                    data_url: url.clone(),
                    at,
                    rows: TAB_PREVIEW_ROWS,
                    width: 60,
                });
            }
            Some(Err(error)) => body.push(vec![Span::styled(
                format!("preview unavailable: {error}"),
                cx.st("status.warning", RAISED),
            )]),
            None => body.push(vec![Span::styled("preview: loading…", quiet)]),
        }
    }
    let (title, title_note): (String, Option<String>) = match kind {
        ResourceKind::Kernels if anchor.is_some() => (format!("Kernels · {}", kernels.len()), None),
        ResourceKind::Shells if anchor.is_some() => {
            let running = jobs
                .iter()
                .filter(|job| job["status"].as_str() == Some("running"))
                .count();
            let done = jobs.len().saturating_sub(running);
            (
                format!("Shells · {running}"),
                (done > 0).then(|| format!("· {done} done")),
            )
        }
        ResourceKind::Browser if anchor.is_some() => {
            (format!("Browser tabs · {}", tabs.len()), None)
        }
        ResourceKind::Kernels => ("Kernels".to_owned(), None),
        ResourceKind::Shells => ("Shells".to_owned(), None),
        ResourceKind::Browser => ("Browser tabs".to_owned(), None),
        ResourceKind::Subagents if anchor.is_some() => {
            (format!("Subagents · {working}/{}", subagents.len()), None)
        }
        ResourceKind::Subagents => ("Subagents".to_owned(), None),
        ResourceKind::All => ("Kernels, shells and browser tabs".to_owned(), None),
    };
    draw_entry_list(
        cx,
        buf,
        area,
        &title,
        title_note.as_deref(),
        &blocks,
        selected.min(total.saturating_sub(1)),
        open,
        &body,
        top,
        &hints,
        image.as_ref(),
        anchor,
        hits,
    );
}

/// Which browser a tab is in: Nexus's own or the user's Chrome.
fn tab_browser_label(tab: &Value) -> &'static str {
    if tab["mode"].as_str() == Some("chrome") {
        "your Chrome"
    } else {
        "Nexus browser"
    }
}

/// The details of the automation at `index`, as the open entry shows them.
pub(crate) fn automation_body(app: &App, index: usize) -> Option<String> {
    let summary = *app.automation_entries().get(index)?;
    let detail = summary["id"]
        .as_str()
        .and_then(|id| app.ui.automation_details.get(id));
    Some(crate::app::automations::automation_details(summary, detail))
}

/// One scheduled send as the Scheduled messages list shows it.
pub(crate) struct ScheduledRow {
    at: String,
    project: String,
    agent: String,
    model: String,
    first: String,
    failed: bool,
    error: Option<String>,
}

/// One scheduled send as both lists show it; the project name prefers the name stored with the
/// record, then this client's project name, then the id.
pub(crate) fn scheduled_row(app: &App, entry: &Value, now: u64) -> ScheduledRow {
    let at = entry["deliver_at"]
        .as_str()
        .and_then(crate::app::schedule::parse_rfc3339)
        .map(|at| crate::app::schedule::local_label(at, now))
        .unwrap_or_else(|| "?".into());
    let agent = entry["agent"]
        .as_str()
        .filter(|a| !a.is_empty())
        .unwrap_or("default")
        .to_owned();
    let model = entry["model"]
        .as_str()
        .filter(|m| !m.is_empty())
        .unwrap_or("default");
    let model = app.display_ref(model);
    ScheduledRow {
        at,
        project: crate::app::schedule::scheduled_project_name(app, entry),
        agent,
        model,
        first: crate::app::schedule::first_line(entry["text"].as_str().unwrap_or("")),
        failed: entry["state"].as_str() == Some("failed"),
        error: entry["error"]
            .as_str()
            .filter(|e| !e.is_empty())
            .map(str::to_owned),
    }
}

/// Line offsets and heights of the Scheduled messages rows: a failed row adds a line for its
/// reason, so the list is laid out in lines rather than records.
pub(crate) fn scheduled_offsets(app: &App) -> Vec<(usize, usize)> {
    let mut y = 0;
    app.scheduled_sends()
        .iter()
        .map(|entry| {
            let start = y;
            let height = if entry["state"].as_str() == Some("failed") {
                2
            } else {
                1
            };
            y += height;
            (start, height)
        })
        .collect()
}

/// Rows visible inside the Scheduled messages modal.
pub(crate) fn scheduled_page(app: &App, area: Rect) -> usize {
    let lines = scheduled_offsets(app)
        .last()
        .map_or(1, |(start, height)| start + height);
    let height = (lines + 6).clamp(8, 40) as u16;
    modal_box(area, MODAL_LARGE, height)
        .height
        .saturating_sub(6)
        .max(1) as usize
}

/// The first line drawn, keeping the selected record inside the page. The result is always a
/// record's first line.
pub(crate) fn scheduled_top(app: &App, selected: usize, top: usize, area: Rect) -> usize {
    let offsets = scheduled_offsets(app);
    let page = scheduled_page(app, area);
    let Some(&(start, height)) = offsets.get(selected) else {
        return 0;
    };
    let last = offsets.last().map_or(0, |(start, _)| *start);
    let top = top.min(last);
    if start < top || start + height > top + page {
        let target = start + height;
        offsets
            .iter()
            .map(|(start, _)| *start)
            .filter(|candidate| *candidate <= start && target - *candidate <= page)
            .max()
            .unwrap_or(start)
    } else {
        top
    }
}

/// Pending and failed scheduled messages of every project (`scheduled.open`), as one list:
/// the arrows move, Enter sends a pending message now or copies a failed one, `d` cancels a
/// pending message after asking or dismisses a failed one.
fn draw_scheduled(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    selected: usize,
    top: usize,
    hits: &mut HitMap,
) {
    let app = cx.app;
    let quiet = cx.st(MUTED, RAISED);
    let entries = app.scheduled_sends();
    let offsets = scheduled_offsets(app);
    let now = now_secs() as u64;
    let lines = offsets.last().map_or(1, |(start, height)| start + height);
    let height = (lines + 6).clamp(8, 40) as u16;
    let b = modal_box(area, MODAL_LARGE, height);
    let m = modal(cx, buf, area, b, "Scheduled messages", hits);
    let selected = selected.min(entries.len().saturating_sub(1));
    let top = top.min(offsets.last().map_or(0, |(start, _)| *start));
    let mut y = m.body.y;
    let bottom = m.body.bottom();
    if let Some(error) = &app.ui.scheduled_sends_error {
        put(
            buf,
            m.x,
            y,
            &truncate(
                &format!("Could not read scheduled sends: {error}"),
                usize::from(m.w),
                cx.ell(),
            ),
            cx.st("status.error", RAISED),
            m.w,
        );
    } else if app.ui.scheduled_sends.is_none() {
        put(buf, m.x, y, "Loading…", quiet, m.w);
    } else if entries.is_empty() {
        put(buf, m.x, y, "No scheduled messages", quiet, m.w);
    } else {
        for (index, entry) in entries.iter().enumerate() {
            let (start, _) = offsets[index];
            if start < top {
                continue;
            }
            if y >= bottom {
                break;
            }
            let row = scheduled_row(app, entry, now);
            let picked = index == selected;
            if picked {
                band(cx, buf, &m, y, PRIMARY);
            }
            let base = if picked {
                cx.st(PRIMARY, SELECTED).add_modifier(Modifier::BOLD)
            } else {
                cx.st(SECONDARY, RAISED)
            };
            let error_style = if picked {
                cx.st("status.error", SELECTED).add_modifier(Modifier::BOLD)
            } else {
                cx.st("status.error", RAISED)
            };
            let mark = if row.failed {
                if cx.t.opts.ascii {
                    "x "
                } else {
                    "✗ "
                }
            } else if cx.t.opts.ascii {
                "@ "
            } else {
                "◷ "
            };
            put(
                buf,
                m.x,
                y,
                mark,
                if row.failed { error_style } else { base },
                2,
            );
            let action = if row.failed {
                ("[copy]", Target::ScheduledCopy(index))
            } else {
                ("[send now]", Target::ScheduledSendNow(index))
            };
            let action_w = width(action.0) as u16;
            let room = m.w.saturating_sub(2 + action_w + 1);
            let main = format!(
                "{} · {} · {} / {} · {}",
                row.at, row.project, row.agent, row.model, row.first
            );
            put(
                buf,
                m.x + 2,
                y,
                &truncate(&main, usize::from(room), cx.ell()),
                base,
                room,
            );
            let x = m.x + m.w - action_w;
            put(
                buf,
                x,
                y,
                action.0,
                if picked {
                    cx.st("status.info", SELECTED).add_modifier(Modifier::BOLD)
                } else {
                    cx.st("status.info", RAISED)
                },
                action_w,
            );
            hits.add(Rect::new(m.x, y, m.w, 1), Target::ScheduledEntry(index));
            hits.add(Rect::new(x, y, action_w, 1), action.1);
            y += 1;
            if row.failed && y < bottom {
                let error = format!(
                    "not sent: {}",
                    row.error.as_deref().unwrap_or("unknown error")
                );
                put(
                    buf,
                    m.x + 2,
                    y,
                    &truncate(&error, usize::from(m.w.saturating_sub(2)), cx.ell()),
                    error_style,
                    m.w.saturating_sub(2),
                );
                hits.add(Rect::new(m.x, y, m.w, 1), Target::ScheduledEntry(index));
                y += 1;
            }
        }
    }
    let mut hints = Vec::new();
    if let Some(entry) = entries.get(selected) {
        if entry["state"].as_str() == Some("failed") {
            hints.push(("enter", "copy text"));
            hints.push(("d", "dismiss"));
        } else {
            hints.push(("enter", "send now"));
            hints.push(("d", "cancel"));
        }
    }
    hints.push((updown(cx), "move"));
    hints.push(("esc", "close"));
    hint_row(cx, buf, &m, &hints);
}

/// How far the arrows scroll inside an open automation before moving on.
pub(crate) fn automation_overflow(app: &App, area: Rect, index: usize) -> usize {
    automation_body(app, index).map_or(0, |text| {
        plain_rows(&text, entry_list_inner(area, true))
            .len()
            .saturating_sub(entry_page(area))
    })
}

/// Every automation of this project (or all projects), grouped by project, as
/// an entry list: the switch pauses or resumes, `[run]` checks it now, Enter
/// opens its details and recent checks (docs/automations.md).
#[allow(clippy::too_many_arguments)]
fn draw_automations(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    all: bool,
    selected: usize,
    open: Option<usize>,
    top: usize,
    hits: &mut HitMap,
) {
    let app = cx.app;
    let quiet = cx.st(MUTED, RAISED);
    let entries = app.automation_entries();
    let mut blocks = Vec::new();
    if let Some(error) = &app.ui.automations_error {
        blocks.push(ListBlock::Note(Span::styled(
            format!("Could not refresh: {error}"),
            cx.st("status.warning", RAISED),
        )));
    }
    if app.ui.automations.is_none() && app.ui.automations_error.is_none() {
        blocks.push(ListBlock::Note(Span::styled("Loading…", quiet)));
    } else if entries.is_empty() {
        blocks.push(ListBlock::Note(Span::styled(
            "No automations. Add a file under .nexus/automations/ or ask an agent to make one.",
            quiet,
        )));
    }
    let mut heading: Option<String> = None;
    for (index, a) in entries.iter().enumerate() {
        let group = if a["scope"].as_str() == Some("global") {
            "Global".to_owned()
        } else {
            a["project_id"]
                .as_str()
                .and_then(|id| app.state.model.projects.get(id))
                .map_or_else(|| "Project".to_owned(), |p| p.name.clone())
        };
        if heading.as_deref() != Some(group.as_str()) {
            blocks.push(ListBlock::Heading(group.clone()));
            heading = Some(group);
        }
        let error = a["error"].as_str();
        let active = a["active"].as_bool() == Some(true);
        let enabled = a["enabled"].as_bool() != Some(false);
        let mut meta = Vec::new();
        if error.is_none() {
            meta.push(Span::styled(
                format!(" · {}", a["schedule"].as_str().unwrap_or("")),
                quiet,
            ));
        }
        let (state, token) = match (error, active, enabled) {
            (Some(_), _, _) => (Some("error"), "status.error"),
            (None, false, false) => (Some("off in its file"), MUTED),
            (None, false, true) => (Some("paused"), "status.warning"),
            (None, true, _) => (None, MUTED),
        };
        if let Some(state) = state {
            meta.push(Span::styled(" · ", quiet));
            meta.push(Span::styled(state, cx.st(token, RAISED)));
        }
        if a["running"].as_bool() == Some(true) {
            meta.push(Span::styled(" · ", quiet));
            meta.push(Span::styled("checking", cx.st("status.info", RAISED)));
        } else if let Some(status) = a["last"]["status"].as_str() {
            let token = match status {
                "started" => "status.success",
                "error" => "status.error",
                _ => MUTED,
            };
            meta.push(Span::styled(" · last ", quiet));
            meta.push(Span::styled(status.to_owned(), cx.st(token, RAISED)));
        }
        let description = error
            .map(str::to_owned)
            .or_else(|| {
                a["description"]
                    .as_str()
                    .filter(|d| !d.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| a["condition"]["summary"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "No condition: every check runs the prompt".to_owned());
        blocks.push(ListBlock::Entry(ListEntry {
            marker: Some(if error.is_some() {
                "  "
            } else if active {
                "● "
            } else {
                "○ "
            }),
            toggle: (error.is_none() && enabled).then_some(Target::AutomationToggle(index)),
            name: a["name"].as_str().unwrap_or("automation").to_owned(),
            meta,
            description,
            action_extra: None,
            action: error
                .is_none()
                .then_some(("[run]", Target::AutomationRun(index))),
            target: Target::AutomationEntry(index),
        }));
    }
    // One line of hints within the modal's width (so no arrows hint): an open automation's details swap the list's
    // keys for its file's.
    let mut hints = Vec::new();
    if open.is_some_and(|index| index < entries.len()) {
        hints.push(("enter", "close"));
        hints.push(("r", "run now"));
        hints.push(("o", "open run"));
        hints.push(("e", "edit"));
        hints.push(("d", "delete"));
    } else {
        if !entries.is_empty() {
            hints.push(("enter", "details"));
            hints.push(("space", "pause"));
            hints.push(("r", "run now"));
            hints.push(("o", "open run"));
        }
        hints.push(("a", if all { "this project" } else { "all projects" }));
    }
    hints.push(("esc", "close"));
    let body = open
        .and_then(|index| automation_body(app, index))
        .map(|text| plain_rows(&text, entry_list_inner(area, true)))
        .unwrap_or_default();
    let title = if all {
        "Automations · All projects"
    } else {
        "Automations · This project"
    };
    draw_entry_list(
        cx,
        buf,
        area,
        title,
        None,
        &blocks,
        selected.min(entries.len().saturating_sub(1)),
        open,
        &body,
        top,
        &hints,
        None,
        None,
        hits,
    );
}

/// A session's title, falling back to its id when the row is not loaded.
fn session_label(app: &App, id: &str) -> String {
    app.state
        .model
        .sessions
        .get(id)
        .map(|session| session.title.clone())
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| id.to_owned())
}

/// The starting-context documents and lists use most of the frame: 90% of its
/// width (capped so very wide terminals stay readable) and 85% of its height,
/// centred with a small margin.
fn context_modal_box(area: Rect) -> Rect {
    let wide = (u32::from(area.width) * 90 / 100).min(160) as u16;
    paint::modal_rect_capped(area, wide, area.height, 85)
}

/// The Markdown rows of a document at the large modal's inner width.
fn context_doc_rows(
    area: Rect,
    palette: &crate::markdown::Palette,
    text: &str,
) -> Vec<Vec<Span<'static>>> {
    let inner = context_modal_box(area).width.saturating_sub(4) as usize;
    markdown_rows(palette, text, inner)
}

/// Markdown wrapped at `inner` cells, continuation lines indented under their prefix.
fn markdown_rows(
    palette: &crate::markdown::Palette,
    text: &str,
    inner: usize,
) -> Vec<Vec<Span<'static>>> {
    crate::markdown::lines(text, palette, inner.max(1))
        .into_iter()
        .flat_map(|row| {
            let prefix_width: usize = row
                .prefix
                .iter()
                .map(|span| text::width(&span.content))
                .sum();
            crate::markdown::wrap_spans(&row.spans, inner.saturating_sub(prefix_width).max(1))
                .into_iter()
                .enumerate()
                .map(move |(index, spans)| {
                    let mut line = if index == 0 {
                        row.prefix.clone()
                    } else {
                        vec![Span::raw(" ".repeat(prefix_width))]
                    };
                    line.extend(spans);
                    line
                })
        })
        .collect()
}

pub(crate) fn context_doc_max(area: Rect, palette: &crate::markdown::Palette, text: &str) -> usize {
    let rows = context_doc_rows(area, palette, text);
    let body = context_modal_box(area).height.saturating_sub(6) as usize;
    rows.len().saturating_sub(body)
}

/// Spans on the raised surface, cut at `room` cells.
fn draw_spans(cx: &Cx, buf: &mut Buffer, x: u16, y: u16, spans: &[Span<'static>], room: u16) {
    let surface = cx.st(PRIMARY, RAISED);
    let mut at = x;
    for span in spans {
        if at >= x + room {
            break;
        }
        let style = surface.patch(span.style);
        at = put(buf, at, y, span.content.as_ref(), style, x + room - at);
    }
}

fn btw_width(area: Rect) -> u16 {
    ((u32::from(area.width) * 90 / 100).min(86) as u16)
        .min(area.width.saturating_sub(4))
        .max(20)
}

fn btw_wrap_into(
    rows: &mut Vec<Vec<Span<'static>>>,
    text_value: &str,
    style: Style,
    inner: usize,
    lead: &str,
    cont: &str,
) {
    for line in text_value.split('\n') {
        if line.trim().is_empty() {
            rows.push(Vec::new());
            continue;
        }
        let lead_w = width(lead);
        let cont_w = width(cont);
        let wrapped = text::wrap(line, inner.saturating_sub(lead_w.max(cont_w)).max(1));
        for (i, part) in wrapped.into_iter().enumerate() {
            let prefix = if i == 0 { lead } else { cont };
            rows.push(vec![Span::styled(format!("{prefix}{part}"), style)]);
        }
    }
}

fn btw_left_right(
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    inner: usize,
) -> Vec<Span<'static>> {
    let lw: usize = left.iter().map(|s| width(&s.content)).sum();
    let rw: usize = right.iter().map(|s| width(&s.content)).sum();
    let gap = inner.saturating_sub(lw + rw).max(1);
    let mut out = left;
    out.push(Span::raw(" ".repeat(gap)));
    out.extend(right);
    out
}

fn btw_status(t: &Theme, app: &App, run: &crate::btw::Btw) -> Vec<Span<'static>> {
    let error = run.error_message();
    let (glyph, label, token) = if error.is_some() {
        (t.status("error").0.to_owned(), "Failed", "status.error")
    } else if run.running {
        (t.spinner(app.frame).to_owned(), "Running", "status.info")
    } else {
        (t.status("done").0.to_owned(), "Finished", "status.success")
    };
    let chip = t.style(token, "surface.band").add_modifier(Modifier::BOLD);
    let meta = t.style(MUTED, "surface.band");
    vec![
        Span::styled(format!(" {glyph} {label} "), chip),
        Span::styled(
            format!(" {} · {}/10 calls ", run.elapsed_text(), run.calls),
            meta,
        ),
    ]
}

fn btw_copy_action(t: &Theme) -> Vec<Span<'static>> {
    vec![Span::styled(
        " Copy answer ".to_owned(),
        t.style(SECONDARY, "surface.band"),
    )]
}

fn btw_verb(name: &str) -> &'static str {
    match name {
        "bash" => "Shell",
        "read" => "Read",
        "edit" | "patch" => "Edit",
        "write" => "Write",
        "code" => "Code",
        "ask" => "Ask",
        "web_search" => "Search",
        "web_fetch" => "Fetch",
        "firecrawl" => "Firecrawl",
        "fork" => "Fork",
        "browser_exec" => "Browser",
        "browser_screenshot" => "Screenshot",
        "mcp_call" => "MCP call",
        "mcp_tool_search" => "MCP Tool Search",
        _ => "Tool",
    }
}

fn btw_tool_spans(t: &Theme, app: &App, tool: &crate::btw::ToolRow) -> Vec<Span<'static>> {
    let failed = tool.state == "refused or failed";
    let running = tool.state == "running";
    let (mark, token) = if running {
        (t.spinner(app.frame).to_owned(), "status.info")
    } else if failed {
        (t.status("error").0.to_owned(), "status.error")
    } else {
        (t.status("done").0.to_owned(), MUTED)
    };
    let verb = btw_verb(&tool.name);
    let mut spans = vec![
        Span::styled("  ", t.style(MUTED, RAISED)),
        Span::styled(format!("{mark} "), t.style(token, RAISED)),
        Span::styled(
            format!("{verb} "),
            t.style(if failed { "status.error" } else { SECONDARY }, RAISED),
        ),
    ];
    if !tool.arg.is_empty() {
        spans.push(Span::styled(tool.arg.clone(), t.style(MUTED, RAISED)));
    }
    if tool.nested {
        spans.push(Span::styled(" · nested", t.style("text.faint", RAISED)));
    }
    if running {
        spans.push(Span::styled(" · running", t.style("status.info", RAISED)));
    } else if failed {
        spans.push(Span::styled(" · failed", t.style("status.error", RAISED)));
    }
    spans
}

/// Timeline-like rows for the inherited prefix and side transcript folds: user rail, assistant prose,
/// and compact tool rows, never JSON.
fn btw_message_rows(t: &Theme, messages: &[Value], inner: usize) -> Vec<Vec<Span<'static>>> {
    let mut rows = Vec::new();
    let primary = t.style(PRIMARY, RAISED);
    let secondary = t.style(SECONDARY, RAISED);
    let muted = t.style(MUTED, RAISED);
    let faint = t.style("text.faint", RAISED);
    let success = t.style("status.success", RAISED);
    let meta = t.style(MUTED, RAISED).add_modifier(Modifier::BOLD);
    for message in messages {
        let role = message["role"].as_str().unwrap_or("message");
        let parts = message["parts"].as_array().cloned().unwrap_or_default();
        for part in parts {
            match part["type"].as_str().unwrap_or("") {
                "text" => {
                    let body = part["text"].as_str().unwrap_or_default();
                    if body.trim().is_empty() {
                        continue;
                    }
                    match role {
                        "user" => btw_wrap_into(&mut rows, body, primary, inner, "▌ ", "▌ "),
                        "assistant" => btw_wrap_into(&mut rows, body, primary, inner, "  ", "  "),
                        "system" => {
                            rows.push(vec![Span::styled("  SYSTEM", meta)]);
                            btw_wrap_into(&mut rows, body, muted, inner, "  ", "  ");
                        }
                        "tool" => btw_wrap_into(
                            &mut rows,
                            &crate::text::truncate(
                                body.lines().next().unwrap_or_default(),
                                inner.saturating_sub(6),
                                "…",
                            ),
                            secondary,
                            inner,
                            "  ↳ ",
                            "    ",
                        ),
                        other => {
                            rows.push(vec![Span::styled(
                                format!("  {}", other.to_uppercase()),
                                meta,
                            )]);
                            btw_wrap_into(&mut rows, body, secondary, inner, "  ", "  ");
                        }
                    }
                }
                "tool_call" => {
                    let name = part["name"].as_str().unwrap_or("tool");
                    let args = part["arguments"].as_str().unwrap_or("");
                    let arg = btw_tool_arg(name, args);
                    let verb = btw_verb(name);
                    let mut spans = vec![
                        Span::styled("  ", muted),
                        Span::styled(format!("{} ", t.status("done").0), success),
                        Span::styled(format!("{verb} "), secondary),
                    ];
                    if !arg.is_empty() {
                        spans.push(Span::styled(arg, muted));
                    }
                    rows.push(spans);
                }
                "tool_result" => {
                    let out = part["output"].as_str().unwrap_or_default();
                    let first = out.lines().next().unwrap_or_default();
                    if !first.trim().is_empty() {
                        let line = crate::text::truncate(first, inner.saturating_sub(6), "…");
                        rows.push(vec![Span::styled(format!("  ↳ {line}"), faint)]);
                    }
                }
                _ => {}
            }
        }
        if !rows.is_empty() {
            rows.push(Vec::new());
        }
    }
    if rows.last().is_some_and(|r| r.is_empty()) {
        rows.pop();
    }
    if rows.is_empty() {
        rows.push(vec![Span::styled("  No message bodies to show.", muted)]);
    }
    rows
}

fn btw_tool_arg(name: &str, args: &str) -> String {
    let v: Value = serde_json::from_str(args).unwrap_or(Value::Null);
    if !v.is_object() {
        return String::new();
    }
    let st = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let first = |s: &str| {
        s.lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(48)
            .collect::<String>()
    };
    match name {
        "read" | "edit" | "write" | "patch" => st("path"),
        "bash" => first(&st("command")),
        "grep" | "web_search" => [st("pattern"), st("query"), st("path")]
            .into_iter()
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        "web_fetch" | "firecrawl" => st("url"),
        "code" => first(&st("code")),
        _ => ["pattern", "path", "query", "url", "name"]
            .iter()
            .find_map(|k| v.get(*k).and_then(Value::as_str))
            .unwrap_or_default()
            .chars()
            .take(48)
            .collect(),
    }
}

fn btw_answer_rows(
    t: &Theme,
    palette: &crate::markdown::Palette,
    run: &crate::btw::Btw,
    inner: usize,
    indent: &str,
) -> Vec<Vec<Span<'static>>> {
    if let Some(error) = run.error_message() {
        let mut rows = Vec::new();
        rows.push(vec![Span::styled(
            format!("{} {} Side question failed", indent, t.status("error").0),
            t.style("status.error", RAISED).add_modifier(Modifier::BOLD),
        )]);
        btw_wrap_into(
            &mut rows,
            &error,
            t.style("status.error", RAISED),
            inner,
            &format!("{indent}  "),
            &format!("{indent}  "),
        );
        return rows;
    }
    let answer = run.final_answer();
    if answer.trim().is_empty() {
        return vec![vec![Span::styled(
            format!("{indent}Waiting for the answer…"),
            t.style(MUTED, RAISED),
        )]];
    }
    let markdown = markdown_rows(palette, &answer, inner.saturating_sub(width(indent)));
    markdown
        .into_iter()
        .map(|line| {
            if indent.is_empty() {
                line
            } else {
                let mut out = vec![Span::raw(indent.to_owned())];
                out.extend(line);
                out
            }
        })
        .collect()
}

fn btw_folds(t: &Theme, run: &crate::btw::Btw, inner: usize) -> Vec<Vec<Span<'static>>> {
    let secondary = t.style(SECONDARY, RAISED);
    let accent = t.style(ACCENT, RAISED);
    let meta = t.style(MUTED, RAISED);
    let inherited_label = format!(
        "Inherited context · {} {}",
        run.inherited,
        if run.inherited == 1 {
            "message"
        } else {
            "messages"
        }
    );
    let transcript_label = format!(
        "Side transcript · {} {}",
        run.messages.len(),
        if run.messages.len() == 1 {
            "message"
        } else {
            "messages"
        }
    );
    let inherited = format!("{} {inherited_label} [i]", t.fold(run.inherited_open));
    let transcript = format!("{} {transcript_label} [c]", t.fold(run.context_open));
    let mut rows = vec![vec![
        Span::styled(
            inherited,
            if run.inherited_open {
                accent
            } else {
                secondary
            },
        ),
        Span::styled("     ", meta),
        Span::styled(
            transcript,
            if run.context_open { accent } else { secondary },
        ),
    ]];
    if run.inherited_open {
        rows.push(Vec::new());
        let messages = run.inherited_messages();
        rows.extend(
            btw_message_rows(t, &messages, inner.saturating_sub(2))
                .into_iter()
                .map(|mut r| {
                    let mut out = vec![Span::styled("│ ", meta)];
                    out.append(&mut r);
                    out
                }),
        );
    }
    if run.context_open {
        rows.push(Vec::new());
        rows.extend(
            btw_message_rows(t, &run.messages, inner.saturating_sub(2))
                .into_iter()
                .map(|mut r| {
                    let mut out = vec![Span::styled("│ ", meta)];
                    out.append(&mut r);
                    out
                }),
        );
    }
    rows
}

fn btw_rows(t: &Theme, app: &App, run: &crate::btw::Btw, inner: usize) -> Vec<Vec<Span<'static>>> {
    let faint = t.style("text.faint", RAISED);
    let accent = t.style(ACCENT, RAISED);
    let meta = t.style(MUTED, RAISED).add_modifier(Modifier::BOLD);
    let strong = t.style(PRIMARY, RAISED).add_modifier(Modifier::BOLD);
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    let tools = run.tool_rows();
    rows.push(btw_left_right(
        vec![Span::styled("SIDE QUESTION", meta)],
        btw_status(t, app, run),
        inner,
    ));
    rows.push(Vec::new());
    btw_wrap_into(&mut rows, &run.question, strong, inner, "", "");
    rows.push(Vec::new());
    let mut answer_header = vec![Span::styled("ANSWER", meta)];
    if run.error_message().is_none() {
        answer_header = btw_left_right(answer_header, btw_copy_action(t), inner);
    }
    rows.push(answer_header);
    let palette = app.markdown_palette(true);
    rows.extend(btw_answer_rows(t, &palette, run, inner, ""));
    if !tools.is_empty() {
        rows.push(Vec::new());
        if run.running {
            for tool in &tools {
                rows.push(btw_tool_spans(t, app, tool));
            }
        } else {
            let label = format!(
                "{} {} tool call{} · finished",
                t.fold(run.tools_open),
                tools.len(),
                if tools.len() == 1 { "" } else { "s " }
            );
            rows.push(vec![Span::styled(
                label,
                if run.tools_open {
                    accent
                } else {
                    t.style(SECONDARY, RAISED)
                },
            )]);
            if run.tools_open {
                for tool in &tools {
                    rows.push(btw_tool_spans(t, app, tool));
                }
            }
        }
    }
    rows.push(Vec::new());
    rows.push(vec![Span::styled("─".repeat(inner.min(120)), faint)]);
    rows.push(Vec::new());
    rows.extend(btw_folds(t, run, inner));
    rows
}

fn btw_layout(
    area: Rect,
    t: &Theme,
    app: &App,
    run: &crate::btw::Btw,
) -> (Rect, Vec<Vec<Span<'static>>>) {
    let width = btw_width(area);
    let inner = width.saturating_sub(4) as usize;
    let rows = btw_rows(t, app, run, inner.max(1));
    let max_h = ((u32::from(area.height) * 85 / 100) as u16).max(8);
    let height = (rows.len() as u16 + 6).clamp(8, max_h);
    let rect = paint::modal_rect_capped(area, width, height, 85);
    (rect, rows)
}

pub(crate) fn btw_max(area: Rect, app: &App) -> usize {
    let Some(run) = app.ui.btw.as_ref() else {
        return 0;
    };
    let (rect, rows) = btw_layout(area, &app.theme, app, run);
    let body = Modal::of(rect).body.height as usize;
    rows.len().saturating_sub(body)
}

fn draw_btw_modal(cx: &Cx, buf: &mut Buffer, area: Rect, top: usize, hits: &mut HitMap) {
    let Some(run) = cx.app.ui.btw.as_ref() else {
        return;
    };
    let (rect, rows) = btw_layout(area, cx.t, cx.app, run);
    let m = modal(cx, buf, area, rect, "Side question", hits);
    let body_h = m.body.height as usize;
    let top = top.min(rows.len().saturating_sub(body_h));
    for (i, row) in rows.iter().skip(top).take(body_h).enumerate() {
        draw_spans(cx, buf, m.x, m.body.y + i as u16, row, m.w);
    }
    draw_modal_scroll_bar(cx, buf, m.body, top, rows.len());
    // Quiet footer: what the side run did not do on the left, keys on the right.
    let quiet = cx.st(MUTED, RAISED);
    let note = "Not added to the session's context";
    put(buf, m.x, m.hint_y, note, quiet, m.w);
    let has_tools = !run.tool_rows().is_empty();
    let hints = if run.running {
        "esc close & cancel · ↑↓ scroll"
    } else if has_tools {
        "esc close · y copy · i · c · t"
    } else {
        "esc close · y copy · i · c"
    };
    let hw = width(hints) as u16;
    if hw + width(note) as u16 + 4 <= m.w {
        put(
            buf,
            m.r.right().saturating_sub(2 + hw),
            m.hint_y,
            hints,
            quiet,
            hw,
        );
    } else {
        let fitted = crate::text::truncate(
            hints,
            m.w.saturating_sub(width(note) as u16 + 2) as usize,
            "…",
        );
        let fw = width(&fitted) as u16;
        if width(note) as u16 + fw + 2 <= m.w {
            put(
                buf,
                m.r.right().saturating_sub(2 + fw),
                m.hint_y,
                &fitted,
                quiet,
                fw,
            );
        }
    }
}

fn draw_context_doc(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    title: &str,
    text: &str,
    top: usize,
    hits: &mut HitMap,
) {
    let palette = cx.app.markdown_palette(true);
    let rows = context_doc_rows(area, &palette, text);
    let b = context_modal_box(area);
    let m = modal(cx, buf, area, b, title, hits);
    let h = m.body.height as usize;
    let top = top.min(rows.len().saturating_sub(h));
    for (i, row) in rows.iter().skip(top).take(h).enumerate() {
        draw_spans(cx, buf, m.x, m.body.y + i as u16, row, m.w);
    }
    hint_row(cx, buf, &m, &[(updown(cx), "scroll"), ("esc", "close")]);
}

/// The list modal's left column: 30% of its body, at least 20 cells, leaving
/// the detail pane room even on a narrow frame.
fn context_left_width(body_width: u16) -> u16 {
    ((u32::from(body_width) * 30 / 100) as u16)
        .max(20)
        .min(body_width.saturating_sub(24))
        .max(8)
}

/// The list modal's list and detail widths, inside the padding: the vertical
/// rule and one gap separate them.
fn context_pane_widths(area: Rect) -> (u16, u16) {
    let body_width = context_modal_box(area).width.saturating_sub(4);
    let left = context_left_width(body_width);
    (left, body_width.saturating_sub(left + 2))
}

const CONTEXT_OPEN_LOCATION: &str = "Open location";

/// The detail pane: the name, its facts, the full description, then the
/// definition (a tool's parameters schema, a skill's Markdown, a server's facts).
fn context_entry_rows(
    theme: &Theme,
    palette: &crate::markdown::Palette,
    entry: &crate::ui::ContextEntry,
    inner: usize,
) -> Vec<Vec<Span<'static>>> {
    let reserve = if entry.skill && inner > CONTEXT_OPEN_LOCATION.len() + 1 {
        CONTEXT_OPEN_LOCATION.len() + 1
    } else {
        0
    };
    let name = if reserve > 0 {
        truncate(&entry.name, inner - reserve, "\u{2026}")
    } else {
        entry.name.clone()
    };
    let mut rows = vec![vec![Span::styled(
        name,
        theme.fg(PRIMARY).add_modifier(Modifier::BOLD),
    )]];
    if !entry.meta.is_empty() {
        rows.push(vec![Span::styled(
            entry.meta.join(" \u{b7} "),
            theme.fg(MUTED),
        )]);
    }
    rows.push(Vec::new());
    let description = entry
        .description
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // Fetched details that open with their own Description section already
    // repeat it; the short line only covers loading and error states then.
    let fetched_description = entry.full.as_deref().is_some_and(detail_has_description);
    if !description.is_empty() && !fetched_description {
        for line in text::wrap(&description, inner.max(1)) {
            rows.push(vec![Span::styled(line, theme.fg(MUTED))]);
        }
        rows.push(Vec::new());
    }
    match &entry.full {
        None => rows.push(vec![Span::styled("Loading\u{2026}", theme.fg(MUTED))]),
        Some(full) if entry.markdown => rows.extend(markdown_rows(palette, full, inner)),
        Some(full) => rows.extend(plain_rows(full, inner)),
    }
    rows
}

/// Whether fetched details carry their own Description section (a skill's
/// `SKILL.md` detail, or a server's facts), so the short line is not repeated.
fn detail_has_description(full: &str) -> bool {
    full.lines().any(|line| {
        let line = line.trim().trim_start_matches('#').trim();
        line.to_ascii_lowercase().starts_with("description")
    })
}

/// How far the detail pane scrolls for the selected entry.
pub(crate) fn context_entry_scroll_max(
    area: Rect,
    theme: &Theme,
    entries: &[crate::ui::ContextEntry],
    cursor: usize,
    narrow: bool,
) -> usize {
    let b = context_modal_box(area);
    let height = b.height.saturating_sub(6) as usize;
    let inner = if narrow {
        b.width.saturating_sub(4) as usize
    } else {
        context_pane_widths(area).1 as usize
    };
    let palette = crate::markdown::Palette::from_theme(theme);
    entries.get(cursor).map_or(0, |entry| {
        context_entry_rows(theme, &palette, entry, inner.max(1))
            .len()
            .saturating_sub(height)
    })
}

fn context_switch_marker(item: Option<&crate::paint::CtxItem>, ascii: bool) -> &'static str {
    match item {
        Some(item) if item.locked => "  ",
        Some(item) if item.on => {
            if ascii {
                "(*) "
            } else {
                "\u{25cf} "
            }
        }
        Some(_) => {
            if ascii {
                "( ) "
            } else {
                "\u{25cb} "
            }
        }
        None => "  ",
    }
}

/// The list modal's footer: keys on the left, `N entries` right-aligned.
fn context_hint_row(cx: &Cx, buf: &mut Buffer, m: &Modal, hints: &[(&str, &str)], count: usize) {
    hint_row(cx, buf, m, hints);
    let label = format!("{count} entr{}", if count == 1 { "y" } else { "ies" });
    let room = text::width(&label) as u16;
    put(
        buf,
        m.r.right().saturating_sub(2 + room),
        m.hint_y,
        &label,
        cx.st(MUTED, RAISED),
        room,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_context_entries(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    section: &str,
    entries: &[crate::ui::ContextEntry],
    cursor: usize,
    open: Option<usize>,
    top: usize,
    hits: &mut HitMap,
) {
    let count = entries.len();
    let mut title = format!("{section} [{count}]");
    if let Some(tokens) = cx.app.context_section_tokens(section) {
        title.push_str(&format!(
            " \u{b7} ~{}",
            paint::compact(tokens).replace('k', "K")
        ));
    }
    let m = modal(cx, buf, area, context_modal_box(area), &title, hits);
    let items = cx.app.context_items_for(section);
    let switchable = cx.app.context_switchable();
    let narrow = area.width < 70;
    let item_of = |entry: &crate::ui::ContextEntry| {
        items
            .iter()
            .find(|item| item.key.rsplit(':').next() == Some(entry.name.as_str()))
    };
    let quiet = cx.st(MUTED, RAISED);
    let primary = cx.st(PRIMARY, RAISED);
    let selected = cx.st(PRIMARY, SELECTED).add_modifier(Modifier::BOLD);
    let height = m.body.height as usize;

    if narrow && open.is_some_and(|open| open == cursor) {
        // Narrow detail page: the selected entry full-width, Esc goes back.
        hits.add(m.body, Target::ContextDetailPane);
        if let Some(entry) = entries.get(cursor) {
            let palette = cx.app.markdown_palette(true);
            let rows = context_entry_rows(cx.t, &palette, entry, m.w as usize);
            let top = top.min(rows.len().saturating_sub(height));
            for (i, row) in rows.iter().skip(top).take(height).enumerate() {
                draw_spans(cx, buf, m.x, m.body.y + i as u16, row, m.w);
            }
            if entry.skill && top == 0 {
                draw_context_open_location(cx, buf, m.x, m.body.y, m.w, &entry.name, hits);
            }
        }
        context_hint_row(
            cx,
            buf,
            &m,
            &[(updown(cx), "scroll"), ("esc", "back")],
            count,
        );
        return;
    }

    let list_width = if narrow {
        m.w
    } else {
        context_pane_widths(area).0
    };
    let first = if cursor >= height {
        cursor + 1 - height
    } else {
        0
    };
    for (i, entry) in entries.iter().enumerate().skip(first).take(height) {
        let y = m.body.y + (i - first) as u16;
        let item = item_of(entry);
        let marker = context_switch_marker(item, cx.t.opts.ascii);
        let row = Rect::new(m.x, y, list_width, 1);
        let style = if i == cursor { selected } else { primary };
        if i == cursor {
            clear(buf, row, style);
        }
        put(
            buf,
            m.x,
            y,
            &truncate(
                &format!("{marker}{}", entry.name),
                list_width as usize,
                cx.ell(),
            ),
            style,
            list_width,
        );
        hits.add(row, Target::ContextEntry(i));
        if switchable {
            if let Some(item) = item.filter(|item| !item.locked) {
                hits.add(
                    Rect::new(m.x, y, text::width(marker) as u16, 1),
                    Target::ContextToggle(item.index),
                );
            }
        }
    }

    if !narrow {
        let (left, right) = context_pane_widths(area);
        let sep_x = m.x + left;
        let right_x = sep_x + 2;
        let rule = if cx.t.opts.ascii { "|" } else { "\u{2502}" };
        for y in m.body.y..m.body.bottom() {
            put(buf, sep_x, y, rule, quiet, 1);
        }
        let pane = Rect::new(right_x, m.body.y, right, m.body.height);
        hits.add(pane, Target::ContextDetailPane);
        if let Some(entry) = entries.get(cursor) {
            let palette = cx.app.markdown_palette(true);
            let rows = context_entry_rows(cx.t, &palette, entry, right as usize);
            let top = top.min(rows.len().saturating_sub(height));
            for (i, row) in rows.iter().skip(top).take(height).enumerate() {
                draw_spans(cx, buf, right_x, m.body.y + i as u16, row, right);
            }
            if entry.skill && top == 0 {
                draw_context_open_location(cx, buf, right_x, m.body.y, right, &entry.name, hits);
            }
        }
    }

    let mut hints: Vec<(&str, &str)> = vec![(updown(cx), "select")];
    if narrow {
        hints.push(("enter", "details"));
    }
    if switchable {
        hints.push(("space", "toggle"));
    }
    hints.push(("esc", "close"));
    context_hint_row(cx, buf, &m, &hints, count);
}

fn draw_context_open_location(
    cx: &Cx,
    buf: &mut Buffer,
    x: u16,
    y: u16,
    width: u16,
    name: &str,
    hits: &mut HitMap,
) {
    let label_width = text::width(CONTEXT_OPEN_LOCATION) as u16;
    if width <= label_width + 1 {
        return;
    }
    let rect = Rect::new(x + width - label_width, y, label_width, 1);
    let mut style = cx.st(SECONDARY, RAISED);
    if cx.hovered(rect) {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    put(
        buf,
        rect.x,
        rect.y,
        CONTEXT_OPEN_LOCATION,
        style,
        rect.width,
    );
    hits.add(rect, Target::ContextOpenLocation(name.to_owned()));
}

fn draw_alert_detail(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    id: u64,
    top: usize,
    hits: &mut HitMap,
) {
    let Some((level, full)) = cx.app.ui.alerts.full(id) else {
        return;
    };
    let (title, _) = crate::ui::split_title(full);
    let wide = MODAL_MEDIUM;
    let inner = modal_box(area, wide, 10).width.saturating_sub(4) as usize;
    // The body repeats the title only when the text is one line.
    let text = match full.split_once('\n') {
        Some((_, rest)) => rest.trim().to_owned(),
        None => full.to_owned(),
    };
    let mut rows: Vec<String> = Vec::new();
    for para in text.split('\n') {
        if para.trim().is_empty() {
            rows.push(String::new());
        } else {
            rows.extend(text::wrap(para, inner));
        }
    }
    let want = (rows.len() + 6).clamp(10, 40) as u16;
    let b = modal_box(area, wide, want);
    let (glyph, tok) = cx.level(level);
    let m = modal(cx, buf, area, b, &format!("{glyph} {title}"), hits);
    let _ = tok;
    let h = m.body.height as usize;
    let top = top.min(rows.len().saturating_sub(h));
    for (i, row) in rows.iter().skip(top).take(h).enumerate() {
        put(
            buf,
            m.x,
            m.body.y + i as u16,
            row,
            cx.st(PRIMARY, RAISED),
            m.w,
        );
    }
    let has_session = cx
        .app
        .ui
        .alerts
        .history
        .iter()
        .any(|n| n.id == id && n.session.is_some());
    let mut hints = vec![("c", "copy")];
    if has_session {
        hints.push(("enter", "go to session"));
    }
    if rows.len() > h {
        hints.push((updown(cx), "scroll"));
    }
    hints.push(("esc", "close"));
    hint_row(cx, buf, &m, &hints);
    if rows.len() > h {
        let more = format!(
            "{}-{} of {}",
            top + 1,
            (top + h).min(rows.len()),
            rows.len()
        );
        put(
            buf,
            m.x + m.w - width(&more) as u16,
            m.hint_y,
            &more,
            cx.st(MUTED, RAISED),
            width(&more) as u16,
        );
    }
}

fn draw_help(cx: &Cx, buf: &mut Buffer, area: Rect, top: usize, hits: &mut HitMap) {
    let b = palette_box(area);
    let title = cx
        .app
        .state
        .core
        .as_ref()
        .filter(|c| !c.version.is_empty())
        .map(|c| format!("Keyboard shortcuts · Core {}", c.version))
        .unwrap_or_else(|| "Keyboard shortcuts".into());
    let m = modal(cx, buf, area, b, &title, hits);
    let mut rows: Vec<(String, String)> = cx
        .app
        .manifest
        .command
        .iter()
        .filter(|c| c.for_tui() && c.tui_key().is_some())
        .map(|c| (c.tui_key().unwrap_or("").to_owned(), c.title.clone()))
        .collect();
    rows.extend([
        ("ctrl+o / ctrl+s".into(), "Switch session".into()),
        ("ctrl+l".into(), "Toggle right sidebar".into()),
        ("ctrl+t".into(), "Cycle effort".into()),
        (
            "ctrl+x m/n/o/g".into(),
            "Model, new, sessions, agent".into(),
        ),
        (
            "ctrl+x s/l/t/?".into(),
            "Settings, sidebar, effort, shortcuts".into(),
        ),
        ("ctrl+x shift+n".into(), "Notifications".into()),
        (
            "alt/ctrl+left/right".into(),
            "Move by word; Shift selects".into(),
        ),
        (
            "cmd+left/right".into(),
            "Move to line start/end; Shift selects".into(),
        ),
    ]);
    rows.push(("f6 / shift+f6".into(), "Cycle focus between panes".into()));
    rows.push((
        "ctrl+j".into(),
        "Insert newline (where shift+enter is not reported)".into(),
    ));
    rows.push(("ctrl+z".into(), "Suspend to the shell".into()));
    rows.push(("ctrl+c".into(), "Clear the draft; twice to quit".into()));
    let h = m.body.height as usize;
    let top = top.min(rows.len().saturating_sub(h));
    for (i, (k, t)) in rows.iter().skip(top).take(h).enumerate() {
        let y = m.body.y + i as u16;
        put(
            buf,
            m.x,
            y,
            k,
            cx.st(PRIMARY, RAISED).add_modifier(Modifier::BOLD),
            16,
        );
        put(
            buf,
            m.x + 17,
            y,
            &truncate(t, m.w.saturating_sub(17) as usize, cx.ell()),
            cx.st(PRIMARY, RAISED),
            m.w.saturating_sub(17),
        );
    }
    hint_row(cx, buf, &m, &[(updown(cx), "scroll"), ("esc", "close")]);
}

/// (cancel, confirm, danger, focused button, an extra middle answer, busy, error).
type Buttons<'a> = Option<(
    &'a str,
    &'a str,
    bool,
    usize,
    Option<&'a str>,
    bool,
    Option<&'a str>,
)>;

/// A confirm or blocking dialog: title, body, and `[ Cancel ]` (the safe
/// default, on the selection band when focused) beside the confirm button
/// (`[ Delete ]` in `status.error` when `danger`).
#[allow(clippy::too_many_arguments)]
fn draw_dialog(
    cx: &Cx,
    buf: &mut Buffer,
    area: Rect,
    title: &str,
    body: &[String],
    buttons: Buttons,
    scroll: Option<usize>,
    hits: &mut HitMap,
) {
    // Blocking dialogs have no cancel action.
    hits.add(
        area,
        if buttons.is_some() {
            Target::DialogScrim
        } else {
            Target::Swallow
        },
    );
    let w = MODAL_SMALL.min(area.width.saturating_sub(4));
    let inner = w.saturating_sub(4) as usize;
    let error_text = buttons.and_then(|(_, _, _, _, _, _, e)| e);
    let body_count = body.len().saturating_sub(usize::from(error_text.is_some()));
    let mut rows: Vec<(String, bool)> = body
        .iter()
        .take(body_count)
        .flat_map(|l| text::wrap(l, inner).into_iter().map(|s| (s, false)))
        .collect();
    if error_text.is_some() {
        if let Some(err_line) = body.last() {
            for s in text::wrap(err_line, inner) {
                rows.push((s, true));
            }
        }
    }
    // padding 2 + title + blank + body + blank + buttons + blank + hints
    let extra = if buttons.is_some() { 8 } else { 6 };
    let want = (rows.len() as u16 + extra).max(8);
    let b = modal_box(area, w, want.min(area.height.saturating_sub(4).max(8)));
    let b = if want > b.height {
        // Confirmation text must remain visible until these dialogs have a scrollable body.
        let h = want.min(area.height);
        Rect::new(b.x, area.y + area.height.saturating_sub(h) / 2, b.width, h)
    } else {
        b
    };
    let m = modal(cx, buf, area, b, title, hits);
    let offset = scroll.unwrap_or(0).min(
        rows.len()
            .saturating_sub(m.body.height.saturating_sub(2) as usize),
    );
    for (i, (l, is_err)) in rows.iter().skip(offset).enumerate() {
        if i as u16
            >= m.body
                .height
                .saturating_sub(if buttons.is_some() { 2 } else { 0 })
        {
            break;
        }
        put(
            buf,
            m.x,
            m.body.y + i as u16,
            l,
            cx.st(if *is_err { "status.error" } else { PRIMARY }, RAISED),
            m.w,
        );
    }
    match buttons {
        Some((cancel, confirm, danger, focus, third, busy, _)) => {
            let by = m.body.bottom().saturating_sub(1);
            // Button indices: 0 cancel, 1 confirm, 2 the extra answer. With an
            // extra one the order reads Save, Discard, Cancel.
            let labels: Vec<(&str, bool, usize)> = match third {
                Some(extra) => vec![(confirm, danger, 1), (extra, true, 2), (cancel, false, 0)],
                None => vec![(cancel, false, 0), (confirm, danger, 1)],
            };
            let total: u16 = labels
                .iter()
                .map(|(l, _, _)| width(l) as u16 + 4 + 2)
                .sum::<u16>()
                .saturating_sub(2);
            // right-aligned on the inner edge; each button is `[ label ]`
            let mut x = m.x + m.w.saturating_sub(total);
            for (label, is_danger, i) in labels {
                let token = if busy {
                    MUTED
                } else if is_danger {
                    "status.error"
                } else {
                    PRIMARY
                };
                let s = format!("[ {label} ]");
                let sw = width(&s) as u16;
                let style = if !busy && focus == i {
                    cx.st(token, SELECTED).add_modifier(Modifier::BOLD)
                } else {
                    cx.st(token, RAISED)
                };
                let x1 = put(buf, x, by, &s, style, sw);
                if !busy {
                    hits.add(Rect::new(x, by, x1 - x, 1), Target::DialogButton(i));
                }
                x = x1 + 2;
            }
            let lr = if cx.t.opts.ascii {
                "</>"
            } else {
                "\u{2190}\u{2192}"
            };
            if busy {
                hint_row(cx, buf, &m, &[("", "working…")]);
            } else {
                hint_row(
                    cx,
                    buf,
                    &m,
                    &[
                        (
                            if scroll.is_some() {
                                "↑/↓ PgUp/PgDn"
                            } else {
                                lr
                            },
                            if scroll.is_some() { "scroll" } else { "choose" },
                        ),
                        ("enter", "confirm"),
                        ("esc", "cancel"),
                    ],
                );
            }
        }
        None => {
            hint_row(cx, buf, &m, &[("ctrl+q", "quit")]);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_collapsing_timeline_keeps_at_most_half_a_viewport_of_blank_room() {
        assert_eq!(peak_with_room(100, 120, 40), 120, "growth raises the peak");
        assert_eq!(
            peak_with_room(100, 95, 40),
            100,
            "a small collapse keeps the room"
        );
        assert_eq!(
            peak_with_room(200, 50, 40),
            70,
            "a big collapse cannot blank the viewport"
        );
    }

    use super::*;

    #[test]
    fn rail_card_hides_zero_counts_and_keeps_original_indices() {
        assert!(rail_popup_details([0; 4]).is_empty());
        assert_eq!(
            rail_popup_details([0, 3, 0, 1]),
            vec![(1, "3 unread".to_owned()), (3, "1 idle".to_owned())]
        );
    }

    #[test]
    fn rail_card_path_is_home_short_and_keeps_its_tail() {
        assert_eq!(tail_path("~/repos/x", 20, "…"), "~/repos/x");
        let t = tail_path("~/repos/very/deep/nested/project", 14, "…");
        assert_eq!(width(&t), 14);
        assert!(t.starts_with('…') && t.ends_with("/project"));
    }
    use crate::state::{AppState, ConnectionState};
    use crate::sync::SyncMsg;
    use crate::theme::{Mode, Options, Theme, Tier};

    #[test]
    fn a_fetched_description_section_replaces_the_short_description_line() {
        let theme = Theme::new(Options {
            mode: Mode::Dark,
            tier: Tier::TrueColor,
            ascii: false,
            reduced_motion: true,
        });
        let entry = |full| crate::ui::ContextEntry {
            name: "css-review".into(),
            meta: vec!["project".into(), "on".into()],
            description: "Review CSS.".into(),
            full,
            markdown: true,
            fetch: None,
            skill: false,
        };
        let text = |rows: Vec<Vec<Span<'static>>>| {
            rows.iter()
                .flat_map(|row| row.iter())
                .map(|span| span.content.as_ref())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let palette = crate::markdown::Palette::from_theme(&theme);
        let loaded = text(context_entry_rows(
            &theme,
            &palette,
            &entry(Some(
                "## Description\n\nReview CSS.\n\n## SKILL.md\n\nbody".into(),
            )),
            60,
        ));
        assert_eq!(
            loaded.matches("Review CSS.").count(),
            1,
            "the fetched Description is the only copy: {loaded}"
        );
        let loading = text(context_entry_rows(&theme, &palette, &entry(None), 60));
        assert_eq!(
            loading.matches("Review CSS.").count(),
            1,
            "the short line stays while loading: {loading}"
        );
        let mut mcp = entry(Some("State: on\nDescription: Review CSS.".into()));
        mcp.markdown = false;
        let mcp = text(context_entry_rows(&theme, &palette, &mcp, 60));
        assert_eq!(
            mcp.matches("Review CSS.").count(),
            1,
            "the MCP facts' Description is the only copy: {mcp}"
        );
    }

    #[test]
    fn rail_letters_take_the_first_alphanumeric_grapheme() {
        assert_eq!(rail_letter("nexus"), "N");
        assert_eq!(rail_letter("  notes"), "N");
        assert_eq!(rail_letter("42 things"), "4");
        assert_eq!(rail_letter("🚀 lab"), "L");
        assert_eq!(rail_letter("éclair"), "É");
        assert_eq!(rail_letter("日本語"), "日");
        assert_eq!(rail_letter("🚀"), "?");
        assert_eq!(rail_letter(""), "?");
    }

    #[test]
    fn rail_marks_colour_only_collisions_in_rail_order() {
        let unique = rail_marks(["nexus".to_owned(), "site".to_owned()]);
        assert_eq!(unique, vec![("N".to_owned(), None), ("S".to_owned(), None)]);

        let three = rail_marks([
            "nexus".to_owned(),
            "notes".to_owned(),
            "nova".to_owned(),
            "site".to_owned(),
        ]);
        assert_eq!(three[0], ("N".to_owned(), Some(0)));
        assert_eq!(three[1], ("N".to_owned(), Some(1)));
        assert_eq!(three[2], ("N".to_owned(), Some(2)));
        assert_eq!(three[3], ("S".to_owned(), None));

        // An unrelated project does not move an existing collision group's colours.
        let added = rail_marks([
            "nexus".to_owned(),
            "notes".to_owned(),
            "nova".to_owned(),
            "alpha".to_owned(),
            "site".to_owned(),
        ]);
        assert_eq!(&added[..3], &three[..3]);
        assert_eq!(added[3], ("A".to_owned(), None));
    }

    #[test]
    fn rail_collision_colours_cycle_past_the_palette() {
        let names: Vec<String> = (0..RAIL_COLLISION_TOKENS.len() + 1)
            .map(|i| format!("node{i}"))
            .collect();
        let marks = rail_marks(names);
        for (i, (_, slot)) in marks.iter().enumerate() {
            assert_eq!(*slot, Some(i % RAIL_COLLISION_TOKENS.len()));
        }
    }

    #[test]
    fn a_git_error_names_a_missing_repository() {
        assert_eq!(
            git_error_summary(
                "fatal: not a git repository (or any of the parent directories): .git"
            ),
            "Not a Git repository"
        );
        assert_eq!(
            git_error_summary("fatal: not inside a work tree"),
            "Could not read Git status"
        );
    }

    #[test]
    fn clipped_kitty_image_paints_visible_raster_without_protocol_sequences() {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(40, 80, |x, y| {
            image::Rgb([x as u8 * 6, y as u8 * 3, 180])
        }));
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let url = crate::images::Image::from_png("diagram.png".into(), png.get_ref())
            .unwrap()
            .data_url;
        let mut picker = ratatui_image::picker::Picker::from_fontsize((10, 20));
        picker.set_protocol_type(ratatui_image::picker::ProtocolType::Kitty);
        let mut viewer = crate::images::Viewer::default();
        viewer.set_picker(picker);
        for (virtual_top, clip) in [(0, Rect::new(0, 0, 4, 2)), (-2, Rect::new(0, 0, 4, 2))] {
            let mut buf = Buffer::empty(Rect::new(0, 0, 4, 4));
            let state = viewer.protocol_for_clip("diagram", &url, true).unwrap();
            draw_image_clipped(&mut buf, state, Rect::new(0, 0, 4, 4), virtual_top, clip);
            assert!(buf
                .content
                .iter()
                .any(|cell| matches!(cell.symbol(), "▀" | "▄")));
            assert!(buf
                .content
                .iter()
                .all(|cell| !cell.symbol().contains('\u{1b}')));
        }
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 4));
        let state = viewer.protocol_for_clip("diagram", &url, false).unwrap();
        draw_image_clipped(
            &mut buf,
            state,
            Rect::new(0, 0, 4, 4),
            0,
            Rect::new(0, 0, 4, 4),
        );
        assert!(buf
            .content
            .iter()
            .any(|cell| cell.symbol().contains("\u{1b}_G")));
    }

    #[test]
    fn focused_terminal_uses_its_screen_cursor() {
        let options = Options {
            mode: Mode::Dark,
            tier: Tier::TrueColor,
            ascii: false,
            reduced_motion: true,
        };
        let mut app = App::new(AppState::new(), Theme::new(options), (120, 36));
        app.terminal_focused = true;
        app.terminal_controlled = true;
        let mut regions = app.regions.clone();
        regions.terminal = Some(Rect::new(10, 8, 30, 8));
        let screen = crate::terminal_panel::screen_area(regions.terminal.unwrap(), false, false);
        assert_eq!(
            cursor_position(&app, &regions),
            Some(Position::new(screen.x, screen.y))
        );
        app.terminal_controlled = false;
        assert_eq!(cursor_position(&app, &regions), None);
    }

    fn splash_app() -> App {
        let options = Options {
            mode: Mode::Dark,
            tier: Tier::TrueColor,
            ascii: false,
            reduced_motion: false,
        };
        App::new(AppState::new(), Theme::new(options), (80, 24))
    }

    fn go_live(app: &mut App) {
        app.state.connection = ConnectionState::Live;
        app.state.snapshots_applied = 1;
    }

    #[test]
    fn a_running_core_plays_the_splash() {
        let mut app = splash_app();
        let t0 = std::time::Instant::now();
        observe_splash(&mut app, t0);
        go_live(&mut app);
        observe_splash(&mut app, t0);
        let phase = |ms| {
            let at = t0 + std::time::Duration::from_millis(ms);
            app.ui.splash.phase(app.ui.splash.frame(at), 80)
        };
        assert_eq!(phase(0), crate::splash::Phase::Loading);
        assert_eq!(
            phase(560),
            crate::splash::Phase::Loading,
            "the intro settles at 480 ms, but the 1 s hold remains"
        );
        assert_eq!(phase(1000), crate::splash::Phase::Flash);
        assert_eq!(phase(1200), crate::splash::Phase::Curtain);
        assert_eq!(phase(1400), crate::splash::Phase::Done);
    }

    #[test]
    fn starting_core_plays_the_flash_and_curtain() {
        let mut app = splash_app();
        let t0 = std::time::Instant::now();
        app.apply_sync(SyncMsg::Connection(ConnectionState::Starting));
        observe_splash(&mut app, t0);
        let live = t0 + std::time::Duration::from_millis(300);
        go_live(&mut app);
        observe_splash(&mut app, live);
        let phase = |ms| {
            let at = t0 + std::time::Duration::from_millis(ms);
            app.ui.splash.phase(app.ui.splash.frame(at), 80)
        };
        assert_eq!(
            phase(300),
            crate::splash::Phase::Loading,
            "the intro finishes first"
        );
        assert_eq!(
            phase(560),
            crate::splash::Phase::Loading,
            "the 1 s hold remains"
        );
        assert_eq!(phase(1060), crate::splash::Phase::Flash);
        assert_eq!(phase(1200), crate::splash::Phase::Curtain);
        assert_eq!(phase(2000), crate::splash::Phase::Done);
    }

    #[test]
    fn the_file_modal_hides_the_composer_caret() {
        let mut state = AppState::new();
        state.apply(SyncMsg::Connection(ConnectionState::Live));
        let options = Options {
            mode: Mode::Dark,
            tier: Tier::TrueColor,
            ascii: false,
            reduced_motion: true,
        };
        let mut app = App::new(state, Theme::new(options), (120, 36));
        app.ui.focus = Focus::Composer;
        let _ = render_text(&mut app, 120, 36);
        assert!(
            cursor_position(&app, &app.regions).is_some(),
            "the composer shows its caret"
        );
        app.ui.file_open = true;
        assert!(
            cursor_position(&app, &app.regions).is_none(),
            "the file modal hides the page's caret"
        );
    }

    #[test]
    fn ripgrep_status_and_copy_action_follow_core_and_copy_the_install_command() {
        let mut app = splash_app();
        let row = |id: &str| {
            app.manifest
                .settings_for_tui()
                .into_iter()
                .flat_map(|section| section.row)
                .find(|row| row.id == id)
                .unwrap_or_else(|| panic!("missing {id}"))
        };
        let status = row("tools.ripgrep_status");
        let copy = row("tools.ripgrep_copy");
        assert_eq!(app.ripgrep_status_line().as_deref(), Some("Loading…"));
        assert!(!app.settings_row_visible(&copy));
        app.ui.ripgrep_service = Some(serde_json::json!({
            "id":"ripgrep","found":true,"path":"/opt/homebrew/bin/rg","version":"16.0.0","install_command":"brew install ripgrep"
        }));
        assert!(app.settings_row_visible(&status));
        assert!(!app.settings_row_visible(&copy));
        assert_eq!(
            app.ripgrep_status_line().as_deref(),
            Some("ripgrep 16.0.0 · /opt/homebrew/bin/rg")
        );
        app.ui.ripgrep_service = Some(serde_json::json!({
            "id":"ripgrep","found":false,"path":null,"version":null,"install_command":"brew install ripgrep"
        }));
        assert!(app.settings_row_visible(&copy));
        assert_eq!(
            app.ripgrep_status_line().as_deref(),
            Some("Not installed · using the slower built-in search")
        );
        app.execute("tools.copy_ripgrep");
        assert!(app.effects.iter().any(|effect| matches!(effect, crate::app::Effect::Copy(text) if text == "brew install ripgrep")));
    }

    #[test]
    fn heading_metadata_keeps_order_and_falls_back_compactly() {
        let parts = [
            "Scout".to_owned(),
            "GPT-6".to_owned(),
            "codex".to_owned(),
            "high".to_owned(),
        ];
        assert_eq!(
            heading_metadata(&parts, 80, " · ", "·", "…"),
            "Scout · GPT-6 · codex · high"
        );
        assert_eq!(
            heading_metadata(&parts, 22, " · ", "·", "…"),
            "Scout·GPT-6·codex·high"
        );
        let tight = heading_metadata(&parts, 12, " · ", "·", "…");
        assert!(tight.contains('…'), "{tight:?}");
        assert_eq!(heading_metadata(&parts, 0, " · ", "·", "…"), "");
    }
}

#[cfg(test)]
mod subagent_time_tests {
    use super::subagent_when;
    use crate::api::Session;

    fn ses(created: f64, updated: f64, last_user: f64, run_started: Option<f64>) -> Session {
        serde_json::from_value(serde_json::json!({
            "id": "c",
            "created": created,
            "updated": updated,
            "last_user_message_at": last_user,
            "run_started_at": run_started
        }))
        .unwrap()
    }

    fn line(status: &str, live: bool, s: &Session, now: f64) -> String {
        let mut parts = vec!["build".to_owned(), "codex/gpt-6.3-astra".to_owned()];
        if let Some(when) = subagent_when(live, Some(s), now) {
            parts.push(when);
        }
        format!("{status} · {}", parts.join(" · "))
    }

    #[test]
    fn subagent_popover_shows_running_time_while_live_and_just_now_or_ago_when_done() {
        let running = ses(100.0, 130.0, 130.0, Some(100.0));
        assert_eq!(
            line("Working", true, &running, 225.0),
            "Working · build · codex/gpt-6.3-astra · 2m 05s"
        );
        assert_eq!(
            line("Working", true, &running, 227.0),
            "Working · build · codex/gpt-6.3-astra · 2m 07s"
        );
        assert_eq!(
            line("Waiting on child", true, &running, 161.5),
            "Waiting on child · build · codex/gpt-6.3-astra · 1m 02s"
        );
        let recent = ses(900.0, 980.0, 950.0, Some(950.0));
        assert_eq!(
            line("Finished", false, &recent, 1000.0),
            "Finished · build · codex/gpt-6.3-astra · just now"
        );
        let older = ses(700.0, 820.0, 800.0, Some(800.0));
        assert_eq!(
            line("Finished", false, &older, 1000.0),
            "Finished · build · codex/gpt-6.3-astra · 3m ago"
        );
        let legacy = ses(100.0, 125.0, 120.0, None);
        assert_eq!(
            line("Working", true, &legacy, 125.0),
            "Working · build · codex/gpt-6.3-astra · 5.0s"
        );
    }
}
