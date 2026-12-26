# Plan: the whole Mac, live, as a town

Status: all 11 steps are built (0.16.0). Still open: the tries with a child in steps 2 and 11.

One thing changed on the way: the first pictures were flat and looked boring. The town,
the machine, the inside of a process and the journeys are now drawn in 3D by a small
renderer of our own on the GPU (`src/gui/stage.rs`), inside the egui window. Section 5
argued against that for speed only; it is there for the looks. What was measured
with it is at the end of section 5.

## The answer

**Three parts that answer three questions, using only data macOS gives without a password.**

| Part | Question | What you see |
|---|---|---|
| **The town** | Who is busy? | Each app is a house, each process a window that lights up when it works |
| **The machine**, under the town | What is the computer doing? | The real parts of the chip, with traffic between cores, memory, GPU, SSD and screen |
| **Journeys** | How does it work? | One thing followed from start to end, such as "I pressed a key" |

The town alone would be a pretty Activity Monitor. The machine and the journeys are what
show how a computer works.

- **Town data:** direct kernel calls (`libproc`, `kqueue`) plus `ps` and `nettop`. All
  530 to 610 processes of the user are read in 1 to 2.3 ms. System processes give less:
  name, parent, CPU, memory, network.
- **Machine data:** the chip's own counters, readable without a password. They showed
  79 GB/s of memory traffic while a test program was copying at that rate.
- **Drawing:** egui is enough. 750 figures at 30 frames a second cost 6 to 14% of one
  core when drawn as one mesh. An empty window at that speed already costs 3 to 8%.
- **Order:** lit windows on today's City buildings, then one journey, then the machine.
  A child tries it right after the first journey, not at the end.
- **Rule that keeps it honest:** nothing moves unless a real counter moved. In a journey,
  every step says whether it was measured or is only explained.

What it can never show with macOS protection (SIP) on: what is in another app's
memory, its real pointers, or what its messages say. Who sends Mach or XPC messages
to whom, and which core each thread runs on, need an admin helper at best.

Evidence labels used below: **[M]** measured on this Mac (M3, 8 cores, 16 GB, macOS
27.2.1), **[D]** from documentation or Apple headers, **[B]** believed, not checked.
Costs are CPU time in the probe; work done by other system services is not included.

## 1. What can be read live

During the probes 728 to 754 processes were running, 533 to 564 of them the user's own.

### Without any extra rights

| Activity | Source | Coverage | Cost per read | Sensible rate |
|---|---|---|---|---|
| Which processes exist, parent, owner | `proc_listallpids`, `PROC_PIDT_SHORTBSDINFO` | 752 of 754 [M] | 0.15 ms [M] | on every start event |
| Process start and exit | `kqueue` `EVFILT_PROC` | accepted for all 729, root ones too [M] | 0.25% of a core [M] | as it happens |
| CPU, threads, page faults, page-ins, system call count, Mach message count, context switches | `PROC_PIDTASKALLINFO` | own processes: all; others: none [M] | 0.3 to 0.4 ms [M] | 2 a second |
| Disk bytes, wakeups, energy, P-core time, real memory | `proc_pid_rusage` v6 | own: all; others: none [M] | 0.5 to 0.9 ms [M] | 2 a second |
| CPU and memory of system processes | `ps` (Apple ships it setuid root) | every process except `kernel_task` [M] | 10 to 27 ms [M] | every 2 s |
| Threads and their state | `PROC_PIDTHREADINFO` | own: about 3,200 threads [M] | 1.6 to 2.3 ms [M] | open app only |
| Open files with path | `PROC_PIDFDVNODEPATHINFO` | own: 5,570 of 5,633 [M] | 9 ms [M] | open app only |
| Pipes and local sockets between processes | `PROC_PIDFDPIPEINFO`, `PROC_PIDFDSOCKETINFO` | own: see "Links" below [M] | 2 ms [M] | every 5 s |
| Disk bytes of the whole Mac | IORegistry `IOBlockStorageDriver` | total only; the part no app explains goes to the town hall [M] | about 10 ms as `ioreg` [B] | 1 a second |
| Network bytes per process | `nettop -P` | all users [M] | about 17 ms per sample [M] | 1 a second |
| Network connections, bytes, owner | `netstat -anv` | all users, 35 owners seen [M] | under 10 ms [M] | every 2 s |
| GPU time per process | IORegistry `AGXDeviceUserClient` | 48 processes [M] | 0.7 ms [M] | 1 a second |
| P and E core load and speed, GPU load | IOReport (private library) | all 8 cores, GPU [M] | 1.1 to 1.4 ms [M] | 1 a second |
| Memory traffic in GB/s: whole chip, P cores, E cores, GPU | IOReport `PMP / DCS BW` (private) | real, see "The machine" below [M] | 2.6 to 3.9 ms for this and the next 3 rows [M] | 1 a second |
| Interrupts by device: SSD, screen, GPU, trackpad | IOReport interrupt counts (private) | counts only [M]; which name is which device [B] | same | 1 a second |
| Frames the screen showed | IOReport `DCP / display stats` (private) | 55 to 63 in about a second [M] | same | 1 a second |
| Bytes through the SSD controller | IOReport `ANS2 / BW Monitor` (private) | whole Mac [M] | same | 1 a second |
| Instructions and cycles per process | `proc_pid_rusage` v6 | own: all; others: none [M] | part of the read above | 2 a second |
| Temperature | HID sensors (private calls) | 35 of 39 sensors [M] | 0.6 ms [M] | every 5 s |
| Heat level macOS acts on | `NSProcessInfo.thermalState` | whole Mac [M] | tiny | every 5 s |
| Windows: owner, place, size | `CGWindowListCopyWindowInfo` | 13 on screen, 108 in all [M] | 0.04 to 0.4 ms [M] | 2 a second |
| App in front | `NSWorkspace` | yes [M] | tiny | 2 a second |
| Who plays sound or uses the mic | CoreAudio process objects | 27 processes listed [M] | not timed | 1 a second |
| Memory pages moved, compressed, swapped | `host_statistics64` | whole Mac [M] | 0.002 ms [M] | 2 a second |
| File changes with path | FSEvents | whole disk, but no process name [M] | 14 ms for 15,193 events in 6 s [M] | as it happens |
| Which app a helper belongs to | `responsibility_get_pid_responsible_for_pid` (private) | 538 of 729; 239 belong to another process [M] | 1.2 ms [M] | on start |

Checked again later with separately written probes, on a busier Mac (802 processes, 606
own): all 606 read in 2.3 ms, 93 to 105 awake in a second, 40 of 40 short programs
caught, `nettop` 0.05 s of CPU for two samples, system processes 0.43 cores against 0.96
for own ones [M]. In one of two `ps` comparisons the total went backwards, cause not
found: match processes by id and start time, and never show a negative rate.

Details that shaped the plan:

- **Starts and exits.** Waiting for the kernel's fork event and then listing processes
  caught 40 of 40 test programs that lived only a few milliseconds, with their parent.
  Checking on a timer missed most of them: 14 of 40 at 5 ms, 3 at 20 ms, 0 at 100 ms [M].
- **System processes matter.** Over 8 s they used 0.30 cores against 0.38 for the
  user's own [M]. Without `ps`, almost half the work would be invisible. macOS checks
  the owner for the detailed calls; name, path and parent are open to all
  ([xnu source](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/kern/proc_info.c)) [D].
- **Most processes sleep.** In one second only about 80 of 530 to 560 own processes used
  any CPU, and 18 to 26 used a P core [M]. This is what makes 750 processes drawable.
- **Links.** 448 of 448 connected pipe ends and 566 of 683 connected local sockets could
  be matched to the other end, giving 35 and 133 pairs of processes. All 15 network
  connections from this Mac to itself were matched too [M]. These are real links.
  How much flows through a pipe or local socket is not reported.
- **Which file.** The position in an open file can be watched: in 2 s it moved for 4
  files in 3 processes [M]. That names the file for plain reads and writes. It misses
  memory-mapped files and reads at a given offset [B].
- **`nettop` is cheap now.** The code calls it the costliest source. Here two samples
  cost 0.02 s of CPU, against 0.52 s for one `top -l 1` [M]. Keeping `top` running is
  better than starting it again: about 0.15 s per sample [M].
- **Energy per process is available directly** (`ri_energy_nj`), so the 30 s `top` run
  for energy may not be needed for own processes. It is likely CPU energy only [B].
- **The machine.** Memory traffic was tested with a program that copied 39.5 GB in a second,
  so 39.5 read and 39.5 written. The chip counter said 79.3 GB/s in total, 40.8 read and
  40.5 written; calm, it said 8.5 [M]. The counters for the P and E cores stop at 32 GB/s,
  so there "32" means "32 or more" [M].
- **Counters rest with their part.** While a part is switched off its memory counter takes no
  readings, so averages must be over all of the time, not only its own readings [M].
- **No Wi-Fi interrupts.** None showed up while pinging the router [M].
- **Chip power is mostly hidden.** IOReport's energy group listed 149 channels, but only
  GPU energy was above zero while the CPU was clearly busy [M]. The Neural Engine channel
  also read zero, which may mean idle or hidden. Per process, only Neural Engine memory
  is visible.

### With a permission the user grants in System Settings

| Permission | What it adds | Worth it? |
|---|---|---|
| Screen Recording | Window titles ([Apple forum](https://developer.apple.com/forums/thread/126860)) [D] | No. Private, and the town does not need them |
| Full Disk Access | Sizes of private app folders, shown as "locked" today [B] | Only for the Disk view |

### With an admin password (root helper). All untested

Without root each of these refused to run here [M], so what they add comes from documentation.

| Source | What it adds | Problem |
|---|---|---|
| Detailed calls as root | Threads, disk bytes, files and links of system processes [D, xnu source] | Needs a helper that is always running |
| `fs_usage` | Each file call with path and process ([man page](https://keith.github.io/xcode-man-pages/fs_usage.1.html)) [D] | Uses the kernel trace facility; heavy when busy [B] |
| `ktrace` / kdebug | Which thread runs on which core, each system call [B] | Raw format, changes between releases [B] |
| `powermetrics` | Power per part, frequencies, per-process wakeups [D] | Its man page calls the power values estimates |
| `eslogger` | Starts, file opens, mounts and more, as events | Also needs Full Disk Access; the man page says it is "NOT API in any sense" ([man page](https://keith.github.io/xcode-man-pages/eslogger.1.html)) [D] |
| `dtrace` | Custom probes | SIP blocks it for Apple's own programs ([Apple](https://developer.apple.com/library/archive/documentation/Security/Conceptual/System_Integrity_Protection_Guide/RuntimeProtections/RuntimeProtections.html)) [D] |
| `lsmp` | Mach port links between processes [B] | Prints a list; no message contents |

### With an entitlement from Apple

An Endpoint Security client gives the best event stream, but it needs an
[entitlement you request from Apple](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.endpoint-security.client),
root and Full Disk Access [D]. diskclean is signed ad hoc, so it cannot carry it [B].
macOS 27 adds `es_new_descendants_client`, which needs neither root nor Full Disk Access,
but it sees only programs started by diskclean itself and still needs the entitlement [D, SDK header].

### Not possible with SIP on

- Contents of another app's memory, its variables and its pointers. The Pointers view
  works only because its demo program is signed to allow it.
- What two apps say to each other over XPC or Mach messages.
- Processes inside a virtual machine, such as Docker's. They are not Mac processes;
  `docker stats` gives numbers per container.

## 2. How deep it goes

| Level | Live and real | Only explained, or not possible |
|---|---|---|
| Apps and windows | Nearly everything | Contents of windows |
| Processes | Full for the user's own, basic for macOS's | Files and disk use of system processes need admin |
| Kernel | Counts: system calls, messages, page moves, interrupts by device | The order of single events, and which thread runs where, need admin |
| Chip parts | Core load and speed, memory traffic, GPU, SSD, screen, heat | Single operations. Neural Engine work read zero, reason unknown |
| Inside a core | Instructions and cycles per process; distance to caches and memory, by our own small test | Cache hits of other apps, single instructions |
| Transistors and electricity | Nothing | A drawing only, always labeled as one |

Two numbers that make the deep levels real [M]:

- The user's own programs ran about 3.7 billion instructions a second in a 3 second sample.
- Fetching data took 1.2 ns from the nearest cache, 5 to 6 ns from the next one and about
  100 ns from main memory. In kid terms: if taking a pencil from your pocket (cache)
  takes 1 second, taking one from the big desk (memory) takes about a minute and a half.

## 3. Which picture

| Idea | True to the data | A kid gets it | 750 processes | Work in egui |
|---|---|---|---|---|
| **Living town** (City, extended) | High: house, window, truck and path each have one real source | High: people work, sleep, move in, move out | High: sleeping processes are dark windows, only about 100 light up | Medium: drawing and layout exist |
| Body with organs | Low: apps are not organs; good only for the whole Mac | High for "brain = CPU" | Low: no place for processes | Medium |
| Factory | High for cores and queues, weak for apps and files | Medium | Medium | High |
| Ocean or space | Low: position and swimming mean nothing | High at first look, then "what is that fish doing?" | High | Low |
| Flow map | Highest | Low: a diagram for adults | Medium: lines tangle | Medium |

What others did:

- [Rusty Aquarium](https://github.com/ollej/rusty-aquarium) turns CPU, processes and disks
  into fish. Charming, but a viewer cannot tell what a fish is doing.
- [Metropolis](https://sourceforge.net/projects/metropolis-systemmon.mirror/) is a terminal
  city: CPU is traffic, memory is building lights, busy processes are signs. Close to this
  idea, but at whole-machine level only as far as its page says.
- [Colony Graphs](https://www.brendangregg.com/ColonyGraphs/cloud.html) draw process trees with
  size as CPU. Good proof that parent links explain a system.
- [psDooM](https://psdoom.sourceforge.net/) shows processes as monsters; shooting one kills it.
  Lesson: a click in a playful picture must never harm a process.
- A [controlled study of cities for software](https://2011.icse-conferences.org/content/software-systems-cities-controlled-experiment.html)
  found people solved tasks more correctly and faster. A
  [study of animated transitions](https://idl.uw.edu/papers/animated-transitions) found they
  can clearly improve understanding. Neither tested children.

**Recommendation: the town, as an extension of City, with the machine below it.** Same place in the menu, same ⌘0.
The whole-Mac level is redrawn; the app level and the inside view stay and gain motion.
A separate view would show the same apps twice with two meanings.

From the other ideas, take one piece each: the factory becomes the machine under the town,
and the flow map's lines are drawn only for the house you point at. No example of the
journeys was found in the tools above.

## 4. How the system maps to the town

```
   sky: clear / hazy / red = heat            sun or battery = power
        o  o   balloons = network
   [house]  [house]  [HOUSE]  [house]        house = app, windows = processes
      \________path________/                 path = real link, on hover
   ===== road: trucks = disk traffic =====
   [warehouse] [warehouse]                   files on disk
   [ town hall ]                             macOS itself
   ~~~~~ stairs down: the machine ~~~~~
```

| In the Mac | In the town | What moves, and from which number | Words on screen |
|---|---|---|---|
| App | House | Height follows memory | "Chrome uses 2.1 GB of space" |
| Process | One window | Lit if CPU time grew in the last sample; brighter for more | "Awake" / "Sleeping" |
| Compressed or swapped memory | Boarded-up floors | From the compressed size | "Packed away to save room" |
| Process starts | A figure walks from the parent's house to its own | Kernel fork event | "Chrome started a helper" |
| Process quits | Its window goes dark and closes | Kernel exit event | "A helper went home" |
| Disk | Trucks to and from the warehouses | One truck is a fixed number of bytes | "Saving" / "Reading" |
| Network | Balloons leaving and landing | One balloon is a fixed number of bytes | "Sending" / "Getting" |
| GPU | Paint splashes on the roof | GPU time grew | "Drawing pictures" |
| Sound, microphone | Music note, ear | CoreAudio says playing or recording | "Playing sound" / "Listening" |
| App in front | Flag on the house | Front app changed | "You are here" |
| Link between processes | Path between houses | Line only; dots only where bytes are known | "These two are connected" |
| Mach messages | Number on the mailbox | Count per second, with no direction | "Got 40 messages" |
| Battery | Water tower level | Battery percent | "Battery 80%, 3 h left" |
| Heat | Sky color | macOS heat level | "The Mac is warm" |
| Kernel and system processes | Town hall | `ps`, plus the CPU that no process explains | "macOS keeps things running" |
| Memory pressure | Fields around the town fill up | macOS pressure level | "Getting crowded" |

**The machine, under the town.** A simple floor plan of the chip. Its parts are real; their
places are drawn for clarity, not copied from the silicon, and the view says so.

```
   [keyboard, trackpad]              [screen]
          | knock                       ^ frames
   [4 fast workers] [4 calm workers]  [painter = GPU]
          \\ ______ traffic _______ //
             [ desk = main memory ]
                     |
             [ warehouse = SSD ]
```

| Part | In the picture | What moves, and from which number | Words on screen |
|---|---|---|---|
| P and E cores | 4 fast and 4 calm workers | Tool speed is that core's load | "Fast workers" / "Calm workers" |
| Caches | Pockets of each group of workers | Nothing live; size and distance from our own test | "Pockets: very close, very small" |
| Main memory | One big desk | How full it is; carts to each part follow its GB/s | "Everyone fetches from this desk" |
| GPU | Painter | GPU load and its memory traffic | "Paints the screen" |
| SSD | Warehouse | Bytes through its controller | "Far away, never forgets" |
| Interrupt | A knock on the door | Count per device each second | "The keyboard needs help" |
| Screen | Picture frame | Frames shown | "60 pictures a second" |

Clicking a house in the town marks its share here where macOS gives one (CPU, instructions,
GPU, disk). Memory traffic has no share per app, and the view says that.

**Journeys.** Short, slowed down, one step at a time. Each step has a badge: *measured now* or
*explained*. Nothing is recorded: the key journey starts only from a key pressed in
diskclean's own window, and shows that a key was pressed, never which one.

| Journey | Steps | Measured | Only explained |
|---|---|---|---|
| **I pressed a key** | keyboard, knock, macOS, diskclean, painter, screen | when macOS stamped the key, when diskclean got it, when its picture was handed over [B, first thing to check] | the way through the kernel; the moment the screen lights up |
| **I saved a file** | app, macOS, desk, warehouse | 1 MB: 0.15 to 0.18 ms to hand it to macOS, 3.0 to 3.8 ms until it is safe on the SSD [M] | what the SSD does inside |
| **I started a program** | parent, macOS, new house, first work, gone | 1.5 to 1.9 ms from start to finish for a tiny one [M] | loading of its code from disk or memory |
| **How far is the data?** | pockets, desk, warehouse | 1.2 ns, about 100 ns [M]; the SSD's average read, 0.26 ms since boot [M] | why closer is smaller |

All measured steps use diskclean itself or a small test program it starts. For other apps the
same path is explained, not timed.

**Zoom levels**

0. **Machine:** the stairs down from the town, or one key.
1. **Whole Mac:** the town. At most 60 houses; the rest stand together as "small ones"
   with their count and total. Labels only on the biggest and the busiest.
2. **App:** one building per process (today's app city), with threads as lit floors, paths
   between helpers, and the open files that are being read or written now.
3. **Process:** plain card: what it is, who started it, awake threads, files, links, energy.
4. **Inside:** today's memory map. For real pointers, a link to the Pointers demo that says why.

**Hidden by default:** process ids, system call counts, page faults, P/E split, addresses,
file paths, remote hosts. A "Show details" switch adds them. Remote hosts are never looked
up by name on their own, because that would send data out.

**Staying honest**

- No idle animation. If no counter moved, the town stands still, and that is correct.
- One truck or balloon always has a printed size, as City does now. If the scale changes,
  the legend says so.
- A small "?" lists what is seen as it happens (starts and exits), sampled (CPU, memory, bytes),
  counted without direction (messages) and not visible (contents, inside of VMs).
- Two sizes are never compared on different scales without saying so. Memory and disk
  keep their own scales.
- A house whose details macOS does not give has frosted windows: "macOS keeps this private".
- Journeys carry a badge on every step, and the slow-down factor is printed ("5,000 times slower").
- Slowed-down motion is called that: a program that lived 3 ms walks for a second,
  and the text says "was here for a moment".

## 5. Can egui draw it?

Yes. Probe: a 1040 x 780 window with egui 0.38 and its default wgpu renderer, 30 labels,
100 moving dots, one figure in ten moving. Lowest and highest of four runs
(the last one was cut off before its final cases) [M]:

| What is drawn | 30 frames a second, % of one core | GPU busy |
|---|---|---|
| Empty window | 3.3 to 8.4% | 2 to 3% |
| 200 figures as separate shapes | 6.5 to 17.1% | 4% |
| 750 figures as separate shapes | 9.6 to 23.4% | 5 to 6% |
| 750 figures in one mesh | 5.6 to 14.1% | 4% |
| 750 pictures from one texture | 3.6 to 11.3% | 3 to 4% |
| 5,000 pictures from one texture | 3.2 to 12.0% | 3 to 4% |

At 60 frames, 750 figures in one mesh cost 5.8 to 22.8%; at 15 frames 6.2 to 7.4%.
The same drawing costs two to three times more CPU time on a calm Mac than on a busy one,
probably because it then runs on slower E cores or at a lower speed [B]. The higher
numbers are the ones to plan with.

Building and splitting the shapes alone, with no window: 0.73 ms a frame for 750 figures as
shapes, 0.17 ms as a mesh, 0.43 ms for 2,000 as a mesh [M].

What follows:

- Most of the cost is showing a frame at all, not the figures. A custom GPU path inside
  egui pays the same base cost. At best it saves the gap between "empty" and "mesh",
  about 2 to 6% of a core, for a lot more code. **Not worth it.**
- SceneKit, Metal or a web view would add a second drawing system, and a web view its own
  processes. Not measured; there is no need shown for them.
- Draw the town as **one mesh**, not hundreds of shapes. Keep text few and cached.
- 30 frames while something travels, 15 when only lights change, none when still or hidden.

**Budget for the whole app, data included: at most 20% of one core while things travel
(15 drawing, 5 data), 10% when only lights change, 0 when hidden.** For comparison, City
now costs about 9% and Pointers about 12%.

**Measured with the 3D renderer** (release build, 10 s each, % of one core) [M]:

- City 10.6%, Overview 4.3%, WindowServer about 3%, with the display on. This was the first
  3D version, before the link lights, signs and tour.
- 0.16.1 on a busy Mac (load about 10), with the display asleep: City 11.1%, inside a process
  10.9%, machine 7.5%, journey 7.8%, Overview 4.3%. The budget above still has to be checked
  with the display on.
- Memory of the open City: 91 to 95 MB, and it did not grow in a minute.
- 0.16.2 no longer starts `top`. Compressed memory and the CPU time of system processes come
  from the kernel's own books (`sys::books`), about 1 ms for all processes. City for a minute,
  display asleep, everything it starts included: 14.6% of a core before (app 7.6%, tools 5.9%,
  `nettop` 1.1%), 10.3% after (7.2%, 2.2%, 0.9%).
- The other views of 0.16.2, measured the same way for 22 s, tools included: inside a process
  5.5%, machine 3.8%, journey 3.3%, Overview 3.2%, Power 3.0%.
- 0.17.0 with the display on, tools included, a busy evening on battery: City 14 to 21%,
  machine 12%, inside a process 10%, journey 8%, Overview 6%, Power 5%. Memory of the open
  City: 370 MB, most of it for drawing; 290 MB since the buffers that live for one picture no
  longer take any. It does not grow in a minute.
- Watts per app cost about 0.7% of a core: every 5 s one `ioreg` for the GPU time.
- 0.17.1 against 0.17.0, both open at the same time on a very busy Mac with the display asleep,
  tools included: City 13.7% -> 9.3% (8.0% while another window is in use), Overview 6.1% ->
  3.2%, Power 5.8% -> 2.9%. Not yet measured with the display on.
  - `sysinfo` copied the arguments and environment of every process each second. `procs.rs`
    asks for the whole list in one call and for the program file only once.
  - GPU time, memory and pressure come from the kernel, not from `ioreg`, `vm_stat`, `sysctl`.
  - News from a feed joins the next picture. `request_repaint` drew two extra ones each time.
- `nettop` first took more than a whole core, because it had no terminal to read keys from. With
  one it costs about 1.5%. It ends when the app quits or is killed; a test checks that.

## 6. Ways to build it

| Option | Adds | Risk and upkeep |
|---|---|---|
| **A. No extra rights** | Everything in the first table | Private calls (IOReport, sensors, responsible app) can break with a macOS update; each must be able to fail alone |
| B. A plus permissions | Window titles, private folder sizes | Scary prompts for little gain |
| C. A plus admin helper | Files by name for every app, thread to core, details of system processes | A root program on the user's Mac: needs review, updates, an uninstall path. Trace output changes between releases. More CPU |
| D. Endpoint Security | Exact event stream | Apple must approve it; paid developer account, notarizing, and C's risks too |
| E. SIP off | More tracing | Weakens the whole Mac. Never |

**Recommendation: A.** It already sees every process, nearly every start, network for all
processes and disk for the user's own. Leave a clean seam (one `LiveSource` type that fills the same data) so C can be
added later as an opt-in without touching the drawing. Whether `SMAppService` accepts an
ad hoc signed root helper is untested; Apple's page says registration needs the user's approval
([SMAppService](https://developer.apple.com/documentation/servicemanagement/smappservice)).

## 7. Build steps

Each step can ship alone. Budgets are for the whole app with the view open, data included,
in % of one core, measured over 30 s on a calm Mac. `cargo test` must stay green, and each step
gets a screenshot with the existing `DISKCLEAN_SHOT` hook.

**Step 1. Lights on.** Done. The smallest step that feels alive.
- *See:* every City building has one window per process, and windows light up as the
  processes really work. Hover says "7 of 24 awake".
- *Data:* `PROC_PIDTASKALLINFO` and `proc_pid_rusage`, 2 a second; `ps` every 2 s for system processes.
- *Files:* `src/sys.rs` (calls), new `src/live.rs` (collector thread and rates), `src/main.rs`, `src/gui/city.rs`.
- *Test:* a busy test child lights up and a sleeping one does not; counters that wrap (they
  are 32-bit) or reused process ids give no spikes; no change means no repaint.
- *Budget:* 10%, of which data 2%. Redraws at 15 frames.

**Step 2. First journey: "I pressed a key".** Built; the test with a child is still open.
- *See:* press Space in the view and follow it from the keyboard to the screen in slow motion, with
  the real times of this press.
- *Data:* the event's own time stamp, the time diskclean got it, the time its picture
  was worked out, and the time the GPU was done with it.
- *Files:* new `src/gui/journey.rs` (steps, badges, player), `src/gui.rs`, `src/gui/city.rs` (button).
- *Test:* first check that the time stamps can be read; if not, start with "I saved a file", which is
  already measured. Times are in order and never negative; each step has a badge and a source.
- *Then:* let a child try it, and write down what they think is happening. If the idea does not
  land, change it here, before the bigger steps.
- *Budget:* 12% while playing, 0 extra otherwise.

**Step 3. The machine.** Built.
- *See:* the floor plan: cores, desk, painter, warehouse and screen, with traffic between them.
- *Data:* IOReport (core load and speed, memory traffic, GPU, SSD, interrupts, frames), 1 a second.
- *Files:* new `src/chip.rs` (IOReport calls), new `src/gui/machine.rs`.
- *Test:* a program that copies a known amount of memory shows that rate, give or take 10%; a missing
  or renamed counter hides its part with a note and nothing else breaks.
- *Budget:* 14%, of which data 2.5%.

**Step 4. Moving in, moving out.** Built.
- *See:* new processes walk out of their parent's house, and ones that quit leave. A one-line
  ticker says what happened in plain words.
- *Data:* `kqueue` fork and exit events, then a process list. Many at once become one group ("+30").
- *Files:* `src/live.rs`, `src/gui/city.rs`.
- *Test:* start 40 very short programs, expect 40 starts with the right parent; a storm of
  1,000 fake events stays under the figure limit.
- *Budget:* 13%, of which data 2.5%. At most 20 frames, as City now, until step 5.

**Step 5. One mesh, one town.** Built, in 3D.
- *See:* the new whole-Mac picture: houses, road, town hall, "small ones", smoother motion.
- *Data:* as before, plus the responsible app to put helpers in the right house.
- *Files:* new `src/gui/town.rs` (whole Mac), `src/gui/city.rs` (keeps the app level), `src/monitor.rs` (grouping).
- *Test:* fake town of 60 houses and 2,000 processes builds in under 1 ms; clicks hit the right
  house; houses keep their lots; a replay file makes screenshots repeatable.
- *Budget:* 17%, now at 30 frames while something travels.

**Step 6. Balloons and trucks.** Built.
- *See:* network as balloons, disk as trucks, each with its printed size.
- *Data:* one `nettop` left running while the view is open; disk bytes from step 1.
- *Files:* `src/live.rs`, `src/monitor.rs`, `src/gui/town.rs`.
- *Test:* download and write a known number of bytes to and from this Mac, expect the right
  number of balloons and trucks, give or take one; `nettop` ends when the view closes.
- *Budget:* 19%, of which data 4.5%.

**Step 7. Sky and signs.** Built.
- *See:* heat in the sky, battery tower, the front app's flag, music notes, GPU paint.
- *Data:* thermal state, battery, window owner, CoreAudio, IORegistry.
- *Files:* `src/sys.rs`, `src/live.rs`, `src/gui/town.rs`.
- *Test:* each source made to fail on purpose leaves the rest of the town working; parsers run
  on saved output in `src/testdata/`, with private names removed.
- *Budget:* 20%, of which data 5%.

**Step 8. Paths.** Built.
- *See:* point at a house to see who it is connected to and who started it. Clicking a path explains it.
- *Data:* pipes, local sockets and local network connections, every 5 s and on hover.
- *Files:* `src/sys.rs`, `src/live.rs`, `src/gui/town.rs`.
- *Test:* two test programs joined by a pipe, a socket and a local connection show three links; no
  link is drawn when the other end is unknown.
- *Budget:* 20%; paths cost data only while the view is open.

**Step 9. Go inside.** Built.
- *See:* the app level gains threads, live files and paths; the process card explains itself in plain words.
- *Data:* threads, open files and file positions, for the open app only, 2 a second.
- *Files:* `src/gui/city.rs`, `src/gui/memmap.rs`, `src/live.rs`.
- *Test:* a test program reading a big file shows that file as "being read".
- *Budget:* 17%; only one app is drawn, but its threads and files are read.

**Step 10. More journeys.** Built.
- *See:* "I saved a file", "I started a program" and "How far is the data?".
- *Data:* small tests run once, on click, by diskclean itself; each under a second.
- *Files:* `src/gui/journey.rs`, new `src/probe.rs`.
- *Test:* memory is slower than cache on every run; the test file is always removed.
- *Budget:* one core for under a second, on click only.

**Step 11. Kid mode and honesty panel.** Built; the second try with a child is still open.
- *See:* big words, few labels, a guided "What is happening?" tour, the "?" panel, and a
  still version for people who turn motion off in macOS.
- *Files:* `src/gui/town.rs`, `src/gui/keys.rs`, `README.md`.
- *Test:* every moving thing has a plain sentence and a named source (a table in code that a
  test walks); then a second try with a child, on the whole view.
- *Budget:* no change.

**Later, only if wanted: admin helper** behind the `LiveSource` seam (option C).
It would add the order of single kernel events and which thread runs on which core.

**Later, deeper: inside a core.** A teaching view of how one instruction runs, down to a drawn
transistor. The program would be our own demo, stepped slowly like the Pointers view. Everything
below "instructions and cycles" is explained, not live.

## 8. What is still unknown

- Whether the time stamp of a key press can be read from egui's window, and how exact it is.
- Whether the built-in keyboard uses the same interrupts as the trackpad. The trackpad's follow
  pointer movement one to one [M].
- Whether the chip counters keep their names on other Macs or after a macOS update.
- Root tools, permissions and any helper: read about, not run.
- Behavior on other Macs. Intel and other chips have different core, GPU and sensor names.
- Cost of long use on battery. Probes ran for seconds.
- Work that `nettop`, FSEvents and the GPU list cause in other system services.
- Whether start events keep up on a very busy Mac (thousands of starts a second).
- Whether children read the picture as meant. Steps 2 and 11 test that.

## Decisions for the owner

1. May the town replace City's whole-Mac level? Recommended: yes.
2. May it use private Apple calls, knowing an update can break them? The whole machine level
   depends on them, and so do temperature and helper grouping. Recommended: yes, with each
   one optional.
3. Is an admin helper ever wanted, for file names and thread-to-core? Recommended: not now.
4. Is up to 20% of one core fine while the town is open and busy? City now takes about 9%.
   A calmer town at 15 frames would stay near 12%.
