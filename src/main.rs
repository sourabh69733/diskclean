mod clean;
mod cli;
mod docker;
mod fmt;
mod paths;
mod scan;
mod sys;

use std::process::ExitCode;

const HELP: &str = "\
diskclean: see where your disk space goes, watch your system, clean safely.

USAGE
  diskclean clean             List cleanable items and clean them (asks first).
      --dry-run               only show what would be cleaned
      --yes, -y               no questions: clean the safe items
      --review                with --yes, also clean the review items
      --only ID,ID            limit to these items (ids are shown in the list)
      --age-hours N           temp folders untouched for N hours (default 24)
      --job-days N            batch jobs untouched for N days (default 7)

OPTIONS
  --no-color                  plain output

FILES
  ~/.config/diskclean/watch.txt   extra paths to watch, one per line (\"Label = path\")
  ~/.config/diskclean/stale.txt   extra folders for `stale`, one per line
  ~/.local/share/diskclean/history.tsv   sizes from past runs
  ~/.local/share/diskclean/spots.tsv     last watched-folder sizes (live/app)
";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let no_color = args.iter().any(|a| a == "--no-color");
    args.retain(|a| a != "--no-color");
    fmt::init_color(!no_color);

    // Started as a Mac app bundle with no arguments: open the window.
    let in_bundle = std::env::current_exe().is_ok_and(|e| e.to_string_lossy().contains(".app/Contents/MacOS/"));
    if in_bundle && args.iter().all(|a| a.starts_with("-psn")) {
        args = vec!["app".to_string()];
    }
    let (cmd, rest) = match args.split_first() {
        Some((c, r)) if !c.starts_with('-') || c == "-h" || c == "--help" || c == "-V" || c == "--version" => {
            (c.as_str(), r)
        }
        _ => ("help", &args[..]),
    };
    let result = match cmd {
        "clean" | "c" => clean::run(rest),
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
