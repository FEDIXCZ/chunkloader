//! Generation tasks and the scheduler pump that drives them.
//!
//! A command handler returns as soon as it has registered a task. The work itself runs from one
//! repeating scheduler task (every server tick). Each run tops every running task up to its
//! window of chunks in flight and awaits the new ones. Runs overlap: a slow chunk only holds its
//! own slot, the next tick refills the slots that finished meanwhile. Every claimed chunk gets a
//! sequence number, and only the contiguous prefix of finished chunks counts as processed, so a
//! restart never skips a chunk that was still in flight or failed.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

#[cfg(target_family = "wasm")]
use crate::display;
#[cfg(all(test, not(target_family = "wasm")))]
use crate::task_test_support::{Server, TextComponent, World, display, fs, scheduler, uuid::Uuid};
use futures_util::{StreamExt, future::join_all, stream::FuturesUnordered};
#[cfg(target_family = "wasm")]
use pumpkin_plugin_api::{Server, TextComponent, World, scheduler, uuid::Uuid};
#[cfg(any(not(test), target_family = "wasm"))]
use std::fs;

use crate::{
    config::{Config, PlayersOnline},
    confirm::Pending,
    iterator::{ChunkIterator, Pattern, csv_path, parse_csv, validate_csv_name},
    limiter::{TokenBucket, throttle},
    model::{Selection, TaskKind, TaskSpec, TrimSpec, csv_fingerprint, decode_tasks, encode_tasks},
    progress::{Progress, format_duration},
    shape::Poly,
};

const LOG_INTERVAL_SECS: f64 = 5.0;
/// Seconds between retry rounds for trim chunks that were loaded when the delete was tried.
const RETRY_INTERVAL_SECS: f64 = 10.0;
/// Retry rounds before the remaining loaded chunks are given up as skipped (about 5 minutes).
const MAX_RETRY_ROUNDS: u32 = 30;
/// Seconds between lag throttle adjustments (and how long it holds back when the server lags).
const THROTTLE_SECS: f64 = 1.0;
const WAIT_PLAYERS: &str = "waiting while players are online";
const WAIT_LAG: &str = "waiting for the server to catch up";
/// Inside WASI the plugin data folder is preopened at the guest path `data`. The host path from
/// `get_data_folder()` cannot be opened by the guest.
const SAVE_FILE: &str = "data/tasks.json";
const CONFIG_FILE: &str = "data/config.json";
/// Selection key for the console and other non-player senders.
pub const CONSOLE_KEY: &str = "console";

/// Who gets progress messages: a player's UUID halves, or `None` for the console.
pub type Starter = Option<(u64, u64)>;

/// Something that waits for `/chunkloader confirm`.
pub enum Action {
    Cancel(Option<String>),
    Trim(Box<TaskSpec>, Starter),
}

pub struct Task {
    spec: TaskSpec,
    iter: ChunkIterator,
    /// A failed generation batch suffix, replayed before advancing the iterator again.
    replay: VecDeque<(i32, i32)>,
    progress: Progress,
    keep_poly: Option<Poly>,
    bucket: TokenBucket,
    starter: Starter,
    paused: bool,
    /// Chunks claimed and not finished yet (scan) or the retry batch in flight.
    inflight: usize,
    /// Sequence number of the next claimed scan chunk.
    next_seq: u64,
    /// Claimed scan chunks past the processed prefix: `None` in flight, `Some(ok)` finished.
    window_chunks: BTreeMap<u64, ((i32, i32), Option<bool>)>,
    /// A chunk of the window failed: claim nothing more until the window drained.
    failed: bool,
    /// The iterator and the replay list are empty.
    exhausted: bool,
    /// Last chunk of the processed prefix, saved so concentric and spiral resume without a walk.
    last_done: Option<(i32, i32)>,
    /// Chunks in flight allowed by the lag throttle, at most `batch_size`.
    window: usize,
    next_throttle_check: f64,
    /// No new chunks until this time (lag throttle backed off completely).
    hold_until: f64,
    /// Why the task waits although it is running (players online, lag), for the status line.
    waiting: Option<&'static str>,
    cancel: Arc<AtomicBool>,
    started: f64,
    last_log: f64,
    last_msg: f64,
    current: (i32, i32),
    deleted: u64,
    skipped: u64,
    /// Trim chunks waiting for a retry (main phase: collected, retry phase: the current round).
    retry: Vec<(i32, i32)>,
    /// Chunks of the current round that are still loaded.
    retry_next: Vec<(i32, i32)>,
    retry_cursor: usize,
    retry_round: u32,
    next_retry: f64,
    /// The scan is done and only the retry rounds are left.
    retrying: bool,
    /// Why the task cannot run (csv unreadable or changed). Its saved progress is kept as is.
    held: Option<String>,
}

impl Task {
    /// Chunks still waiting for a retry.
    fn pending(&self) -> usize {
        self.retry_next.len() + self.retry.len().saturating_sub(self.retry_cursor)
    }

    fn pending_list(&self) -> Vec<(i32, i32)> {
        let mut v = self.retry_next.clone();
        v.extend_from_slice(&self.retry[self.retry_cursor.min(self.retry.len())..]);
        v
    }
}

struct State {
    selections: BTreeMap<String, Selection>,
    tasks: BTreeMap<String, Task>,
    pump: Option<u32>,
    config: Config,
    pending: Pending<Action>,
}

static STATE: Mutex<State> = Mutex::new(State {
    selections: BTreeMap::new(),
    tasks: BTreeMap::new(),
    pump: None,
    config: Config::DEFAULT,
    pending: Pending::new(),
});
static EPOCH: OnceLock<Instant> = OnceLock::new();

fn state() -> MutexGuard<'static, State> {
    STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn now() -> f64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// The sender's selection (defaults until they edit it).
pub fn selection(key: &str) -> Selection {
    state().selections.get(key).cloned().unwrap_or_default()
}

pub fn edit_selection(key: &str, f: impl FnOnce(&mut Selection)) {
    f(state().selections.entry(key.to_string()).or_default());
}

pub fn config() -> Config {
    state().config.clone()
}

// ---------------------------------------------------------------------- config

fn apply_config(st: &mut State, cfg: Config) {
    let t = now();
    for task in st.tasks.values_mut() {
        task.bucket.set_rate(cfg.rate_limit, t);
    }
    st.config = cfg;
}

/// Writes `<path>.tmp` and renames it over `path`, so a crash never leaves half a file.
fn write_atomic(path: &str, contents: &str) -> std::io::Result<()> {
    let tmp = format!("{path}.tmp");
    fs::write(&tmp, contents)?;
    fs::rename(&tmp, path)
}

fn write_config(cfg: &Config) {
    if let Err(e) = write_atomic(CONFIG_FILE, &cfg.encode()) {
        tracing::warn!("[ChunkLoader] could not save {CONFIG_FILE}: {e}");
    }
}

/// Reads `data/config.json`. A missing file is created with the defaults. Returns a warning for
/// unusable content.
pub fn reload_config() -> Option<String> {
    let (cfg, warning) = match fs::read_to_string(CONFIG_FILE) {
        Ok(text) => Config::parse(&text),
        Err(_) => {
            write_config(&Config::DEFAULT);
            (Config::DEFAULT, None)
        }
    };
    if let Some(w) = &warning {
        tracing::warn!("[ChunkLoader] {CONFIG_FILE}: {w}");
    }
    apply_config(&mut state(), cfg);
    warning
}

fn update_config(f: impl FnOnce(&mut Config)) -> Config {
    let mut st = state();
    let mut cfg = st.config.clone();
    f(&mut cfg);
    let cfg = cfg.clamped();
    write_config(&cfg);
    apply_config(&mut st, cfg.clone());
    cfg
}

pub fn set_update_interval(secs: u64) -> u64 {
    update_config(|c| c.update_interval = secs).update_interval
}

/// Flips `silent` and returns the new value.
pub fn toggle_silent() -> bool {
    let cur = config().silent;
    update_config(|c| c.silent = !cur).silent
}

pub fn set_rate_limit(cps: u32) {
    update_config(|c| c.rate_limit = cps);
}

// ------------------------------------------------------------------- confirm

pub fn set_pending(key: &str, action: Action) {
    state().pending.set(key, now(), action);
}

fn take_pending(key: &str) -> Option<Action> {
    state().pending.take(key, now())
}

/// Runs the sender's pending action. The text is the reply.
pub fn confirm(key: &str) -> Result<String, String> {
    match take_pending(key) {
        None => Err("Nothing to confirm. A confirmation expires after 30 seconds.".to_string()),
        Some(Action::Cancel(world)) => match cancel(world.as_deref()) {
            0 => Err("No tasks to cancel.".to_string()),
            n => Ok(format!("[ChunkLoader] Cancelled {n} task(s).")),
        },
        Some(Action::Trim(spec, starter)) => {
            let world = spec.world.clone();
            let total = start(*spec, None, starter)?;
            Ok(format!(
                "[ChunkLoader] Trim started for {world} ({total} chunks to scan)."
            ))
        }
    }
}

// ---------------------------------------------------------------- persistence

/// Starts the task clock. Call once from `on_load`.
pub fn init() {
    let _ = EPOCH.get_or_init(Instant::now);
}

/// Reads and parses `data/<name>.csv` into a deduplicated chunk list.
pub fn read_csv(name: &str) -> Result<Vec<(i32, i32)>, String> {
    validate_csv_name(name)?;
    let path = csv_path(name);
    let text = fs::read_to_string(&path).map_err(|e| format!("cannot read {path}: {e}"))?;
    parse_csv(&text).map_err(|e| format!("{path}: {e}"))
}

fn read_saved() -> Vec<TaskSpec> {
    match fs::read_to_string(SAVE_FILE) {
        Ok(text) => decode_tasks(&text).unwrap_or_else(|e| {
            tracing::warn!("[ChunkLoader] ignoring unreadable {SAVE_FILE}: {e}");
            Vec::new()
        }),
        Err(_) => Vec::new(),
    }
}

fn write_saved(specs: &[TaskSpec]) {
    if specs.is_empty() {
        let _ = fs::remove_file(SAVE_FILE);
        return;
    }
    if let Err(e) = write_atomic(SAVE_FILE, &encode_tasks(specs)) {
        tracing::warn!("[ChunkLoader] could not save tasks to {SAVE_FILE}: {e}");
    }
}

fn snapshot(st: &State) -> Vec<TaskSpec> {
    st.tasks
        .values()
        .map(|t| TaskSpec {
            // A held task never ran, its saved count stays as it was.
            processed: if t.held.is_some() {
                t.spec.processed
            } else {
                t.progress.processed()
            },
            last: if t.held.is_some() {
                t.spec.last
            } else {
                t.last_done
            },
            retry: t.pending_list(),
            ..t.spec.clone()
        })
        .collect()
}

fn save(st: &State) {
    write_saved(&snapshot(st));
}

/// Reads the csv list of a saved task and checks it against the fingerprint taken at start.
fn load_csv_checked(spec: &TaskSpec, name: &str) -> Result<Vec<(i32, i32)>, String> {
    let list = read_csv(name)?;
    if let (Some(len), Some(hash)) = (spec.csv_len, spec.csv_hash)
        && csv_fingerprint(&list) != (len, hash)
    {
        return Err(format!("{} changed since the task started", csv_path(name)));
    }
    Ok(list)
}

/// Shown for a saved trim that carries the removed inhabited filter. Such a task never runs.
const LEGACY_FILTER_MSG: &str = "This trim was saved with an inhabited filter, which this version no longer supports. Cancel it with /chunkloader cancel <world>.";

fn is_legacy(spec: &TaskSpec) -> bool {
    spec.trim.as_ref().is_some_and(TrimSpec::has_legacy_filter)
}

/// Reloads tasks saved by an earlier run. They start paused unless `continue_on_restart` is set.
/// Tasks are built before the state lock is taken, building an iterator can be slow.
pub fn load_saved() -> usize {
    let (paused, rate) = {
        let st = state();
        (!st.config.continue_on_restart, st.config.rate_limit)
    };
    let t = now();
    let mut built: Vec<Task> = Vec::new();
    for spec in read_saved() {
        if built.iter().any(|b| b.spec.world == spec.world) {
            continue;
        }
        let task = if spec.trim.as_ref().is_some_and(TrimSpec::has_legacy_filter) {
            tracing::warn!(
                "[ChunkLoader] task for {} stays paused and saved: {LEGACY_FILTER_MSG}",
                spec.world
            );
            held_task(spec, LEGACY_FILTER_MSG.to_string(), t, rate)
        } else if spec.pattern == Pattern::Csv {
            let loaded = match spec.csv.clone() {
                Some(name) => load_csv_checked(&spec, &name),
                None => Err("no csv file name saved".to_string()),
            };
            match loaded {
                Ok(list) => new_task(spec, Some(list), paused, t, None, rate),
                Err(e) => {
                    tracing::warn!(
                        "[ChunkLoader] task for {} stays paused and saved: {e}",
                        spec.world
                    );
                    held_task(spec, e, t, rate)
                }
            }
        } else {
            new_task(spec, None, paused, t, None, rate)
        };
        built.push(task);
    }
    let mut st = state();
    let mut loaded = 0;
    let mut any_running = false;
    for task in built {
        if st.tasks.contains_key(&task.spec.world) {
            continue;
        }
        any_running |= !task.paused;
        st.tasks.insert(task.spec.world.clone(), task);
        loaded += 1;
    }
    if any_running {
        ensure_pump(&mut st);
    }
    loaded
}

// ------------------------------------------------------------------- control

fn new_task(
    spec: TaskSpec,
    csv: Option<Vec<(i32, i32)>>,
    paused: bool,
    t: f64,
    starter: Starter,
    rate: u32,
) -> Task {
    let iter = spec.iterator_with(csv);
    // The total is computed once here.
    let total = iter.total();
    task_from(spec, iter, total, paused, t, starter, rate, None)
}

/// A paused task that cannot run until its csv file is readable and unchanged again.
fn held_task(spec: TaskSpec, why: String, t: f64, rate: u32) -> Task {
    let total = spec.csv_len.unwrap_or(0);
    let iter = ChunkIterator::from_list(Vec::new());
    task_from(spec, iter, total, true, t, None, rate, Some(why))
}

#[allow(clippy::too_many_arguments)]
fn task_from(
    spec: TaskSpec,
    iter: ChunkIterator,
    total: u64,
    paused: bool,
    t: f64,
    starter: Starter,
    rate: u32,
    held: Option<String>,
) -> Task {
    let processed = spec.processed.min(total);
    let keep_poly = spec.trim.and_then(|tr| tr.keep_region().poly());
    let retry = spec.retry.clone();
    let spec_last = spec.last;
    let retrying =
        held.is_none() && spec.kind == TaskKind::Trim && processed >= total && !retry.is_empty();
    Task {
        progress: Progress::new(total, processed, t),
        iter,
        replay: VecDeque::new(),
        keep_poly,
        bucket: TokenBucket::new(rate, t),
        starter,
        spec,
        paused,
        inflight: 0,
        next_seq: 0,
        window_chunks: BTreeMap::new(),
        failed: false,
        exhausted: false,
        last_done: spec_last,
        window: usize::MAX,
        next_throttle_check: t,
        hold_until: t,
        waiting: None,
        cancel: Arc::new(AtomicBool::new(false)),
        started: t,
        last_log: t,
        last_msg: t,
        current: (0, 0),
        deleted: 0,
        skipped: 0,
        retry,
        retry_next: Vec::new(),
        retry_cursor: 0,
        retry_round: 0,
        next_retry: t + RETRY_INTERVAL_SECS,
        retrying,
        held,
    }
}

fn ensure_pump(st: &mut State) {
    if st.pump.is_none() {
        st.pump = Some(scheduler::schedule_repeating_task(1, 1, pump));
    }
}

fn stop_pump_if_idle(st: &mut State) {
    if st.tasks.values().all(|t| t.paused)
        && let Some(id) = st.pump.take()
    {
        scheduler::cancel_task(id);
    }
}

fn selected(world: Option<&str>, name: &str) -> bool {
    world.is_none_or(|w| w == name)
}

/// Number of tasks a `world` filter selects.
pub fn count(world: Option<&str>) -> usize {
    state().tasks.keys().filter(|n| selected(world, n)).count()
}

/// Whether a task already exists for the world.
pub fn has_task(world: &str) -> bool {
    state().tasks.contains_key(world)
}

/// Starts a task and returns its total chunk count, or reports why it cannot start.
pub fn start(
    mut spec: TaskSpec,
    csv: Option<Vec<(i32, i32)>>,
    starter: Starter,
) -> Result<u64, String> {
    if has_task(&spec.world) {
        return Err(format!(
            "A task is already present for {}. Cancel it first.",
            spec.world
        ));
    }
    if spec.trim.as_ref().is_some_and(TrimSpec::has_legacy_filter) {
        return Err(LEGACY_FILTER_MSG.to_string());
    }
    if let Some(list) = &csv {
        let (len, hash) = csv_fingerprint(list);
        spec.csv_len = Some(len);
        spec.csv_hash = Some(hash);
    }
    // Build the task (iterator, total) before taking the state lock.
    let rate = config().rate_limit;
    let task = new_task(spec, csv, false, now(), starter, rate);
    let total = task.progress.total();
    let mut st = state();
    if st.tasks.contains_key(&task.spec.world) {
        return Err(format!(
            "A task is already present for {}. Cancel it first.",
            task.spec.world
        ));
    }
    st.tasks.insert(task.spec.world.clone(), task);
    ensure_pump(&mut st);
    save(&st);
    Ok(total)
}

/// Pauses running tasks (all, or one world) and returns how many were paused.
pub fn pause(world: Option<&str>) -> usize {
    let mut st = state();
    let mut n = 0;
    for (name, t) in &mut st.tasks {
        if !t.paused && selected(world, name) {
            t.paused = true;
            display::hide(name);
            n += 1;
        }
    }
    stop_pump_if_idle(&mut st);
    save(&st);
    n
}

/// Resumes paused tasks (all, or one world). Returns how many were resumed and a message for
/// each task that stays paused because its csv file cannot be read or changed.
pub fn resume(world: Option<&str>, starter: Starter) -> (usize, Vec<String>) {
    // Held tasks reload their csv list first, outside the state lock.
    let held: Vec<(String, TaskSpec)> = state()
        .tasks
        .iter()
        .filter(|(n, t)| t.paused && t.held.is_some() && !is_legacy(&t.spec) && selected(world, n))
        .map(|(n, t)| (n.clone(), t.spec.clone()))
        .collect();
    let mut reloaded: BTreeMap<String, Result<ChunkIterator, String>> = BTreeMap::new();
    for (name, spec) in held {
        let result = match spec.csv.as_deref() {
            Some(csv) => load_csv_checked(&spec, csv).map(|list| spec.iterator_with(Some(list))),
            None => Err("no csv file name saved".to_string()),
        };
        reloaded.insert(name, result);
    }

    let mut st = state();
    let t = now();
    let mut n = 0;
    let mut refused = Vec::new();
    for (name, task) in &mut st.tasks {
        if !(task.paused && selected(world, name)) {
            continue;
        }
        if is_legacy(&task.spec) {
            refused.push(format!(
                "[ChunkLoader] Task for {name} stays paused: {LEGACY_FILTER_MSG}"
            ));
            continue;
        }
        if task.held.is_some() {
            match reloaded.remove(name) {
                Some(Ok(iter)) => {
                    let total = iter.total();
                    task.progress = Progress::new(total, task.spec.processed.min(total), t);
                    task.iter = iter;
                    task.held = None;
                }
                other => {
                    let why = match other {
                        Some(Err(e)) => e,
                        _ => "csv list not reloaded".to_string(),
                    };
                    tracing::warn!("[ChunkLoader] not resuming {name}: {why}");
                    refused.push(format!(
                        "[ChunkLoader] Task for {name} stays paused: {why}."
                    ));
                    task.held = Some(why);
                    continue;
                }
            }
        }
        task.paused = false;
        task.progress.reset_window(t);
        task.last_log = t;
        task.last_msg = t;
        task.next_retry = t + RETRY_INTERVAL_SECS;
        if starter.is_some() {
            task.starter = starter;
        }
        n += 1;
    }
    if n > 0 {
        ensure_pump(&mut st);
    }
    (n, refused)
}

/// Cancels tasks (all, or one world) and returns how many were cancelled.
pub fn cancel(world: Option<&str>) -> usize {
    let mut st = state();
    let names: Vec<String> = st
        .tasks
        .keys()
        .filter(|n| selected(world, n))
        .cloned()
        .collect();
    for name in &names {
        if let Some(t) = st.tasks.remove(name) {
            t.cancel.store(true, Ordering::Relaxed);
            display::hide(name);
        }
    }
    stop_pump_if_idle(&mut st);
    save(&st);
    names.len()
}

/// Pauses everything and flushes to disk, for plugin unload.
pub fn shutdown() {
    let mut st = state();
    for (name, t) in &mut st.tasks {
        t.paused = true;
        display::hide(name);
    }
    if let Some(id) = st.pump.take() {
        scheduler::cancel_task(id);
    }
    save(&st);
}

pub fn status_lines() -> Vec<String> {
    state()
        .tasks
        .iter()
        .map(|(world, t)| {
            if t.paused {
                format!(
                    "[ChunkLoader] {} paused for {world}. Processed: {} chunks ({:.2}%), Current: {}, {}{}",
                    t.spec.kind.label(),
                    t.progress.processed(),
                    t.progress.percent(),
                    t.current.0,
                    t.current.1,
                    trim_counts(t),
                ) + &t.held.as_ref().map_or_else(String::new, |h| format!(" ({h})"))
            } else {
                progress_line(world, t)
            }
        })
        .collect()
}

fn trim_counts(t: &Task) -> String {
    if t.spec.kind == TaskKind::Trim {
        let retry = match t.pending() {
            0 => String::new(),
            n => format!(
                ", Retrying: {n} (round {}/{MAX_RETRY_ROUNDS})",
                t.retry_round + 1
            ),
        };
        format!(", Deleted: {}, Skipped: {}{retry}", t.deleted, t.skipped)
    } else {
        String::new()
    }
}

fn progress_line(world: &str, t: &Task) -> String {
    let waiting = t.waiting.map_or_else(String::new, |w| format!(" ({w})"));
    format!(
        "[ChunkLoader] {} running for {world}{waiting}. Processed: {} chunks ({:.2}%), ETA: {}, Rate: {:.1} cps, Current: {}, {}{}",
        t.spec.kind.label(),
        t.progress.processed(),
        t.progress.percent(),
        t.progress.eta_text(),
        t.progress.rate(),
        t.current.0,
        t.current.1,
        trim_counts(t),
    )
}

// ---------------------------------------------------------------------- pump

/// Sends a line to the starting player when they are online.
fn tell(server: &Server, starter: Starter, line: &str) {
    if let Some((high, low)) = starter
        && let Some(player) = server.get_player_by_uuid(Uuid { high, low })
    {
        player.send_system_message(TextComponent::text(line), false);
    }
}

async fn pump(server: Server) {
    let ready: Vec<String> = state()
        .tasks
        .iter()
        .filter(|(_, t)| !t.paused)
        .map(|(w, _)| w.clone())
        .collect();
    // Worlds run side by side, a slow world does not hold up the others.
    join_all(ready.iter().map(|world| step(&server, world))).await;
}

/// What happened to one chunk of a trim task.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Untouched,
    Deleted,
    /// Wanted but the host refused although the chunk is not loaded.
    Skipped,
    /// Wanted but the chunk is loaded. Loaded chunks cannot be deleted, so it is tried again later.
    Retry,
}

/// The work of one run: new scan chunks with their sequence numbers, or a retry batch.
enum Work {
    Scan(Vec<(u64, (i32, i32))>),
    Retry(Vec<(i32, i32)>),
}

struct Claim {
    work: Work,
    cancel: Arc<AtomicBool>,
    only_existing: bool,
    force_load: bool,
    trim: Option<(TrimSpec, Option<Poly>)>,
}

/// The world of a task is not loaded: pause the task (it stays saved) and say so once.
fn world_missing(name: &str) {
    let mut st = state();
    let Some(task) = st.tasks.get_mut(name) else {
        return;
    };
    if task.paused {
        return;
    }
    task.paused = true;
    display::hide(name);
    tracing::warn!(
        "[ChunkLoader] World '{name}' is not loaded, its task is paused and stays saved. Use /chunkloader continue once the world is back."
    );
    stop_pump_if_idle(&mut st);
    save(&st);
}

/// Applies the players-online rule and the lag throttle. Returns false when the task must not
/// claim new chunks this tick.
fn may_claim(task: &mut Task, cfg: &Config, players: u32, mspt: f64, t: f64) -> bool {
    task.waiting = None;
    let rate = cfg.effective_rate(players > 0);
    if task.bucket.rate() != rate {
        task.bucket.set_rate(rate, t);
    }
    if players > 0 && cfg.players_online == PlayersOnline::Pause {
        task.waiting = Some(WAIT_PLAYERS);
        return false;
    }
    if !cfg.auto_throttle {
        task.window = cfg.batch_size;
        return true;
    }
    task.window = task.window.min(cfg.batch_size);
    if t >= task.next_throttle_check {
        task.next_throttle_check = t + THROTTLE_SECS;
        let (window, hold) = throttle(task.window, cfg.batch_size, mspt, cfg.max_mspt);
        task.window = window;
        if hold {
            task.hold_until = t + THROTTLE_SECS;
        }
    }
    if t < task.hold_until {
        task.waiting = Some(WAIT_LAG);
        return false;
    }
    true
}

/// Claims new work for the task under the state lock. `None` when there is nothing to start.
fn claim(server: &Server, name: &str) -> Option<Claim> {
    let (players, mspt) = (server.get_player_count(), server.get_mspt());
    let mut st = state();
    let cfg = st.config.clone();
    let task = st.tasks.get_mut(name)?;
    if task.paused || task.held.is_some() {
        return None;
    }
    let t = now();
    if !may_claim(task, &cfg, players, mspt, t) {
        return None;
    }
    let work = if task.retrying {
        if task.inflight > 0 || (task.retry_cursor == 0 && t < task.next_retry) {
            return None; // a round is running, or wait for the next round
        }
        let granted = task.bucket.grant(t, task.window);
        if granted == 0 {
            return None;
        }
        let end = (task.retry_cursor + granted).min(task.retry.len());
        let batch = task.retry[task.retry_cursor..end].to_vec();
        task.bucket.take(batch.len());
        task.inflight = batch.len();
        Work::Retry(batch)
    } else {
        if task.failed {
            return None; // wait until the window drained, then pause
        }
        let free = task.window.saturating_sub(task.inflight);
        let granted = task.bucket.grant(t, free);
        if granted == 0 {
            return None; // window full or rate limited, try again next tick
        }
        let replayed = granted.min(task.replay.len());
        let mut chunks: Vec<(i32, i32)> = task.replay.drain(..replayed).collect();
        chunks.extend(task.iter.by_ref().take(granted - replayed));
        if chunks.len() < granted {
            task.exhausted = true;
        }
        if chunks.is_empty() && task.inflight > 0 {
            return None; // the last chunks are in flight, their run finishes the task
        }
        task.bucket.take(chunks.len());
        task.inflight += chunks.len();
        let numbered = chunks
            .into_iter()
            .map(|chunk| {
                let seq = task.next_seq;
                task.next_seq += 1;
                task.window_chunks.insert(seq, (chunk, None));
                (seq, chunk)
            })
            .collect();
        Work::Scan(numbered)
    };
    Some(Claim {
        work,
        cancel: Arc::clone(&task.cancel),
        only_existing: task.spec.only_existing,
        force_load: cfg.force_load_existing_chunks,
        trim: task.spec.trim.map(|tr| (tr, task.keep_poly)),
    })
}

/// The task the claim belongs to, unless it was cancelled (and maybe replaced) meanwhile.
fn own_task<'a>(st: &'a mut State, name: &str, cancel: &Arc<AtomicBool>) -> Option<&'a mut Task> {
    st.tasks
        .get_mut(name)
        .filter(|task| Arc::ptr_eq(&task.cancel, cancel))
}

/// Records one finished scan chunk and moves the processed prefix forward.
fn record_scan(task: &mut Task, seq: u64, ok: bool, outcome: Outcome, t: f64) {
    task.inflight = task.inflight.saturating_sub(1);
    let Some(entry) = task.window_chunks.get_mut(&seq) else {
        return;
    };
    entry.1 = Some(ok);
    let chunk = entry.0;
    task.current = chunk;
    match outcome {
        Outcome::Deleted => task.deleted += 1,
        Outcome::Skipped => task.skipped += 1,
        Outcome::Retry => task.retry.push(chunk),
        Outcome::Untouched => {}
    }
    if !ok {
        task.failed = true;
    }
    let mut advanced = 0;
    while let Some(first) = task.window_chunks.first_entry() {
        if first.get().1 != Some(true) {
            break;
        }
        task.last_done = Some(first.remove().0);
        advanced += 1;
    }
    if advanced > 0 {
        let processed = task.progress.processed() + advanced;
        task.progress.record(t, processed);
    }
}

/// Runs a scan claim. Every chunk is recorded as soon as it finishes, so its slot is free for the
/// next tick while slower chunks of the same claim are still loading.
async fn run_scan(world: &World, name: &str, claim: &Claim, chunks: &[(u64, (i32, i32))]) {
    let Claim {
        cancel,
        only_existing,
        force_load,
        trim,
        ..
    } = claim;
    let mut running: FuturesUnordered<_> = chunks
        .iter()
        .map(|&(seq, (x, z))| async move {
            if let Some((spec, poly)) = trim {
                let outcome = trim_chunk(world, cancel, spec, poly.as_ref(), x, z).await;
                (seq, true, outcome)
            } else {
                let ok = generate(world, cancel, *only_existing, *force_load, x, z).await;
                (seq, ok, Outcome::Untouched)
            }
        })
        .collect();
    while let Some((seq, ok, outcome)) = running.next().await {
        let mut st = state();
        let Some(task) = own_task(&mut st, name, cancel) else {
            return; // cancelled while the chunks were in flight
        };
        record_scan(task, seq, ok, outcome, now());
    }
}

async fn run_retry(world: &World, claim: &Claim, batch: &[(i32, i32)]) -> Vec<Outcome> {
    let spec = claim.trim.as_ref().map(|(spec, _)| spec);
    join_all(
        batch
            .iter()
            .map(|&(x, z)| retry_chunk(world, &claim.cancel, spec, x, z)),
    )
    .await
}

async fn step(server: &Server, name: &str) {
    let Some(world) = server.get_world_by_name(name) else {
        world_missing(name);
        return;
    };
    // Claim under the lock, then release it before awaiting anything.
    let Some(claim) = claim(server, name) else {
        return;
    };
    let retried = match &claim.work {
        Work::Scan(chunks) => {
            run_scan(&world, name, &claim, chunks).await;
            None
        }
        Work::Retry(batch) => Some(run_retry(&world, &claim, batch).await),
    };

    let (finished_line, message, starter) = {
        let mut st = state();
        let (silent, interval) = (st.config.silent, st.config.update_interval as f64);
        let bossbar = st.config.progress_bossbar;
        let Some(task) = own_task(&mut st, name, &claim.cancel) else {
            return; // cancelled while the chunks were in flight
        };
        let t = now();
        let starter = task.starter;
        let is_trim = task.spec.kind == TaskKind::Trim;
        let mut finish = false;
        let mut notice = None;
        if let (Some(outcomes), Work::Retry(batch)) = (retried, &claim.work) {
            task.inflight = 0;
            for (o, &chunk) in outcomes.into_iter().zip(batch) {
                match o {
                    Outcome::Deleted => task.deleted += 1,
                    Outcome::Skipped => task.skipped += 1,
                    Outcome::Retry => task.retry_next.push(chunk),
                    Outcome::Untouched => {}
                }
            }
            if let Some(&last) = batch.last() {
                task.current = last;
            }
            task.retry_cursor += batch.len();
            if task.retry_cursor >= task.retry.len() {
                task.retry = std::mem::take(&mut task.retry_next);
                task.retry_cursor = 0;
                task.retry_round += 1;
                task.next_retry = t + RETRY_INTERVAL_SECS;
                finish = task.retry.is_empty() || task.retry_round >= MAX_RETRY_ROUNDS;
            }
        } else if task.inflight == 0 && task.failed {
            // Later chunks may have succeeded, but only the contiguous prefix is safe to persist.
            // Replaying the rest keeps the original order (and the original csv list).
            let window = std::mem::take(&mut task.window_chunks);
            if let Some((chunk, _)) = window.values().find(|(_, ok)| *ok == Some(false)) {
                task.current = *chunk;
            }
            for (chunk, _) in window.into_values().rev() {
                task.replay.push_front(chunk);
            }
            task.failed = false;
            task.exhausted = false;
            task.paused = true;
            notice = Some(format!(
                "[ChunkLoader] Task paused for {name}: could not load chunk {}, {}. Progress is saved. Use /chunkloader continue to retry.",
                task.current.0, task.current.1
            ));
        } else if task.inflight == 0
            && task.window_chunks.is_empty()
            && task.replay.is_empty()
            && (task.exhausted || task.progress.processed() >= task.progress.total())
        {
            if is_trim && !task.retry.is_empty() {
                task.retrying = true;
                task.retry_cursor = 0;
                task.retry_round = 0;
                task.next_retry = t + RETRY_INTERVAL_SECS;
                notice = Some(format!(
                    "[ChunkLoader] Trim scan finished for {name}. Retrying {} loaded chunk(s) every {RETRY_INTERVAL_SECS:.0} s, up to {MAX_RETRY_ROUNDS} rounds.",
                    task.retry.len()
                ));
            } else {
                finish = true;
            }
        }
        if finish {
            // Chunks that stayed loaded through every round count as skipped.
            let skipped_total = task.skipped + task.pending() as u64;
            let extra = if is_trim {
                format!(", Deleted: {}, Skipped: {skipped_total}", task.deleted)
            } else {
                String::new()
            };
            let what = if is_trim { "Trim" } else { "Task" };
            let line = format!(
                "[ChunkLoader] {what} finished for {name}. Processed: {} chunks ({:.2}%){extra}, Total time: {}",
                task.progress.processed(),
                task.progress.percent(),
                format_duration((t - task.started).max(0.0) as u64),
            );
            st.tasks.remove(name);
            stop_pump_if_idle(&mut st);
            save(&st);
            (Some((line, true)), None, starter)
        } else if let Some(line) = notice {
            let ended = task.paused;
            stop_pump_if_idle(&mut st);
            save(&st);
            (Some((line, ended)), None, starter)
        } else {
            let mut message = None;
            let mut log_now = false;
            if t - task.last_log >= LOG_INTERVAL_SECS {
                task.last_log = t;
                log_now = true;
            }
            if !silent && starter.is_some() && t - task.last_msg >= interval {
                task.last_msg = t;
                message = Some(if bossbar {
                    Update::Bar(
                        task.progress.percent() as f32 / 100.0,
                        bar_title(name, task),
                    )
                } else {
                    Update::Chat(progress_line(name, task))
                });
            }
            if log_now {
                if !silent {
                    tracing::info!("{}", progress_line(name, task));
                }
                save(&st);
            }
            (None, message, starter)
        }
    };
    if let Some((line, ended)) = finished_line {
        if ended {
            display::hide(name);
        }
        tracing::info!("{line}");
        tell(server, starter, &line);
    }
    match message {
        Some(Update::Chat(line)) => {
            display::hide(name);
            tell(server, starter, &line);
        }
        Some(Update::Bar(fraction, title)) => {
            display::show(server, name, starter, fraction, &title).await;
        }
        None => {}
    }
}

/// A periodic progress update for the starter.
enum Update {
    Chat(String),
    Bar(f32, String),
}

/// Boss bar text: world, percent, ETA and rate, and why the task waits.
fn bar_title(world: &str, t: &Task) -> String {
    let waiting = t.waiting.map_or_else(String::new, |w| format!(" ({w})"));
    format!(
        "ChunkLoader {world}: {:.1}% | ETA {} | {:.0} cps{waiting}",
        t.progress.percent(),
        t.progress.eta_text(),
        t.progress.rate(),
    )
}

/// Generates one chunk unless it already exists. With `only_existing` (world pattern) it does the
/// opposite: chunks that do not exist are skipped without loading and existing ones are loaded.
/// `force_load` also loads existing chunks in the normal mode.
/// The chunk handle is dropped straight away: the host only hands out a weak reference, so
/// nothing stays pinned in memory by this plugin.
async fn generate(
    world: &World,
    cancel: &AtomicBool,
    only_existing: bool,
    force_load: bool,
    x: i32,
    z: i32,
) -> bool {
    if cancel.load(Ordering::Relaxed) {
        return false;
    }
    let generated = world.is_chunk_generated(x, z).await;
    if only_existing || (force_load && generated) {
        if generated {
            return world.load_chunk(x, z, false).await.is_some();
        }
    } else if !generated {
        return world.load_chunk(x, z, true).await.is_some();
    }
    true
}

/// Deletes the chunk and sorts the result. A refused delete of a loaded chunk is retried later.
/// The cancel flag is checked right before the host call.
async fn delete_chunk(world: &World, cancel: &AtomicBool, x: i32, z: i32) -> Outcome {
    if cancel.load(Ordering::Relaxed) {
        return Outcome::Untouched;
    }
    if world.delete_chunk(x, z).await {
        Outcome::Deleted
    } else if world.is_chunk_loaded(x, z) {
        Outcome::Retry
    } else {
        Outcome::Skipped
    }
}

/// Deletes a selected chunk. A trim saved with the removed inhabited filter never deletes.
async fn trim_chunk(
    world: &World,
    cancel: &AtomicBool,
    spec: &TrimSpec,
    poly: Option<&Poly>,
    x: i32,
    z: i32,
) -> Outcome {
    if cancel.load(Ordering::Relaxed) || !spec.selects(poly, x, z) {
        return Outcome::Untouched;
    }
    if spec.has_legacy_filter() {
        return Outcome::Untouched;
    }
    if !world.is_chunk_generated(x, z).await {
        return Outcome::Untouched;
    }
    if world.is_chunk_loaded(x, z) {
        return Outcome::Retry;
    }
    delete_chunk(world, cancel, x, z).await
}

/// Retries a selected chunk. A trim saved with the removed inhabited filter never deletes.
async fn retry_chunk(
    world: &World,
    cancel: &AtomicBool,
    spec: Option<&TrimSpec>,
    x: i32,
    z: i32,
) -> Outcome {
    if cancel.load(Ordering::Relaxed) {
        return Outcome::Retry;
    }
    // Only trim tasks queue retries. Without its trim spec (a damaged save) nothing is deleted.
    let Some(spec) = spec else {
        return Outcome::Untouched;
    };
    if spec.has_legacy_filter() {
        return Outcome::Retry;
    }
    if !world.is_chunk_generated(x, z).await {
        return Outcome::Untouched;
    }
    if world.is_chunk_loaded(x, z) {
        return Outcome::Retry;
    }
    delete_chunk(world, cancel, x, z).await
}

#[cfg(all(test, not(target_family = "wasm")))]
#[path = "task_tests.rs"]
mod tests;
