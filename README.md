# chunkloader

A chunk pre-generation plugin for the [Pumpkin](https://github.com/Pumpkin-MC/Pumpkin) Minecraft
server, written in Rust.

It reimplements the behaviour of [Chunky](https://github.com/pop4959/Chunky) (GPL-3.0). It is fresh
code, not a port of the Java source. Licensed GPL-3.0-or-later, see `LICENSE`.

Status: plugin scheduler regressions pass (120 tests). The disposable-world server regression
passes on an unmodified Pumpkin server. Player/operator permissions with a real client are not yet
checked.

## Requirements

ChunkLoader uses Pumpkin's plugin API v0.2, which is the only API that can load and generate chunks.
Since Pumpkin 0.3.0 (`0.3.0+26.4-26.70`, release of 2026-12-12) every official build loads v0.2
plugins, so no special server build is needed. The plugin is built and tested against that release,
commit `6f6321a824462476d958f854b29c11bf005e6993`. Older Pumpkin builds without the `plugin-v0_2`
feature refuse the plugin.

The plugin requests `fs.read.data` and `fs.write.data` to save tasks and configuration, and
`http.outbound` for the update check (see Update check). Pumpkin asks the server console to approve
these permissions when a plugin version with a new permission list loads for the first time
(unless `ask_permission_confirmation` is off) and remembers the answer. Refusing them stops the
plugin from loading, so 0.3.0 needs that one approval after the update from 0.2.0.

## Commands

All under `/chunkloader`, permission `chunkloader:command` (default: operators, level 2).

| Command | Effect |
| --- | --- |
| `start [world] [shape] [centerX] [centerZ] [radius] [radiusZ]` | Start with the current selection. Positional arguments override it (and update it). `centerX` needs `centerZ`. Without `radiusZ`, both radii are set to `radius`. |
| `pause [world]` / `continue [world]` | Without a world they apply to every task. `continue` also resumes tasks loaded from disk and makes you the one who gets progress messages. |
| `cancel [world]` | Needs `/chunkloader confirm` within 30 s. Without a world it cancels every task. |
| `confirm` | Runs your pending `cancel` or `trim`. Pending actions are per sender and expire after 30 s. |
| `progress` | Print the state of every task (generate and trim). |
| `trim [world] [shape] [centerX] [centerZ] [radius] [radiusZ] [inside\|outside] [inhabited <minutes>]` | Delete generated chunks outside (default) or inside the selection, optionally only where players spent at most `<minutes>`. See Trim below. Needs `/chunkloader confirm`. |
| `reload` | Reload `data/config.json`. |
| `update` | Check GitHub for a newer release now. |
| `quiet <seconds>` | Seconds between progress messages (minimum 1). Saved to the config. |
| `silent` | Toggle progress messages. Saved to the config. |
| `chat` | Toggle periodic progress messages in the starter's chat (`chat_progress`). Saved to the config. |
| `limit <cps>` | Cap chunks per second per task, `0` = unlimited. Saved to the config. |
| `help [page]` | Command list, 8 per page. |
| `world <name>` | Edit the selection. |
| `radius <radius> [radiusZ]` | Radius in blocks. `radius` is the x radius, `radiusZ` the z radius (default: same as `radius`). |
| `corners <x1> <z1> <x2> <z2>` | Select a rectangle by two block corners: shape becomes `rectangle`, center is the midpoint, radii are the half extents (rounded up so both corners are inside). Corner order does not matter. |
| `center [<x> <z>]` | Without arguments, uses the sender position. |
| `shape <name>` | `square`, `circle`, `rectangle`, `ellipse` (alias `oval`), `diamond`, `triangle`, `pentagon`, `hexagon`, `star`. |
| `pattern <name> [value]` | Edit the selection. See Patterns below. `csv` needs a file name. |
| `spawn` | Center on the world spawn. |
| `worldborder` | Center and radius from the world border. |

`rectangle` and `ellipse` use both radii (x and z). Every other shape uses only the x radius.
Polygons (`triangle`, `pentagon`, `hexagon`, `star`) are inscribed in a circle of that radius with the first
vertex pointing north (-z); the star has an inner radius of 0.382 times the outer one. A chunk counts when
its center point is inside or on the edge. Old saved tasks with a single `radius` still load.

Each sender has their own selection (keyed by player UUID, the console and other non-players share
one). Defaults: center 0,0, radius `default_radius` (500 blocks), `default_shape` (square),
`default_pattern` (concentric), and the sender's world (or the first world for the console).
Block coordinates become chunks as in Chunky: center block to chunk (floor of /16), radius
`ceil(blocks / 16)`.

## How the task runs after the command returns

The Pumpkin SDK has no spawn primitive that outlives a callback, so the work is driven by one
repeating scheduler task (`schedule_repeating_task`, every tick). It exists only while at least
one task is running. Each tick, every running world is topped up to its window of chunks in flight
(`batch_size`, default 32) and the new chunks are awaited concurrently. Runs overlap: each chunk is
recorded as soon as it finishes, and the next tick refills its slot, so one slow chunk does not hold
up the others. Worlds run side by side. With a rate limit, a per-task token bucket (one second of
burst) lowers the number of new chunks to the tokens available. Every claimed chunk gets a sequence
number and only the contiguous prefix of finished chunks counts as processed, so a restart never
skips a chunk that was still loading.

### Lag throttle

With `auto_throttle` (default on) the plugin reads the server's milliseconds per tick (MSPT) once a
second. Above `max_mspt` (default 40) the window halves; below 80 % of it the window grows again by an
eighth of `batch_size`. When the window is already 1 and the tick is more than 25 % over the limit,
the task starts no new chunks for a second. `progress` and the chat progress show
"waiting for the server to catch up" while that happens.

### Memory guard

Pumpkin keeps every generated chunk in memory until its next unload pass. With
`max_loaded_chunks` (default 20000, minimum 1000, 0 = off) a task starts no new chunks while the
world holds more loaded chunks than that, and goes on once Pumpkin has unloaded enough. `progress`
shows "waiting for loaded chunks to be unloaded" meanwhile and the log says so at most once a minute. Players keep their view loaded too, so
on a busy server raise the limit rather than lower it.

### World saves

With `save_interval` (default 5 minutes, 0 = off) a running task calls the world's save every that
many minutes and once more when a generate task finishes, so a crash loses at most a few minutes
of generated chunks. Each save writes "Saved world <name>." to the log.

### Players online

`players_online` decides what running tasks do while at least `players_online_min` players (default 1) are online: `ignore` (default) runs as
usual, `pause` starts no new chunks until the server is empty again (chunks in flight still finish),
`slow` caps each task at `players_online_rate_limit` chunks per second (default 10, or the lower
`rate_limit`). The task stays running in both modes and continues at full speed on its own once the
last player leaves.

For each chunk the plugin calls `is-chunk-generated`, and only if it is missing `load-chunk(x, z, true)`.
The returned chunk handle is dropped at once, because the host only gives the plugin a weak reference.
If a required load returns no chunk, the task pauses with its coordinates and saves only the successful
prefix. It cannot report completion with that missing chunk. Continue retries the failed position and
remaining batch before advancing; restart reconstructs the same checkpoint.

Pause stops new chunks at once; chunks already in flight finish and are counted. Cancel also stops
chunks already claimed that have not started yet.

Progress is shown to the player who started (or last continued) the task every `update_interval`
seconds in chat while they are online (`chat_progress`, `/chunkloader chat`). The completion message
always goes to them. The server log gets the line
every `log_interval` seconds (default 5) (console starters see only the log). Tasks restored from disk have no player starter.
`silent` turns off the periodic messages and log lines, the completion message stays. Format:
`[ChunkLoader] Task running for <world>. Processed: N chunks (P%), ETA: ..., Rate: X cps, Current: x, z`.
`/chunkloader progress` prints the same line for every task. Totals are computed once per task.

## Patterns

| Pattern | Order |
| --- | --- |
| `concentric` | Square rings outward from the center. |
| `spiral` | One continuous spiral outward from the center. |
| `loop` | Row by row over the shape bounding box (z outer, x inner, ascending). |
| `strip` | Like `loop`, every other row reversed. |
| `ring` | 32x32-chunk regions in rings outward from the center region, row order inside each region. |
| `region` | Whole regions in row order, row order inside each region. |
| `csv <name>` | Chunks from `<name>.csv` in the plugin data folder: one `x,z` (chunk coordinates) per line. Blank lines and `#` comments are ignored, duplicates dropped, a bad line aborts `start` with its line number. Shape and center are ignored. Names must not contain `/`, `\`, `:` or `..`. |
| `world` | The world border area (a square from the border center and size) in region order. Only chunks that already exist are loaded; missing chunks are skipped without generating. The plugin cannot list region files, so every chunk of the border is still checked. |

All patterns except `csv` yield exactly the chunks inside the selected shape. `start` uses the selected pattern.

## Config

`data/config.json` is created with the defaults on first load. It is JSON with `//` comments: each
key has a short explanation above it (`//` and `/* */` comments are allowed anywhere). Missing or
wrongly typed keys use the default, unknown keys are ignored, invalid JSON logs a warning and uses
the defaults. A file from an older version that lacks keys, has removed keys or lacks the explanations is rewritten on load
and on `reload`: its own values stay, new keys are added with their defaults and the comments are
written in (unknown keys and your own comments are dropped).

| Key | Default | Meaning |
| --- | --- | --- |
| `continue_on_restart` | `false` | Saved tasks resume automatically when the plugin loads. |
| `force_load_existing_chunks` | `false` | Also load chunks that already exist (the default only generates missing ones). |
| `silent` | `false` | No periodic progress messages (chat and log). |
| `chat_progress` | `true` | Periodic progress messages in the starter's chat. |
| `update_interval` | `1` | Seconds between progress messages to the starter, at least 1. |
| `batch_size` | `32` | Chunks in flight per task, 1 to 256. |
| `rate_limit` | `0` | Chunks per second per task, 0 = unlimited. |
| `auto_throttle` | `true` | Shrink the chunks in flight while the server lags, see Lag throttle. |
| `max_mspt` | `40` | Milliseconds per tick above which the throttle backs off, 10 to 1000. |
| `max_loaded_chunks` | `20000` | Wait while the world holds more loaded chunks than this, at least 1000, 0 = off. See Memory guard. |
| `save_interval` | `5` | Minutes between world saves while a task runs, 0 = off. See World saves. |
| `players_online` | `"ignore"` | `ignore`, `pause` or `slow` while players are online, see Players online. |
| `players_online_rate_limit` | `10` | Chunks per second per task in `slow` mode, at least 1. |
| `update_check` | `true` | Ask GitHub once a day whether a newer release exists, see Update check. |
| `players_online_min` | `1` | Players that must be online before `players_online` pauses or slows tasks. |
| `log_interval` | `5` | Seconds between progress lines in the server log, at least 1. |
| `default_radius` | `500` | Radius in blocks of a new selection. |
| `default_shape` | `"square"` | Shape of a new selection. |
| `default_pattern` | `"concentric"` | Pattern of a new selection (not `csv`). |
| `max_border_diameter` | `100000` | Largest world border (blocks) that `trim outside` and the `world` pattern scan, 1000 to 60000000. |
| `language` | `"en"` | Language of console replies and log lines: `en` or `cs`. Players always get their client language (Czech for `cs_*` clients, English otherwise). |

## Trim

`trim` deletes generated chunks with the host's `delete-chunk`. The plugin cannot list region files, so
it scans a known area:

- `outside` (default): scans the square covering the world border and deletes every generated chunk
  that is not inside the selection. It refuses with "Set a world border first" when the border diameter is
  above `max_border_diameter` (default 100000 blocks).
- `inside`: scans only the selection and deletes every generated chunk in it.

`inhabited <minutes>` keeps every chunk where players spent more than that many minutes (Minecraft's
inhabited time, counted while a player is near) and deletes only the others, for example
`trim outside inhabited 5` removes chunks outside the selection that were only flown through. The
API can read the time only from a loaded chunk and delete only an unloaded one, so:

1. The scan loads each generated chunk once (without generating) and reads its time. Chunks over
   the limit are kept, the rest become candidates. This makes the trim slower than a plain one, and
   the memory guard applies.
2. The retry rounds read a candidate again while it is loaded and delete it once Pumpkin unloaded
   it, but only if its last read is at most 60 s old; an older read is repeated first. A player who
   visits a candidate in between keeps it, because a loaded candidate is read every round.

Players can add at most about a minute unnoticed, so the limit is accurate to about a minute. The
read and the loaded check run without a pause between them, because reading a chunk the host has
already unloaded would stop the plugin. A trim saved with an `inhabited` limit by an early version
now runs with this filter.

Loaded chunks are deferred. The Pumpkin API checks the loaded state when a deletion starts but does
not block a load that begins later. Deferred chunks are retried every 10 s for up to 30 rounds. Every retry batch spends tokens from the
same per-task rate limiter; large queues and low limits can make rounds take longer than 10 s. Chunks still
loaded after that, and chunks the host refuses to delete, are counted as skipped. The retry list is saved with
the task. In outside mode the kept area gets a margin of 2 to 5 chunks for non-rectangular shapes (circle,
ellipse, diamond, triangle, pentagon, hexagon, star) so every chunk that overlaps the selected blocks survives;
square and rectangle are exact. Trim runs through the same pump as generation (same batch size and rate limit), shows in `progress`
with Deleted and Skipped counts, is saved and resumes like other tasks. Deleted and skipped counts
restart from 0 after a restart. Only one task per world exists at a time. Keep players away from the
area and back up the world first, a delete cannot be undone.

A world named `inside`, `outside` or `inhabited` cannot be passed to `trim` as the world argument, because the
keyword wins. Select it first with `world <name>` and run `trim` without a world.

Radii are limited to 30000000 blocks on either axis.

The `world` pattern refuses to start when the border diameter is above `max_border_diameter`.

## Update check

About 10 seconds after load and then once a day the plugin asks the GitHub API for the latest
release of `FEDIXCZ/chunkloader` (`GET https://api.github.com/repos/FEDIXCZ/chunkloader/releases/latest`,
one request, nothing about the server is sent besides the `ChunkLoader/<version>` user agent).
Drafts and pre-releases are ignored. When the release tag (`v0.3.1` or `0.3.1`) is newer than the
running version, the console gets a line with the version and the download link, and so does every
player with the permission `chunkloader:update` (default: operators), right away and whenever they
join. `/chunkloader update` checks at once and also reports when the version is current or the
check failed. `update_check: false` turns the daily check off. GitHub allows 60 unauthenticated
requests per hour per server IP, the check uses one a day. The HTTP client uses `wasi:http@0.3.0`
(WIT in `wit/`, copied from the `wasmtime-wasi-http` version Pumpkin 0.3.0 links).

## Persistence

Running tasks (kind, world, center, radius, shape, pattern, csv name, only-existing flag, trim options, processed count) are
written to `tasks.json` in the plugin data folder (`fs.read.data` and `fs.write.data` permissions; inside
WASI the folder is the preopened guest path `data`, so the plugin uses `data/tasks.json`) on start, pause, cancel,
completion, every 10 seconds while running (only when something changed) and on unload. On load they come back paused (or running with `continue_on_restart`); `/chunkloader continue`
resumes from the saved processed count. `concentric` and `spiral` also save the last processed chunk
and jump straight to the ring that holds it, so only that one ring is walked again (saves from older
versions without it walk every skipped position once). Row and region patterns skip whole rows or
regions; `csv` positions its parsed list directly. Totals are recomputed. Restart does not regenerate
the successful prefix.
`tasks.json` and `config.json` are written to a `.tmp` file and renamed, so a crash cannot leave a half file. A csv
task whose file is missing or unreadable at load stays saved and paused. The task saves a length and hash of the
csv list and refuses to resume (the message says why) if the file changed.

## Build

Needs Rust 1.100+ and the target: `rustup target add wasm32-wasip3`.

```
cargo test                                  # host target, pure logic and scheduler
cargo wasm                                  # WASM plugin (alias in .cargo/config.toml)
```

Output: `target/wasm32-wasip3/release/chunkloader.wasm`. Install it in the server's `plugins/`
folder and restart the server after a graceful shutdown.

No default `[build] target` is set in `.cargo/config.toml` so `cargo test` runs on the host.

The SDK dependency is `pumpkin-plugin-api` (plugin API v0.2) as a git dependency pinned to Pumpkin commit
`6f6321a824462476d958f854b29c11bf005e6993` (the Pumpkin 0.3.0 release).

### Reproducible WASM

Release builds are made on Linux (x86_64) with Rust 1.100.1. Panic messages embed source paths,
so map machine-specific roots to fixed names:

```
rustup toolchain install 1.100.1 && rustup override set 1.100.1
rustup target add wasm32-wasip3
git clone https://github.com/FEDIXCZ/chunkloader && cd chunkloader && git checkout <commit>
SYSROOT=$(rustc --print sysroot)
HASH=$(rustc -vV | sed -n 's/^commit-hash: //p')
export CARGO_ENCODED_RUSTFLAGS="$(printf -- '--remap-path-prefix=%s=/cargo\x1f--remap-path-prefix=%s=/rustc/%s\x1f--remap-path-prefix=%s=/chunkloader' \
  "${CARGO_HOME:-$HOME/.cargo}" "$SYSROOT/lib/rustlib/src/rust" "$HASH" "$PWD")"
cargo build --locked --release --target wasm32-wasip3 --lib
sha256sum target/wasm32-wasip3/release/chunkloader.wasm
```

Builds on Windows differ in bytes because Cargo embeds `\` separators in panic locations. Compare
Linux builds with Linux builds. The real-server regression tests are kept outside this repository.

## Layout

- `src/shape.rs` all shape regions, exact chunk counts
- `src/iterator.rs` concentric and spiral iterators with resume skip
- `src/progress.rs` percent, sliding-window rate, ETA text
- `src/model.rs` selection, task description (generate or trim), save file format
- `src/config.rs` config parsing, `src/limiter.rs` token bucket and lag throttle,
  `src/confirm.rs` pending actions, `src/help.rs` help paging
- `src/lang.rs` message templates and the Czech translations
- `src/task.rs` scheduler, tested on the host through `src/task_test_support.rs`
- `src/update.rs` release JSON parsing and version comparison
- `src/commands.rs`, `src/plugin.rs`, `src/http.rs` (wasi:http GET),
  `src/updater.rs` (scheduled check, join notice) wasm-only glue
