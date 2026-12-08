<p align="center"><img src="assets/logo.svg" alt="hog" width="240"></p>

# hog

[![CI](https://github.com/shellmayr/hog/actions/workflows/ci.yml/badge.svg)](https://github.com/shellmayr/hog/actions/workflows/ci.yml)

Find out what hogs your disk. A fast TUI that shows where the space went.

```
hog            # scan the whole disk
hog ~          # scan one folder
hog --fresh    # ignore the saved result and scan everything again
hog -d 8 ~     # give 8 folder levels their own row instead of 6
```

## How it reads the disk

- On macOS it lists folders with `getattrlistbulk`, which returns the type, allocated
  size and link count of hundreds of entries in one syscall. Other filesystems fall back
  to `readdir` plus `lstat`.
- Folders are scanned in parallel. The kernel is the limit at about 150k files per second
  on Apple silicon, about 5x faster than `du` (see [Benchmarks](#benchmarks)).
- Sizes are allocated bytes, the same as `du`. Compressed, sparse and cloud-evicted files
  count for what they hold on disk. Hard links count once.
- Only folders get a row, to a depth of 6 by default. Files are summed into their folder.
  Deeper folders, `node_modules`, `.git` and build output get rows when you open them.
- `/Volumes`, other mounted filesystems and `/System/Volumes/Data` (a second path to the
  same data) are skipped.

## Repeat runs

The first whole-disk scan takes about 90 seconds for 13 million files. hog saves the folder
tree under `~/Library/Caches/hog` together with the FSEvents id of that moment. The next run
asks the macOS change log which folders changed since, and rescans only those. A repeat run
after a few minutes of work takes one or two seconds.

The header says what happened: "up to date: 18 changed folders rescanned in 1.5s · full scan
2 h ago". If the change log no longer reaches back to the saved id, hog scans everything
again. `--fresh` forces that.

## Benchmarks

A home folder with 2.0 million files and 320 GB, on an M1 with 8 cores, macOS 15.6, warm
file-system cache, measured with [hyperfine](https://github.com/sharkdp/hyperfine): one warmup
and three timed runs per tool. Every tool sums allocated bytes and stays on one file system.

First run: every tool scans everything; hog runs with `--fresh`.

| tool | command | mean time | vs du | memory |
| --- | --- | ---: | ---: | ---: |
| du | `du -sx ~` | 51.4 s | 1.0x | 24 MiB |
| ncdu 2.9.2 | `ncdu -x -t8 -0 -o /dev/null ~` | 22.6 s | 2.3x | 122 MiB |
| dust 1.2.8 | `dust -x -P -n 20 ~` | 17.1 s | 3.0x | 791 MiB |
| gdu 5.39.0 | `gdu -x -n -p ~` | 16.6 s | 3.1x | 57 MiB |
| diskus 0.9.0 | `diskus ~` | 15.8 s | 3.3x | 46 MiB |
| dua 3.1.1 | `dua -x ~` | 13.9 s | 3.7x | 29 MiB |
| pdu 0.24.1 | `pdu --max-depth=2 ~` | 13.6 s | 3.8x | 17 MiB |
| **hog** | `hog --bench --fresh ~` | **10.0 s** | **5.1x** | 42 MiB |

Repeat run: hog resumes from its saved tree and rescans the folders FSEvents reports as
changed. The other tools keep nothing between runs, so their repeat run is another full scan.

| hog repeat run | mean time | range |
| --- | ---: | ---: |
| nothing changed | 0.40 s | 0.08 – 0.81 s |
| after changing one file | 0.50 s | 0.11 – 1.76 s |

That is about 30x faster than the fastest full scan and 100x faster than `du`. The spread comes
from other programs writing to the home folder between runs, mostly under `~/Library`.

To check these numbers on your own machine:

```
hyperfine -N -i --warmup 1 --runs 3 "du -sx $HOME" "dua -x $HOME" "hog --bench --fresh $HOME"
hyperfine -N -i --runs 5 --prepare 'sleep 2' "hog --bench $HOME"
```

Add `--prepare 'sync && sudo purge'` to start every run with a cold cache.

## What grows back

Every run also records the size of each folder row of 20 MB or more, in a history file next
to the tree cache. The "since last" column shows how much a folder gained or lost since the
previous run. A folder that shrank by a fifth or more after a clean-up and then grew most of
it back gets a ↻ marker with the number of times that happened. Press `g` for the list of
these folders, biggest regrowth first, followed by the folders that grew most since the last
run. hog keeps one sample per folder per day: runs within a day of the last sample update it.

## Background checks and notifications

`hog check` scans without the TUI, resumes from the saved tree, updates the history, and
reports folders that grew back after a clean-up. Each regrow cycle is reported once.

```
hog check                  # print what grew back, at least 500 MB per cycle
hog check --min-mb 200     # lower the bar
hog check --notify         # also post a macOS notification per folder
hog check --json           # {"root":"/","size":…,"alerts":[{"path":…,"size":…,"regrown":…,"cycles":…}]}
```

`hog agent install` registers a launchd job that runs `hog check --notify` once a day
(`--every 12` for every 12 hours). `hog agent uninstall` removes it. The job runs the hog binary that
installed it, so run this from the installed `hog`, not from a build folder.

For a menu bar app, call `hog check --json` on a schedule, or link the `hog` library crate:
`scan::Scanner` does the scanning and resume, `history::History::new_alerts` gives the
alerts, and `cache::file_for` points at the shared cache files, so the app and the TUI see
the same history.

## Keys

| key | action |
| --- | --- |
| `↑` `↓` `j` `k` | move |
| `⏎` `→` `l` | open the folder |
| `⌫` `←` `h` | go up |
| `o` | show the folder in Finder |
| `e` | list the folders hog could not read |
| `g` | list the folders that grow back after a clean-up |
| `q` | quit |

If the header shows unreadable folders, give your terminal Full Disk Access in
System Settings → Privacy & Security, then start hog again.

## Install

```
cargo install --path .
```
