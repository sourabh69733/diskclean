mod ai;
#[cfg(feature = "gui")]
mod bar;
mod blame;
mod cause;
mod brain;
mod clean;
mod cli;
mod docker;
mod fmt;
#[cfg(feature = "gui")]
mod gui;
mod guard;
mod history;
#[cfg(feature = "gui")]
mod chip;
#[cfg(feature = "gui")]
mod lab;
#[cfg(feature = "gui")]
mod live;
#[cfg(feature = "gui")]
mod moves;
#[cfg(feature = "gui")]
mod net;
#[cfg(feature = "gui")]
mod links;
#[cfg(feature = "gui")]
mod signs;
#[cfg(feature = "gui")]
mod probe;
mod procs;
#[cfg(feature = "gui")]
mod registry;
mod mcp;
mod monitor;
mod parts;
mod past;
mod paths;
mod reason;
mod record;
mod report;
mod scan;
mod sys;
mod sysreport;
mod trace;
mod tui;
mod view;
mod why;

use std::process::ExitCode;

const HELP: &str = "\
diskclean: see where your disk space goes, watch your system, clean safely.

USAGE
  diskclean [report]          Full report: disk, biggest folders, watched spots,
                              growth since last run, Docker, stale work and
                              what is safe to clean.
      -n N                    folders to list (default 12)
      --days N, --min SIZE    stale rules (default 14 days, 500M)
      --no-save               do not record this run in the history
  diskclean top [PATH]        Biggest items inside PATH (default: current folder).
      -n N                    rows to show (default 20)
      --depth D               also break down sub-folders (1-3, default 1)
  diskclean stale [PATH...]   Folders untouched for a while (default: work folders).
      --days N                untouched for N days (default 14)
      --min SIZE              ignore smaller items (default 500M)
      --delete                delete them (asks first; add --yes to skip asking)
  diskclean clean             List cleanable items and clean them (asks first).
      --dry-run               only show what would be cleaned
      --yes, -y               no questions: clean the safe items
      --review                with --yes, also clean the review items
      --only ID,ID            limit to these items (ids are shown in the list)
      --age-hours N           temp folders untouched for N hours (default 24)
      --days N                folder rules from clean.txt: untouched N days
                              (default: each rule's own)
  diskclean history           Free space over past runs and what grew.
      -n N                    runs to show (default 20)
  diskclean live              Live dashboard: CPU, memory, battery, energy per app,
                              network, Docker, disk. Press ? inside for keys.
      --interval MS           refresh time (default 1000)
  diskclean app               The same in a desktop window, plus clean buttons.
                              (Double-clicking diskclean.app opens this too.)
  diskclean sys               One plain-text snapshot of the same, with top apps.
      -n N                    apps per section (default 5)

  diskclean record --install  Record one sample a minute in the background (launchd)
                              and send alerts. --uninstall stops it, --status shows it.
  diskclean past              What happened: CPU, memory, battery, disk, network and
                              which apps used the most, from the recorded samples.
      --hours N, --days N     time range (default 24 hours)
  diskclean bar               Menu bar item: CPU and free disk, with live stats and the
                              busiest apps in its menu. --install also starts it at login,
                              --uninstall removes it.
  diskclean alerts [on|off|test]   List recent alerts, or turn them on/off.
  diskclean docker-guard      Is Docker holding memory or CPU it does not need?
      stop [NAME…]            stop idle containers (default: all idle ones)
      limit --memory GB --cpus N   restart Docker with smaller limits
      quit                    quit Docker Desktop
                              Each asks first and refuses while Docker is busy
                              (--force overrides, --yes skips the question).
  diskclean blame             Which apps used the battery, made heat and filled
                              memory. --days N (default 3) or --hours N.
  diskclean why               Why is it hot right now, down to the script or AI session
                              that started it, with programs left behind or stuck.
      --hours N, --days N     the same over the last hours or days
      --stop N                stop finding N of the list (asks first)
      --watch                 watch here, if the menu bar item is not running

  diskclean ask QUESTION      Ask Claude or Codex about this Mac, e.g. why is it hot?
      --with claude|codex     which AI (default: `ai use`, else Claude, else Codex)
      -c, --continue          follow up on the last question, e.g. and yesterday?
                              Uses your own claude/codex login; no API key.
  diskclean ai                Which AI tools have diskclean added.
  diskclean ai setup          Add diskclean to Claude Code, Codex, Claude Desktop
                              (asks for each; or --claude-code --codex
                              --claude-desktop --all). `ai remove` undoes it.
  diskclean ai use auto|claude|codex   Which AI `ask` uses.
  diskclean ai hide-names on|off       Keep folder and process paths from the AI.
  diskclean mcp               The MCP server those tools start (stdin/stdout).
      call TOOL [JSON]        run one tool and print the result

OPTIONS
  --no-color                  plain output

FILES
  ~/.config/diskclean/watch.txt   extra paths to watch, one per line (\"Label = path\")
  ~/.config/diskclean/stale.txt   extra folders for `stale`, one per line
  ~/.config/diskclean/clean.txt   folders whose old entries `clean` offers to delete
                                  (\"id | what | folder | days | note\")
  ~/.local/share/diskclean/history.tsv   sizes from past runs
  ~/.local/share/diskclean/spots.tsv     last watched-folder sizes (live/app)
  ~/.local/share/diskclean/samples.tsv   one line a minute from `record` (2 weeks)
  ~/.local/share/diskclean/alerts.tsv    alerts sent
";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let no_color = args.iter().any(|a| a == "--no-color");
    args.retain(|a| a != "--no-color");
    fmt::init_color(!no_color);

    // Started as a Mac app bundle with no arguments: open the window.
    let exe = std::env::current_exe().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    if exe.contains(".app/Contents/MacOS/") && args.iter().all(|a| a.starts_with("-psn")) {
        let cmd = if exe.contains("diskclean-bar.app/") { "bar" } else { "app" };
        args = vec![cmd.to_string()];
    }
    let (cmd, rest) = match args.split_first() {
        Some((c, r)) if !c.starts_with('-') || c == "-h" || c == "--help" || c == "-V" || c == "--version" => {
            (c.as_str(), r)
        }
        _ => ("report", &args[..]),
    };
    let result = match cmd {
        "report" | "r" => report::run(rest),
        "top" | "t" => report::top(rest),
        "stale" | "s" => report::stale(rest),
        "clean" | "c" => clean::run(rest),
        "history" | "h" => history::show(rest),
        "live" | "l" => tui::run(rest),
        #[cfg(feature = "gui")]
        "app" | "a" => gui::run(rest),
        #[cfg(not(feature = "gui"))]
        "app" | "a" => in_app(&["app"], rest),
        "sys" => sysreport::run(rest),
        "record" => record::run(rest),
        "past" | "p" => past::run(rest),
        "alerts" => record::alerts(rest),
        "mcp" => mcp::run(rest),
        "blame" => blame::run(rest),
        "why" | "w" => why::run(rest),
        "docker-guard" | "guard" => guard::run(rest),
        "ai" => ai::run(rest),
        "ask" => ai::ask_cmd(rest),
        #[cfg(feature = "gui")]
        "bar" => bar::run(rest),
        #[cfg(not(feature = "gui"))]
        "bar" => in_app(&["bar"], rest),
        "help" | "-h" | "--help" => {
            print!("{HELP}");
            Ok(())
        }
        "-V" | "--version" => {
            println!("diskclean {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        other => Err(format!("unknown command '{other}'. Run `diskclean help`.")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The terminal-only build runs the desktop app and menu bar item from the
/// installed diskclean.app, which carries the UI.
#[cfg(not(feature = "gui"))]
fn in_app(cmd: &[&str], rest: &[String]) -> Result<(), String> {
    let exe = sys::app_exe();
    if !exe.exists() {
        return Err("this build has no desktop UI and diskclean.app is not installed. Run ./install.sh.".into());
    }
    let ok = std::process::Command::new(&exe).args(cmd).args(rest).status().map_err(|e| e.to_string())?.success();
    if ok {
        Ok(())
    } else {
        Err(format!("{} {} failed", exe.display(), cmd.join(" ")))
    }
}
