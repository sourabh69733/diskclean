//! `diskclean bar`: a menu bar item with CPU and free disk, and a menu with live stats.
//! No window and no Dock icon. Collects every 5 s on a low-cost schedule.

use crate::fmt::gb;
use crate::{monitor, record, sys};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use sysinfo::System;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
use winit::window::WindowId;

const LABEL: &str = "local.diskclean.bar";
const TOP: usize = 5;
const WHY: &str = "Why is it hot?…";

#[derive(Clone, Debug, Default)]
struct Stats {
    cpu: f32,
    cores: usize,
    mem_used: u64,
    mem_total: u64,
    pressure: i32,
    battery: Option<monitor::Battery>,
    disk_free: u64,
    /// Who makes the heat: name and watts.
    top: Vec<(String, f32)>,
    trouble: Option<String>,
}

enum Ev {
    Stats(Box<Stats>),
    Menu(MenuEvent),
    /// The global ⌃⌥D was pressed.
    Hotkey,
}

fn plist_file() -> PathBuf {
    sys::home().join(format!("Library/LaunchAgents/{LABEL}.plist"))
}

fn view_file() -> PathBuf {
    record::data_dir().join("open-view")
}

/// The page a click in the menu asked for just now.
pub fn wanted_view() -> Option<usize> {
    let p = view_file();
    let age = fs::metadata(&p).ok()?.modified().ok()?.elapsed().unwrap_or_default();
    let v = fs::read_to_string(&p).ok()?.trim().parse().ok();
    let _ = fs::remove_file(&p);
    v.filter(|_| age < Duration::from_secs(20))
}

/// Collects forever, sending a fresh `Stats` every 5 s.
fn collect(proxy: EventLoopProxy<Ev>) {
    let Ok(mut sys) = System::new() else { return };
    let mut st = Stats { cores: std::thread::available_parallelism().map_or(8, |n| n.get()), ..Stats::default() };
    sys.refresh_memory();
    st.mem_total = sys.total_memory();
    let mut ticks = record::cpu_ticks();
    let mut n: u64 = 0;
    loop {
        // CPU from kernel ticks: nearly free.
        let now = record::cpu_ticks();
        if let (Some((b0, a0)), Some((b1, a1))) = (ticks, now) {
            if a1 > a0 {
                st.cpu = (b1 - b0) as f32 * 100.0 / (a1 - a0) as f32;
            }
        }
        ticks = now;
        if n % 2 == 0 {
            if let Some(v) = monitor::vm_stat() {
                st.mem_used = v.app + v.wired + v.compressed;
            }
            st.pressure = monitor::pressure();
            if let Some(r) = crate::trace::ask() {
                st.top = r.now.iter().filter(|n| n.watts >= 0.05).take(TOP).map(|n| (n.cause.text(), n.watts)).collect();
                st.trouble = r.findings.first().map(|f| f.text.clone());
            }
        }
        if n % 3 == 0 {
            st.battery = monitor::battery();
        }
        if n % 12 == 0 {
            st.disk_free = sys::disk().map_or(0, |d| d.avail);
        }
        if proxy.send_event(Ev::Stats(Box::new(st.clone()))).is_err() {
            return;
        }
        n += 1;
        std::thread::sleep(Duration::from_secs(5));
    }
}

struct Bar {
    proxy: EventLoopProxy<Ev>,
    tray: Option<TrayIcon>,
    cpu: MenuItem,
    mem: MenuItem,
    bat: MenuItem,
    disk: MenuItem,
    top: Vec<MenuItem>,
    why: MenuItem,
    open: MenuItem,
    history: MenuItem,
    ask: MenuItem,
    record: CheckMenuItem,
    alerts: CheckMenuItem,
    login: CheckMenuItem,
    quit: MenuItem,
    started: Instant,
}

impl Bar {
    fn new(proxy: EventLoopProxy<Ev>) -> Bar {
        let info = |t: &str| MenuItem::new(t, false, None);
        Bar {
            proxy,
            tray: None,
            cpu: info("CPU …"),
            mem: info("Memory …"),
            bat: info("Battery …"),
            disk: info("Disk …"),
            top: (0..TOP).map(|_| info(" ")).collect(),
            why: MenuItem::new(WHY, true, None),
            open: MenuItem::new(
                "Open diskclean",
                true,
                Some(tray_icon::menu::accelerator::Accelerator::new(
                    tray_icon::menu::accelerator::Modifiers::CONTROL | tray_icon::menu::accelerator::Modifiers::ALT,
                    tray_icon::menu::accelerator::Code::KeyD,
                )),
            ),
            history: MenuItem::new("What happened today…", true, None),
            ask: MenuItem::new("Ask AI…", true, None),
            record: CheckMenuItem::new("Record history every minute", true, record::installed(), None),
            alerts: CheckMenuItem::new("Alerts", true, !record::alerts_off_file().exists(), None),
            login: CheckMenuItem::new("Show this at login", true, plist_file().exists(), None),
            quit: MenuItem::new("Quit menu bar item", true, None),
            started: Instant::now(),
        }
    }

    fn build(&mut self) {
        let menu = Menu::new();
        let sep = PredefinedMenuItem::separator;
        let busiest = MenuItem::new("Who makes the heat", false, None);
        let _ = menu.append(&self.cpu);
        let _ = menu.append(&self.mem);
        let _ = menu.append(&self.bat);
        let _ = menu.append(&self.disk);
        let _ = menu.append(&sep());
        let _ = menu.append(&busiest);
        for t in &self.top {
            let _ = menu.append(t);
        }
        let _ = menu.append(&sep());
        let _ = menu.append(&self.why);
        let _ = menu.append(&self.open);
        let _ = menu.append(&self.history);
        let _ = menu.append(&self.ask);
        let _ = menu.append(&sep());
        let _ = menu.append(&self.record);
        let _ = menu.append(&self.alerts);
        let _ = menu.append(&self.login);
        let _ = menu.append(&sep());
        let _ = menu.append(&self.quit);
        self.tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_title("diskclean")
            .with_tooltip("diskclean")
            .build()
            .map_err(|e| eprintln!("diskclean bar: {e}"))
            .ok();
    }

    fn show(&self, s: &Stats) {
        let pressure = match s.pressure {
            4 => "critical",
            2 => "high",
            _ => "normal",
        };
        let mem_pct = if s.mem_total > 0 { s.mem_used as f64 * 100.0 / s.mem_total as f64 } else { 0.0 };
        self.cpu.set_text(format!("CPU {:.0}%  ({:.1} of {} cores busy)", s.cpu, s.cpu / 100.0 * s.cores as f32, s.cores));
        self.mem.set_text(format!("Memory {mem_pct:.0}% used  ·  pressure {pressure}"));
        self.bat.set_text(match &s.battery {
            Some(b) if b.on_ac => format!("Battery {}%  ·  plugged in  ·  {:+.1} W", b.percent, b.watts),
            Some(b) => format!(
                "Battery {}%  ·  {:.1} W drain{}",
                b.percent,
                -b.watts,
                b.to_empty.map(|m| format!("  ·  {}h {:02}m left", m / 60, m % 60)).unwrap_or_default()
            ),
            None => "Battery: not found".to_string(),
        });
        if s.disk_free > 0 {
            self.disk.set_text(format!("Disk {} free", gb(s.disk_free)));
        }
        for (i, item) in self.top.iter().enumerate() {
            item.set_text(match s.top.get(i) {
                Some((a, w)) => format!("    {}  ·  {w:.1} W", crate::fmt::clip(a, 60)),
                None if i == 0 && self.started.elapsed() > Duration::from_secs(12) => "    nothing busy".to_string(),
                None => " ".to_string(),
            });
        }
        self.why.set_text(s.trouble.as_ref().map_or(WHY.to_string(), |t| format!("⚠ {}…", crate::fmt::clip(t, 60))));
        let warn = s.pressure >= 4 || (s.disk_free > 0 && s.disk_free < 30 << 30) || s.battery.as_ref().is_some_and(|b| b.on_ac && b.watts < -1.0);
        let free = if s.disk_free > 0 { format!(" · {:.0}G", s.disk_free as f64 / (1u64 << 30) as f64) } else { String::new() };
        let title = format!("{}{:.0}%{free}", if warn { "⚠ " } else { "" }, s.cpu);
        if let Some(t) = &self.tray {
            t.set_title(Some(&title));
        }
        // Debug hook: print what the menu shows.
        if std::env::var_os("DISKCLEAN_BAR_LOG").is_some() {
            println!("[{title}]");
            for i in [&self.cpu, &self.mem, &self.bat, &self.disk].into_iter().chain(&self.top).chain([&self.why]) {
                println!("  {}", i.text());
            }
        }
    }

    /// Opens diskclean.app (or focuses it when already open), else runs `diskclean app`.
    fn open_app(view: Option<&str>) {
        // An open app does not see the environment below.
        if let Some(v) = view {
            let _ = fs::write(view_file(), v);
        }
        let bundle = sys::app_bundle();
        let mut c = if bundle.exists() {
            let mut c = std::process::Command::new("open");
            if let Some(v) = view {
                c.args(["--env", &format!("DISKCLEAN_VIEW={v}")]);
            }
            c.arg(bundle);
            c
        } else {
            let mut c = std::process::Command::new(std::env::current_exe().unwrap_or_else(|_| "diskclean".into()));
            c.arg("app");
            if let Some(v) = view {
                c.env("DISKCLEAN_VIEW", v);
            }
            c
        };
        let _ = c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).spawn();
    }

    fn click(&mut self, el: &ActiveEventLoop, e: MenuEvent) {
        let quiet = |args: &[&str]| {
            let exe = std::env::current_exe().unwrap_or_else(|_| "diskclean".into());
            let _ = std::process::Command::new(exe).args(args).stdout(std::process::Stdio::null()).status();
        };
        if e.id == *self.quit.id() {
            el.exit();
        } else if e.id == *self.open.id() {
            Bar::open_app(None);
        } else if e.id == *self.why.id() {
            Bar::open_app(Some("12"));
        } else if e.id == *self.ask.id() {
            Bar::open_app(Some("9"));
        } else if e.id == *self.history.id() {
            Bar::open_app(Some("2"));
        } else if e.id == *self.record.id() {
            quiet(&["record", if record::installed() { "--uninstall" } else { "--install" }]);
            self.record.set_checked(record::installed());
        } else if e.id == *self.alerts.id() {
            let on = record::alerts_off_file().exists();
            quiet(&["alerts", if on { "on" } else { "off" }]);
            self.alerts.set_checked(!record::alerts_off_file().exists());
        } else if e.id == *self.login.id() {
            // Writing the plist is enough: launchd loads it at the next login.
            // Not unloading here, since that would also stop this copy.
            let _ = if plist_file().exists() { fs::remove_file(plist_file()).map_err(|e| e.to_string()) } else { write_plist() };
            self.login.set_checked(plist_file().exists());
        }
    }
}

impl ApplicationHandler<Ev> for Bar {
    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        if cause == StartCause::Init && self.tray.is_none() {
            self.build();
            crate::trace::keep(Duration::ZERO);
            let p = self.proxy.clone();
            std::thread::spawn(move || {
                set_background();
                collect(p)
            });
        }
    }

    fn resumed(&mut self, _el: &ActiveEventLoop) {}

    fn window_event(&mut self, _el: &ActiveEventLoop, _id: WindowId, _e: WindowEvent) {}

    fn user_event(&mut self, el: &ActiveEventLoop, ev: Ev) {
        match ev {
            Ev::Stats(s) => self.show(&s),
            Ev::Menu(e) => self.click(el, e),
            Ev::Hotkey => Bar::open_app(None),
        }
    }
}

/// Low CPU and I/O priority for the collector thread.
fn set_background() {
    extern "C" {
        fn setpriority(which: i32, who: u32, prio: i32) -> i32;
    }
    // PRIO_DARWIN_THREAD, current thread, PRIO_DARWIN_BG
    unsafe {
        setpriority(3, 0, 0x1000);
    }
}


fn write_plist() -> Result<(), String> {
    // The helper app, never the main app's binary (see sys::bar_bundle).
    let helper = sys::bar_exe();
    let exe = if helper.exists() { helper } else { std::env::current_exe().map_err(|e| e.to_string())? };
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key><array><string>{}</string><string>bar</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>LimitLoadToSessionType</key><string>Aqua</string>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#,
        exe.display()
    );
    let path = plist_file();
    if let Some(d) = path.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    fs::write(&path, plist).map_err(|e| e.to_string())
}

/// Called when the desktop app opens: shows the menu bar item if it is not
/// there yet. It runs on its own, so it stays after the app closes, until
/// Quit in its menu.
pub fn ensure_running() {
    std::thread::spawn(|| {
        let helper = sys::bar_exe();
        if !helper.exists() || sys::run("pgrep", &["-f", &format!("{} bar", helper.display())], Duration::from_secs(5)).is_some() {
            return;
        }
        // -g: do not take focus from the app's window.
        let _ = std::process::Command::new("open").arg("-g").arg(sys::bar_bundle()).args(["--args", "bar"]).status();
    });
}

pub fn run(raw: &[String]) -> Result<(), String> {
    let domain = format!("gui/{}", sys::uid());
    match raw.first().map(String::as_str) {
        Some("--install") => {
            write_plist()?;
            let _ = sys::run("launchctl", &["bootout", &format!("{domain}/{LABEL}")], Duration::from_secs(10));
            sys::run("launchctl", &["bootstrap", &domain, &plist_file().display().to_string()], Duration::from_secs(10))
                .ok_or("launchctl could not load the menu bar item")?;
            println!("Menu bar item is on, and starts at login. Turn it off with `diskclean bar --uninstall`.");
            return Ok(());
        }
        Some("--uninstall") => {
            let _ = fs::remove_file(plist_file());
            let _ = sys::run("launchctl", &["bootout", &format!("{domain}/{LABEL}")], Duration::from_secs(10));
            println!("Menu bar item is off and will not start at login.");
            return Ok(());
        }
        Some(x) => return Err(format!("unknown option for bar: {x} (use --install or --uninstall)")),
        None => {}
    }
    // Run inside the helper app so macOS keeps it apart from the main app.
    let me = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok());
    if sys::bar_exe().exists() && me != sys::bar_exe().canonicalize().ok() {
        let ok = std::process::Command::new("open")
            .args(["-g", "-a"])
            .arg(sys::bar_bundle())
            .args(["--args", "bar"])
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            return Err("could not start the menu bar helper".into());
        }
        println!("Menu bar item started.");
        return Ok(());
    }
    let Some(_lock) = sys::lock("bar.lock") else {
        println!("The diskclean menu bar item is already running.");
        return Ok(());
    };
    crate::gui::extend_path();
    let mut b = EventLoop::<Ev>::with_user_event();
    b.with_activation_policy(ActivationPolicy::Accessory);
    let el = b.build().map_err(|e| e.to_string())?;
    let proxy = el.create_proxy();
    let p = proxy.clone();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e| {
        let _ = p.send_event(Ev::Menu(e));
    })));
    // ⌃⌥D from anywhere opens the app. If another program owns the key, the
    // menu bar still works without it.
    let hotkeys = global_hotkey::GlobalHotKeyManager::new().ok();
    if let Some(m) = &hotkeys {
        if m.register(crate::gui::global_key()).is_ok() {
            let p = proxy.clone();
            global_hotkey::GlobalHotKeyEvent::set_event_handler(Some(move |e: global_hotkey::GlobalHotKeyEvent| {
                if e.state == global_hotkey::HotKeyState::Pressed {
                    let _ = p.send_event(Ev::Hotkey);
                }
            }));
        }
    }
    let mut app = Bar::new(proxy);
    el.run_app(&mut app).map_err(|e| e.to_string())
}
