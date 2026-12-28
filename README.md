# diskclean

A disk space checker and cleaner plus a system monitor for this Mac, written in Rust.
It scans in parallel (about 2.6 million files in under 40 seconds) and shows live CPU,
memory, battery, energy, network, Docker and disk use in the terminal or a desktop window.

## Install

```bash
./install.sh
```

This builds two things:

- `~/.local/bin/diskclean`: the terminal command (about 1.2 MB, no desktop UI).
  The background recorder runs this one. `diskclean app` and `diskclean bar`
  hand over to the app.
- `~/Applications/diskclean.app`: everything plus the desktop window and menu bar
  item (about 10 MB). Find it with Spotlight or Launchpad, or drag it to the Dock.

To build by hand: `cargo build --release --no-default-features` for the terminal
command, `cargo build --release` for the full app. `cargo test` runs the tests,
including the macOS output parsers against real captured outputs in `src/testdata/`.
The icon is drawn by `assets/make_icon.py`.

## Everyday use

| Command | What it does |
|---|---|
| `diskclean` | Full report: free space, biggest folders, watched places, what grew since the last run, Docker, old work, and what is safe to clean |
| `diskclean clean` | Lists what can be cleaned, then asks before deleting |
| `diskclean clean --yes` | Cleans only the safe items without asking (good for a weekly habit) |
| `diskclean top ~/projects --depth 2` | Biggest items in a folder, with sub-folders broken down |
| `diskclean stale` | Work folders untouched for 14+ days (add `--delete` to remove them) |
| `diskclean history` | Free space over past runs and what grew the most |
| `diskclean app` | Desktop window (same as opening diskclean.app) |
| `diskclean record --install` | Record one sample a minute in the background and send alerts |
| `diskclean past --hours 24` | What happened: CPU, memory, battery, disk and which apps used the most |
| `diskclean bar --install` | Menu bar item (CPU and free disk), started now and at every login |
| `diskclean alerts` | Recent alerts; `alerts off`, `alerts on`, `alerts test` |
| `diskclean why` | Why is it hot: the script, app or AI session behind the heat, and programs left behind |
| `diskclean live` | Live dashboard: CPU, memory, battery, energy per app, network, Docker, disk |
| `diskclean sys` | One plain-text snapshot of the same, with the top apps for each |

Run `diskclean help` for all options.

## Desktop app (`diskclean app` or diskclean.app)

A native window with the same seven views as `live`, plus graphs you can hover,
sortable tables (click a column), a filter box, Quit buttons (they ask first),
"Show in Finder" for watched places, and buttons to preview and run the safe clean.
It uses about 10% of one core while visible and about 120 MB of memory, and stops
collecting while the window is hidden or minimized. Energy per app updates every
30 s (every 10 s on the Power view); Docker limits every 5 minutes.

## History and alerts (`diskclean record`)

`diskclean record --install` adds a launchd agent (`local.diskclean.record`) that
runs `diskclean record` every minute, even when no window is open. Each run costs
about 0.04 s of CPU and appends one line to `~/.local/share/diskclean/samples.tsv`
(kept for two weeks): CPU over the whole minute, memory, swap, battery and watts,
free disk, network, and the busiest and biggest apps.

See it with `diskclean past` (or `--days 7`) or the History view in the app:
average and peak CPU, time on battery and percent used, disk change, and which
apps used the most CPU time, overall and while on battery.

Each run also checks these rules and sends a macOS notification (at most once per
cooldown):

| Alert | When | Repeats after |
|---|---|---|
| Disk almost full | under 30 GB free | 6 h |
| Draining while plugged in | 3 minutes in a row | 2 h |
| Memory pressure critical | 3 minutes in a row | 2 h |
| Heavy battery drain | over 20 W for 5 minutes on battery | 2 h |
| Busy app | one app on 2+ cores for 10 minutes | 2 h per app |
| Disk filling fast | free space fell 5+ GB within an hour | 2 h |
| Disk shrinking | free space fell 10+ GB within a day | 12 h |
| Folder growing | a watched place grew 5+ GB in about a day | 20 h per place |

Turn recording off with `diskclean record --uninstall`, alerts with `diskclean alerts off`.
Per-app CPU covers your own apps; system processes such as WindowServer only count in the total.

Folder growth comes from a sweep of the watched places that the recorder starts
every 6 hours when plugged in (once a day on battery). It runs as its own
low-priority process on one thread: about 2 minutes of CPU and 8 MB per sweep.
Results go to `~/.local/share/diskclean/spot-history.tsv` (30 days) and show in
`diskclean past` and the History view under "Watched places that changed".

Virtual machines are named after the app that started them ("Docker VM",
"Claude VM (Cowork)"), looked up with `launchctl print pid/<pid>`.

## Menu bar (`diskclean bar`)

Shows CPU and free disk in the menu bar, for example `29% · 74G` (a ⚠ appears when
memory pressure is critical, disk is under 30 GB or the battery drains while
plugged in). Its menu lists CPU, memory, battery, disk and who makes the heat right
now, says when something was left behind, and has Why is it hot, Open diskclean, What happened today, and switches for recording,
alerts and starting at login. No window, no Dock icon; about 1% of one core.

Opening the desktop app shows it too. It stays after you close the app, until you
pick Quit in its menu; the next time you open the app it comes back.

`diskclean bar --install` starts it now and at every login; `--uninstall` removes it.

## Desktop app extras

- **Disk > Browse**: open any watched folder (or your home folder) and drill
  down, biggest first, with Show in Finder and Move to Trash (asks first; the
  item stays in the Trash until you empty it).
- **Docker > Images**: every image with size, age and whether a container uses
  it, with a Delete button (`docker rmi`, asks first) for unused ones.

## City view (⌘0)

Your Mac as a small 3D city that is alive because the Mac is. Nothing moves
unless something really happened; the **?** button lists what each thing stands
for, where the number comes from, and what cannot be seen.

- **Buildings** are apps, as tall as the memory they use, with their icon on the
  wall. The many small programs of macOS share the town hall. Every process has
  a window, lit while it works. Closed shutters are compressed or swapped memory.
- **People** walk in when a program starts and home when it quits, as macOS
  reports it. **Trucks** carry files from and to the warehouses, **balloons**
  fly to and from the internet. The legend says how much one carries.
- **Signs**: a beam for an app that draws with the GPU, notes for one that plays
  sound, a flag on the one in front, a glass tank for the battery. The sky has
  your time of day, and turns red when the Mac is hot.
- **Point** at a building to see lights to the ones it is connected with, and
  who started it. **Click** to fly in: first the app with one building per
  process, then the process as a workshop.
- **The workshop**: each thread has a desk, with the lamp on while it works. Open
  files stand on the shelf, and pages fly when one is read or written. The back
  wall is the memory, one tile per block; orange has just changed.
- **The machine**: the chip on its board, with its cores, GPU, memory, SSD and
  screen, and the traffic between them from the chip's own counters. No password
  needed, but the counters are private to macOS: one that an update removes
  shows "not readable".
- **Journeys** follow one thing slowly, step by step: a key press, a saved file,
  a started program, and data fetched from near and far. Each step says whether
  it was measured just now or is only explained. The tests are small, run only
  when you ask, and remove their files. diskclean listens only for Space in its
  own window, and only on that page.
- **Tour** walks you through what is going on right now. **Kids** shows big words
  and few labels.

Drag to turn, scroll to come closer, Esc to go back out. With Reduce Motion on in
macOS, nothing travels and the numbers stay.

It shows sizes, times and names, never what is in the memory or in a file. macOS
does not allow a look inside its own processes, and keeps some app folders
private; those are shown as locked. Memory and disk have separate height scales.

## Pointers view (⌘P)

Watch pointers change in a program while it runs. diskclean starts a small demo
program, `diskclean-lab`, and reads its memory from outside about 200 times a
second: every number, address and arrow on screen comes from there.

- Five scenes: linked list (with reverse), search tree (with rotations),
  growing array, hash table and use after free. The last one is a real security
  bug: an old pointer ends up reading someone else's data.
- Next to the drawing: the line of the program that just ran, the raw bytes of a
  block (hover one, or click to keep it) and the last writes. Below it: the same
  blocks in address order.
- Orange was just written, red points at freed memory. What you see in a freed
  block is what macOS left there.
- Space pauses the program, → runs one line. Full speed lets it run without
  waiting, millions of steps a second, and uses one CPU core.

Only this demo program can be watched. macOS lets one program read another's
memory only if that one is signed to allow it (`get-task-allow`); `install.sh`
signs the demo that way, and the apps you download normally are not. The program
pauses when you leave the view and quits a minute later.

## Heat and power by app

The Power view shows how many watts each app takes right now, and how much energy it used
since diskclean was opened. Almost all of that power ends up as heat. In the City, houses that
make a lot of heat glow red.

- Your own apps: processor energy as macOS counts it for each process.
- Graphics: the energy of the graphics chip, shared out by each app's GPU time.
- Programs of macOS: marked with ≈. macOS keeps their energy private, so it is estimated from
  their CPU time.
- Screen, memory and radios belong to no single app. They are in "screen and the rest".

There is no temperature per app: the sensors only feel parts of the chip.

## Why is it hot? (⌘Y)

An app name says little: ten test browsers that a script opened look like your own Chrome. This
page counts the energy of every process for whoever started it, for example:

```
Claude session in web                 2.4 W
  ↳ node play.js                      2.1 W   12 test browsers opened
macOS                                ≈0.9 W
  ↳ fseventsd                        ≈0.4 W   Notes every change to files…
Google Chrome                         0.3 W
```

- **Who started what:** the menu bar item notes every process as it starts, also those that live
  for a blink, and remembers the parent after it has quit. Claude Code marks what it runs with
  the number of its session, so even an old leftover can be traced back.
- **Trouble:** programs that run on after what started them has quit, a script that opens browser
  after browser, a program that keeps a whole core busy for ten minutes. An alert tells you when
  leftovers cost much.
- **Stop…** asks first, then sends a normal quit signal to exactly those processes.
- **Last hour, 24 hours, 7 days:** the same from the record (`causes.tsv`, two weeks).
- **What it is for:** under each program that a Claude Code session started stands what Claude
  called the command ("Run the sound checks again") and when. It comes from the session's own log
  on this Mac; no AI is asked. If the session has quit or has done nothing for half an hour, it
  says so: then the program may not be needed any more.
- **Ask Claude** (or **Ask AI** for programs that Claude did not start) opens a window on the same
  page. First it measures which parts inside the program take the power, for example the drawing
  process of a test Chrome. Then the AI tells the root cause, why it runs, if it is still needed or
  normal, and the one best thing to do now. You can ask more there, and stop the program.
  For a Claude program a copy of its session answers: it knows the code, has no tools, and the
  session itself does not notice. diskclean deletes such copies after a day. It uses your own
  plan, more for a long session, and only when you click.

```bash
diskclean why               # now, with trouble
diskclean why --hours 24
diskclean why --stop 1      # stop the first one of the list, asks first
diskclean ask --program 1234  # root cause of the program this process belongs to
```

The AI gets the same through the `why_hot` tool. Watching takes about 1% of one core.

Limits: ≈ marks an estimate, because macOS keeps the energy of its own processes private. The
screen and the radios belong to no program. It knows the script, not what the code inside does. The reason
line is only for Claude Code sessions; "maybe" marks a reason that only fits by name.
Only the names of programs, scripts and folders are kept, never the values of options.

## Battery, heat and memory blame

```bash
diskclean blame             # last 3 days
diskclean blame --hours 6
```

- **Battery:** percent of battery per app. diskclean fits this Mac's own
  draw from its history (for example 4.8 W idle + 1.8 W per busy core); each
  unplugged minute, the idle part goes to "Screen, Wi-Fi and idle system" and
  the rest to apps by their CPU share. CPU it cannot pin on an app (screen
  drawing, kernel, memory compression) is "macOS system processes". Battery
  used while asleep is its own line. It is an estimate: GPU, screen and radio
  use per app are not visible.
- **Heat:** extra watts each app's CPU use costs, plugged in or not.
- **Memory:** each app's real footprint (as Activity Monitor shows it,
  including compressed and swapped pages and a VM's whole guest), typical and
  peak, and what it held while memory pressure was high.
- Tips for the top items (Docker VM limits, Chrome Memory Saver, display sleep).

The app shows the same in History (⌘2), and Claude or Codex can use it
through the `blame` tool.

## Clean one place

In the app, Disk (⌘8) > **Clean…** next to a watched place lists what is
inside, with a tick box per item. Nothing is ticked at first, and you confirm
before anything goes.

| Place | Items | What happens |
| --- | --- | --- |
| Work folders, Downloads, your own `watch.txt` folders | each file or folder | to the Trash |
| Android SDK | each NDK, build tools, platform, emulator image | to the Trash |
| Claude app VM | each VM bundle | to the Trash |
| App caches | each app's cache | deleted |
| Ollama models | each model | `ollama rm` |
| Docker disk image | build cache, untagged and unused images | Docker prune |
| Temp folders | old temp folders, idle Claude sessions | deleted |
| Trash | each item | deleted for good |

Locked items show why: changed in the last 24 hours (or the days set in
`clean.txt`), the app is open, or an emulator uses the image. The age and app
checks run again right before each item goes.

## Docker guard

Docker's VM keeps the memory it has touched, up to its limit, even when its
containers are idle; macOS rarely gets it back. The guard spots that:

```bash
diskclean docker-guard                    # findings, changes nothing
diskclean docker-guard stop               # stop idle containers
diskclean docker-guard limit --memory 4 --cpus 6   # restart Docker smaller
diskclean docker-guard quit               # quit Docker Desktop
```

- Idle containers keep Resource Saver from pausing the VM; stopping them lets
  it pause and frees the memory (`docker start NAME` brings one back).
- Limits are flagged when they are half the RAM or more while memory is
  tight, or all cores while Docker keeps heating the Mac.
- `limit` quits Docker, edits its settings (a backup is kept next to them),
  and starts it again.
- Every fix asks first and refuses while Docker is busy (a container above
  5% CPU, or the VM above 0.3 cores over the last 15 minutes); `--force`
  overrides.
- The app shows it at the top of Docker (⌘7) with a button per fix, and an
  alert fires when the VM holds 4+ GB for 2 hours while idle and memory is
  tight.

## Ask AI (Claude or Codex)

diskclean can answer questions about this Mac through Claude or Codex, using
your own `claude` / `codex` login. No API key; API key variables are removed
from the environment so your plan is used.

```bash
diskclean ask "why is my laptop hot?"
diskclean ask --with codex "what drained my battery today?"
```

Follow-ups remember the conversation:

```bash
diskclean ask "what used the most CPU in the last hour?"
diskclean ask -c "and is that normal for it?"
```

The app has the same in its Ask AI view (⌘9): after the first answer, the box
sends follow-ups until you press "New conversation". The menu bar has "Ask AI…".
Conversations are saved like any other Claude Code or Codex session (folder
`~/.local/share/diskclean`), so they also show in their own resume lists.

To use diskclean inside the AI tools themselves:

```bash
diskclean ai setup          # asks for Claude Code, Codex, Claude Desktop
diskclean ai                # shows which have it
diskclean ai remove         # undoes it
diskclean ai use claude     # or codex, or auto (Claude, else Codex)
diskclean ai hide-names on  # keep folder and process paths from the AI
```

How it works: `diskclean mcp` is an MCP server with these tools.

| Tool | Gives |
|---|---|
| `status_now` | CPU, memory, battery, disk, busiest apps with their normal level, warnings |
| `history` | any time range: heat, battery drain, disk change, busiest hours, alerts |
| `why_hot` | who started what makes the heat, now or over a time; leftovers and stuck programs |
| `blame` | battery % per app, extra watts per app, memory per app while tight |
| `unusual` | what is far above this Mac's own normal (last 7 days) |
| `disk_forecast` | use per day, days until 10 GB left, folders that grew |
| `clean_plan` | what can be cleaned, safe or review |
| `process_info` | what a process is, its app, CPU, memory, parent |
| `docker` | VM, containers, image and cache space |
| `clean_preview` | the exact list for given ids, and a one-time token; deletes nothing |
| `clean_run` | shows you a macOS dialog with that list; cleans only if you click Clean |

The numbers (normal levels, forecast, unusual) are worked out by diskclean
itself; the AI only reads and explains them. `diskclean mcp call TOOL [JSON]`
runs one tool by hand.

## Keyboard shortcuts (desktop app)

| Keys | What |
|---|---|
| ⌘1 … ⌘0 | Switch view (⌘9 is Ask AI, ⌘0 is City) |
| ⌘Y | Why is it hot: who started what, what was left behind |
| ⌘P | Pointers view; there, Space pauses the program and → runs one line |
| ⌘F | Filter apps and processes by name |
| Esc | Leave or clear the filter, close a popup, go up a folder in Browse |
| ↑ ↓ | Select a row in Apps, Processes or Browse |
| Return | Apps: show its processes · Browse: open the folder |
| ⌘⌫ | Quit the selected app or process, or trash the selected item (asks first) |
| ⌘R | Measure folders again, reload Docker images or history |
| Space | Pause or resume updates; a new press on the key press page |
| ⌘W | Close the window |
| ⌘? | Show this list in the app |
| ⌃⌥D | From anywhere: open diskclean or bring it to the front |

⌃⌥D works while the menu bar item or the app is running.

## Live dashboard (`diskclean live`)

Seven views, switch with `1`-`7` or the arrow keys. Press `?` for all keys.

| View | Shows |
|---|---|
| 1 Overview | What needs attention (plain-language alerts), CPU per core, memory split (apps, wired, compressed, cached), battery, network, disk, top apps by CPU, memory and energy |
| 2 Apps | Every process grouped by app: CPU, memory, energy, disk read/write. `Enter` shows its processes |
| 3 Processes | Single processes with PID and running time |
| 4 Power | Battery state, power flow in watts, health, charger, Low Power Mode, screen sleep, what keeps the Mac awake, heat and power in watts by app |
| 5 Network | Download and upload graphs, network use by app |
| 6 Docker | VM limits and use, running containers, Docker disk use |
| 7 Disk | Free space, disk activity, watched folder sizes and change since the last report, busiest disk users |

Sort with `c` `m` `e` `d` `w` `n`, filter with `/`, quit an app with `x` (asks first).
It uses about 1 to 4% of one core. Watched folders are measured when you open the
Disk view and the last result is older than 30 minutes (or when you press `r`), at
low priority, because that scan is heavy. The last result is kept in
`~/.local/share/diskclean/spots.tsv`, so the view opens instantly.

## What `clean` touches

**Safe** (regenerated automatically, cleaned by `--yes`):
Docker build cache and untagged images, `tmp*` items in the macOS temp folder
untouched for 24 hours, and the npm, Yarn, pip, Gradle, Homebrew, Go, uv,
Chrome and Spotify caches. Chrome and Spotify are skipped while those apps are open.

**Review** (asked one by one, or `--yes --review`):
Docker images no container uses, scratch folders of Claude sessions idle for
3+ days, old entries of folders listed in `clean.txt` (see Config), and the Trash.

Nothing else is deleted. `stale --delete` only removes the folders it lists,
after asking. Read-only folders (common in saved task fixtures) are handled.

## Why space disappears here

- Test runs leave `tmp*` folders in `/var/folders/.../T`. One sweep once left 75 GB.
- Test results get copied to several folders and then forgotten.
- The Docker build cache grows about 1 GB a day while building images.

`diskclean` shows what grew since the last run, so run it often.

## Config

All three are plain text, one entry per line, `#` for comments. Nothing
specific to one machine is built in; your own folders go here.

- `~/.config/diskclean/watch.txt`: extra places shown in reports and the Disk view,
  `Label = ~/path`, optionally `| hint`, or just `~/path`
- `~/.config/diskclean/stale.txt`: folders whose sub-folders `stale` checks
  (`~/Downloads` is always included)
- `~/.config/diskclean/clean.txt`: folders whose old entries `clean` offers to
  delete, always asking first: `id | what | folder | days | note`, for example
  `batch-jobs | Old batch jobs | ~/.batch/jobs | 7 | can be downloaded again`.
  `clean --only <id>` picks one; `clean --days N` overrides the days of all of them.
- `~/.local/share/diskclean/history.tsv`: sizes from past runs (trimmed automatically)
