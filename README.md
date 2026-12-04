# chunkloader

A chunk pre-generation plugin for the [Pumpkin](https://github.com/Pumpkin-MC/Pumpkin) Minecraft
server, written in Rust.

It reimplements the behaviour of [Chunky](https://github.com/pop4959/Chunky) (GPL-3.0). It is fresh
code, not a port of the Java source. Licensed GPL-3.0-or-later, see `LICENSE`.

Status: plugin scheduler regressions pass (92 tests). The disposable-world server regression below
passed against the patched server on Windows and on Linux (Ubuntu, x86_64): 2 chunks kept, 7
deleted, same after restart. Player/operator permissions with a real client are not yet checked.

## Requirements

This build requires the coordinated Pumpkin patch in `server/pumpkin-atomic-trim.patch`, based on
`5bc73fbba8a9ea7784c0d9e5636308c1ec4a2b2b`, with `plugin-v0_2` enabled. An unpatched server cannot
load the new conditional-delete import. This patch is not merged upstream. Build both artifacts
with `pwsh -File scripts/build-compatible.ps1`; see Build below.

The plugin requests `fs.read.data` and `fs.write.data` to save tasks and configuration.

## Commands

All under `/chunkloader`, permission `chunkloader:command` (default: operators, level 2).

| Command | Effect |
| --- | --- |
| `start [world] [shape] [centerX] [centerZ] [radius] [radiusZ]` | Start with the current selection. Positional arguments override it (and update it). `centerX` needs `centerZ`. Without `radiusZ`, both radii are set to `radius`. |
| `pause [world]` / `continue [world]` | Without a world they apply to every task. `continue` also resumes tasks loaded from disk and makes you the one who gets progress messages. |
| `cancel [world]` | Needs `/chunkloader confirm` within 30 s. Without a world it cancels every task. |
| `confirm` | Runs your pending `cancel` or `trim`. Pending actions are per sender and expire after 30 s. |
| `progress` | Print the state of every task (generate and trim). |
| `trim [world] [shape] [centerX] [centerZ] [radius] [radiusZ] [inside\|outside] [inhabited <ticks>]` | Delete generated chunks outside (default) or inside the selection. See Trim below. Needs `/chunkloader confirm`. |
| `reload` | Reload `data/config.json`. |
| `quiet <seconds>` | Seconds between progress messages (minimum 1). Saved to the config. |
| `silent` | Toggle progress messages. Saved to the config. |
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
one). Defaults: center 0,0, radius 500 blocks, square,
concentric, and the sender's world (or the first world for the console).
Block coordinates become chunks as in Chunky: center block to chunk (floor of /16), radius
`ceil(blocks / 16)`.

## How the task runs after the command returns

The Pumpkin SDK has no spawn primitive that outlives a callback, so the work is driven by one
repeating scheduler task (`schedule_repeating_task`, every tick). It exists only while at least
one task is running. Each tick, for every running world, it takes up to `batch_size` chunks (default 32)
from the iterator and awaits them concurrently (`join_all`). That is also the in-flight limit. With a
rate limit, a per-task token bucket (one second of burst) lowers the batch to the tokens available.
A `busy` flag prevents overlapping batches for one task, because the SDK may start a new run
while the previous one is suspended.

For each chunk the plugin calls `is-chunk-generated`, and only if it is missing `load-chunk(x, z, true)`.
The returned chunk handle is dropped at once, because the host only gives the plugin a weak reference.
If a required load returns no chunk, the task pauses with its coordinates and saves only the successful
prefix. It cannot report completion with that missing chunk. Continue retries the failed position and
remaining batch before advancing; restart reconstructs the same checkpoint.

Pause takes effect at the next batch boundary. Cancel also stops chunks of a batch already in flight
that have not started yet.

Progress is sent to the player who started (or last continued) the task every `update_interval`
seconds while they are online, and the completion message goes to them too. The server log gets the line
every 5 s (console starters see only the log). Tasks restored from disk have no player starter.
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

`data/config.json` is created with the defaults on first load. Missing or wrongly typed keys use the
default, unknown keys are ignored, invalid JSON logs a warning and uses the defaults.

| Key | Default | Meaning |
| --- | --- | --- |
| `continue_on_restart` | `false` | Saved tasks resume automatically when the plugin loads. |
| `force_load_existing_chunks` | `false` | Also load chunks that already exist (the default only generates missing ones). |
| `silent` | `false` | No periodic progress messages. |
| `update_interval` | `1` | Seconds between progress messages to the starter, at least 1. |
| `batch_size` | `32` | Chunks in flight per task, 1 to 256. |
| `rate_limit` | `0` | Chunks per second per task, 0 = unlimited. |

## Trim

`trim` deletes generated chunks with the host's `delete-chunk`. The plugin cannot list region files, so
it scans a known area:

- `outside` (default): scans the square covering the world border and deletes every generated chunk
  that is not inside the selection. It refuses with "Set a world border first" when the border diameter is
  above 100000 blocks.
- `inside`: scans only the selection and deletes every generated chunk in it.
- `inhabited <ticks>`: only chunks whose inhabited time is at most that many ticks are deleted. The
  patched host reads persisted data without loading and guards the check and deletion against chunk
  loading and saving. The initial scan and every retry use this operation; read errors prevent deletion.
  This makes eligibility checking and deletion exclusive against those operations; it is not a
  power-loss transaction across chunk, entity and point-of-interest storage.

Loaded chunks are deferred. Filtered deletion checks this under the host coordinate guard. Unfiltered
trim uses the original Pumpkin API, which checks loaded state at entry but does not exclude later loads.
Deferred chunks are retried every 10 s for up to 30 rounds. Every retry batch spends tokens from the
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

The `world` pattern refuses to start when the border diameter is above 100000 blocks.

## Persistence

Running tasks (kind, world, center, radius, shape, pattern, csv name, only-existing flag, trim options, processed count) are
written to `tasks.json` in the plugin data folder (`fs.read.data` and `fs.write.data` permissions; inside
WASI the folder is the preopened guest path `data`, so the plugin uses `data/tasks.json`) on start, pause, cancel,
completion, every 5 s while running and on unload. On load they come back paused (or running with `continue_on_restart`); `/chunkloader continue`
resumes from the saved processed count by skipping that many chunks in the iterator.
For `concentric` and `spiral`, this walks the skipped positions again: CPU cost grows with saved
progress and can be noticeable. Row and region patterns skip whole rows or regions; `csv` positions
its parsed list directly. Totals are recomputed. Restart does not regenerate the successful prefix,
but it is not guaranteed to be cheap.
`tasks.json` and `config.json` are written to a `.tmp` file and renamed, so a crash cannot leave a half file. A csv
task whose file is missing or unreadable at load stays saved and paused. The task saves a length and hash of the
csv list and refuses to resume (the message says why) if the file changed.

## Build

Needs Rust 1.97+ and the target: `rustup target add wasm32-wasip3`.

```
cargo test                                  # host target, pure logic
pwsh -File scripts/build-compatible.ps1      # matching patched server and WASM plugin
```

Windows PowerShell 5.1 also works when PowerShell 7 is not installed:
`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-compatible.ps1`.

### Reproducible WASM

The release WASM is built on Linux (x86_64) with Rust 1.100.1 and the default layout, where the
script clones Pumpkin into `.build/Pumpkin` inside the checkout:

```
rustup toolchain install 1.100.1 && rustup override set 1.100.1
rustup target add wasm32-wasip3
git clone https://github.com/FEDIXCZ/chunkloader && cd chunkloader && git checkout <commit>
pwsh -File scripts/build-compatible.ps1
sha256sum dist/chunkloader.wasm
```

The script maps machine-specific source paths (Cargo home, toolchain, checkout, Pumpkin) to fixed
names, so the checkout location and target directory do not change the output. Builds from
different absolute paths and fresh target directories gave the same SHA256. Two things still change
the bytes: a `-PumpkinSource` outside the checkout, and building on Windows, where Cargo embeds
`\` separators in panic locations. Compare Linux builds with Linux builds.

Output: `dist/chunkloader.wasm`, `dist/pumpkin.exe` (`dist/pumpkin` on Unix) and
`dist/build-info.json` with source and artifact hashes. Install the plugin in `plugins/` and run the matching server after graceful shutdown.
`dist/trim_fixture.wasm` is test-only; never install it on a player server.

The script accepts `-PumpkinSource <checkout-at-pinned-base>` and `-TargetDirectory <short-cache-path>`.
Use a dedicated checkout whose HEAD is exactly the pinned base, leaving the server patch uncommitted
there. The default creates one under `.build/Pumpkin`. A checkout with the server changes committed
needs a separate checkout at that base for this helper.
It applies or checks the bundled server patch and temporarily overrides the SDK path, restoring
Cargo.lock afterwards. Supplied checkouts can contain other local changes: build-info records the
normalized tracked diff hash and hashes of untracked server files, so do not treat the base and patch
hash alone as proof of the complete source tree. Plugin tracked status is recorded before the SDK
override, alongside untracked file names.
`-SkipServerBuild` writes plugin artifacts to `dist/plugin-only` by default, marks `server_built=false`,
and neither copies nor hashes a server. An explicit output directory must contain no server artifact;
this prevents pairing a new plugin with a stale executable. Build a matching server separately before
using those plugin artifacts.
Plain `cargo wasm` against the original upstream SDK cannot compile the new import.

Run the disposable-world regression with Python 3:

```powershell
python tests/server_integration.py --server dist/pumpkin.exe --plugin dist/chunkloader.wasm --fixture dist/trim_fixture.wasm
```

This creates a temporary world on loopback port 25603, queues nine loaded chunks, raises one above
the inhabited limit, pauses and restarts, then releases the chunks. Two protected chunks must survive
and seven must be deleted, including after a further restart. Console output and JSON results stay
in that temporary directory. Use `--port` or `--work-root` to override locations. No existing world
is touched. Player/operator permissions still require a real-client check.

No default `[build] target` is set in `.cargo/config.toml` so `cargo test` runs on the host.

The SDK dependency is `pumpkin-plugin-api-v0_2` as a git dependency pinned to Pumpkin commit
`5bc73fbba8a9ea7784c0d9e5636308c1ec4a2b2b`.

## Layout

- `src/shape.rs` all shape regions, exact chunk counts
- `src/iterator.rs` concentric and spiral iterators with resume skip
- `src/progress.rs` percent, sliding-window rate, ETA text
- `src/model.rs` selection, task description (generate or trim), save file format
- `src/config.rs` config parsing, `src/limiter.rs` token bucket, `src/confirm.rs` pending actions,
  `src/help.rs` help paging
- `src/task.rs` scheduler, tested on the host through `src/task_test_support.rs`
- `src/commands.rs`, `src/plugin.rs` wasm-only glue
