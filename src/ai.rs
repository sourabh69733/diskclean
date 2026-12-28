//! `diskclean ai` connects the MCP server to the AI tools on this Mac, and
//! `diskclean ask` puts one question to Claude or Codex with it attached.
//! Both run the user's own `claude` / `codex` commands, so their existing
//! logins and plans are used; diskclean stores no keys.

use crate::cli::Args;
use crate::fmt::*;
use crate::parts::{self, Target};
use crate::{mcp, paths, sys};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Variables that would bill an API account instead of the user's plan.
const KEY_VARS: &[&str] = &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "OPENAI_API_KEY"];

const ASK_RULES: &str = "You are answering inside diskclean on the user's Mac. Use only the diskclean \
tools for facts. Answer in plain, short language: the answer first, then at most 4 short bullets with \
the key numbers, then one suggested next step if it helps. Plain text: no markdown bold, tables or headings. If the user asks to \
clean or free space: call clean_plan, choose items, call clean_preview, then clean_run, which shows the \
user a macOS dialog to approve; you never approve. Otherwise do not call clean_run.";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Client {
    ClaudeCode,
    Codex,
    ClaudeDesktop,
}

const CLIENTS: [Client; 3] = [Client::ClaudeCode, Client::Codex, Client::ClaudeDesktop];

impl Client {
    fn name(self) -> &'static str {
        match self {
            Client::ClaudeCode => "Claude Code",
            Client::Codex => "Codex CLI",
            Client::ClaudeDesktop => "Claude Desktop",
        }
    }

    fn flag(self) -> &'static str {
        match self {
            Client::ClaudeCode => "--claude-code",
            Client::Codex => "--codex",
            Client::ClaudeDesktop => "--claude-desktop",
        }
    }

    fn found(self) -> bool {
        match self {
            Client::ClaudeCode => find_bin("claude").is_some(),
            Client::Codex => find_bin("codex").is_some(),
            Client::ClaudeDesktop => Path::new("/Applications/Claude.app").exists(),
        }
    }

    fn added(self) -> bool {
        let h = sys::home();
        match self {
            Client::ClaudeCode => read_json(&h.join(".claude.json")).pointer("/mcpServers/diskclean").is_some(),
            Client::Codex => fs::read_to_string(h.join(".codex/config.toml")).is_ok_and(|t| t.lines().any(|l| l.trim() == "[mcp_servers.diskclean]")),
            Client::ClaudeDesktop => read_json(&desktop_config()).pointer("/mcpServers/diskclean").is_some(),
        }
    }
}

fn desktop_config() -> PathBuf {
    sys::home().join("Library/Application Support/Claude/claude_desktop_config.json")
}

fn read_json(p: &Path) -> Value {
    fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
}

/// A command on PATH or in the usual install folders (apps started from
/// Finder get a bare PATH).
pub fn find_bin(name: &str) -> Option<PathBuf> {
    let h = sys::home();
    let mut dirs: Vec<PathBuf> = std::env::var("PATH").unwrap_or_default().split(':').filter(|d| !d.is_empty()).map(PathBuf::from).collect();
    dirs.extend([h.join(".local/bin"), "/opt/homebrew/bin".into(), "/usr/local/bin".into(), h.join(".npm-global/bin"), h.join(".claude/local")]);
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

/// The binary the AI tools should start: the installed command if there is one.
fn server_exe() -> PathBuf {
    let installed = sys::home().join(".local/bin/diskclean");
    if installed.exists() {
        installed
    } else {
        std::env::current_exe().unwrap_or_else(|_| "diskclean".into())
    }
}

fn clean_cmd(bin: &Path) -> Command {
    let mut c = Command::new(bin);
    for k in KEY_VARS {
        c.env_remove(k);
    }
    c
}

fn quiet(mut c: Command) -> Result<(), String> {
    let out = c.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let msg = format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
        Err(msg.lines().find(|l| !l.trim().is_empty()).unwrap_or("failed").trim().to_string())
    }
}

fn add(c: Client) -> Result<String, String> {
    let exe = server_exe().display().to_string();
    match c {
        Client::ClaudeCode => {
            let bin = find_bin("claude").ok_or("claude not found")?;
            let mut rm = clean_cmd(&bin);
            rm.args(["mcp", "remove", "-s", "user", "diskclean"]);
            let _ = quiet(rm);
            let mut cmd = clean_cmd(&bin);
            cmd.args(["mcp", "add", "-s", "user", "diskclean", "--", &exe, "mcp"]);
            quiet(cmd)?;
            Ok("ready in new Claude Code sessions (it asks before each tool call)".into())
        }
        Client::Codex => {
            let bin = find_bin("codex").ok_or("codex not found")?;
            let mut rm = clean_cmd(&bin);
            rm.args(["mcp", "remove", "diskclean"]);
            let _ = quiet(rm);
            let mut cmd = clean_cmd(&bin);
            cmd.args(["mcp", "add", "diskclean", "--", &exe, "mcp"]);
            quiet(cmd)?;
            Ok("ready in new Codex sessions".into())
        }
        Client::ClaudeDesktop => {
            let path = desktop_config();
            let mut v = read_json(&path);
            if !v.is_object() {
                v = json!({});
            }
            let backup = path.with_extension("json.diskclean-backup");
            if path.exists() && !backup.exists() {
                fs::copy(&path, &backup).map_err(|e| format!("backup failed: {e}"))?;
            }
            v["mcpServers"]["diskclean"] = json!({"command": exe, "args": ["mcp"]});
            if let Some(d) = path.parent() {
                fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            fs::write(&path, serde_json::to_string_pretty(&v).unwrap_or_default() + "\n").map_err(|e| e.to_string())?;
            Ok("restart Claude Desktop to load it".into())
        }
    }
}

fn remove(c: Client) -> Result<(), String> {
    match c {
        Client::ClaudeCode => {
            let mut cmd = clean_cmd(&find_bin("claude").ok_or("claude not found")?);
            cmd.args(["mcp", "remove", "-s", "user", "diskclean"]);
            quiet(cmd)
        }
        Client::Codex => {
            let mut cmd = clean_cmd(&find_bin("codex").ok_or("codex not found")?);
            cmd.args(["mcp", "remove", "diskclean"]);
            quiet(cmd)
        }
        Client::ClaudeDesktop => {
            let path = desktop_config();
            let mut v = read_json(&path);
            if let Some(m) = v.get_mut("mcpServers").and_then(Value::as_object_mut) {
                m.remove("diskclean");
            }
            fs::write(&path, serde_json::to_string_pretty(&v).unwrap_or_default() + "\n").map_err(|e| e.to_string())
        }
    }
}

fn choice_file() -> PathBuf {
    paths::config_dir().join("ai.txt")
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Backend {
    Claude,
    Codex,
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Backend::Claude => "Claude",
            Backend::Codex => "Codex",
        }
    }
}

/// The saved choice: "auto", "claude" or "codex".
pub fn saved_choice() -> String {
    fs::read_to_string(choice_file()).map(|t| t.trim().to_lowercase()).ok().filter(|t| ["claude", "codex"].contains(&t.as_str())).unwrap_or_else(|| "auto".into())
}

/// Which AI answers: the given or saved choice, else Claude, else Codex.
pub fn pick(choice: &str) -> Result<(Backend, PathBuf), String> {
    let claude = || find_bin("claude").map(|p| (Backend::Claude, p));
    let codex = || find_bin("codex").map(|p| (Backend::Codex, p));
    match choice {
        "claude" => claude().ok_or("Claude Code (`claude`) is not installed".into()),
        "codex" => codex().ok_or("Codex CLI (`codex`) is not installed".into()),
        _ => claude().or_else(codex).ok_or("neither Claude Code (`claude`) nor Codex CLI (`codex`) is installed".into()),
    }
}

fn step_text(tool: &str) -> &'static str {
    match tool {
        "status_now" => "looking at the Mac now",
        "history" => "reading the history",
        "unusual" => "comparing with what is normal",
        "blame" => "working out what used the battery and memory",
        "why_hot" => "tracing the heat to who started it",
        "disk_forecast" => "checking the disk forecast",
        "clean_plan" => "listing what can be cleaned",
        "process_info" => "looking up processes",
        "docker" => "checking Docker",
        "clean_preview" => "preparing a cleanup preview",
        "clean_run" => "asking you to approve the cleanup (see the dialog)",
        _ => "using a tool",
    }
}

/// The last conversation, so `ask --continue` can pick it up.
fn session_file() -> PathBuf {
    crate::record::data_dir().join("ask-session.json")
}

/// (backend, session id) of the last conversation.
fn last_session() -> Option<(String, String)> {
    let v = read_json(&session_file());
    Some((v["backend"].as_str()?.to_string(), v["id"].as_str()?.to_string()))
}

fn backend_key(b: Backend) -> &'static str {
    match b {
        Backend::Claude => "claude",
        Backend::Codex => "codex",
    }
}

/// Text that comes in pieces, printed when a line is complete.
#[derive(Default)]
struct Lines {
    shown: String,
    part: String,
}

impl Lines {
    fn add(&mut self, t: &str) {
        self.part += t;
        while let Some(i) = self.part.find('\n') {
            let l: String = self.part.drain(..=i).collect();
            self.show(l.trim_end());
        }
    }

    fn show(&mut self, l: &str) {
        if self.shown.is_empty() && !l.is_empty() {
            println!();
        }
        if !(self.shown.is_empty() && l.is_empty()) {
            println!("{l}");
            self.shown += l;
            self.shown.push('\n');
        }
    }

    fn end(&mut self) {
        let l = std::mem::take(&mut self.part);
        if !l.trim().is_empty() {
            self.show(l.trim_end());
        }
    }
}

/// Puts one question to Claude or Codex with diskclean attached. Prints each
/// tool it uses, then the answer. With `resume`, it continues that
/// conversation, so follow-ups like "and yesterday?" make sense.
pub fn ask(question: &str, choice: &str, resume: Option<&str>) -> Result<(), String> {
    talk(question, choice, resume.map_or(Talk::New, Talk::Go))
}

#[derive(Clone, Copy, PartialEq)]
enum Talk<'a> {
    New,
    /// On with a conversation about this Mac.
    Go(&'a str),
    /// A copy of a session the user works with, to ask about its programs.
    Copy(&'a str),
    /// On with such a copy.
    CopyGo(&'a str),
}

/// The root cause of one busy program. First what we measure inside it. Then
/// the AI: for a program of a Claude session a copy of that session, without
/// any tools, so the session does not notice and the copy can not do anything.
/// For others the usual AI with diskclean's tools.
fn ask_target(t: &Target, question: &str) -> Result<(), String> {
    let app = std::env::var_os("DISKCLEAN_ASK_IDS").is_some();
    let v = if t.running() { parts::measure(t, std::time::Duration::from_millis(1500)) } else { Vec::new() };
    if app {
        println!("\u{1e}parts {}", serde_json::to_string(&v).unwrap_or_default());
    } else {
        println!("{}  {}{}", bold(&t.cause.text()), t.cost(), if t.running() { format!(", for {}", crate::past::span(t.age())) } else { ", it has just ended".into() });
        for p in v.iter().take(8) {
            println!("  {}{}{}", pad(&format!("{}{:.2} W", if p.guess { "≈" } else { "" }, p.watts), 10), pad(&format!("{:.2} cores", p.cores), 13), parts::many(p));
        }
        println!();
    }
    let own = t.reason.as_ref();
    let mut q = parts::question(t, &v, own.is_none() && mcp::hide_names_file().exists());
    if !question.trim().is_empty() {
        q = format!("{q}\n\nThe user also asks: {question}");
    }
    match own {
        Some(r) => talk(&q, "claude", Talk::Copy(&r.session)),
        None => talk(&q, &saved_choice(), Talk::New),
    }
}

/// The program that this process belongs to.
fn target_of(pid: u32) -> Result<Target, String> {
    let l = crate::procs::one(pid).ok_or(format!("process {pid} does not run any more"))?;
    let (r, _) = crate::why::now(std::time::Duration::from_secs(3)).ok_or("could not watch the processes")?;
    let id = crate::cause::Id { pid, start: l.start };
    let n = r.now.iter().find(|n| n.ids.contains(&id) || n.stop.contains(&id)).ok_or(format!("process {pid} takes next to nothing now"))?;
    let trouble = r.findings.iter().find(|f| f.stop.contains(&id)).map_or(String::new(), |f| format!("{}. {}", f.text, f.detail));
    Ok(Target { trouble, reason: crate::reason::Book::default().of(&n.stop, &n.cause.job), ..Target::new(n) })
}

fn talk(question: &str, choice: &str, how: Talk) -> Result<(), String> {
    let (backend, bin) = pick(choice)?;
    let resume = match how {
        Talk::Go(id) => Some(id),
        _ => None,
    };
    let copy = matches!(how, Talk::Copy(_) | Talk::CopyGo(_));
    let exe = std::env::current_exe().map_err(|e| e.to_string())?.display().to_string();
    let dir = crate::record::data_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    println!("{}", dim(&match how {
        Talk::New => format!("Asking {}…", backend.name()),
        Talk::Copy(_) => "Asking a copy of that Claude session…".into(),
        _ => format!("Following up with {}…", backend.name()),
    }));
    let mut cmd = clean_cmd(&bin);
    cmd.current_dir(&dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    match backend {
        Backend::Claude if copy => {
            // No tools, no hooks, no servers: it can only answer. The log of the
            // copy goes to our folder, not to the user's project.
            cmd.args(["-p", question, "--safe-mode", "--tools", "", "--strict-mcp-config", "--model", "sonnet", "--output-format", "stream-json", "--verbose", "--include-partial-messages"]);
            match how {
                Talk::Copy(id) => cmd.args(["--resume", id, "--fork-session"]),
                Talk::CopyGo(id) => cmd.args(["--resume", id]),
                _ => unreachable!(),
            };
        }
        Backend::Codex if copy => return Err("only Claude can be asked about its sessions".into()),
        Backend::Claude => {
            let cfg = json!({"mcpServers": {"diskclean": {"command": exe, "args": ["mcp"]}}}).to_string();
            cmd.args(["-p", question, "--mcp-config", &cfg, "--strict-mcp-config", "--allowedTools", "mcp__diskclean", "--tools", ""])
                .args(["--append-system-prompt", ASK_RULES, "--output-format", "stream-json", "--verbose"]);
            if let Some(id) = resume {
                cmd.args(["--resume", id]);
            }
        }
        Backend::Codex => {
            let esc = exe.replace('\\', "\\\\").replace('"', "\\\"");
            let server = format!("mcp_servers={{diskclean={{command=\"{esc}\",args=[\"mcp\"],default_tools_approval_mode=\"approve\"}}}}");
            match resume {
                // `exec resume` has no --sandbox flag; the config key does the same.
                Some(id) => cmd.args(["exec", "resume", "--skip-git-repo-check", "--json", "-c", "sandbox_mode=\"read-only\"", "-c", &server, id]).arg(format!("Follow-up question: {question}")),
                None => cmd.args(["exec", "--skip-git-repo-check", "--sandbox", "read-only", "--json", "-c", &server]).arg(format!("{ASK_RULES}\n\nQuestion: {question}")),
            };
        }
    }
    let mut child = cmd.spawn().map_err(|e| format!("could not start {}: {e}", bin.display()))?;
    let stderr = child.stderr.take();
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut e) = stderr {
            let _ = std::io::Read::read_to_string(&mut e, &mut s);
        }
        s
    });
    let mut answer: Option<String> = None;
    let mut failed: Option<String> = None;
    let mut session: Option<String> = None;
    // The answer of a copy is shown line by line, as it comes.
    let mut live = Lines::default();
    for line in BufReader::new(child.stdout.take().ok_or("no output")?).lines().map_while(Result::ok) {
        let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
        if let Some(id) = m["session_id"].as_str().or(m["thread_id"].as_str()) {
            session = Some(id.to_string());
        }
        match backend {
            Backend::Claude => match m["type"].as_str() {
                Some("assistant") => {
                    for c in m.pointer("/message/content").and_then(Value::as_array).into_iter().flatten() {
                        if let Some(t) = c["name"].as_str().filter(|_| c["type"] == "tool_use") {
                            println!("{}", dim(&format!("  · {}", step_text(t.trim_start_matches("mcp__diskclean__")))));
                        }
                    }
                }
                Some("stream_event") if copy => {
                    if let Some(t) = m.pointer("/event/delta/text").and_then(Value::as_str) {
                        live.add(t);
                    }
                }
                Some("result") => {
                    let text = m["result"].as_str().unwrap_or("").to_string();
                    if m["is_error"].as_bool() == Some(true) {
                        failed = Some(text);
                    } else {
                        answer = Some(text);
                    }
                }
                _ => {}
            },
            Backend::Codex => {
                let it = &m["item"];
                match (m["type"].as_str(), it["type"].as_str()) {
                    (Some("item.started"), Some("mcp_tool_call")) => println!("{}", dim(&format!("  · {}", step_text(it["tool"].as_str().unwrap_or(""))))),
                    (Some("item.completed"), Some("agent_message")) => answer = it["text"].as_str().map(str::to_string),
                    (Some("turn.failed"), _) | (Some("error"), _) => failed = Some(m.pointer("/error/message").or(m.get("message")).and_then(Value::as_str).unwrap_or("failed").to_string()),
                    _ => {}
                }
            }
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let errs = err_thread.join().unwrap_or_default();
    match (answer, failed) {
        (Some(a), _) if !a.trim().is_empty() => {
            if live.shown.is_empty() {
                println!("\n{}", a.trim());
            } else {
                live.end();
            }
            if let Some(id) = session {
                if matches!(how, Talk::Copy(_)) {
                    crate::reason::made_copy(&id);
                }
                // `ask --continue` goes on about this Mac, not with a copy.
                if !copy {
                    let _ = fs::write(session_file(), json!({"backend": backend_key(backend), "id": id}).to_string());
                }
                // The app reads this to send follow-ups to this conversation.
                if std::env::var_os("DISKCLEAN_ASK_IDS").is_some() {
                    println!("\u{1e}session {} {id}", backend_key(backend));
                }
            }
            Ok(())
        }
        (_, Some(f)) => Err(format!("{} failed: {}", backend.name(), f.trim())),
        _ => {
            let hint = errs.lines().rev().find(|l| !l.trim().is_empty() && !l.contains("ignored")).unwrap_or("").trim().to_string();
            Err(format!("{} gave no answer (exit {}). {hint}\nIs it logged in? Try running `{}` once in a terminal.", backend.name(), status.code().unwrap_or(-1), bin.display()))
        }
    }
}

pub fn ask_cmd(raw: &[String]) -> Result<(), String> {
    let a = Args::parse(raw, &["--with", "--resume", "--program", "--copy"], &["--no-color", "--continue", "-c"])?;
    let q = a.pos.join(" ");
    if a.get("--program").is_some() {
        return ask_target(&target_of(a.num("--program", 0)? as u32)?, &q);
    }
    // From the app, which knows more: the program may have quit meanwhile.
    if let Some(t) = std::env::var("DISKCLEAN_TARGET").ok().and_then(|t| serde_json::from_str::<Target>(&t).ok()) {
        return ask_target(&t, &q);
    }
    if q.trim().is_empty() {
        return Err("usage: diskclean ask \"why is my laptop hot?\" [--with claude|codex] [--continue], or: diskclean ask --program PID".into());
    }
    if let Some(id) = a.get("--copy") {
        return talk(&q, "claude", Talk::CopyGo(id));
    }
    let with = a.get("--with").map(str::to_lowercase);
    // A follow-up goes to the AI that holds the conversation.
    let (choice, resume) = if let Some(id) = a.get("--resume") {
        (with.unwrap_or_else(saved_choice), Some(id.to_string()))
    } else if a.has("--continue") || a.has("-c") {
        match last_session() {
            Some((b, id)) if with.as_deref().is_none_or(|w| w == "auto" || w == b) => (b, Some(id)),
            Some(_) => {
                println!("{}", dim("The last conversation was with the other AI; starting a new one."));
                (with.unwrap_or_else(saved_choice), None)
            }
            None => {
                println!("{}", dim("No earlier conversation; starting a new one."));
                (with.unwrap_or_else(saved_choice), None)
            }
        }
    } else {
        (with.unwrap_or_else(saved_choice), None)
    };
    ask(&q, &choice, resume.as_deref())
}

/// (name, setup flag, installed, diskclean added) for each AI tool.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub fn clients_state() -> Vec<(&'static str, &'static str, bool, bool)> {
    CLIENTS
        .into_iter()
        .map(|c| {
            let found = c.found();
            (c.name(), c.flag(), found, found && c.added())
        })
        .collect()
}

fn status() {
    println!("{}", bold(&format!("  {}{}{}", pad("AI tool", 18), pad("installed", 12), "diskclean added")));
    for c in CLIENTS {
        let found = c.found();
        let added = found && c.added();
        println!("  {}{}{}", pad(c.name(), 18), pad(if found { "yes" } else { "no" }, 12), if added { green("yes") } else { dim("no") });
    }
    let choice = saved_choice();
    let using = pick(&choice).map(|(b, _)| b.name().to_string()).unwrap_or_else(|e| e);
    println!("\n  `diskclean ask` and the app's Ask view use: {choice} ({using})");
    println!(
        "  Folder and process paths: {}",
        if mcp::hide_names_file().exists() { "hidden from the AI" } else { "shared with the AI (`diskclean ai hide-names on` hides them)" }
    );
}

pub fn run(raw: &[String]) -> Result<(), String> {
    let sub = raw.first().map(String::as_str).unwrap_or("status");
    let rest = raw.get(1..).unwrap_or(&[]);
    match sub {
        "status" => {
            status();
            Ok(())
        }
        "setup" | "remove" => {
            let flags = ["--claude-code", "--codex", "--claude-desktop", "--all"];
            let a = Args::parse(rest, &[], &flags)?;
            let named: Vec<Client> = CLIENTS.into_iter().filter(|c| a.has("--all") || a.has(c.flag())).collect();
            let found: Vec<Client> = CLIENTS.into_iter().filter(|c| c.found()).collect();
            let targets: Vec<Client> = if !named.is_empty() {
                named
            } else if sys::interactive() {
                println!("Found: {}", found.iter().map(|c| c.name()).collect::<Vec<_>>().join(", "));
                found.into_iter().filter(|c| sys::confirm(&format!("{} diskclean {} {}?", if sub == "setup" { "Add" } else { "Remove" }, if sub == "setup" { "to" } else { "from" }, c.name()))).collect()
            } else {
                return Err(format!("say which: {}", flags.join(", ")));
            };
            for c in targets {
                if !c.found() {
                    println!("  {} {}: not installed", dim("-"), c.name());
                    continue;
                }
                let r = if sub == "setup" { add(c) } else { remove(c).map(|_| "removed".to_string()) };
                match r {
                    Ok(m) => println!("  {} {}: {m}", green("✓"), c.name()),
                    Err(e) => println!("  {} {}: {e}", red("✗"), c.name()),
                }
            }
            Ok(())
        }
        "use" => {
            let v = rest.first().map(|s| s.to_lowercase()).unwrap_or_default();
            if !["auto", "claude", "codex"].contains(&v.as_str()) {
                return Err("usage: diskclean ai use auto|claude|codex".into());
            }
            fs::create_dir_all(paths::config_dir()).map_err(|e| e.to_string())?;
            fs::write(choice_file(), &v).map_err(|e| e.to_string())?;
            let using = pick(&v).map(|(b, _)| b.name().to_string()).unwrap_or_else(|e| e);
            println!("Ask now uses: {v} ({using}).");
            Ok(())
        }
        "hide-names" => match rest.first().map(String::as_str) {
            Some("on") => {
                fs::create_dir_all(paths::config_dir()).map_err(|e| e.to_string())?;
                fs::write(mcp::hide_names_file(), "").map_err(|e| e.to_string())?;
                println!("Folder and process paths are now hidden from the AI.");
                Ok(())
            }
            Some("off") => {
                let _ = fs::remove_file(mcp::hide_names_file());
                println!("Folder and process paths are shared with the AI again.");
                Ok(())
            }
            _ => Err("usage: diskclean ai hide-names on|off".into()),
        },
        x => Err(format!("unknown ai command '{x}' (status, setup, remove, use, hide-names)")),
    }
}
