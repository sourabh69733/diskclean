//! `diskclean live`: full-screen terminal dashboard.

use crate::fmt::size;
use crate::monitor::{self, App, Level, Monitor, Proc, Slow, HISTORY};
use crate::sys;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::prelude::*;
use ratatui::widgets::{Block, BorderType, Cell, Clear, Paragraph, Row, Sparkline, Table, TableState, Tabs, Wrap};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

const TABS: [&str; 7] = ["Overview", "Apps", "Processes", "Power", "Network", "Docker", "Disk"];
const ACCENT: Color = Color::Cyan;

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Cpu,
    Mem,
    Energy,
    Disk,
    Net,
    Name,
}

impl Sort {
    fn label(self) -> &'static str {
        match self {
            Sort::Cpu => "CPU",
            Sort::Mem => "memory",
            Sort::Energy => "energy",
            Sort::Disk => "disk",
            Sort::Net => "network",
            Sort::Name => "name",
        }
    }
}

struct Ui {
    mon: Monitor,
    tab: usize,
    sort: Sort,
    filter: String,
    typing: bool,
    table: TableState,
    confirm: Option<(String, Vec<u32>)>,
    msg: Option<(String, Instant)>,
    paused: bool,
    help: bool,
    /// Rows of the table on screen, so keys act on what the user sees.
    rows: Vec<(String, Vec<u32>)>,
}

pub fn run(raw: &[String]) -> Result<(), String> {
    let args = crate::cli::Args::parse(raw, &["--interval"], &[])?;
    let interval = Duration::from_millis(args.num("--interval", 1000)?.clamp(250, 10_000));
    if !sys::interactive() {
        return Err("`diskclean live` needs a terminal. Use `diskclean sys` for plain text.".into());
    }
    let mon = Monitor::new(true)?;
    let mut ui = Ui {
        mon,
        tab: 0,
        sort: Sort::Cpu,
        filter: String::new(),
        typing: false,
        table: TableState::default().with_selected(Some(0)),
        confirm: None,
        msg: None,
        paused: false,
        help: false,
        rows: Vec::new(),
    };
    let mut term = ratatui::init();
    let mut next = Instant::now() + interval;
    let result = loop {
        if let Err(e) = term.draw(|f| draw(f, &mut ui)) {
            break Err(e.to_string());
        }
        let wait = next.saturating_duration_since(Instant::now());
        match event::poll(wait) {
            Ok(true) => match event::read() {
                Ok(Event::Key(k)) if k.kind == KeyEventKind::Press => {
                    if !key(&mut ui, k.code, k.modifiers) {
                        break Ok(());
                    }
                }
                Ok(_) => {}
                Err(e) => break Err(e.to_string()),
            },
            Ok(false) => {}
            Err(e) => break Err(e.to_string()),
        }
        if Instant::now() >= next {
            if !ui.paused {
                ui.mon.refresh();
            }
            next = Instant::now() + interval;
        }
    };
    ui.mon.wants.stop.store(true, Relaxed);
    ratatui::restore();
    result
}

/// Handles one key. Returns false to quit.
fn key(ui: &mut Ui, code: KeyCode, mods: KeyModifiers) -> bool {
    if mods.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
        return false;
    }
    if let Some((_, pids)) = ui.confirm.take() {
        if matches!(code, KeyCode::Char('y') | KeyCode::Char('Y')) {
            let n = ui.mon.terminate(&pids);
            ui.msg = Some((format!("Asked {n} process(es) to quit."), Instant::now()));
        }
        return true;
    }
    if ui.typing {
        match code {
            KeyCode::Enter => ui.typing = false,
            KeyCode::Esc => {
                ui.typing = false;
                ui.filter.clear();
            }
            KeyCode::Backspace => {
                ui.filter.pop();
            }
            KeyCode::Char(c) => ui.filter.push(c),
            _ => {}
        }
        ui.table.select(Some(0));
        return true;
    }
    if ui.help {
        ui.help = false;
        return true;
    }
    let len = ui.rows.len();
    match code {
        KeyCode::Char('q') => return false,
        KeyCode::Esc if !ui.filter.is_empty() => ui.filter.clear(),
        KeyCode::Esc => return false,
        KeyCode::Char('?') | KeyCode::Char('h') => ui.help = true,
        KeyCode::Tab | KeyCode::Right => set_tab(ui, (ui.tab + 1) % TABS.len()),
        KeyCode::BackTab | KeyCode::Left => set_tab(ui, (ui.tab + TABS.len() - 1) % TABS.len()),
        KeyCode::Char(c @ '1'..='7') => set_tab(ui, c as usize - '1' as usize),
        KeyCode::Down | KeyCode::Char('j') => ui.table.select(Some((ui.table.selected().unwrap_or(0) + 1).min(len.saturating_sub(1)))),
        KeyCode::Up | KeyCode::Char('k') => ui.table.select(Some(ui.table.selected().unwrap_or(0).saturating_sub(1))),
        KeyCode::PageDown => ui.table.select(Some((ui.table.selected().unwrap_or(0) + 15).min(len.saturating_sub(1)))),
        KeyCode::PageUp => ui.table.select(Some(ui.table.selected().unwrap_or(0).saturating_sub(15))),
        KeyCode::Home => ui.table.select(Some(0)),
        KeyCode::End => ui.table.select(Some(len.saturating_sub(1))),
        KeyCode::Char('c') => ui.sort = Sort::Cpu,
        KeyCode::Char('m') => ui.sort = Sort::Mem,
        KeyCode::Char('e') => ui.sort = Sort::Energy,
        KeyCode::Char('d') => ui.sort = Sort::Disk,
        KeyCode::Char('w') => ui.sort = Sort::Net,
        KeyCode::Char('n') => ui.sort = Sort::Name,
        KeyCode::Char('/') => {
            ui.typing = true;
            ui.filter.clear();
        }
        KeyCode::Char(' ') | KeyCode::Char('p') => {
            ui.paused = !ui.paused;
            ui.mon.wants.idle.store(ui.paused, Relaxed);
        }
        KeyCode::Char('r') if ui.tab == 6 => {
            ui.mon.wants.rescan.store(true, Relaxed);
            ui.msg = Some(("Measuring watched folders again…".into(), Instant::now()));
        }
        KeyCode::Enter if ui.tab == 1 => {
            if let Some((name, _)) = ui.table.selected().and_then(|i| ui.rows.get(i)) {
                ui.filter = name.clone();
                set_tab(ui, 2);
            }
        }
        KeyCode::Char('x') | KeyCode::Delete => {
            if let Some((name, pids)) = ui.table.selected().and_then(|i| ui.rows.get(i)).cloned() {
                if !pids.is_empty() {
                    ui.confirm = Some((name, pids));
                }
            }
        }
        _ => {}
    }
    true
}

fn set_tab(ui: &mut Ui, t: usize) {
    if t != ui.tab {
        ui.tab = t;
        ui.table.select(Some(0));
        if t == 4 {
            ui.sort = Sort::Net;
        } else if ui.sort == Sort::Net {
            ui.sort = Sort::Cpu;
        }
    }
    ui.mon.wants.net.store(t == 4, Relaxed);
    ui.mon.wants.energy_fast.store(t == 3, Relaxed);
    if t == 6 {
        monitor::want_spots(&ui.mon);
    }
}

// ---------------------------------------------------------------- helpers

fn rate(b: u64) -> String {
    if b == 0 {
        "·".into()
    } else {
        format!("{}/s", size(b))
    }
}

fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / (1u64 << 30) as f64)
}

fn dur(secs: u64) -> String {
    let (d, h, m) = (secs / 86400, secs / 3600 % 24, secs / 60 % 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{secs}s")
    }
}

fn heat(p: f64) -> Color {
    if p >= 80.0 {
        Color::Red
    } else if p >= 50.0 {
        Color::Yellow
    } else {
        Color::Green
    }
}

fn bar(frac: f64, w: usize) -> String {
    let n = ((frac.clamp(0.0, 1.0) * w as f64).round() as usize).min(w);
    format!("{}{}", "█".repeat(n), "░".repeat(w - n))
}

fn panel(title: &str) -> Block<'_> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(Color::DarkGray))
        .title(Span::styled(format!(" {title} "), Style::new().fg(ACCENT).bold()))
}

fn dim(s: impl Into<String>) -> Span<'static> {
    Span::styled(s.into(), Style::new().fg(Color::DarkGray))
}

fn tail(q: &std::collections::VecDeque<u64>, w: u16) -> Vec<u64> {
    let n = (w as usize).min(q.len());
    q.iter().skip(q.len() - n).copied().collect()
}

fn spark(f: &mut Frame, area: Rect, data: &std::collections::VecDeque<u64>, max: Option<u64>, color: Color) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let d = tail(data, area.width);
    let mut s = Sparkline::default().data(d.iter().copied()).style(Style::new().fg(color));
    if let Some(m) = max {
        s = s.max(m);
    }
    f.render_widget(s, area);
}

fn sort_apps(apps: &mut [App], by: Sort) {
    apps.sort_by(|a, b| {
        let o = match by {
            Sort::Cpu => b.cpu.total_cmp(&a.cpu),
            Sort::Mem => b.mem.cmp(&a.mem),
            Sort::Energy => b.energy.total_cmp(&a.energy),
            Sort::Disk => (b.read + b.write).cmp(&(a.read + a.write)),
            Sort::Net => (b.net_in + b.net_out).cmp(&(a.net_in + a.net_out)),
            Sort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        };
        o.then_with(|| a.name.cmp(&b.name))
    });
}

fn sort_procs(p: &mut [Proc], by: Sort) {
    p.sort_by(|a, b| {
        let o = match by {
            Sort::Cpu => b.cpu.total_cmp(&a.cpu),
            Sort::Mem => b.mem.cmp(&a.mem),
            Sort::Energy => b.energy.total_cmp(&a.energy),
            Sort::Disk => (b.read + b.write).cmp(&(a.read + a.write)),
            Sort::Net => (b.net_in + b.net_out).cmp(&(a.net_in + a.net_out)),
            Sort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        };
        o.then_with(|| a.pid.cmp(&b.pid))
    });
}

fn matches(filter: &str, a: &str, b: &str) -> bool {
    filter.is_empty() || {
        let f = filter.to_lowercase();
        a.to_lowercase().contains(&f) || b.to_lowercase().contains(&f)
    }
}

// ---------------------------------------------------------------- frame

fn draw(f: &mut Frame, ui: &mut Ui) {
    let [head, tabs, body, foot] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(5), Constraint::Length(1)]).areas(f.area());

    let s = &ui.mon.snap;
    let mut h = vec![
        Span::styled(" diskclean live ", Style::new().fg(Color::Black).bg(ACCENT).bold()),
        Span::raw(format!("  {}  ", s.host)),
        dim(format!("{}  ·  {} cores  ·  up {}", s.cpu_brand, s.cores.len(), dur(s.uptime))),
    ];
    if ui.paused {
        h.push(Span::styled("  PAUSED", Style::new().fg(Color::Yellow).bold()));
    }
    f.render_widget(Line::from(h), head);
    f.render_widget(
        Tabs::new(TABS.iter().enumerate().map(|(i, t)| format!("{} {t}", i + 1)))
            .select(ui.tab)
            .style(Style::new().fg(Color::Gray))
            .highlight_style(Style::new().fg(ACCENT).bold().underlined())
            .divider(dim("│")),
        tabs,
    );

    let slow_arc = std::sync::Arc::clone(&ui.mon.slow);
    let slow = slow_arc.lock().unwrap();
    ui.rows.clear();
    match ui.tab {
        0 => overview(f, body, ui, &slow),
        1 => apps(f, body, ui),
        2 => procs(f, body, ui),
        3 => power(f, body, ui, &slow),
        4 => network(f, body, ui),
        5 => docker(f, body, ui, &slow),
        _ => disk(f, body, ui, &slow),
    }
    drop(slow);

    let keys = if ui.typing {
        format!(" filter: {}█   Enter keep · Esc clear", ui.filter)
    } else if let Some((m, t)) = ui.msg.as_ref().filter(|(_, t)| t.elapsed() < Duration::from_secs(4)) {
        let _ = t;
        format!(" {m}")
    } else {
        let mut k = String::from(" q quit  ←→/1-7 views  ↑↓ select  ? help");
        if (1..=4).contains(&ui.tab) {
            k.push_str(&format!("  c/m/e/d/n sort ({})  / filter  x quit app", ui.sort.label()));
        }
        if ui.tab == 1 {
            k.push_str("  Enter its processes");
        }
        if ui.tab == 6 {
            k.push_str("  r measure again");
        }
        if !ui.filter.is_empty() {
            k.push_str(&format!("  [filter: {}]", ui.filter));
        }
        k
    };
    f.render_widget(Line::from(dim(keys)), foot);

    if let Some((name, pids)) = &ui.confirm {
        popup(f, &format!("Quit {name}?"), &format!("Sends a normal quit signal to {} process(es). Unsaved work in that app may be lost.\n\ny = quit it    any other key = cancel", pids.len()));
    } else if ui.help {
        popup(f, "Keys", HELP_KEYS);
    }
}

const HELP_KEYS: &str = "\
1-7 / ←→ / Tab   switch view
↑↓ j k PgUp PgDn select a row
c m e d w n      sort by CPU, memory, energy, disk, network, name
/                filter by name (Enter keeps it, Esc clears)
Enter            (Apps) show that app's processes
x                quit the selected app or process (asks first)
r                (Disk) measure watched folders again
space / p        pause updates
q / Esc          exit

Energy is macOS's own \"energy impact\" (Activity Monitor scale).
CPU 100% means one full core.";

fn popup(f: &mut Frame, title: &str, text: &str) {
    let a = f.area();
    let w = 72.min(a.width.saturating_sub(4));
    let h = (text.lines().count() as u16 + 4).min(a.height.saturating_sub(2));
    let r = Rect { x: a.x + (a.width - w) / 2, y: a.y + (a.height - h) / 2, width: w, height: h };
    f.render_widget(Clear, r);
    f.render_widget(Paragraph::new(text.to_string()).wrap(Wrap { trim: false }).block(panel(title).border_style(Style::new().fg(ACCENT))), r);
}

// ---------------------------------------------------------------- views

fn overview(f: &mut Frame, area: Rect, ui: &mut Ui, slow: &Slow) {
    let s = &ui.mon.snap;
    let ins = monitor::insights(s, slow, &ui.mon.hist);
    let ins_h = (ins.len().clamp(1, 6) + 2) as u16;
    let core_rows = s.cores.len().div_ceil(2) as u16;
    let [ins_a, row1, row2, row3] = Layout::vertical([
        Constraint::Length(ins_h),
        Constraint::Length((core_rows + 5).max(9)),
        Constraint::Length(8),
        Constraint::Min(6),
    ])
    .areas(area);

    // What needs attention.
    let lines: Vec<Line> = if ins.is_empty() {
        vec![Line::from(Span::styled("All normal.", Style::new().fg(Color::Green)))]
    } else {
        ins.iter()
            .take(6)
            .map(|(l, t)| {
                let (mark, c) = match l {
                    Level::Bad => ("●", Color::Red),
                    Level::Warn => ("●", Color::Yellow),
                    Level::Info => ("○", Color::Blue),
                };
                Line::from(vec![Span::styled(format!("{mark} "), Style::new().fg(c)), Span::raw(t.clone())])
            })
            .collect()
    };
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }).block(panel("What needs attention")), ins_a);

    let [cpu_a, mem_a] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(row1);
    cpu_panel(f, cpu_a, ui);
    mem_panel(f, mem_a, ui, slow);

    let [bat_a, net_a, disk_a] = Layout::horizontal([Constraint::Ratio(1, 3); 3]).areas(row2);
    battery_panel(f, bat_a, ui, slow);
    net_panel(f, net_a, ui);
    disk_panel(f, disk_a, ui, slow);

    let [a, b, c] = Layout::horizontal([Constraint::Ratio(1, 3); 3]).areas(row3);
    let mut apps = s.apps.clone();
    let n = row3.height.saturating_sub(3) as usize;
    sort_apps(&mut apps, Sort::Cpu);
    top_list(f, a, "Top CPU", apps.iter().take(n).map(|x| (x.name.clone(), format!("{:.0}%", x.cpu), heat(x.cpu as f64 / 2.0))));
    sort_apps(&mut apps, Sort::Mem);
    top_list(f, b, "Top memory", apps.iter().take(n).map(|x| (x.name.clone(), gb(x.mem), heat(x.mem as f64 * 400.0 / s.mem_total.max(1) as f64))));
    sort_apps(&mut apps, Sort::Energy);
    top_list(
        f,
        c,
        "Top energy",
        apps.iter().take(n).filter(|x| x.energy > 0.0).map(|x| (x.name.clone(), format!("{:.1}", x.energy), heat(x.energy as f64))),
    );
}

fn top_list(f: &mut Frame, area: Rect, title: &str, items: impl Iterator<Item = (String, String, Color)>) {
    let rows: Vec<Row> = items
        .map(|(n, v, c)| Row::new(vec![Cell::from(n), Cell::from(Line::from(v).right_aligned()).style(Style::new().fg(c))]))
        .collect();
    f.render_widget(Table::new(rows, [Constraint::Min(10), Constraint::Length(9)]).block(panel(title)), area);
}

fn cpu_panel(f: &mut Frame, area: Rect, ui: &Ui) {
    let s = &ui.mon.snap;
    let block = panel("CPU");
    let inner = block.inner(area);
    f.render_widget(block, area);
    let rows = s.cores.len().div_ceil(2) as u16;
    let [top, cores, gr] = Layout::vertical([Constraint::Length(1), Constraint::Length(rows), Constraint::Min(1)]).areas(inner);
    f.render_widget(
        Line::from(vec![
            Span::styled(format!("{:>3.0}% ", s.cpu), Style::new().fg(heat(s.cpu as f64)).bold()),
            dim(format!("used   load {:.1} {:.1} {:.1}", s.load[0], s.load[1], s.load[2])),
        ]),
        top,
    );
    let bw = (inner.width as usize / 2).saturating_sub(10).max(4);
    let lines: Vec<Line> = (0..rows as usize)
        .map(|r| {
            let mut v = Vec::new();
            for c in [r, r + rows as usize] {
                if let Some(u) = s.cores.get(c) {
                    v.push(dim(format!("{c:>2} ")));
                    v.push(Span::styled(bar(*u as f64 / 100.0, bw), Style::new().fg(heat(*u as f64))));
                    v.push(Span::raw(format!("{u:>4.0}% ")));
                }
            }
            Line::from(v)
        })
        .collect();
    f.render_widget(Paragraph::new(lines), cores);
    spark(f, gr, &ui.mon.hist.cpu, Some(100), heat(s.cpu as f64));
}

fn mem_panel(f: &mut Frame, area: Rect, ui: &Ui, slow: &Slow) {
    let s = &ui.mon.snap;
    let block = panel("Memory");
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [top, segs, legend, gr] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Length(2), Constraint::Min(1)]).areas(inner);
    let (pt, pc) = match slow.pressure {
        4 => ("critical", Color::Red),
        2 => ("high", Color::Yellow),
        1 => ("normal", Color::Green),
        _ => ("?", Color::Gray),
    };
    let pct = s.mem_used as f64 * 100.0 / s.mem_total.max(1) as f64;
    f.render_widget(
        Line::from(vec![
            Span::styled(format!("{} of {} ", gb(s.mem_used), gb(s.mem_total)), Style::new().bold()),
            dim("  pressure "),
            Span::styled(pt, Style::new().fg(pc).bold()),
            dim(format!("   swap {}", gb(s.swap_used))),
        ]),
        top,
    );
    let w = segs.width as usize;
    if let Some(v) = &slow.vm {
        let total = s.mem_total.max(1) as f64;
        let parts = [(v.app, Color::Cyan), (v.wired, Color::Yellow), (v.compressed, Color::Magenta), (v.cached, Color::DarkGray)];
        let mut spans = Vec::new();
        let mut used = 0;
        for (b, c) in parts {
            let n = ((b as f64 / total * w as f64).round() as usize).min(w - used);
            used += n;
            spans.push(Span::styled("█".repeat(n), Style::new().fg(c)));
        }
        spans.push(dim("░".repeat(w - used)));
        f.render_widget(Line::from(spans), segs);
        let item = |c: Color, n: &str, b: u64| vec![Span::styled("■ ", Style::new().fg(c)), Span::raw(format!("{n} {}   ", gb(b)))];
        f.render_widget(
            Paragraph::new(vec![
                Line::from([item(Color::Cyan, "Apps", v.app), item(Color::Yellow, "Wired", v.wired)].concat()),
                Line::from([item(Color::Magenta, "Compressed", v.compressed), item(Color::DarkGray, "Cached", v.cached)].concat()),
            ]),
            legend,
        );
    } else {
        f.render_widget(Span::styled(bar(pct / 100.0, w), Style::new().fg(heat(pct))), segs);
    }
    spark(f, gr, &ui.mon.hist.mem, Some(100), heat(pct));
}

fn battery_panel(f: &mut Frame, area: Rect, ui: &Ui, slow: &Slow) {
    let block = panel("Battery");
    let inner = block.inner(area);
    f.render_widget(block, area);
    let Some(b) = &slow.battery else {
        f.render_widget(Paragraph::new(dim("No battery data yet.")), inner);
        return;
    };
    let [txt, gr] = Layout::vertical([Constraint::Length(4), Constraint::Min(1)]).areas(inner);
    let pc = if b.percent < 20 { Color::Red } else if b.percent < 40 { Color::Yellow } else { Color::Green };
    let state = if b.charging {
        format!("charging +{:.0} W", b.watts.max(0.0))
    } else if b.on_ac && b.watts < -0.5 {
        format!("plugged in, DRAINING {:.0} W", -b.watts)
    } else if b.on_ac {
        "plugged in, not charging".into()
    } else {
        format!("on battery, {:.1} W", -b.watts)
    };
    let left = b.to_empty.map(|m| format!("  {} left", dur(m as u64 * 60))).or(b.to_full.map(|m| format!("  full in {}", dur(m as u64 * 60)))).unwrap_or_default();
    let bw = (txt.width as usize).saturating_sub(6).min(20);
    let lines = vec![
        Line::from(vec![Span::styled(format!("{:>3}% ", b.percent), Style::new().fg(pc).bold()), Span::styled(bar(b.percent as f64 / 100.0, bw), Style::new().fg(pc))]),
        Line::from(vec![
            Span::styled(state, Style::new().fg(if b.on_ac && b.watts < -0.5 { Color::Red } else { Color::Gray })),
            Span::raw(left),
        ]),
        Line::from(dim(format!(
            "health {}  ·  {} cycles",
            b.health.map(|h| format!("{h}%")).unwrap_or("?".into()),
            b.cycles
        ))),
        Line::from(dim(b.adapter_w.map(|w| format!("charger {w} W")).unwrap_or_default())),
    ];
    f.render_widget(Paragraph::new(lines), txt);
    spark(f, gr, &ui.mon.hist.drain, None, Color::Yellow);
}

fn net_panel(f: &mut Frame, area: Rect, ui: &Ui) {
    let s = &ui.mon.snap;
    let block = panel("Network");
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [t1, g1, t2, g2] = Layout::vertical([Constraint::Length(1), Constraint::Ratio(1, 2), Constraint::Length(1), Constraint::Ratio(1, 2)]).areas(inner);
    f.render_widget(Line::from(vec![Span::styled("↓ in  ", Style::new().fg(Color::Green)), Span::raw(rate(s.net_in))]), t1);
    spark(f, g1, &ui.mon.hist.net_in, None, Color::Green);
    f.render_widget(Line::from(vec![Span::styled("↑ out ", Style::new().fg(Color::Magenta)), Span::raw(rate(s.net_out))]), t2);
    spark(f, g2, &ui.mon.hist.net_out, None, Color::Magenta);
}

fn disk_panel(f: &mut Frame, area: Rect, ui: &Ui, slow: &Slow) {
    let s = &ui.mon.snap;
    let block = panel("Disk");
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [t, b, io, gr] = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    if let Some(d) = &slow.disk {
        let pct = d.used as f64 * 100.0 / d.total.max(1) as f64;
        let c = if d.avail < 30 << 30 { Color::Red } else if d.avail < 60 << 30 { Color::Yellow } else { Color::Green };
        f.render_widget(Line::from(vec![Span::styled(format!("{} free ", gb(d.avail)), Style::new().fg(c).bold()), dim(format!("of {}  ({pct:.0}% full)", gb(d.total)))]), t);
        f.render_widget(Span::styled(bar(pct / 100.0, b.width as usize), Style::new().fg(c)), b);
    } else {
        f.render_widget(dim("reading…"), t);
    }
    f.render_widget(Line::from(vec![dim("read "), Span::raw(rate(s.read)), dim("   write "), Span::raw(rate(s.write))]), io);
    spark(f, gr, &ui.mon.hist.write, None, Color::Blue);
}

fn apps(f: &mut Frame, area: Rect, ui: &mut Ui) {
    let s = &ui.mon.snap;
    let mut list: Vec<App> = s.apps.iter().filter(|a| matches(&ui.filter, &a.name, "")).cloned().collect();
    sort_apps(&mut list, ui.sort);
    let total_mem = s.mem_total.max(1) as f64;
    let rows: Vec<Row> = list
        .iter()
        .map(|a| {
            Row::new(vec![
                Cell::from(a.name.clone()),
                Cell::from(Line::from(a.procs.to_string()).right_aligned()),
                Cell::from(Line::from(format!("{:.1}", a.cpu)).right_aligned()).style(Style::new().fg(heat(a.cpu as f64 / 2.0))),
                Cell::from(Line::from(size(a.mem)).right_aligned()).style(Style::new().fg(heat(a.mem as f64 * 400.0 / total_mem))),
                Cell::from(Line::from(if a.energy > 0.0 { format!("{:.1}", a.energy) } else { "·".into() }).right_aligned()),
                Cell::from(Line::from(rate(a.read)).right_aligned()),
                Cell::from(Line::from(rate(a.write)).right_aligned()),
            ])
        })
        .collect();
    ui.rows = list.iter().map(|a| (a.name.clone(), monitor::roots(&s.procs, a))).collect();
    let header = ["App", "Procs", "CPU %", "Memory", "Energy", "Read", "Write"];
    let widths = [Constraint::Min(24), Constraint::Length(6), Constraint::Length(8), Constraint::Length(10), Constraint::Length(8), Constraint::Length(11), Constraint::Length(11)];
    let title = format!("Apps ({}) · sorted by {}", list.len(), ui.sort.label());
    table(f, area, &title, &header, rows, &widths, &mut ui.table);
}

fn procs(f: &mut Frame, area: Rect, ui: &mut Ui) {
    let s = &ui.mon.snap;
    let mut list: Vec<Proc> = s.procs.iter().filter(|p| matches(&ui.filter, &p.name, &p.app)).cloned().collect();
    sort_procs(&mut list, ui.sort);
    let rows: Vec<Row> = list
        .iter()
        .map(|p| {
            Row::new(vec![
                Cell::from(Line::from(p.pid.to_string()).right_aligned()).style(Style::new().fg(Color::DarkGray)),
                Cell::from(p.name.clone()),
                Cell::from(p.app.clone()).style(Style::new().fg(Color::DarkGray)),
                Cell::from(Line::from(format!("{:.1}", p.cpu)).right_aligned()).style(Style::new().fg(heat(p.cpu as f64 / 2.0))),
                Cell::from(Line::from(size(p.mem)).right_aligned()),
                Cell::from(Line::from(if p.energy > 0.0 { format!("{:.1}", p.energy) } else { "·".into() }).right_aligned()),
                Cell::from(Line::from(rate(p.read)).right_aligned()),
                Cell::from(Line::from(rate(p.write)).right_aligned()),
                Cell::from(Line::from(if p.runtime > s.uptime { "·".into() } else { dur(p.runtime) }).right_aligned()).style(Style::new().fg(Color::DarkGray)),
            ])
        })
        .collect();
    ui.rows = list.iter().map(|p| (format!("{} ({})", p.name, p.pid), vec![p.pid])).collect();
    let header = ["PID", "Process", "App", "CPU %", "Memory", "Energy", "Read", "Write", "Running"];
    let widths = [
        Constraint::Length(7),
        Constraint::Min(18),
        Constraint::Length(22),
        Constraint::Length(7),
        Constraint::Length(10),
        Constraint::Length(7),
        Constraint::Length(11),
        Constraint::Length(11),
        Constraint::Length(8),
    ];
    let title = format!("Processes ({}) · sorted by {}", list.len(), ui.sort.label());
    table(f, area, &title, &header, rows, &widths, &mut ui.table);
}

fn table(f: &mut Frame, area: Rect, title: &str, header: &[&str], rows: Vec<Row>, widths: &[Constraint], state: &mut TableState) {
    let n = rows.len();
    match state.selected() {
        Some(i) if i >= n => state.select(Some(n.saturating_sub(1))),
        None if n > 0 => state.select(Some(0)),
        _ => {}
    }
    let head = Row::new(header.iter().enumerate().map(|(i, h)| {
        let l = Line::from(*h);
        Cell::from(if i == 0 || i == 1 || (header.len() == 9 && i == 2) { l } else { l.right_aligned() })
    }))
    .style(Style::new().fg(ACCENT).bold());
    let t = Table::new(rows, widths.to_vec())
        .header(head)
        .block(panel(title))
        .row_highlight_style(Style::new().bg(Color::Rgb(40, 50, 70)).bold())
        .highlight_symbol("▶ ");
    f.render_stateful_widget(t, area, state);
}

fn power(f: &mut Frame, area: Rect, ui: &mut Ui, slow: &Slow) {
    let [left, right] = Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(area);
    let [bat_a, settings_a] = Layout::vertical([Constraint::Length(12), Constraint::Min(4)]).areas(left);

    let mut l: Vec<Line> = Vec::new();
    match &slow.battery {
        Some(b) => {
            let kv = |k: &str, v: String| Line::from(vec![dim(format!("{k:<16}")), Span::raw(v)]);
            l.push(kv("Charge", format!("{}%", b.percent)));
            l.push(kv(
                "State",
                if b.charging {
                    "charging".into()
                } else if b.full {
                    "full".into()
                } else if b.on_ac {
                    "plugged in, not charging".into()
                } else {
                    "on battery".into()
                },
            ));
            l.push(kv("Power flow", format!("{:+.1} W {}", b.watts, if b.watts < 0.0 { "(out of battery)" } else { "(into battery)" })));
            if let Some(m) = b.to_empty {
                l.push(kv("Time left", dur(m as u64 * 60)));
            }
            if let Some(m) = b.to_full {
                l.push(kv("Full in", dur(m as u64 * 60)));
            }
            l.push(kv("Health", b.health.map(|h| format!("{h}% of new capacity")).unwrap_or("?".into())));
            l.push(kv("Cycles", b.cycles.to_string()));
            if b.on_ac {
                l.push(kv("Charger", if b.adapter.is_empty() { b.adapter_w.map(|w| format!("{w} W")).unwrap_or_default() } else { b.adapter.clone() }));
            }
        }
        None => l.push(Line::from(dim("No battery data."))),
    }
    let [txt, gr] = Layout::vertical([Constraint::Length(9), Constraint::Min(1)]).areas(panel("Battery").inner(bat_a));
    f.render_widget(panel("Battery · power graph (W)"), bat_a);
    f.render_widget(Paragraph::new(l), txt);
    spark(f, gr, &ui.mon.hist.drain, None, Color::Yellow);

    let mut l: Vec<Line> = Vec::new();
    let p = &slow.power;
    l.push(Line::from(vec![
        dim("Low Power Mode on battery  "),
        match p.low_power_battery {
            Some(true) => Span::styled("on", Style::new().fg(Color::Green)),
            Some(false) => Span::styled("off", Style::new().fg(Color::Yellow)),
            None => dim("?"),
        },
    ]));
    l.push(Line::from(vec![
        dim("Screen off on battery after "),
        match p.display_sleep_battery {
            Some(0) => Span::styled("never", Style::new().fg(Color::Red)),
            Some(m) => Span::styled(format!("{m} min"), Style::new().fg(if m > 15 { Color::Yellow } else { Color::Green })),
            None => dim("?"),
        },
    ]));
    l.push(Line::from(vec![
        dim("Thermal warnings  "),
        if p.thermal.is_empty() { Span::styled("none", Style::new().fg(Color::Green)) } else { Span::styled(p.thermal.join("; "), Style::new().fg(Color::Red)) },
    ]));
    l.push(Line::default());
    l.push(Line::from(Span::styled("Keeping the Mac awake", Style::new().fg(ACCENT).bold())));
    if slow.blockers.is_empty() {
        l.push(Line::from(dim("nothing")));
    }
    for b in &slow.blockers {
        l.push(Line::from(vec![Span::raw(format!("{} ", b.process)), dim(format!("{}: {}", b.kind, b.reason))]));
    }
    f.render_widget(Paragraph::new(l).wrap(Wrap { trim: true }).block(panel("Power settings")), settings_a);

    let mut list: Vec<App> = ui.mon.snap.apps.iter().filter(|a| a.energy > 0.0 && matches(&ui.filter, &a.name, "")).cloned().collect();
    sort_apps(&mut list, Sort::Energy);
    let total: f32 = list.iter().map(|a| a.energy).sum::<f32>().max(0.1);
    let bw = 14;
    let rows: Vec<Row> = list
        .iter()
        .map(|a| {
            Row::new(vec![
                Cell::from(a.name.clone()),
                Cell::from(Line::from(format!("{:.1}", a.energy)).right_aligned()).style(Style::new().fg(heat(a.energy as f64))),
                Cell::from(Span::styled(bar((a.energy / total) as f64, bw), Style::new().fg(Color::Yellow))),
                Cell::from(Line::from(format!("{:.0}%", a.cpu)).right_aligned()),
            ])
        })
        .collect();
    ui.rows = list.iter().map(|a| (a.name.clone(), monitor::roots(&ui.mon.snap.procs, a))).collect();
    table(f, right, "Battery use by app (energy impact, updates every 10 s)", &["App", "Energy", "Share", "CPU"], rows, &[Constraint::Min(20), Constraint::Length(7), Constraint::Length(bw as u16 + 1), Constraint::Length(6)], &mut ui.table);
}

fn network(f: &mut Frame, area: Rect, ui: &mut Ui) {
    let [top, rest] = Layout::vertical([Constraint::Length(7), Constraint::Min(4)]).areas(area);
    let [a, b] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(top);
    let s = &ui.mon.snap;
    for (area, title, q, v, c) in [(a, "Download", &ui.mon.hist.net_in, s.net_in, Color::Green), (b, "Upload", &ui.mon.hist.net_out, s.net_out, Color::Magenta)] {
        let peak = q.iter().max().copied().unwrap_or(0);
        let block = panel(title);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [t, g] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
        f.render_widget(Line::from(vec![Span::styled(rate(v), Style::new().fg(c).bold()), dim(format!("   peak {}", rate(peak)))]), t);
        spark(f, g, q, None, c);
    }
    let mut list: Vec<App> = s.apps.iter().filter(|a| matches(&ui.filter, &a.name, "")).cloned().collect();
    sort_apps(&mut list, if ui.sort == Sort::Name { Sort::Name } else { Sort::Net });
    let rows: Vec<Row> = list
        .iter()
        .filter(|a| a.net_in + a.net_out > 0 || ui.sort == Sort::Name)
        .map(|a| {
            Row::new(vec![
                Cell::from(a.name.clone()),
                Cell::from(Line::from(rate(a.net_in)).right_aligned()).style(Style::new().fg(Color::Green)),
                Cell::from(Line::from(rate(a.net_out)).right_aligned()).style(Style::new().fg(Color::Magenta)),
                Cell::from(Line::from(format!("{:.0}%", a.cpu)).right_aligned()),
            ])
        })
        .collect();
    let title = if rows.is_empty() { "Network by app (measuring, updates every 5 s)".to_string() } else { "Network by app (updates every 5 s)".to_string() };
    ui.rows = list.iter().filter(|a| a.net_in + a.net_out > 0 || ui.sort == Sort::Name).map(|a| (a.name.clone(), monitor::roots(&s.procs, a))).collect();
    table(f, rest, &title, &["App", "Download", "Upload", "CPU"], rows, &[Constraint::Min(20), Constraint::Length(12), Constraint::Length(12), Constraint::Length(6)], &mut ui.table);
}

fn docker(f: &mut Frame, area: Rect, ui: &mut Ui, slow: &Slow) {
    let Some(d) = slow.docker.as_ref() else {
        f.render_widget(Paragraph::new(dim("Checking Docker…")).block(panel("Docker")), area);
        return;
    };
    if !d.running {
        f.render_widget(Paragraph::new("Docker is not running.").block(panel("Docker")), area);
        return;
    }
    let [top, mid, bot] = Layout::vertical([Constraint::Length(5), Constraint::Min(5), Constraint::Length(8)]).areas(area);
    let vm = ui.mon.snap.apps.iter().find(|a| a.name.starts_with("Virtual machines"));
    let lines = vec![
        Line::from(vec![
            dim("VM limits   "),
            Span::raw(format!("{} CPUs, {}", d.vm_cpus.map_or("?".into(), |c| c.to_string()), d.vm_mem.map_or("?".into(), gb))),
            dim("   (Docker Desktop > Settings > Resources)"),
        ]),
        Line::from(vec![
            dim("VM on the Mac now   "),
            Span::styled(vm.map_or("?".into(), |v| format!("{:.0}% CPU ({:.1} cores)", v.cpu, v.cpu / 100.0)), Style::new().fg(heat(vm.map_or(0.0, |v| v.cpu as f64 / 4.0)))),
            Span::raw(vm.map_or(String::new(), |v| format!(",  {} memory", gb(v.mem)))),
        ]),
        Line::from(dim("Includes every virtual machine (Docker and Claude's Cowork VM).")),
    ];
    f.render_widget(Paragraph::new(lines).block(panel("Docker VM")), top);

    let rows: Vec<Row> = d
        .containers
        .iter()
        .map(|c| {
            Row::new(vec![
                Cell::from(c.name.clone()),
                Cell::from(Line::from(format!("{:.1}%", c.cpu)).right_aligned()).style(Style::new().fg(heat(c.cpu as f64 / 4.0))),
                Cell::from(Line::from(c.mem.clone()).right_aligned()),
                Cell::from(Line::from(c.net.clone()).right_aligned()),
                Cell::from(Line::from(c.block.clone()).right_aligned()),
            ])
        })
        .collect();
    ui.rows = Vec::new();
    let title = format!("Running containers ({})", d.containers.len());
    table(
        f,
        mid,
        &title,
        &["Container", "CPU", "Memory", "Net in / out", "Disk read / write"],
        rows,
        &[Constraint::Min(20), Constraint::Length(9), Constraint::Length(22), Constraint::Length(20), Constraint::Length(20)],
        &mut ui.table,
    );

    let rows: Vec<Row> = d
        .df
        .iter()
        .map(|r| {
            Row::new(vec![
                Cell::from(r.kind.clone()),
                Cell::from(Line::from(size(r.size)).right_aligned()),
                Cell::from(Line::from(format!("{} total, {} in use", r.count, r.active)).right_aligned()).style(Style::new().fg(Color::DarkGray)),
                Cell::from(Line::from(if r.reclaimable > 0 { size(r.reclaimable) } else { "·".into() }).right_aligned()).style(Style::new().fg(Color::Yellow)),
            ])
        })
        .collect();
    f.render_widget(
        Table::new(rows, [Constraint::Min(14), Constraint::Length(10), Constraint::Length(24), Constraint::Length(12)])
            .header(Row::new(["Disk use", "Size", "", "Can free"]).style(Style::new().fg(ACCENT).bold()))
            .block(panel("Docker disk use · free it with `diskclean clean --only docker-cache`")),
        bot,
    );
}

fn disk(f: &mut Frame, area: Rect, ui: &mut Ui, slow: &Slow) {
    let [top, mid, bot] = Layout::vertical([Constraint::Length(6), Constraint::Min(6), Constraint::Length(9)]).areas(area);
    let [a, b] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(top);
    disk_panel(f, a, ui, slow);
    let s = &ui.mon.snap;
    let block = panel("Disk activity");
    let inner = block.inner(b);
    f.render_widget(block, b);
    let [t, g] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    f.render_widget(Line::from(vec![dim("read "), Span::styled(rate(s.read), Style::new().fg(Color::Green)), dim("   write "), Span::styled(rate(s.write), Style::new().fg(Color::Blue))]), t);
    spark(f, g, &ui.mon.hist.read, None, Color::Green);

    let now = sys::now();
    let rows: Vec<Row> = slow
        .spots
        .iter()
        .map(|sp| {
            let (chg, c) = match sp.before {
                Some(b) if sp.bytes > b + (100 << 20) => (format!("+{}", size(sp.bytes - b)), Color::Red),
                Some(b) if b > sp.bytes + (100 << 20) => (format!("-{}", size(b - sp.bytes)), Color::Green),
                Some(_) => ("·".into(), Color::DarkGray),
                None => ("".into(), Color::DarkGray),
            };
            Row::new(vec![
                Cell::from(sp.label.clone()),
                Cell::from(Line::from(size(sp.bytes)).right_aligned()).style(Style::new().bold()),
                Cell::from(Line::from(chg).right_aligned()).style(Style::new().fg(c)),
                Cell::from(Line::from(if sp.newest > 0 { crate::fmt::age(now - sp.newest) } else { "".into() }).right_aligned()).style(Style::new().fg(Color::DarkGray)),
                Cell::from(sp.hint.clone()).style(Style::new().fg(Color::DarkGray)),
            ])
        })
        .collect();
    let when = if slow.spots_scanning {
        "measuring…".to_string()
    } else {
        slow.spots_at.map(|t| format!("measured {}", crate::fmt::ago(now - t))).unwrap_or("measuring, 1 to 3 min…".into())
    };
    let since = slow.last_report.map(|t| format!(" · change since report {}", crate::fmt::ago(now - t))).unwrap_or_default();
    ui.rows = Vec::new();
    table(
        f,
        mid,
        &format!("Watched places ({when}{since})"),
        &["Place", "Size", "Change", "Last write", "How to free"],
        rows,
        &[Constraint::Min(24), Constraint::Length(10), Constraint::Length(10), Constraint::Length(11), Constraint::Min(20)],
        &mut ui.table,
    );

    let mut writers: Vec<App> = s.apps.iter().filter(|a| a.read + a.write > 0).cloned().collect();
    sort_apps(&mut writers, Sort::Disk);
    let rows: Vec<Row> = writers
        .iter()
        .take(6)
        .map(|a| {
            Row::new(vec![
                Cell::from(a.name.clone()),
                Cell::from(Line::from(rate(a.read)).right_aligned()).style(Style::new().fg(Color::Green)),
                Cell::from(Line::from(rate(a.write)).right_aligned()).style(Style::new().fg(Color::Blue)),
            ])
        })
        .collect();
    f.render_widget(
        Table::new(rows, [Constraint::Min(20), Constraint::Length(12), Constraint::Length(12)])
            .header(Row::new(vec![Cell::from("App"), Cell::from(Line::from("Read").right_aligned()), Cell::from(Line::from("Write").right_aligned())]).style(Style::new().fg(ACCENT).bold()))
            .block(panel("Busiest disk users now")),
        bot,
    );
    let _ = HISTORY;
}
