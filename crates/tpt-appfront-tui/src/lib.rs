//! Terminal/TUI backend for AppFront — proves the "one `UITree`, N renderers"
//! thesis one step further: the same `UITree<Msg>` that drives a web app, a
//! native window, or an AI agent also drives a terminal app.
//!
//! The backend is intentionally small. Rendering maps each [`NodeKind`] to a
//! `ratatui` widget (see [`render`]); keyboard input is translated into the
//! app's own `Msg` through the same dispatch closure pattern used by
//! `tpt-appfront-dom`/`tpt-appfront-canvas` (see [`run`]/[`TuiDriver::on_key`]).
//!
//! All rendering logic is pure and headless-testable via `ratatui`'s
//! `TestBackend`; only [`run`] touches a real terminal.

use std::collections::HashMap;
use std::io;
use std::time::Duration;

use anyhow::{Context, Result};
use ratatui::backend::{CrosstermBackend, TestBackend};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, Wrap};
use ratatui::{Frame, Terminal};
use tpt_appfront_core::ui_tree::{MediaType, OnInput, OnToggle};
use tpt_appfront_core::{
    apply_auto_virtual_scroll, KeyEvent as UiKeyEvent, NodeKind, OnKeyDown, UITree, VirtualScroll,
};

/// A focusable element discovered while walking the tree, in document order.
/// `tpt-appfront-dom`/`tpt-appfront-canvas` wire these to pointer events; here they're
/// wired to keyboard navigation (Tab/Enter/Space/arrows).
#[derive(Clone)]
pub struct InteractiveNode<Msg> {
    /// The node's `data_appfront_id` (assigned by [`UITree::assign_ids`]).
    pub id: u64,
    pub kind: InteractiveKind,
    /// The `Msg` to dispatch when this node is "activated" (Enter/Space).
    /// Only ever set for `Button` today.
    pub on_click: Option<Msg>,
    /// `(value, label)` options for `Select`/`Radio`; empty for every other
    /// kind. Used to cycle the selection with Left/Right/Up/Down.
    pub options: Vec<(String, String)>,
    /// The node's original value — `selected` for `Select`/`Radio`, the
    /// stringified `checked` for `Checkbox` — used to seed keyboard
    /// cycling/toggling before the user has touched the control (mirrors how
    /// [`TuiDriver::inputs`] falls back to the `Input`/`Textarea` node's own
    /// `value` until edited).
    pub initial_value: Option<String>,
    /// `NodeMeta::on_focus`, dispatched when focus moves onto this node.
    pub on_focus: Option<Msg>,
    /// `NodeMeta::on_blur`, dispatched when focus moves off this node.
    pub on_blur: Option<Msg>,
    /// `NodeMeta::on_keydown`, called with each key while this node has focus.
    pub on_keydown: Option<OnKeyDown<Msg>>,
    /// `NodeMeta::on_input`: two-way binding for `Input`, `Textarea`, `Select`
    /// and `Radio`. Dispatched with the full new value after each edit or change.
    pub on_input: Option<OnInput<Msg>>,
    /// `NodeMeta::on_toggle`: two-way binding for `Checkbox`. Dispatched with the
    /// new state after each toggle.
    pub on_toggle: Option<OnToggle<Msg>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractiveKind {
    Button,
    Input,
    Textarea,
    Checkbox,
    Select,
    Radio,
}

impl<Msg: std::fmt::Debug> std::fmt::Debug for InteractiveNode<Msg> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InteractiveNode")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("on_click", &self.on_click)
            .field("options", &self.options)
            .field("initial_value", &self.initial_value)
            .field("on_focus", &self.on_focus)
            .field("on_blur", &self.on_blur)
            .field("on_keydown", &self.on_keydown.as_ref().map(|_| "<fn>"))
            .field("on_input", &self.on_input.as_ref().map(|_| "<fn>"))
            .field("on_toggle", &self.on_toggle.as_ref().map(|_| "<fn>"))
            .finish()
    }
}

/// Walks the tree (after IDs are assigned) and collects every focusable node.
fn collect_interactive<Msg: Clone>(ui: &UITree<Msg>) -> Vec<InteractiveNode<Msg>> {
    let mut out = Vec::new();
    fn walk<Msg: Clone>(ui: &UITree<Msg>, out: &mut Vec<InteractiveNode<Msg>>) {
        let id = ui.meta.data_appfront_id.unwrap_or(0);
        let node =
            |kind, options: Vec<(String, String)>, initial_value: Option<String>| InteractiveNode {
                id,
                kind,
                on_click: ui.meta.on_click.clone(),
                options,
                initial_value,
                on_focus: ui.meta.on_focus.clone(),
                on_blur: ui.meta.on_blur.clone(),
                on_keydown: ui.meta.on_keydown.clone(),
                on_input: ui.meta.on_input.clone(),
                on_toggle: ui.meta.on_toggle.clone(),
            };
        match &ui.kind {
            NodeKind::Button { .. } => out.push(node(InteractiveKind::Button, Vec::new(), None)),
            NodeKind::Input { value } => out.push(node(
                InteractiveKind::Input,
                Vec::new(),
                Some(value.clone()),
            )),
            NodeKind::Textarea { value } => out.push(node(
                InteractiveKind::Textarea,
                Vec::new(),
                Some(value.clone()),
            )),
            NodeKind::Checkbox { checked, .. } => out.push(node(
                InteractiveKind::Checkbox,
                Vec::new(),
                Some(checked.to_string()),
            )),
            NodeKind::Select { options, selected } => out.push(node(
                InteractiveKind::Select,
                options.clone(),
                Some(selected.clone()),
            )),
            NodeKind::Radio {
                options, selected, ..
            } => out.push(node(
                InteractiveKind::Radio,
                options.clone(),
                Some(selected.clone()),
            )),
            NodeKind::Container { children } => {
                for child in children {
                    walk(child, out);
                }
            }
            NodeKind::List { items } => {
                for item in items {
                    walk(item, out);
                }
            }
            // Portal content is rendered inline (see `render_node`), so its
            // interactive nodes must be focusable in the same order.
            NodeKind::Portal { content, .. } => walk(content, out),
            NodeKind::Heading { .. }
            | NodeKind::Text { .. }
            | NodeKind::DataGrid { .. }
            | NodeKind::Image { .. }
            | NodeKind::Link { .. }
            | NodeKind::Media { .. }
            | NodeKind::Viewport { .. } => {}
        }
    }
    walk(ui, &mut out);
    out
}

/// Terminal rows one `List` item needs. A container stacks its children, a
/// textarea draws a bordered box, and every other node is one row. Items are
/// rendered as full subtrees, so a container item keeps its buttons and text.
fn item_rows<Msg>(ui: &UITree<Msg>) -> u16 {
    match &ui.kind {
        NodeKind::Container { children } => children.iter().map(item_rows).sum::<u16>().max(1),
        NodeKind::Textarea { .. } => 3,
        _ => 1,
    }
}

/// Computes the `(start, end)` window of a large `List`/`DataGrid` to render
/// when virtual scrolling is configured. `VirtualScroll` is px-based for DOM/
/// canvas; in the terminal a row is one unit, so we reinterpret `item_height`
/// as 1 row and `viewport_height` as the visible row count (minus one for a
/// `DataGrid` header). Returns the full range when no `VirtualScroll` is set.
fn tui_window(total: usize, vs: Option<VirtualScroll>, viewport_rows: u16) -> (usize, usize) {
    match vs {
        Some(v) => {
            let vr = VirtualScroll {
                item_height: 1.0,
                viewport_height: viewport_rows.max(1) as f32,
                scroll_offset: v.scroll_offset,
                overscan: v.overscan,
            };
            let r = vr.visible_range(total);
            (r.start, r.end)
        }
        None => (0, total),
    }
}

/// Renders a `UITree` into the given `ratatui` frame area.
///
/// `inputs` lets the caller override an `Input`/`Textarea` node's displayed
/// value with the live text being edited, `checks` overrides a `Checkbox`'s
/// `checked` state, and `selections` overrides a `Select`/`Radio`'s chosen
/// value — all keyed by `data_appfront_id`. `focus_id` highlights the
/// currently focused interactive node.
pub fn render<Msg: Clone>(
    ui: &UITree<Msg>,
    frame: &mut Frame,
    area: Rect,
    inputs: &HashMap<u64, String>,
    checks: &HashMap<u64, bool>,
    selections: &HashMap<u64, String>,
    focus_id: Option<u64>,
) {
    render_node(ui, frame, area, inputs, checks, selections, focus_id);
}

#[allow(clippy::too_many_arguments)]
fn render_node<Msg: Clone>(
    ui: &UITree<Msg>,
    frame: &mut Frame,
    area: Rect,
    inputs: &HashMap<u64, String>,
    checks: &HashMap<u64, bool>,
    selections: &HashMap<u64, String>,
    focus_id: Option<u64>,
) {
    let id = ui.meta.data_appfront_id;
    let focused = id == focus_id;
    let focus_style = || Style::default().fg(Color::Black).bg(Color::Yellow);
    match &ui.kind {
        NodeKind::Container { children } => {
            if children.is_empty() {
                return;
            }
            let constraints: Vec<Constraint> =
                (0..children.len()).map(|_| Constraint::Min(1)).collect();
            let chunks = Layout::vertical(constraints).split(area);
            for (child, chunk) in children.iter().zip(chunks.iter()) {
                render_node(child, frame, *chunk, inputs, checks, selections, focus_id);
            }
        }
        NodeKind::Heading { text, .. } => {
            frame.render_widget(Paragraph::new(text.clone()).bold(), area);
        }
        NodeKind::Text { text } => {
            frame.render_widget(Paragraph::new(text.clone()), area);
        }
        NodeKind::Button { label } => {
            let style = if focused {
                focus_style()
            } else {
                Style::default()
            };
            frame.render_widget(Paragraph::new(format!("[ {label} ]")).style(style), area);
        }
        NodeKind::Input { value } => {
            let v = inputs
                .get(&id.unwrap_or(0))
                .cloned()
                .unwrap_or_else(|| value.clone());
            let style = if focused {
                Style::default().fg(Color::Yellow)
            } else {
                Style::default()
            };
            frame.render_widget(Paragraph::new(format!("> {v}")).style(style), area);
        }
        NodeKind::Textarea { value } => {
            let v = inputs
                .get(&id.unwrap_or(0))
                .cloned()
                .unwrap_or_else(|| value.clone());
            let style = if focused {
                Style::default().fg(Color::Yellow)
            } else {
                Style::default()
            };
            frame.render_widget(
                Paragraph::new(v)
                    .style(style)
                    .wrap(Wrap { trim: false })
                    .block(Block::default().borders(Borders::ALL)),
                area,
            );
        }
        NodeKind::Checkbox { label, checked } => {
            let c = checks.get(&id.unwrap_or(0)).copied().unwrap_or(*checked);
            let mark = if c { "x" } else { " " };
            let style = if focused {
                focus_style()
            } else {
                Style::default()
            };
            frame.render_widget(
                Paragraph::new(format!("[{mark}] {label}")).style(style),
                area,
            );
        }
        NodeKind::Select { options, selected } => {
            let cur = selections
                .get(&id.unwrap_or(0))
                .cloned()
                .unwrap_or_else(|| selected.clone());
            let label = options
                .iter()
                .find(|(v, _)| v == &cur)
                .map(|(_, l)| l.as_str())
                .unwrap_or(cur.as_str());
            let style = if focused {
                focus_style()
            } else {
                Style::default()
            };
            frame.render_widget(Paragraph::new(format!("< {label} >")).style(style), area);
        }
        NodeKind::Radio {
            options, selected, ..
        } => {
            let cur = selections
                .get(&id.unwrap_or(0))
                .cloned()
                .unwrap_or_else(|| selected.clone());
            let text = options
                .iter()
                .map(|(v, l)| {
                    if v == &cur {
                        format!("(*) {l}")
                    } else {
                        format!("( ) {l}")
                    }
                })
                .collect::<Vec<_>>()
                .join("   ");
            let style = if focused {
                Style::default().fg(Color::Yellow)
            } else {
                Style::default()
            };
            frame.render_widget(Paragraph::new(text).style(style), area);
        }
        NodeKind::List { items } => {
            let block = Block::default().borders(Borders::ALL).title("list");
            let inner = block.inner(area);
            frame.render_widget(block, area);
            // Only the window is drawn: no padding rows, so a scrolled list
            // starts with its first visible item at the top.
            let (start, end) = tui_window(items.len(), ui.meta.virtual_scroll, inner.height);
            let visible = &items[start..end];
            if visible.is_empty() {
                return;
            }
            let heights: Vec<Constraint> = visible
                .iter()
                .map(|it| Constraint::Length(item_rows(it)))
                .collect();
            let chunks = Layout::vertical(heights).split(inner);
            for (it, chunk) in visible.iter().zip(chunks.iter()) {
                render_node(it, frame, *chunk, inputs, checks, selections, focus_id);
            }
        }
        NodeKind::DataGrid { columns, rows } => {
            let header: Row = Row::new(columns.iter().map(|c| Cell::from(c.clone())));
            // Reserve one row for the header when computing the visible window.
            let viewport_rows = area.height.saturating_sub(1);
            let (start, end) = tui_window(rows.len(), ui.meta.virtual_scroll, viewport_rows);
            // Only the window is drawn, with no padding rows (see `List`).
            let body: Vec<Row> = rows[start..end]
                .iter()
                .map(|r| Row::new(r.iter().map(|c| Cell::from(c.clone()))))
                .collect();
            let widths: Vec<Constraint> = if columns.is_empty() {
                vec![Constraint::Percentage(100)]
            } else {
                vec![Constraint::Percentage(100 / columns.len() as u16); columns.len()]
            };
            frame.render_widget(
                Table::new(body, widths)
                    .header(header)
                    .block(Block::default().borders(Borders::ALL)),
                area,
            );
        }
        NodeKind::Portal { content, .. } => {
            // TUI has no overlay layer: render the portal content inline at the
            // declaration site. Hosts that want true overlay portals can use
            // `UITree::collect_portals` to extract them first.
            render_node(content, frame, area, inputs, checks, selections, focus_id);
        }
        NodeKind::Image { src, alt } => {
            frame.render_widget(
                Paragraph::new(format!("🖼 {alt} ({src})")).wrap(Wrap { trim: false }),
                area,
            );
        }
        NodeKind::Link { href, text } => {
            let style = if focused {
                focus_style()
            } else {
                Style::default()
            };
            frame.render_widget(
                Paragraph::new(format!("→ {text} <{href}>")).style(style),
                area,
            );
        }
        NodeKind::Media {
            src,
            alt,
            media_type,
        } => {
            let kind = match media_type {
                MediaType::Audio => "audio",
                MediaType::Video => "video",
            };
            frame.render_widget(
                Paragraph::new(format!("{kind}: {alt} ({src})")).wrap(Wrap { trim: false }),
                area,
            );
        }
        // A terminal cannot show pixels, so a viewport is its label.
        NodeKind::Viewport { name, alt } => {
            let label = if alt.is_empty() { name } else { alt };
            frame.render_widget(
                Paragraph::new(format!("[viewport: {label}]")).wrap(Wrap { trim: false }),
                area,
            );
        }
    }
}

/// Keyboard/state driver for a `UITree`. Holds the set of focusable nodes, the
/// current focus, and the live text of any `Input` nodes. The terminal loop
/// feeds it [`KeyEvent`]s via [`TuiDriver::on_key`] and re-renders; the pure
/// parts are unit-testable without a TTY.
pub struct TuiDriver<Msg: Clone> {
    interactive: Vec<InteractiveNode<Msg>>,
    focus: usize,
    inputs: HashMap<u64, String>,
    checks: HashMap<u64, bool>,
    selections: HashMap<u64, String>,
    quit: bool,
    /// When set, large unconfigured `List`/`DataGrid` nodes are auto-windowed
    /// via [`apply_auto_virtual_scroll`] on every render.
    auto_optimize: bool,
    /// The last `initial_value` seen for each node ID. A change means the app
    /// changed the field, so the typed draft for that node is stale (see
    /// [`TuiDriver::refresh`]).
    seen_values: HashMap<u64, Option<String>>,
}

impl<Msg: Clone> TuiDriver<Msg> {
    /// Builds the driver from a tree snapshot. Assigns IDs first so focus
    /// lookups have stable identities.
    pub fn new(ui: &UITree<Msg>) -> Self {
        let mut ui = ui.clone();
        ui.assign_ids();
        let interactive = collect_interactive(&ui);
        let seen_values = interactive
            .iter()
            .map(|n| (n.id, n.initial_value.clone()))
            .collect();
        TuiDriver {
            interactive,
            focus: 0,
            inputs: HashMap::new(),
            checks: HashMap::new(),
            selections: HashMap::new(),
            quit: false,
            auto_optimize: false,
            seen_values,
        }
    }

    /// Re-collects the focusable nodes from `ui`, the tree about to be rendered, and assigns its
    /// IDs in place. Call once per frame: a route change, or a control that appears or
    /// disappears, must be reachable by keyboard and dispatch from the current tree. Focus stays
    /// on the same node ID when that node still exists; otherwise it moves to the nearest index.
    ///
    /// Note: IDs are positional, so interaction state (`inputs`, `checks`, `selections`) follows
    /// the position, not the node's `key`, until those maps are keyed by `key`.
    ///
    /// A node whose tree value changed since the last frame has its typed draft, checkbox toggle
    /// and selection dropped, so the value the app now holds is what shows. A draft the app has
    /// not changed stays, which keeps an app that ignores `on_input` usable.
    pub fn refresh(&mut self, ui: &mut UITree<Msg>) {
        ui.assign_ids();
        let focused = self.focus_id();
        self.interactive = collect_interactive(ui);
        for node in &self.interactive {
            let previous = self.seen_values.insert(node.id, node.initial_value.clone());
            if previous.is_some_and(|p| p != node.initial_value) {
                self.inputs.remove(&node.id);
                self.checks.remove(&node.id);
                self.selections.remove(&node.id);
            }
        }
        self.focus = focused
            .and_then(|id| self.interactive.iter().position(|n| n.id == id))
            .unwrap_or_else(|| self.focus.min(self.interactive.len().saturating_sub(1)));
    }

    /// Enables automatic application of the frame-profiler's `virtual_scrolling`
    /// recommendation: when enabled, large unconfigured `List`/`DataGrid` nodes
    /// get windowed automatically on every render — the same auto-tune treatment
    /// the canvas backend (`CanvasApp::auto_optimize`) already provides. Set
    /// before calling [`run`]/[`run_with`].
    pub fn auto_optimize(mut self, enabled: bool) -> Self {
        self.auto_optimize = enabled;
        self
    }

    /// The number of focusable nodes (used to wrap focus navigation).
    pub fn len(&self) -> usize {
        self.interactive.len()
    }

    pub fn is_empty(&self) -> bool {
        self.interactive.is_empty()
    }

    /// ID of the currently focused node, if any.
    pub fn focus_id(&self) -> Option<u64> {
        self.interactive.get(self.focus).map(|n| n.id)
    }

    /// Live input text, keyed by `data_appfront_id` (for rendering overrides).
    pub fn inputs(&self) -> &HashMap<u64, String> {
        &self.inputs
    }

    /// Live `Checkbox` toggles, keyed by `data_appfront_id` (for rendering
    /// overrides).
    pub fn checks(&self) -> &HashMap<u64, bool> {
        &self.checks
    }

    /// Live `Select`/`Radio` selections, keyed by `data_appfront_id` (for
    /// rendering overrides).
    pub fn selections(&self) -> &HashMap<u64, String> {
        &self.selections
    }

    /// Whether the driver has been asked to quit.
    pub fn quit(&self) -> bool {
        self.quit
    }

    /// The currently focused node's `(value, label)` options, if it's a
    /// `Select`/`Radio`; `None` otherwise.
    /// Whether the focused node is an `Input` or `Textarea`.
    fn is_text_focused(&self) -> bool {
        matches!(
            self.interactive[self.focus].kind,
            InteractiveKind::Input | InteractiveKind::Textarea
        )
    }

    /// Applies `change` to the focused `Input`/`Textarea`'s live text and returns its `on_input`
    /// message. The buffer starts from the field's own value. Other kinds are left alone.
    fn edit_focused(&mut self, change: impl FnOnce(&mut String)) -> Option<Msg> {
        if !self.is_text_focused() {
            return None;
        }
        let node = &self.interactive[self.focus];
        let buf = self
            .inputs
            .entry(node.id)
            .or_insert_with(|| node.initial_value.clone().unwrap_or_default());
        change(buf);
        node.on_input.as_ref().map(|f| f(buf.clone()))
    }

    fn cycle_option(&mut self, delta: i32) -> Option<Msg> {
        let node = &self.interactive[self.focus];
        if node.options.is_empty() {
            return None;
        }
        let id = node.id;
        let current = self
            .selections
            .get(&id)
            .cloned()
            .or_else(|| node.initial_value.clone())
            .unwrap_or_default();
        let idx = node
            .options
            .iter()
            .position(|(v, _)| v == &current)
            .unwrap_or(0) as i32;
        let len = node.options.len() as i32;
        let next = ((idx + delta) % len + len) % len;
        let value = node.options[next as usize].0.clone();
        let msg = node.on_input.as_ref().map(|f| f(value.clone()));
        self.selections.insert(id, value);
        msg
    }

    /// Moves focus by `delta` interactive nodes, wrapping at the ends. Dispatches the old node's
    /// `on_blur` and the new node's `on_focus` when the focused node changes.
    fn step_focus(&mut self, delta: isize, out: &mut Vec<Msg>) {
        let len = self.interactive.len() as isize;
        let next = (self.focus as isize + delta).rem_euclid(len) as usize;
        if next == self.focus {
            return;
        }
        if let Some(msg) = self.interactive[self.focus].on_blur.clone() {
            out.push(msg);
        }
        self.focus = next;
        if let Some(msg) = self.interactive[self.focus].on_focus.clone() {
            out.push(msg);
        }
    }

    /// Feeds a key event to the driver and returns the messages to dispatch, in order.
    ///
    /// The focused node's `on_keydown` sees the key first. If it returns a message, that message
    /// is the whole result and the built-in handling is skipped. Otherwise the built-in handling
    /// runs: Tab, arrows and Esc move focus or quit, Enter and Space activate or toggle the
    /// focused control, and characters and Backspace edit the focused `Input` or `Textarea`.
    /// Focus changes dispatch `on_blur` and `on_focus` as they happen.
    pub fn on_key(&mut self, key: KeyEvent) -> Vec<Msg> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        // Ctrl+C quits. Raw mode turns it into a key event rather than a signal, and the app
        // cannot swallow it.
        if is_ctrl_c(&key) {
            self.quit = true;
            return Vec::new();
        }
        if self.interactive.is_empty() {
            // No interactive nodes: only Esc quits.
            if key.code == KeyCode::Esc {
                self.quit = true;
            }
            return Vec::new();
        }
        if let Some(on_keydown) = self.interactive[self.focus].on_keydown.clone() {
            if let Some(msg) = on_keydown(ui_key_event(&key)) {
                return vec![msg];
            }
        }
        let mut out = Vec::new();
        let is_cyclable = matches!(
            self.interactive[self.focus].kind,
            InteractiveKind::Select | InteractiveKind::Radio
        );
        match key.code {
            KeyCode::Esc => self.quit = true,
            KeyCode::Tab => self.step_focus(1, &mut out),
            KeyCode::BackTab => self.step_focus(-1, &mut out),
            KeyCode::Down | KeyCode::Right if is_cyclable => out.extend(self.cycle_option(1)),
            KeyCode::Up | KeyCode::Left if is_cyclable => out.extend(self.cycle_option(-1)),
            KeyCode::Down | KeyCode::Right => self.step_focus(1, &mut out),
            KeyCode::Up | KeyCode::Left => self.step_focus(-1, &mut out),
            // A Ctrl chord is not text. Ctrl+Alt stays text, since that is how AltGr types on
            // some keyboards.
            KeyCode::Char(c) if self.is_text_focused() && !is_ctrl_chord(&key) => {
                out.extend(self.edit_focused(|buf| buf.push(c)));
            }
            KeyCode::Enter if self.interactive[self.focus].kind == InteractiveKind::Textarea => {
                out.extend(self.edit_focused(|buf| buf.push('\n')));
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                let kind = self.interactive[self.focus].kind;
                match kind {
                    InteractiveKind::Checkbox => {
                        let id = self.interactive[self.focus].id;
                        let current = self
                            .checks
                            .get(&id)
                            .copied()
                            .or_else(|| {
                                self.interactive[self.focus]
                                    .initial_value
                                    .as_deref()
                                    .map(|v| v == "true")
                            })
                            .unwrap_or(false);
                        self.checks.insert(id, !current);
                        if let Some(msg) = self.interactive[self.focus]
                            .on_toggle
                            .as_ref()
                            .map(|f| f(!current))
                        {
                            out.push(msg);
                        }
                    }
                    InteractiveKind::Select | InteractiveKind::Radio => {
                        out.extend(self.cycle_option(1));
                    }
                    _ => {
                        if let Some(msg) = self.interactive[self.focus].on_click.clone() {
                            out.push(msg);
                        }
                    }
                }
            }
            KeyCode::Backspace => {
                out.extend(self.edit_focused(|buf| {
                    buf.pop();
                }));
            }
            _ => {}
        }
        out
    }
}

/// Whether `key` is Ctrl+C.
fn is_ctrl_c(key: &KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

/// Whether `key` is a Ctrl chord (Ctrl without Alt). Ctrl+Alt is excluded so AltGr still types.
fn is_ctrl_chord(key: &KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::ALT)
}

/// The terminal key as the portable [`UiKeyEvent`] that `on_keydown` handlers receive. Names follow
/// the DOM's `KeyboardEvent.key`. The terminal has no physical key code, so `code` is empty.
/// Shift-Tab is reported as `Tab` with `shift` set.
fn ui_key_event(key: &KeyEvent) -> UiKeyEvent {
    let name = match key.code {
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "Enter".to_string(),
        KeyCode::Esc => "Escape".to_string(),
        KeyCode::Tab | KeyCode::BackTab => "Tab".to_string(),
        KeyCode::Backspace => "Backspace".to_string(),
        KeyCode::Delete => "Delete".to_string(),
        KeyCode::Up => "ArrowUp".to_string(),
        KeyCode::Down => "ArrowDown".to_string(),
        KeyCode::Left => "ArrowLeft".to_string(),
        KeyCode::Right => "ArrowRight".to_string(),
        KeyCode::Home => "Home".to_string(),
        KeyCode::End => "End".to_string(),
        KeyCode::PageUp => "PageUp".to_string(),
        KeyCode::PageDown => "PageDown".to_string(),
        _ => String::new(),
    };
    UiKeyEvent {
        key: name,
        code: String::new(),
        ctrl: key.modifiers.contains(KeyModifiers::CONTROL),
        shift: key.modifiers.contains(KeyModifiers::SHIFT) || key.code == KeyCode::BackTab,
        alt: key.modifiers.contains(KeyModifiers::ALT),
        meta: key.modifiers.contains(KeyModifiers::SUPER),
        repeat: key.kind == KeyEventKind::Repeat,
    }
}

/// Runs the full terminal event loop: alternate screen, raw mode, polling for
/// key events, dispatching `Msg`s via `on_event`. `build_ui` is called on every
/// frame so the rendered values reflect current app state (the driver's focus
/// set is captured once at startup — sufficient for static layouts like the
/// counter example; dynamic add/remove of interactive nodes is a future
/// enhancement).
pub fn run<Msg: Clone + 'static>(
    build_ui: impl Fn() -> UITree<Msg>,
    on_event: impl Fn(Msg),
) -> Result<()> {
    run_with(build_ui, on_event, false)
}

/// Like [`run`], but lets the caller enable `auto_optimize` — when `true`,
/// large unconfigured `List`/`DataGrid` nodes are windowed automatically on
/// every render (mirroring `CanvasApp::auto_optimize`).
pub fn run_with<Msg: Clone + 'static>(
    build_ui: impl Fn() -> UITree<Msg>,
    on_event: impl Fn(Msg),
    auto_optimize: bool,
) -> Result<()> {
    enable_raw_mode().context("enable_raw_mode")?;
    // Restores the terminal on every exit path, including `?` errors and panics. Without it, a
    // failure here leaves the shell in raw mode on the alternate screen.
    let _restore = TerminalRestore;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen).context("enter alternate screen")?;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).context("create terminal")?;

    let mut driver = TuiDriver::new(&build_ui()).auto_optimize(auto_optimize);

    loop {
        let mut ui = build_ui();
        if auto_optimize {
            let height = terminal.size().context("terminal size")?.height;
            apply_auto_virtual_scroll(&mut ui, height as f32);
        }
        driver.refresh(&mut ui);
        terminal
            .draw(|frame| {
                render(
                    &ui,
                    frame,
                    frame.area(),
                    driver.inputs(),
                    driver.checks(),
                    driver.selections(),
                    driver.focus_id(),
                );
            })
            .context("draw")?;

        if event::poll(Duration::from_millis(100)).context("poll")? {
            if let Event::Key(key) = event::read().context("read event")? {
                for msg in driver.on_key(key) {
                    on_event(msg);
                }
                if driver.quit() {
                    break;
                }
            }
        }
    }

    Ok(())
}

/// Puts the terminal back as it was when dropped: raw mode off, alternate screen left.
struct TerminalRestore;

impl Drop for TerminalRestore {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
    }
}

/// Flattens a `ratatui` buffer into a single string (one line per row) for
/// snapshot assertions in tests.
pub fn buffer_to_string(buf: &Buffer) -> String {
    let area = buf.area;
    let mut s = String::new();
    for y in 0..area.height {
        for x in 0..area.width {
            s.push_str(buf[(x, y)].symbol());
        }
        s.push('\n');
    }
    s
}

/// Renders `ui` to an off-screen `TestBackend` of `width` x `height` and
/// returns the resulting buffer. Used by the crate's own headless tests and
/// handy for app-level snapshot tests.
pub fn render_to_buffer<Msg: Clone>(ui: &UITree<Msg>, width: u16, height: u16) -> Buffer {
    render_to_buffer_with(ui, width, height, false)
}

/// Like [`render_to_buffer`], but with `auto_optimize` enabled — large
/// unconfigured `List`/`DataGrid` nodes are windowed before rendering, so
/// headless tests can assert the auto-tune path behaves like an explicit
/// [`VirtualScroll`].
pub fn render_to_buffer_with<Msg: Clone>(
    ui: &UITree<Msg>,
    width: u16,
    height: u16,
    auto_optimize: bool,
) -> Buffer {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test backend");
    let driver = TuiDriver::new(ui).auto_optimize(auto_optimize);
    terminal
        .draw(|frame| {
            let mut ui = ui.clone();
            if auto_optimize {
                apply_auto_virtual_scroll(&mut ui, frame.area().height as f32);
            }
            render(
                &ui,
                frame,
                frame.area(),
                driver.inputs(),
                driver.checks(),
                driver.selections(),
                driver.focus_id(),
            )
        })
        .expect("draw");
    terminal.backend().buffer().clone()
}

#[cfg(test)]
mod tests {
    use tpt_appfront_core::ContainerBuilder;

    use super::*;

    #[derive(Debug, Clone, PartialEq)]
    enum Msg {
        Increment,
        Focus(&'static str),
        Blur(&'static str),
        Key(String),
        Input(String),
        Toggled(bool),
    }

    fn sample_ui() -> UITree<Msg> {
        UITree::container(|c: &mut ContainerBuilder<Msg>| {
            c.heading(1, "Counter TUI");
            c.text("Press + to count");
            c.button("+1").on_click(Msg::Increment).key("inc");
            c.input("type here").key("name");
        })
    }

    #[test]
    fn collects_interactive_in_document_order() {
        let ui = sample_ui();
        let driver = TuiDriver::new(&ui);
        assert_eq!(driver.len(), 2);
        assert_eq!(driver.interactive[0].kind, InteractiveKind::Button);
        assert_eq!(driver.interactive[1].kind, InteractiveKind::Input);
        // Focus starts on the button.
        assert_eq!(driver.focus_id(), Some(driver.interactive[0].id));
    }

    fn form_ui() -> UITree<Msg> {
        UITree::container(|c: &mut ContainerBuilder<Msg>| {
            c.checkbox("Agree", false).key("agree");
            c.select([("a", "Alpha"), ("b", "Beta"), ("c", "Gamma")], "a")
                .key("choice");
        })
    }

    #[test]
    fn enter_toggles_focused_checkbox() {
        let ui = form_ui();
        let mut driver = TuiDriver::new(&ui);
        let id = driver.interactive[0].id;
        assert_eq!(driver.checks().get(&id), None);

        let enter = KeyEvent::new(
            KeyCode::Enter,
            ratatui::crossterm::event::KeyModifiers::NONE,
        );
        driver.on_key(enter);
        assert_eq!(driver.checks().get(&id), Some(&true));
        driver.on_key(enter);
        assert_eq!(driver.checks().get(&id), Some(&false));
    }

    #[test]
    fn right_arrow_cycles_focused_select() {
        let ui = form_ui();
        let mut driver = TuiDriver::new(&ui);
        // Move focus from the checkbox to the select.
        let tab = KeyEvent::new(KeyCode::Tab, ratatui::crossterm::event::KeyModifiers::NONE);
        driver.on_key(tab);
        let id = driver.interactive[1].id;
        assert_eq!(driver.selections().get(&id), None);

        let right = KeyEvent::new(
            KeyCode::Right,
            ratatui::crossterm::event::KeyModifiers::NONE,
        );
        driver.on_key(right);
        assert_eq!(driver.selections().get(&id).map(String::as_str), Some("b"));
        driver.on_key(right);
        assert_eq!(driver.selections().get(&id).map(String::as_str), Some("c"));
        driver.on_key(right);
        assert_eq!(
            driver.selections().get(&id).map(String::as_str),
            Some("a"),
            "cycling wraps around"
        );
    }

    #[test]
    fn enter_on_button_dispatches_msg() {
        let ui = sample_ui();
        let mut driver = TuiDriver::new(&ui);
        let key = KeyEvent::new(
            KeyCode::Enter,
            ratatui::crossterm::event::KeyModifiers::NONE,
        );
        assert_eq!(driver.on_key(key), vec![Msg::Increment]);
        assert!(!driver.quit());
    }

    #[test]
    fn space_activates_button_too() {
        let ui = sample_ui();
        let mut driver = TuiDriver::new(&ui);
        let key = KeyEvent::new(
            KeyCode::Char(' '),
            ratatui::crossterm::event::KeyModifiers::NONE,
        );
        assert_eq!(driver.on_key(key), vec![Msg::Increment]);
    }

    #[test]
    fn tab_moves_focus_to_input_and_typing_edits_it() {
        let ui = sample_ui();
        let mut driver = TuiDriver::new(&ui);
        let tab = KeyEvent::new(KeyCode::Tab, ratatui::crossterm::event::KeyModifiers::NONE);
        driver.on_key(tab);
        assert_eq!(driver.focus_id(), Some(driver.interactive[1].id));

        let a = KeyEvent::new(
            KeyCode::Char('a'),
            ratatui::crossterm::event::KeyModifiers::NONE,
        );
        let b = KeyEvent::new(
            KeyCode::Char('b'),
            ratatui::crossterm::event::KeyModifiers::NONE,
        );
        driver.on_key(a);
        driver.on_key(b);
        let id = driver.interactive[1].id;
        // Typing continues from the field's own value ("type here"), as on canvas and DOM.
        assert_eq!(
            driver.inputs().get(&id).map(String::as_str),
            Some("type hereab")
        );

        let bs = KeyEvent::new(
            KeyCode::Backspace,
            ratatui::crossterm::event::KeyModifiers::NONE,
        );
        driver.on_key(bs);
        assert_eq!(
            driver.inputs().get(&id).map(String::as_str),
            Some("type herea")
        );
    }

    #[test]
    fn typing_on_button_is_ignored() {
        let ui = sample_ui();
        let mut driver = TuiDriver::new(&ui);
        let c = KeyEvent::new(
            KeyCode::Char('x'),
            ratatui::crossterm::event::KeyModifiers::NONE,
        );
        assert!(driver.on_key(c).is_empty());
        assert!(driver.inputs().values().all(|v| v.is_empty()));
    }

    #[test]
    fn esc_requests_quit() {
        let ui = sample_ui();
        let mut driver = TuiDriver::new(&ui);
        let esc = KeyEvent::new(KeyCode::Esc, ratatui::crossterm::event::KeyModifiers::NONE);
        driver.on_key(esc);
        assert!(driver.quit());
    }

    #[test]
    fn render_contains_heading_and_button_label() {
        let ui = sample_ui();
        let buf = render_to_buffer(&ui, 40, 10);
        let s = buffer_to_string(&buf);
        assert!(s.contains("Counter TUI"), "heading should render: {s}");
        assert!(s.contains("+1"), "button label should render: {s}");
    }

    #[test]
    fn render_highlights_focused_button() {
        let ui = sample_ui();
        let buf = render_to_buffer(&ui, 40, 10);
        let s = buffer_to_string(&buf);
        // Focused button renders inside brackets; the bracketed form only
        // appears for the focused node.
        assert!(
            s.contains("[ +1 ]"),
            "focused button should be bracketed: {s}"
        );
    }

    #[test]
    fn list_virtual_scroll_renders_only_window() {
        // A 100-item list configured to virtualize (1-row items, 5-row viewport):
        // only the top window should be in the rendered buffer, not far rows.
        let ui: UITree<Msg> = UITree::container(|c| {
            c.list(|l: &mut ContainerBuilder<Msg>| {
                for i in 0..100 {
                    l.text(format!("row {i}"));
                }
            })
            .virtual_scroll(VirtualScroll::new(1.0, 5.0));
        });
        let buf = render_to_buffer(&ui, 40, 10);
        let s = buffer_to_string(&buf);
        assert!(s.contains("row 0"), "first rows should render: {s}");
        assert!(
            !s.contains("row 99"),
            "far rows should be virtualized out of the visible buffer: {s}"
        );
    }

    #[test]
    fn list_of_containers_renders_their_text_and_buttons() {
        let ui: UITree<Msg> = UITree::container(|c| {
            c.list(|l: &mut ContainerBuilder<Msg>| {
                for name in ["alpha", "beta"] {
                    l.container(|row: &mut ContainerBuilder<Msg>| {
                        row.text(name);
                        row.button("Open").on_click(Msg::Increment);
                    });
                }
            });
        });
        let s = buffer_to_string(&render_to_buffer(&ui, 40, 10));
        assert!(
            s.contains("alpha"),
            "container item text should render: {s}"
        );
        assert!(
            s.contains("[ Open ]"),
            "container item button should render: {s}"
        );
        assert!(s.contains("beta"), "second item should render: {s}");
    }

    #[test]
    fn scrolled_list_starts_its_first_visible_item_at_the_top() {
        // Scrolled to row 50 with 7 visible rows inside the border: no padding
        // rows may push the window down, so row 50 is the first row under the top border.
        let ui: UITree<Msg> = UITree::container(|c| {
            c.list(|l: &mut ContainerBuilder<Msg>| {
                for i in 0..100 {
                    l.text(format!("row {i}"));
                }
            })
            .virtual_scroll(VirtualScroll {
                item_height: 1.0,
                viewport_height: 7.0,
                scroll_offset: 50.0,
                overscan: 0,
            });
        });
        let s = buffer_to_string(&render_to_buffer(&ui, 40, 9));
        let lines: Vec<&str> = s.lines().collect();
        assert!(
            lines[1].contains("row 50"),
            "first visible row at the top: {s}"
        );
        assert!(
            !s.contains("row 0"),
            "rows before the window are not drawn: {s}"
        );
    }

    #[test]
    fn app_clearing_a_field_drops_the_stale_draft() {
        let build = |value: &str| -> UITree<Msg> {
            UITree::container(|c| {
                c.input(value).on_input(Msg::Input);
            })
        };
        let mut driver = TuiDriver::new(&build(""));
        driver.refresh(&mut build(""));
        for ch in ['a', 'b', 'c'] {
            driver.on_key(key_of(KeyCode::Char(ch)));
        }
        // The app ignores on_input, so the value is unchanged and the draft stays.
        driver.refresh(&mut build(""));
        assert_eq!(
            driver.inputs().values().next().map(String::as_str),
            Some("abc")
        );
        // The app now sets the field to a new value: the draft must not win over it.
        driver.refresh(&mut build("reset"));
        assert!(driver.inputs().is_empty(), "stale draft should be dropped");
    }

    #[test]
    fn ctrl_c_quits_and_is_not_typed_into_a_field() {
        let ui: UITree<Msg> = UITree::container(|c| {
            c.input("").on_input(Msg::Input);
        });
        let mut driver = TuiDriver::new(&ui);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(driver.on_key(ctrl_c).is_empty());
        assert!(driver.quit(), "Ctrl+C should request quit");
        assert!(driver.inputs().is_empty(), "Ctrl+C must not type a c");
    }

    #[test]
    fn auto_virtual_scroll_windows_large_unconfigured_list() {
        // Same 100-item list but WITHOUT an explicit `VirtualScroll`: with
        // auto_optimize on, the backend must window it automatically (the
        // canvas `CanvasApp::auto_optimize` parity for TUI).
        let ui: UITree<Msg> = UITree::container(|c| {
            c.list(|l: &mut ContainerBuilder<Msg>| {
                for i in 0..100 {
                    l.text(format!("row {i}"));
                }
            });
        });
        let buf = render_to_buffer_with(&ui, 40, 10, true);
        let s = buffer_to_string(&buf);
        assert!(s.contains("row 0"), "first rows should render: {s}");
        assert!(
            !s.contains("row 99"),
            "far rows should be auto-virtualized out of the visible buffer: {s}"
        );
    }

    #[test]
    fn auto_virtual_scroll_respects_existing_config() {
        // A small list (below the auto threshold) must NOT be windowed by
        // auto_optimize, and an explicit config must survive.
        let ui: UITree<Msg> = UITree::container(|c| {
            c.list(|l: &mut ContainerBuilder<Msg>| {
                for i in 0..5 {
                    l.text(format!("row {i}"));
                }
            })
            .virtual_scroll(VirtualScroll::new(1.0, 50.0));
        });
        let buf = render_to_buffer_with(&ui, 40, 10, true);
        let s = buffer_to_string(&buf);
        assert!(
            s.contains("row 4"),
            "small list should render all rows: {s}"
        );
    }

    #[test]
    fn typing_dispatches_on_input_and_continues_from_the_existing_value() {
        let ui: UITree<Msg> = UITree::container(|c| {
            c.input("ab").on_input(Msg::Input);
        });
        let mut driver = TuiDriver::new(&ui);
        assert_eq!(
            driver.on_key(key_of(KeyCode::Char('c'))),
            vec![Msg::Input("abc".into())]
        );
        assert_eq!(
            driver.on_key(key_of(KeyCode::Backspace)),
            vec![Msg::Input("ab".into())]
        );
    }

    #[test]
    fn refresh_makes_new_controls_reachable_and_keeps_focus_on_the_same_node() {
        let one: UITree<Msg> = UITree::container(|c| {
            c.button("A").on_click(Msg::Increment);
        });
        let mut driver = TuiDriver::new(&one);
        let before = driver.focus_id();

        let mut two: UITree<Msg> = UITree::container(|c| {
            c.button("A").on_click(Msg::Increment);
            c.button("B").on_click(Msg::Key("b".into()));
        });
        driver.refresh(&mut two);
        assert_eq!(driver.len(), 2);
        assert_eq!(driver.focus_id(), before);

        assert_eq!(driver.on_key(key_of(KeyCode::Tab)), Vec::<Msg>::new());
        assert_eq!(
            driver.on_key(key_of(KeyCode::Enter)),
            vec![Msg::Key("b".into())]
        );
    }

    #[test]
    fn space_types_a_space_and_enter_adds_a_line_in_a_textarea() {
        let ui: UITree<Msg> = UITree::container(|c| {
            c.input("a").on_input(Msg::Input);
            c.textarea("").on_input(Msg::Input);
        });
        let mut driver = TuiDriver::new(&ui);
        assert_eq!(
            driver.on_key(key_of(KeyCode::Char(' '))),
            vec![Msg::Input("a ".into())]
        );
        driver.on_key(key_of(KeyCode::Tab));
        driver.on_key(key_of(KeyCode::Char('x')));
        assert_eq!(
            driver.on_key(key_of(KeyCode::Enter)),
            vec![Msg::Input("x\n".into())]
        );
    }

    #[test]
    fn enter_toggles_a_checkbox_and_dispatches_on_toggle() {
        let ui: UITree<Msg> = UITree::container(|c| {
            c.checkbox("Agree", false).on_toggle(Msg::Toggled);
        });
        let mut driver = TuiDriver::new(&ui);
        assert_eq!(
            driver.on_key(key_of(KeyCode::Enter)),
            vec![Msg::Toggled(true)]
        );
        assert_eq!(
            driver.on_key(key_of(KeyCode::Enter)),
            vec![Msg::Toggled(false)]
        );
    }

    #[test]
    fn arrows_cycle_a_select_and_dispatch_its_new_value() {
        let ui: UITree<Msg> = UITree::container(|c| {
            c.select([("a", "A"), ("b", "B"), ("c", "C")], "a")
                .on_input(Msg::Input);
        });
        let mut driver = TuiDriver::new(&ui);
        assert_eq!(
            driver.on_key(key_of(KeyCode::Right)),
            vec![Msg::Input("b".into())]
        );
        assert_eq!(
            driver.on_key(key_of(KeyCode::Left)),
            vec![Msg::Input("a".into())]
        );
        assert_eq!(
            driver.on_key(key_of(KeyCode::Left)),
            vec![Msg::Input("c".into())]
        );
    }

    fn key_of(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, ratatui::crossterm::event::KeyModifiers::NONE)
    }

    #[test]
    fn focus_moves_dispatch_blur_then_focus() {
        let ui: UITree<Msg> = UITree::container(|c| {
            c.button("a")
                .on_focus(Msg::Focus("a"))
                .on_blur(Msg::Blur("a"));
            c.button("b")
                .on_focus(Msg::Focus("b"))
                .on_blur(Msg::Blur("b"));
        });
        let mut driver = TuiDriver::new(&ui);
        assert_eq!(
            driver.on_key(key_of(KeyCode::Tab)),
            vec![Msg::Blur("a"), Msg::Focus("b")]
        );
        // Wraps back to the first node.
        assert_eq!(
            driver.on_key(key_of(KeyCode::Tab)),
            vec![Msg::Blur("b"), Msg::Focus("a")]
        );
        // Shift-Tab goes back.
        assert_eq!(
            driver.on_key(KeyEvent::new(
                KeyCode::BackTab,
                ratatui::crossterm::event::KeyModifiers::SHIFT
            )),
            vec![Msg::Blur("a"), Msg::Focus("b")]
        );
    }

    #[test]
    fn a_single_focusable_node_gets_no_focus_messages() {
        let ui: UITree<Msg> = UITree::container(|c| {
            c.button("only")
                .on_focus(Msg::Focus("only"))
                .on_blur(Msg::Blur("only"));
        });
        let mut driver = TuiDriver::new(&ui);
        assert!(driver.on_key(key_of(KeyCode::Tab)).is_empty());
    }

    #[test]
    fn keydown_that_handles_a_key_replaces_the_built_in_handling() {
        let ui: UITree<Msg> = UITree::container(|c| {
            c.button("go")
                .on_click(Msg::Increment)
                .on_keydown(|k| Some(Msg::Key(k.key)));
            c.button("next").on_click(Msg::Increment);
        });
        let mut driver = TuiDriver::new(&ui);
        // Enter would normally activate the button (on_click); the handler takes it instead.
        assert_eq!(
            driver.on_key(key_of(KeyCode::Enter)),
            vec![Msg::Key("Enter".into())]
        );
        // Tab is also handled by the handler, so focus does not move.
        assert_eq!(
            driver.on_key(key_of(KeyCode::Tab)),
            vec![Msg::Key("Tab".into())]
        );
        assert_eq!(driver.focus_id(), Some(driver.interactive[0].id));
    }

    #[test]
    fn keydown_that_declines_leaves_the_key_to_the_built_in_handling() {
        let ui: UITree<Msg> = UITree::container(|c| {
            c.button("go").on_click(Msg::Increment).on_keydown(|_| None);
        });
        let mut driver = TuiDriver::new(&ui);
        assert_eq!(driver.on_key(key_of(KeyCode::Enter)), vec![Msg::Increment]);
    }

    #[test]
    fn keydown_receives_dom_style_key_names_and_modifiers() {
        let ui: UITree<Msg> = UITree::container(|c| {
            c.button("go")
                .on_keydown(|k| Some(Msg::Key(format!("{}|{}|{}", k.key, k.shift, k.ctrl))));
        });
        let mut driver = TuiDriver::new(&ui);
        assert_eq!(
            driver.on_key(key_of(KeyCode::Down)),
            vec![Msg::Key("ArrowDown|false|false".into())]
        );
        assert_eq!(
            driver.on_key(KeyEvent::new(
                KeyCode::Char('s'),
                ratatui::crossterm::event::KeyModifiers::CONTROL
            )),
            vec![Msg::Key("s|false|true".into())]
        );
        assert_eq!(
            driver.on_key(KeyEvent::new(
                KeyCode::BackTab,
                ratatui::crossterm::event::KeyModifiers::SHIFT
            )),
            vec![Msg::Key("Tab|true|false".into())]
        );
    }
}
