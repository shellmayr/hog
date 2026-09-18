# hog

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
  on Apple silicon, about 7x faster than `du`.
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

## What grows back

Every run also records the size of each folder row of 20 MB or more, in a history file next
to the tree cache. The "since last" column shows how much a folder gained or lost since the
previous run. A folder that shrank by a fifth or more after a clean-up and then grew most of
it back gets a ↻ marker with the number of times that happened. Press `g` for the list of
these folders, biggest regrowth first, followed by the folders that grew most since the last
run. Runs within five minutes of each other count as one.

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
