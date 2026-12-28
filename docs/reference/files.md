# Files and directories

Everything QuickRust keeps on disk: its home directory, its cache, what it writes into a repository, and how long records are kept.

QuickRust creates its directories with mode 0700. Paths below use the default home, `~/.qrust`; `QRUST_HOME` moves all of it.

## QuickRust's home

| Path | Content | Deleting it |
|---|---|---|
| `~/.qrust/bin/` | QuickRust (`qrust`, `qrust-rustc-wrapper`): links to a package manager's installation, or QuickRust's own copies when an archive or a source build set it up; `cargo` and the toolchain programs as links to `qrust` ([Commands](commands.md#toolchain-programs)); programs `qrust install` installed | the links are recreated by the next command; installed programs are lost |
| `~/.qrust/config.toml` | the user's QuickRust configuration ([Configuration](configuration.md)) | yours |
| `~/.qrust/setup.json` | what `qrust setup` did: where it installed, the package manager's installation it links to (`installed_by`), which shell files it changed, what it imported, and the digest of every QuickRust binary it or `qrust self update` installed (so an update recognises the proxies an earlier release made, which on Windows are copies of it); read by `qrust doctor`, `qrust self update` and `qrust self uninstall` | `qrust setup` writes it again |
| `~/.qrust/env`, `~/.qrust/env.fish` | the scripts the shell startup files source to put `~/.qrust/bin` first on `PATH` | `qrust setup` writes them again |
| `~/.qrust/installs.json` | what `qrust install` installed, by root and package (`qrust install --list`) | use `qrust uninstall` instead |
| `~/.qrust/toolchains/` | the Rust toolchains QuickRust installed (`qrust toolchain list`); `channels.json` says which release each channel names, the default, and the linked toolchains | use `qrust toolchain remove`; a deleted toolchain is installed again on its next use |
| `~/.qrust/cargo/` | QuickRust's Cargo home: `config.toml`, `credentials.toml` (mode 0600), the registry index and sources, git checkouts | the registry and git directories are downloaded again; `config.toml` and `credentials.toml` are yours |
| `~/.qrust/workspaces/<id>/` | per workspace: `workspace.json` (its root), `sessions/` (run records), `events/` (raw rustc events and stored output), `runs/` (analysed reports), `index/units.json` (last known unit fingerprints), `benchmarks/`, `remediations/`, `restore/` (journals of benchmark edits in progress, with the source files' originals; not history) | history is lost, and with a journal in `restore/` the original of a source file a benchmark edited. A collection removes the store of a workspace that is gone ([Histories of workspaces that are gone](#histories-of-workspaces-that-are-gone)) |
| `~/.qrust/workspaces/<id>/prebuilt/` | stamps of builds that succeeded in a terminal: the files each depended on, with sizes and times (at most 32 per workspace) | the next build asks Cargo |
| `~/.qrust/active/` | one file per running session | only while no QuickRust command runs |
| `~/.qrust/cargo-runs/` | one empty file per QuickRust process that may be running a Cargo with QuickRust's Cargo home, named by its process id, and the `.lock` they are written under. A toolchain program QuickRust runs by its name (`rust-analyzer`, `rustfmt`, …) has none: a Cargo it runs is QuickRust's `cargo`, which has its own, so an editor's rust-analyzer does not keep Cargo's clean from running; a collection runs Cargo's clean only while none of them is running ([Collection](#collection)). A file whose process is gone holds nothing and is removed by the next command or collection. A command that cannot write its file stops before it runs Cargo. `.cleaning` is there while a collection runs Cargo's clean: when it began and which Cargo home it cleans ([Ending a collection](#ending-a-collection)) | only while no QuickRust command runs |
| `~/.qrust/linker/ld` | a link to the `wild` in use ([Fast mode](fast-mode.md#linker)) | recreated by the next build |
| `~/.qrust/self-update.json` | what the checks for a newer QuickRust found ([Update QuickRust](../how-to/install.md#know-when-there-is-a-new-release)): when the last one started, the registry and channel it read, the newest release there, why the last one did not finish if it did not, and when a newer release was last told; read by builds, `qrust self check` and `qrust doctor` | a check starts after the next build |
| `~/.qrust/self-update.log` | the output of the last background check | written again by the next one |
| `~/.qrust/notices/` | markers of notes shown once or once an hour | the notes are shown again |
| `~/.qrust/cache/` | QuickRust's cache (below), unless `qrust cache move` put it elsewhere | see below |
| `~/.qrust/cache.json` | where QuickRust's cache is, when `qrust cache move` put it elsewhere ([Where the cache is](#where-the-cache-is)) | the cache is `~/.qrust/cache/` again, and the moved one is left where it is |
| `~/.qrust/cache.lock` | held, shared, by every QuickRust command while it uses the cache, and exclusively by `qrust cache move` | recreated by the next command |
| `~/.qrust/cache-move.json` | a move of the cache under way | only while no move runs |

`<id>` is the first 16 hexadecimal digits of the SHA-256 of the workspace root's canonical path.

## Where the cache is

The cache is `~/.qrust/cache/` unless `qrust cache move DIR` moved it ([Commands](commands.md#storage)): every command after the move, and the compiler wrapper under it, uses it in `DIR`. Nothing in it is lost or rebuilt: build directories stay as fresh as they were, and the artifact cache keeps every entry. A binary that QuickRust's compiler driver links again from the objects of its last compilation is compiled in full once, at its next rebuild, because those objects are named by where they were.

- On the cache's own disk, the move renames it. To another disk, it copies the cache, then removes the old one. The copy keeps each file's modification time and permissions, symbolic links as links, and files the artifact cache shares with build directories as one file. A symbolic link into the cache by its absolute path is pointed at the same thing where it went. A copy that does not fit is not started.
- The cache's bounds (`cache.max-size`, `cache.min-free`) are of the disk it is on. The count the old disk's bounds went by is dropped, and the cache is counted again on its new disk. Cargo's downloads stay in `~/.qrust/cargo/`: they count towards `cache.max-size`, and when the cache is on another disk, removing them frees none of its space.
- Every QuickRust command holds `~/.qrust/cache.lock` while it uses the cache. A move waits for them, saying which are running; a command that starts during a move waits for it, then uses the cache where it went.
- A move that stops half way (the machine loses power, the process is killed) is finished or undone by the next QuickRust command that runs alone; `~/.qrust/cache-move.json` records it until then.
- `~/.qrust/cache.json` names the cache's directory. When that directory is missing (on a disk that is not mounted), every command that needs the cache stops and says so, rather than build into a new, empty one, and `qrust doctor` reports it. Mount the disk, or move the cache elsewhere, where it starts empty.
- Paths into the cache change: `qrust path` prints a workspace's new target directory. A program that kept one from before the move finds it gone.

Exported reports write the cache's directory as `$QRUST_CACHE`.

## QuickRust's cache

Everything in QuickRust's cache can be rebuilt or downloaded again. QuickRust keeps it within `cache.max-size` and leaves `cache.min-free` of its disk free ([Configuration](configuration.md#keys)), removing what frees the most for how long it has gone unused ([Collection](#collection)).

| Path | Content |
|---|---|
| `builds/<name>-<id>/` | each workspace's target directory (`qrust path`): Cargo's build output. `<name>` is the workspace directory's name (at most 24 characters; other than letters, digits, `-` and `_` replaced by `_`) |
| `builds/<name>-<id>.<variant>/` | the target directory of a [build variant](configuration.md#keys) of that workspace (`build.variant`), with a record and a lock of its own like any build directory |
| `builds/<name>-<id>.hold-<pid>` | a hold on that build directory by the running process `<pid>` (`qrust path --hold-for`); once the process is gone it holds nothing, and the next hold or the next collection removes it |
| `builds/<name>-<id>.json`, `builds/<name>-<id>.lock` | which workspace a build directory belongs to and when it was last used; the lock a command holds while it uses the directory |
| `builds/<name>-<id>/qrust-bench/` | benchmark and experiment build directories, each with a `.qrust-owned` marker and its own artifact cache (`.qrust-artifacts/`) |
| `artifacts/` | the artifact cache |
| `drivers/<commit>-<host>-<source>/` | QuickRust's compiler driver for one compiler, toolchain and driver source (`qrust driver status`); `failed/` keeps the report of each crate it failed on |
| `drivers/could-not-build/<commit>-<host>-<key>` | why the driver could not be built for one compiler, toolchain and QuickRust version: builds do not try again while it is there (`qrust driver status` shows it, `qrust driver build` tries again) |
| `src/` | sources of programs being or having been installed: crates copied from QuickRust's Cargo home (their published lockfile kept as `.qrust-published.lock`) and `--git` clones; `<copy>.lock` while an install uses one |
| `downloads/` | toolchain archives being downloaded (resumed after an interruption) |
| `memo/rustc/` | each compiler's `rustc -vV`, asked once per binary |
| `memo/roots/` | which workspace a directory belongs to, as `cargo locate-project` said (asked again when a `Cargo.toml` from there up changes) |
| `collected/<name>-<id>.json` | that a collection removed this build directory: when, why and how much. The workspace's next command says so in a `NOTE` and removes it; it goes with its workspace, or after 30 days unread |
| `tmp/` | what a collection is deleting; renamed here first. What a collection that was ended left here goes at a later collection, once it is an hour old |
| `usage.json` | the cache's last count, the disk's free space then, what collections removed that the volume's snapshots keep, by snapshot, and, when the work in hand kept the cache above its size, when the first of it leaves `cache.working-window` (`window_ends_ns`); a count QuickRust cannot write fails the collection, and one of an older format is no count (the next collection counts again) |
| `gc-log.jsonl` | one line per collection (the last 200): by kind and reason, how many things went and their bytes; the build directories and program sources that went, by path; Cargo's summary, or why Cargo's downloads were left; the free space it started from and its goal; and, when it ended short of its goal (`unmet`), what it kept and why (`left`: build directories, sources and Cargo's downloads by path, the rest counted by kind and reason) |
| `gc.lock` | held by a running collection |

### Collection

A collection removes, in this order:

1. whatever nothing can use any more: build directories of workspaces that are gone, drivers of toolchains that are gone, day-old driver directories in which no driver was built, records of drivers that could not be built kept by another QuickRust version, week-old unfinished downloads, month-old memos, leftovers in `tmp/`;
2. while the cache is above `cache.max-size` or the disk below `cache.min-free`: build directories, artifact entries and sources of installed programs, until the cache is under 90% of `cache.max-size` and the disk has 125% of `cache.min-free` free. Each is weighed by its size times the time since it was last used, and the heaviest goes first: a 4 GiB directory unused for an hour goes before a 100 MiB one unused for two, and things of one size go oldest first. The work in hand (below) goes last, and only for the disk's free space or `qrust gc --to`;
3. crates and git checkouts downloaded into QuickRust's Cargo home, removed by Cargo itself (`cargo -Zgc clean gc`): by Cargo's usual ages at every collection and, while the bounds are still exceeded, those unused for a month, a week, a day, and `cache.working-window` in turn. Those used within the window are part of the work in hand (below). For the bounds, downloads go only where all that may go is at least a tenth of the room still needed; less would bring the cache no nearer to its bounds, and the next builds would download them again. Only while no QuickRust command is running a Cargo (`~/.qrust/cargo-runs/`). Otherwise they are left for the next collection, which `qrust gc` and `qrust cache status` report. Cargo's clean deletes its records of registries it does not find in the Cargo home, such as the temporary one `cargo package` builds against, and a running Cargo that holds one of those records stops with an internal error. A command that starts while Cargo's clean runs waits for it and says so.

A collection counts what it frees itself and does not measure the disk again until it ends: other programs write to the disk meanwhile, and a snapshot keeps the blocks of every file that changed before it was taken. On macOS, QuickRust lists the snapshots of the cache's APFS volume, Time Machine's hourly local snapshots among them. A removed file that last changed (by its status change time) before the newest of them is kept by it. What a collection removed that a snapshot keeps is recorded in `usage.json` under that snapshot and counted as free, before and after commands and by the next collection, while that snapshot exists. That lasts a day at most, the life of a Time Machine local snapshot. Whatever else the disk does not show was used by other programs, and the disk's own figure counts. QuickRust sees no snapshots on Linux or Windows: a cache that a btrfs or ZFS snapshot covers is collected by the disk's figure alone.

The work in hand is a build directory whose workspace is still there and that a command used within `cache.working-window` (8 hours by default). A collection does not remove it to bring the cache under `cache.max-size`: it removes it only while the disk is below `cache.min-free`, or while the cache is above the size `qrust gc --to` asks for, and only after everything outside the window. So the build directories of workspaces that build at once on one machine stay between their builds, even when together they are above `cache.max-size`; the disk's free space bounds them. A collection that the work in hand leaves above the size prints a `kept` line for each such directory (`the work in hand: used 2 hours ago, within the 8 hours of cache.working-window`), and is due again for the size only once the cache has grown by a tenth of `cache.max-size` more, or the first of that work has left the window.

The crates and git checkouts used within the window are kept in the same way, so what was downloaded for the work in hand stays as long as that work does, and its builds need no network. Only for the disk's free space or for `qrust gc --to` does Cargo remove those unused for an hour, then 15 minutes.

Never removed: anything used in the last 15 minutes; a build directory a QuickRust command holds or a Cargo holds a lock in; a build directory a running process holds (below); a source an install holds; an artifact entry whose files a build directory in use, or the work in hand, links. A QuickRust command that cannot lock its build directory against collections stops with an error naming the lock, rather than build in a directory a collection could remove. A collection runs for minutes, so just before it removes a build directory it asks again, under the directory's lock, whether it is held or was used: a run that starts during a collection keeps what it holds.

A running process holds a build directory, whatever its age, when it:

- holds it with `qrust path --hold-for <pid>`;
- runs a program from it (a test harness's binary, a server built there);
- works in it, or in its workspace's checkout: the top of the git working tree the workspace is in, and above that every superproject it is a submodule of (a shell, an editor or an agent's session there will build again). Without a repository, or when that top would be the home directory or above it, the checkout is the workspace itself.

QuickRust reads every process's program and working directory: `/proc` on Linux, libproc on macOS, the kernel's process table (`kern.proc`) on FreeBSD, the process list and each process's parameters on Windows. It compares them with a build directory and its checkout by their real paths, so a process that names a directory through a symbolic link, a junction, a short (8.3) name or a `subst` drive holds it all the same. Processes it may not read (another user's, unless QuickRust runs as root) hold nothing. A collection that cannot list the processes at all removes nothing and fails.

A build directory a collection removes leaves a notice in `collected/`. The workspace's next command (a build, any Cargo command, `qrust path`) says what went, when, why and how much, once:

```text
NOTE QuickRust's cache removed this workspace's build directory /home/me/.qrust/cache/builds/app-aa6b388726e8cac5 just now (the bounds needed room, and nothing had used it for 3 hours; 4.5 MiB): what was built there is built again by the next build
```

A collection that ends short of its goal (`unmet`) lists what it kept and why: `qrust gc` prints a `kept` line for each, and `gc-log.jsonl` records them under `left`. The downloads that stay are one of them, with the path of QuickRust's Cargo home. Sizes are blocks allocated; a file with several hard links counts once and is freed with its last link.

| Trigger | Collection |
|---|---|
| after every command, when the disk is below `cache.min-free` (counting what collections removed that the volume's snapshots keep), the cache above `cache.max-size` by the free space lost since the last count, or a day has passed since the last count; not within 15 minutes of a collection that could not get within the bounds. When the work in hand kept the cache above its size, the size counts only once the cache has lost a tenth of `cache.max-size` more free space, or the first of that work has left `cache.working-window` | `qrust gc --background`, detached, at the lowest priority, holding none of the command's standard input, output or error; nothing with `cache.gc = "off"`, and the collection stays due for the next command |
| before a command, when the disk is below a quarter of `cache.min-free` (counted the same way) | in the command, for at most ten seconds, with a `NOTE`; Cargo's downloads and the histories of workspaces that are gone are left alone |
| `qrust gc` | now |

`qrust cache status` shows the last count and recent collections; `qrust gc --dry-run` lists what a collection would remove.

### Histories of workspaces that are gone

Every collection except the one before a command on a nearly full disk also removes the history of workspaces that are gone, whatever room there is: each `~/.qrust/workspaces/<id>/` whose workspace's root folder no longer exists and that nothing has used for 7 days. This is longer than the 15 minutes a build directory waits, because a history cannot be made again.

These stay:

- the history of a workspace whose root folder exists, whatever is in it;
- one whose root folder QuickRust cannot look at (no permission, a disk that fails);
- one with a benchmark's journal in `restore/`, however old: it holds the only original of a source file that has the benchmark's edit in it ([Benchmarks](benchmarks.md)). If you no longer need that original, delete the store by hand;
- `~/.qrust/workspaces/_none/`, for commands run outside a workspace.

A workspace on a disk that is not mounted looks like one that is gone. Its history stays for 7 days after its last use. If a collection runs after that while the disk is still away, the history is lost. The workspace itself is not touched, and its next build starts a new history.

`qrust gc` lists each as `workspace histories`, and `qrust gc --dry-run` lists what would go. Histories are not part of the cache: they do not count towards `cache.max-size`, and `qrust cache status` does not count them. The room they give back counts towards `cache.min-free` when they are on the cache's disk.

### Ending a collection

A collection can be ended at any point, by a signal, by closing its terminal or by ending its process tree, and the cache stays sound:

- Everything it removes from QuickRust's cache is renamed into `tmp/` first. What has not gone from its place is whole; what was left in `tmp/` goes at a later collection, once it is an hour old.
- A history it removes is renamed into `~/.qrust/workspaces/.removing/` first. What was left there goes at the next collection.
- `usage.json` and `gc-log.jsonl` are replaced whole. A collection ended before it wrote its count leaves the last count, so the collection is still due after the next command.
- `gc.lock` and the lock in `~/.qrust/cargo-runs/` are released by the operating system when the process holding them ends.
- Cargo's clean deletes a download file by file, and Cargo takes an extracted source or a checkout whose marker file is still there for whole. A collection writes `~/.qrust/cargo-runs/.cleaning` before it runs Cargo's clean and removes it once Cargo's clean has ended whole. Cargo's clean holds the lock in `~/.qrust/cargo-runs/` until it ends, even when the collection that started it ended first, and a command that would run Cargo waits for it. The next command that runs Cargo, or the next collection, finds `.cleaning` and first removes every download Cargo's clean may have begun to remove: an extracted source, a checkout, a git clone or an index, any directory of which changed since the clean began. Cargo downloads or extracts again what a build needs. When Cargo's clean fails, the collection does this itself.

## Toolchain programs inside a toolchain

| Path | Content |
|---|---|
| `~/.qrust/toolchains/<id>/bin/.qrust-engine` (`.qrust-engine.exe` on Windows) | a hard link of the toolchain's `cargo`, which QuickRust runs so that Cargo passes QuickRust's `cargo` on as `CARGO` ([Compatibility](compatibility.md#nested-invocations)); not for linked toolchains |

## In a build directory

`<outputs>` is where Cargo writes a unit's outputs: `<target>/<profile>/deps/` with Cargo before 1.100, the unit's own `<target>/<profile>/build/<package>/<hash>/out/` with Cargo 1.100 and later.

| Path | Content |
|---|---|
| `<outputs>/<unit>.qrust-svh` | a library's interface hash (early cut-off) |
| `<outputs>/<unit>.rlink`, `<unit>.qrust-objects/`, `<unit>.qrust-relink` | a binary's kept objects and what they were compiled from, for relinking |

They go with the rest of the directory (`cargo clean`).

## In a repository

QuickRust writes into a repository only on request.

| Path | Written by |
|---|---|
| `.qrust/config.toml` | you, or `qrust fix --apply` for a `safe` remediation |
| `.qrust/budgets.toml` | you ([Budgets](budgets.md)) |
| `.qrust/baselines/<name>.json` | `qrust baseline set` |
| the path of `measurement.report` / `QRUST_REPORT` | every build, when set |
| the file of `qrust report -o FILE` | that command |
| a source file of the workspace, temporarily | the `small-edit` benchmark scenario, which restores it ([Benchmarks](benchmarks.md#source-edits)) |

No `target/` directory is created in a project.

## Setup

`qrust setup` writes:

- `~/.qrust/bin/` with `qrust`, `qrust-rustc-wrapper` and the program links; it refuses to replace a file there that is not QuickRust's. Run from a package manager's installation, `qrust` and `qrust-rustc-wrapper` are links to the package's, by the path its marker names; run from anything else, they are copies;
- `~/.qrust/env` and `~/.qrust/env.fish`;
- one line marked `# Added by `qrust setup`: QuickRust's bin first on PATH` in `~/.profile`, and in `~/.bash_profile`, `~/.bashrc` and `~/.zshenv` where they exist (`~/.zshenv` also when `zsh` is on `PATH`); `~/.config/fish/conf.d/qrust.fish` when `~/.config/fish` exists; on Windows, the user's `PATH` through PowerShell (none of this with `--no-modify-path`);
- once, from `$CARGO_HOME` or `~/.cargo`: `credentials.toml`, and the `[registries]`, `[registry]`, `[source]`, `[net]` and `[http]` tables of `config.toml`, into `~/.qrust/cargo/` (the tables it did not import are listed);
- `~/.qrust/setup.json`.

`qrust self uninstall --yes` removes `~/.qrust`, QuickRust's cache where `qrust cache move` put it, and the lines and files above that `qrust setup` added. rustup and `~/.cargo` are never changed.

### A package's installation

The Homebrew formula, the deb and the rpm put `qrust-installed-by.json` beside the `qrust` they install (Homebrew: `$(brew --prefix)/opt/quickrust/libexec/`; deb and rpm: `/opt/quickrust/`). It names the package manager, the path of the package's `qrust` that stays the same across its versions, and the commands that update and remove it. QuickRust reads it from beside the file `qrust` resolves to: `qrust setup` then links to that path, and `qrust self update` and `qrust self uninstall` name the manager's command and change nothing. A marker that cannot be read, or that names another binary, is an error, never taken for an installation without one.

## Retention

| Key | Default | Kept per workspace |
|---|---|---|
| `measurement.keep-runs` | 200 | run records and reports |
| `measurement.keep-raw-events` | 20 | raw rustc events and stored output, of analysed runs |

Pruning runs on about one command in 32. Prebuilt stamps: at most 32 per workspace. Collection log: the last 200 entries.
