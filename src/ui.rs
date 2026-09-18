use hog::cat::{Cat, ALL};
use hog::history::Trend;
use hog::scan::Scanner;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Clear, Paragraph, Row, Table, TableState, Wrap};
use ratatui::{DefaultTerminal, Frame};
use std::collections::HashMap;
use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Node(usize),
    OwnFiles,
}

struct Entry {
    key: Key,
    name: String,
    size: u64,
    files: u64,
    cat: Option<Cat>,
    leaf: bool,
    trend: Option<Trend>,
}

struct Disk {
    total: u64,
    used: u64,
    free: u64,
}

struct App {
    scanner: Arc<Scanner>,
    cur: usize,
    selected: Option<Key>,
    entries: Vec<Entry>,
    table: TableState,
    show_errors: bool,
    growers: Option<Vec<(PathBuf, u64, Trend)>>,
    disk: Option<Disk>,
    status: Option<(String, Instant)>,
    tick: usize,
}

pub fn run(scanner: Arc<Scanner>) -> io::Result<()> {
    let mut terminal = ratatui::init();
    let disk = disk_info(&scanner.root);
    let mut app = App {
        scanner,
        cur: 0,
        selected: None,
        entries: Vec::new(),
        table: TableState::default(),
        show_errors: false,
        growers: None,
        disk,
        status: None,
        tick: 0,
    };
    let res = app.run(&mut terminal);
    ratatui::restore();
    res
}

impl App {
    fn run(&mut self, terminal: &mut DefaultTerminal) -> io::Result<()> {
        loop {
            self.refresh_entries();
            terminal.draw(|f| self.draw(f))?;
            if event::poll(Duration::from_millis(100))? {
                if let Event::Key(k) = event::read()? {
                    if k.kind != KeyEventKind::Press {
                        continue;
                    }
                    let ctrl_c = k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL);
                    if ctrl_c || k.code == KeyCode::Char('q') {
                        if !self.scanner.scanning() {
                            self.scanner.save();
                        }
                        return Ok(());
                    }
                    self.on_key(k.code);
                }
            } else {
                self.tick += 1;
            }
        }
    }

    fn on_key(&mut self, code: KeyCode) {
        if self.show_errors || self.growers.is_some() {
            self.show_errors = false;
            self.growers = None;
            return;
        }
        let len = self.entries.len();
        let idx = self.table.selected().unwrap_or(0);
        match code {
            KeyCode::Down | KeyCode::Char('j') => self.select(idx + 1),
            KeyCode::Up | KeyCode::Char('k') => self.select(idx.saturating_sub(1)),
            KeyCode::PageDown => self.select(idx + 10),
            KeyCode::PageUp => self.select(idx.saturating_sub(10)),
            KeyCode::Home => self.select(0),
            KeyCode::End | KeyCode::Char('G') => self.select(len.saturating_sub(1)),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.descend(),
            KeyCode::Left | KeyCode::Backspace | KeyCode::Char('h') | KeyCode::Esc => self.ascend(),
            KeyCode::Char('o') => self.reveal(),
            KeyCode::Char('e') => self.show_errors = true,
            KeyCode::Char('g') => self.growers = Some(self.growers()),
            _ => {}
        }
    }

    fn select(&mut self, idx: usize) {
        if self.entries.is_empty() {
            return;
        }
        let idx = idx.min(self.entries.len() - 1);
        self.table.select(Some(idx));
        self.selected = Some(self.entries[idx].key);
    }

    fn descend(&mut self) {
        let Some(idx) = self.table.selected() else { return };
        let Some(entry) = self.entries.get(idx) else { return };
        let Key::Node(id) = entry.key else { return };
        let (bundle, expanded) = {
            let nodes = self.scanner.nodes.read();
            (nodes[id].bundle, nodes[id].expanded.load(Relaxed))
        };
        if bundle {
            self.say("This is an app or library package. Press o to show it in Finder.");
            return;
        }
        if !expanded && !self.scanner.expand(id) {
            self.say("The scan is still running. Wait for it to finish, then expand this folder.");
            return;
        }
        self.cur = id;
        self.selected = None;
        self.table.select(Some(0));
    }

    fn ascend(&mut self) {
        let parent = self.scanner.nodes.read()[self.cur].parent;
        if let Some(p) = parent {
            self.selected = Some(Key::Node(self.cur));
            self.cur = p;
        }
    }

    fn reveal(&mut self) {
        let Some(idx) = self.table.selected() else { return };
        let path = {
            let nodes = self.scanner.nodes.read();
            match self.entries.get(idx).map(|e| e.key) {
                Some(Key::Node(id)) => nodes[id].path.clone(),
                _ => nodes[self.cur].path.clone(),
            }
        };
        let ok = std::process::Command::new("open").arg("-R").arg(&path).spawn().is_ok();
        if ok {
            self.say(format!("Shown in Finder: {}", path.display()));
        } else {
            self.say("Could not start Finder.");
        }
    }

    fn growers(&self) -> Vec<(PathBuf, u64, Trend)> {
        let nodes = self.scanner.nodes.read();
        let mut sizes: HashMap<&Path, u64> = HashMap::new();
        let mut stack = vec![0usize];
        while let Some(id) = stack.pop() {
            sizes.insert(&nodes[id].path, nodes[id].size());
            stack.extend(nodes[id].children.iter().copied());
        }
        let root = nodes[0].path.clone();
        self.scanner
            .history
            .lock()
            .growers(|p| if p == root { None } else { sizes.get(p).copied() })
    }

    fn say(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
    }

    fn refresh_entries(&mut self) {
        let nodes = self.scanner.nodes.read();
        let cur = &nodes[self.cur];
        let mut entries: Vec<Entry> = cur
            .children
            .iter()
            .map(|&id| {
                let n = &nodes[id];
                Entry {
                    key: Key::Node(id),
                    name: n.name.clone(),
                    size: n.size(),
                    files: n.files.load(Relaxed),
                    cat: n.cat.or_else(|| n.top_cat()),
                    leaf: n.bundle || !n.expanded.load(Relaxed),
                    trend: self.scanner.trend(&n.path, n.size()),
                }
            })
            .collect();
        let own = cur.own.load(Relaxed);
        if own > 0 {
            entries.push(Entry {
                key: Key::OwnFiles,
                name: "(files directly in this folder)".into(),
                size: own,
                files: 0,
                cat: None,
                leaf: true,
                trend: None,
            });
        }
        drop(nodes);
        entries.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
        self.entries = entries;
        let idx = self
            .selected
            .and_then(|k| self.entries.iter().position(|e| e.key == k))
            .or_else(|| self.table.selected())
            .unwrap_or(0)
            .min(self.entries.len().saturating_sub(1));
        self.table
            .select(if self.entries.is_empty() { None } else { Some(idx) });
        if let Some(e) = self.entries.get(idx) {
            self.selected = Some(e.key);
        }
    }

    fn draw(&mut self, f: &mut Frame) {
        let [header, body, keys] =
            Layout::vertical([Constraint::Length(5), Constraint::Min(5), Constraint::Length(1)]).areas(f.area());
        let (list, cats) = if body.width >= 160 {
            let panel = (body.width - 104).clamp(44, 64);
            let [l, c] = Layout::horizontal([Constraint::Min(60), Constraint::Length(panel)]).areas(body);
            (l, c)
        } else {
            let [l, c] = Layout::vertical([Constraint::Min(5), Constraint::Length(10)]).areas(body);
            (l, c)
        };
        self.draw_header(f, header);
        self.draw_list(f, list);
        self.draw_cats(f, cats);
        self.draw_keys(f, keys);
        if self.show_errors {
            self.draw_errors(f);
        }
        if self.growers.is_some() {
            self.draw_growers(f);
        }
    }

    fn draw_header(&self, f: &mut Frame, area: Rect) {
        let s = &self.scanner;
        let (root_size, root_files) = {
            let nodes = s.nodes.read();
            (nodes[0].size(), nodes[0].files.load(Relaxed))
        };
        let folders = s.folder_count();
        let errors = s.errors.load(Relaxed);
        let note = s.note.lock().clone();
        let status = if s.scanning() {
            Span::styled(
                format!(
                    "{} {} {:.1}s",
                    SPINNER[self.tick % SPINNER.len()],
                    note,
                    s.started.elapsed().as_secs_f64()
                ),
                Style::new().fg(Color::Yellow).bold(),
            )
        } else {
            Span::styled(format!("✓ {note}"), Style::new().fg(Color::Green).bold())
        };
        let mut line1 = vec![
            Span::styled(s.root.display().to_string(), Style::new().bold()),
            Span::raw("  "),
            status,
        ];
        if errors > 0 {
            line1.push(Span::styled(
                format!("  ·  {} unreadable (press e)", fmt_count(errors)),
                Style::new().fg(Color::Red),
            ));
        }
        let whole_disk = s.root == Path::new("/");
        let counts = format!(
            "{} files  ·  {} folders",
            fmt_count(root_files),
            fmt_count(folders as u64)
        );
        let mut hint = "";
        let line2 = match &self.disk {
            Some(d) if whole_disk => {
                let pct = if d.used > 0 {
                    root_size as f64 * 100.0 / d.used as f64
                } else {
                    0.0
                };
                hint = match () {
                    _ if s.scanning() => "",
                    _ if pct > 105.0 => "above 100% of used: cloned files (uv, pnpm, cp) count once per copy",
                    _ if pct < 90.0 => "the rest is in snapshots, purgeable space or unreadable folders",
                    _ => "",
                };
                Line::from(format!(
                    "disk {}  ·  used {}  ·  free {}  ·  counted {} ({:.0}% of used)  ·  {}",
                    fmt_bytes(d.total),
                    fmt_bytes(d.used),
                    fmt_bytes(d.free),
                    fmt_bytes(root_size),
                    pct,
                    counts
                ))
            }
            Some(d) => Line::from(format!(
                "disk {}  ·  used {}  ·  free {}  ·  this folder {}  ·  {}",
                fmt_bytes(d.total),
                fmt_bytes(d.used),
                fmt_bytes(d.free),
                fmt_bytes(root_size),
                counts
            )),
            None => Line::from(format!("counted {}  ·  {}", fmt_bytes(root_size), counts)),
        };
        let line3 = Line::from(Span::styled(hint, Style::new().fg(Color::DarkGray)));
        let block = Block::bordered().title(" hog ").title_style(Style::new().bold());
        f.render_widget(Paragraph::new(vec![Line::from(line1), line2, line3]).block(block), area);
    }

    fn draw_list(&mut self, f: &mut Frame, area: Rect) {
        let (path, total) = {
            let nodes = self.scanner.nodes.read();
            (nodes[self.cur].path.display().to_string(), nodes[self.cur].size())
        };
        let bar_w = 14usize;
        let rows: Vec<Row> = self
            .entries
            .iter()
            .map(|e| {
                let frac = if total > 0 { e.size as f64 / total as f64 } else { 0.0 };
                let filled = ((frac * bar_w as f64).round() as usize).min(bar_w);
                let color = e.cat.map_or(Color::DarkGray, cat_color);
                let bar = Line::from(vec![
                    Span::styled("█".repeat(filled), Style::new().fg(color)),
                    Span::styled("░".repeat(bar_w - filled), Style::new().fg(Color::Rgb(50, 50, 50))),
                ]);
                let name = match e.key {
                    Key::OwnFiles => Span::styled(e.name.clone(), Style::new().fg(Color::DarkGray).italic()),
                    Key::Node(_) if e.leaf => Span::raw(e.name.clone()),
                    Key::Node(_) => Span::raw(format!("{}/", e.name)),
                };
                let files = if e.files > 0 { fmt_count(e.files) } else { String::new() };
                let cat = e.cat.map_or(Cell::from(""), |c| {
                    Cell::from(Span::styled(c.label(), Style::new().fg(cat_color(c))))
                });
                Row::new(vec![
                    Cell::from(bar),
                    Cell::from(Line::from(fmt_bytes(e.size)).right_aligned()),
                    Cell::from(Line::from(format!("{:.1}%", frac * 100.0)).right_aligned()),
                    Cell::from(name),
                    Cell::from(Line::from(files).right_aligned().dark_gray()),
                    cat,
                    Cell::from(trend_line(e.trend)),
                ])
            })
            .collect();
        let widths = [
            Constraint::Length(bar_w as u16),
            Constraint::Length(9),
            Constraint::Length(6),
            Constraint::Min(20),
            Constraint::Length(11),
            Constraint::Length(18),
            Constraint::Length(14),
        ];
        let header = Row::new(vec!["", "size", "", "name", "files", "mostly", "since last"])
            .style(Style::new().fg(Color::DarkGray));
        let title = format!(" {}  ·  {} ", path, fmt_bytes(total));
        let block = Block::bordered()
            .title(title)
            .title_style(Style::new().fg(Color::Cyan).bold());
        let table = Table::new(rows, widths)
            .header(header)
            .block(block)
            .column_spacing(1)
            .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD));
        f.render_stateful_widget(table, area, &mut self.table);
        if self.entries.is_empty() {
            let msg = if self.scanner.scanning() {
                "indexing…"
            } else {
                "no subfolders"
            };
            let inner = Rect {
                x: area.x + 2,
                y: area.y + 2,
                width: area.width.saturating_sub(4),
                height: 1,
            };
            f.render_widget(Paragraph::new(msg).dark_gray(), inner);
        }
    }

    fn draw_cats(&self, f: &mut Frame, area: Rect) {
        let (sizes, total) = {
            let nodes = self.scanner.nodes.read();
            (nodes[self.cur].cat_sizes(), nodes[self.cur].size())
        };
        let mut order: Vec<(Cat, u64)> = ALL
            .iter()
            .map(|&c| (c, sizes[c.index()]))
            .filter(|(_, v)| *v > 0)
            .collect();
        order.sort_by_key(|&(_, v)| std::cmp::Reverse(v));
        let mut rows: Vec<(String, Color, u64)> = order
            .iter()
            .map(|&(c, v)| (c.label().to_string(), cat_color(c), v))
            .collect();
        let max_rows = area.height.saturating_sub(2) as usize;
        if rows.len() > max_rows && max_rows > 1 {
            let tail: Vec<_> = rows.split_off(max_rows - 1);
            rows.push((
                format!("{} more", tail.len()),
                Color::DarkGray,
                tail.iter().map(|r| r.2).sum(),
            ));
        }
        let label_w = 18usize;
        let bar_w = (area.width as usize)
            .saturating_sub(2 + label_w + 1 + 9 + 1 + 5 + 1)
            .max(4);
        let lines: Vec<Line> = rows
            .iter()
            .map(|(label, color, v)| {
                let (color, v) = (*color, *v);
                let frac = v as f64 / total.max(1) as f64;
                let filled = ((frac * bar_w as f64).round() as usize).min(bar_w);
                Line::from(vec![
                    Span::styled(format!("{:<label_w$}", label), Style::new().fg(color)),
                    Span::raw(format!(" {:>9} {:>4.0}% ", fmt_bytes(v), frac * 100.0)),
                    Span::styled("█".repeat(filled), Style::new().fg(color)),
                    Span::styled("░".repeat(bar_w - filled), Style::new().fg(Color::Rgb(50, 50, 50))),
                ])
            })
            .collect();
        let block = Block::bordered()
            .title(" what is in it ")
            .title_style(Style::new().fg(Color::DarkGray));
        f.render_widget(Paragraph::new(lines).block(block), area);
    }

    fn draw_keys(&self, f: &mut Frame, area: Rect) {
        let line = match &self.status {
            Some((msg, at)) if at.elapsed() < Duration::from_secs(4) => Line::from(msg.clone()).yellow(),
            _ => Line::from(
                [
                    key("↑↓", "move"),
                    key("⏎", "open folder"),
                    key("⌫", "up"),
                    key("o", "show in Finder"),
                    key("e", "unreadable"),
                    key("g", "what grows back"),
                    key("q", "quit"),
                ]
                .concat(),
            ),
        };
        f.render_widget(Paragraph::new(line), Rect { x: area.x + 1, ..area });
    }

    fn draw_errors(&self, f: &mut Frame) {
        let paths = self.scanner.error_paths.lock();
        let area = centered(f.area(), 80, 80);
        let mut lines = vec![
            Line::from("hog could not read these folders. To include them, give your terminal Full Disk Access:")
                .bold(),
            Line::from("System Settings → Privacy & Security → Full Disk Access. Then start hog again.").dark_gray(),
            Line::from(""),
        ];
        lines.extend(paths.iter().map(|p| Line::from(p.as_str())));
        if paths.is_empty() {
            lines.push(Line::from("(none)"));
        }
        let block = Block::bordered()
            .title(format!(
                " {} unreadable · any key to close ",
                self.scanner.errors.load(Relaxed)
            ))
            .title_style(Style::new().fg(Color::Red).bold());
        f.render_widget(Clear, area);
        f.render_widget(Paragraph::new(lines).block(block).wrap(Wrap { trim: false }), area);
    }

    fn draw_growers(&self, f: &mut Frame) {
        let Some(rows) = &self.growers else { return };
        let area = centered(f.area(), 90, 80);
        let block = Block::bordered()
            .title(" what grows back · any key to close ")
            .title_style(Style::new().fg(Color::Yellow).bold());
        if rows.is_empty() {
            let msg = "Nothing yet. hog records folder sizes on every run. Run it again after a clean-up and later \
                       again: folders that shrink and then grow back show up here, marked ↻ in the list.";
            f.render_widget(Clear, area);
            f.render_widget(Paragraph::new(msg).block(block).wrap(Wrap { trim: true }), area);
            return;
        }
        let table_rows: Vec<Row> = rows
            .iter()
            .take(200)
            .map(|(path, size, t)| {
                let cycles = if t.regrow_cycles > 0 {
                    Span::styled(
                        format!("↻{} · {}", t.regrow_cycles, fmt_bytes(t.regrown)),
                        Style::new().fg(Color::Rgb(255, 140, 0)).bold(),
                    )
                } else {
                    Span::raw("")
                };
                Row::new(vec![
                    Cell::from(Line::from(fmt_bytes(*size)).right_aligned()),
                    Cell::from(
                        Line::from(fmt_delta(t.since_last))
                            .right_aligned()
                            .style(delta_style(t.since_last)),
                    ),
                    Cell::from(cycles),
                    Cell::from(
                        Line::from(format!("{} days", (t.last_at.saturating_sub(t.first_at)) / 86400))
                            .right_aligned()
                            .dark_gray(),
                    ),
                    Cell::from(path.display().to_string()),
                ])
            })
            .collect();
        let widths = [
            Constraint::Length(9),
            Constraint::Length(10),
            Constraint::Length(16),
            Constraint::Length(9),
            Constraint::Min(20),
        ];
        let header = Row::new(vec!["now", "since last", "grew back", "tracked", "folder"])
            .style(Style::new().fg(Color::DarkGray));
        f.render_widget(Clear, area);
        f.render_widget(
            Table::new(table_rows, widths)
                .header(header)
                .block(block)
                .column_spacing(1),
            area,
        );
    }
}

fn cat_color(c: Cat) -> Color {
    match c {
        Cat::Apps => Color::Rgb(86, 156, 214),
        Cat::Media => Color::Rgb(206, 145, 120),
        Cat::Documents => Color::Rgb(220, 220, 170),
        Cat::Code => Color::Rgb(78, 201, 176),
        Cat::Deps => Color::Rgb(197, 134, 192),
        Cat::Build => Color::Rgb(215, 186, 125),
        Cat::Caches => Color::Rgb(244, 71, 71),
        Cat::Trash => Color::Rgb(255, 140, 0),
        Cat::Git => Color::Rgb(181, 206, 168),
        Cat::Archives => Color::Rgb(156, 220, 254),
        Cat::Vms => Color::Rgb(218, 112, 214),
        Cat::Backups => Color::Rgb(255, 215, 0),
        Cat::Binaries => Color::Rgb(128, 128, 128),
        Cat::Other => Color::Rgb(96, 96, 96),
    }
}

fn trend_line(t: Option<Trend>) -> Line<'static> {
    let Some(t) = t else { return Line::from("") };
    let mut spans = Vec::new();
    if t.since_last != 0 {
        spans.push(Span::styled(fmt_delta(t.since_last), delta_style(t.since_last)));
    }
    if t.regrow_cycles > 0 {
        spans.push(Span::styled(
            format!(" ↻{}", t.regrow_cycles),
            Style::new().fg(Color::Rgb(255, 140, 0)).bold(),
        ));
    }
    Line::from(spans)
}

fn delta_style(d: i64) -> Style {
    if d > 0 {
        Style::new().fg(Color::Red)
    } else {
        Style::new().fg(Color::Green)
    }
}

fn fmt_delta(d: i64) -> String {
    if d < 0 {
        format!("-{}", fmt_bytes(d.unsigned_abs()))
    } else {
        format!("+{}", fmt_bytes(d as u64))
    }
}

fn key(k: &'static str, what: &'static str) -> [Span<'static>; 2] {
    [
        Span::styled(k, Style::new().bold().cyan()),
        Span::raw(format!(" {what}   ")),
    ]
}

fn centered(area: Rect, pct_w: u16, pct_h: u16) -> Rect {
    let [_, mid, _] = Layout::vertical([
        Constraint::Percentage((100 - pct_h) / 2),
        Constraint::Percentage(pct_h),
        Constraint::Percentage((100 - pct_h) / 2),
    ])
    .areas(area);
    let [_, out, _] = Layout::horizontal([
        Constraint::Percentage((100 - pct_w) / 2),
        Constraint::Percentage(pct_w),
        Constraint::Percentage((100 - pct_w) / 2),
    ])
    .areas(mid);
    out
}

fn disk_info(path: &Path) -> Option<Disk> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let fr = s.f_frsize as u64;
    let total = s.f_blocks as u64 * fr;
    let free = s.f_bavail as u64 * fr;
    let used = total.saturating_sub(s.f_bfree as u64 * fr);
    Some(Disk { total, used, free })
}

pub fn fmt_bytes(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

pub fn fmt_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}
