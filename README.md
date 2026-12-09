# diskclean

A disk space checker and cleaner plus a system monitor for this Mac, written in Rust.
It scans in parallel (about 2.6 million files in under 40 seconds) and shows live CPU,
memory, battery, energy, network, Docker and disk use in the terminal or a desktop window.

## Install

```bash
./install.sh
```

This builds the command into `~/.local/bin/diskclean` and the desktop app into
`~/Applications/diskclean.app` (find it with Spotlight or Launchpad, or drag it to the Dock).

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
| `diskclean live` | Live dashboard: CPU, memory, battery, energy per app, network, Docker, disk |
| `diskclean sys` | One plain-text snapshot of the same, with the top apps for each |

Run `diskclean help` for all options.

## Desktop app (`diskclean app` or diskclean.app)

A native window with the same seven views as `live`, plus graphs you can hover,
sortable tables (click a column), a filter box, Quit buttons (they ask first),
"Show in Finder" for watched places, and buttons to preview and run the safe clean.
It uses about 1 to 5% of one core and about 120 MB of memory.

## Live dashboard (`diskclean live`)

Seven views, switch with `1`-`7` or the arrow keys. Press `?` for all keys.

| View | Shows |
|---|---|
| 1 Overview | What needs attention (plain-language alerts), CPU per core, memory split (apps, wired, compressed, cached), battery, network, disk, top apps by CPU, memory and energy |
| 2 Apps | Every process grouped by app: CPU, memory, energy, disk read/write. `Enter` shows its processes |
| 3 Processes | Single processes with PID and running time |
| 4 Power | Battery state, power flow in watts, health, charger, Low Power Mode, screen sleep, what keeps the Mac awake, battery use by app |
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
3+ days, batch jobs untouched for 7+ days, and the Trash.

Nothing else is deleted. `stale --delete` only removes the folders it lists,
after asking. Read-only folders (common in saved task fixtures) are handled.

## Why space disappears here

- Test runs leave `tmp*` folders in `/var/folders/.../T`. One sweep once left 75 GB.
- Test results get copied to several folders and then forgotten.
- The Docker build cache grows about 1 GB a day while building images.

`diskclean` shows what grew since the last run, so run it often.

## Config

- `~/.config/diskclean/watch.txt`: extra places to watch, one per line, `Label = ~/path` or just `~/path`
- `~/.config/diskclean/stale.txt`: extra folders whose sub-folders `stale` should check
- `~/.local/share/diskclean/history.tsv`: sizes from past runs (trimmed automatically)
