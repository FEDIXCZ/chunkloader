//! Generation tasks and the scheduler pump that drives them.
//!
//! A command handler returns as soon as it has registered a task. The work itself runs from one
//! repeating scheduler task (every server tick). Each run takes a batch of chunks per running
//! task, awaits them concurrently, then returns. A `busy` flag stops a run from starting a second
//! batch for a task whose previous batch is still suspended.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

#[cfg(all(test, not(target_family = "wasm")))]
use crate::task_test_support::{Server, TextComponent, World, fs, scheduler, uuid::Uuid};
use futures_util::future::join_all;
#[cfg(target_family = "wasm")]
use pumpkin_plugin_api_v0_2::{Server, TextComponent, World, scheduler, uuid::Uuid};
#[cfg(any(not(test), target_family = "wasm"))]
use std::fs;

use crate::{
    config::Config,
    confirm::Pending,
    iterator::{ChunkIterator, Pattern, csv_path, parse_csv, validate_csv_name},
    limiter::TokenBucket,
    model::{Selection, TaskKind, TaskSpec, TrimSpec, csv_fingerprint, decode_tasks, encode_tasks},
    progress::{Progress, format_duration},
    shape::Poly,
};

const LOG_INTERVAL_SECS: f64 = 5.0;
/// Seconds between retry rounds for trim chunks that were loaded when the delete was tried.
const RETRY_INTERVAL_SECS: f64 = 10.0;
/// Retry rounds before the remaining loaded chunks are given up as skipped (about 5 minutes).
const MAX_RETRY_ROUNDS: u32 = 30;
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
    busy: bool,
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
        busy: false,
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
        }
    }
    stop_pump_if_idle(&mut st);
    save(&st);
    names.len()
}

/// Pauses everything and flushes to disk, for plugin unload.
pub fn shutdown() {
    let mut st = state();
    for t in st.tasks.values_mut() {
        t.paused = true;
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
    format!(
        "[ChunkLoader] {} running for {world}. Processed: {} chunks ({:.2}%), ETA: {}, Rate: {:.1} cps, Current: {}, {}{}",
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
        .filter(|(_, t)| !t.paused && !t.busy)
        .map(|(w, _)| w.clone())
        .collect();
    for world in ready {
        step(&server, &world).await;
    }
}

/// What happened to one chunk of a trim task.
#[derive(Clone, Copy)]
enum Outcome {
    Untouched,
    Deleted,
    /// Wanted but the host refused although the chunk is not loaded.
    Skipped,
    /// Wanted but the chunk is loaded. Loaded chunks cannot be deleted, so it is tried again later.
    Retry,
}

struct Claim {
    batch: Vec<(i32, i32)>,
    /// The batch comes from the retry list.
    retrying: bool,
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
    tracing::warn!(
        "[ChunkLoader] World '{name}' is not loaded, its task is paused and stays saved. Use /chunkloader continue once the world is back."
    );
    stop_pump_if_idle(&mut st);
    save(&st);
}

async fn step(server: &Server, name: &str) {
    let Some(world) = server.get_world_by_name(name) else {
        world_missing(name);
        return;
    };
    // Claim a batch under the lock, then release it before awaiting anything.
    let claim = {
        let mut st = state();
        let batch_size = st.config.batch_size;
        let force_load = st.config.force_load_existing_chunks;
        let Some(task) = st.tasks.get_mut(name) else {
            return;
        };
        if task.paused || task.busy {
            return;
        }
        let t = now();
        let (batch, retrying) = if task.retrying {
            if task.retry_cursor == 0 && t < task.next_retry {
                return; // wait for the next round
            }
            let granted = task.bucket.grant(t, batch_size);
            if granted == 0 {
                return;
            }
            let end = (task.retry_cursor + granted).min(task.retry.len());
            let batch = task.retry[task.retry_cursor..end].to_vec();
            task.bucket.take(batch.len());
            (batch, true)
        } else {
            let granted = task.bucket.grant(t, batch_size);
            if granted == 0 {
                return; // rate limited, try again next tick
            }
            let replayed = granted.min(task.replay.len());
            let mut batch: Vec<(i32, i32)> = task.replay.drain(..replayed).collect();
            batch.extend(task.iter.by_ref().take(granted - replayed));
            task.bucket.take(batch.len());
            (batch, false)
        };
        task.busy = true;
        Claim {
            batch,
            retrying,
            cancel: Arc::clone(&task.cancel),
            only_existing: task.spec.only_existing,
            force_load,
            trim: task.spec.trim.map(|tr| (tr, task.keep_poly)),
        }
    };
    let Claim {
        batch,
        retrying,
        cancel,
        only_existing,
        force_load,
        trim,
    } = claim;

    let (mut deleted, mut skipped) = (0u64, 0u64);
    let mut again: Vec<(i32, i32)> = Vec::new();
    let mut completed = batch.len();
    if !batch.is_empty() {
        let outcomes = if retrying {
            Some(
                join_all(batch.iter().map(|&(x, z)| {
                    retry_chunk(&world, &cancel, trim.as_ref().map(|(spec, _)| spec), x, z)
                }))
                .await,
            )
        } else if let Some((spec, poly)) = &trim {
            Some(
                join_all(
                    batch
                        .iter()
                        .map(|&(x, z)| trim_chunk(&world, &cancel, spec, poly.as_ref(), x, z)),
                )
                .await,
            )
        } else {
            let results = join_all(
                batch
                    .iter()
                    .map(|&(x, z)| generate(&world, &cancel, only_existing, force_load, x, z)),
            )
            .await;
            completed = results.iter().position(|ok| !ok).unwrap_or(batch.len());
            None
        };
        for (o, &chunk) in outcomes.into_iter().flatten().zip(&batch) {
            match o {
                Outcome::Deleted => deleted += 1,
                Outcome::Skipped => skipped += 1,
                Outcome::Retry => again.push(chunk),
                Outcome::Untouched => {}
            }
        }
    }

    let (finished_line, message, starter) = {
        let mut st = state();
        let (silent, interval) = (st.config.silent, st.config.update_interval as f64);
        let Some(task) = st.tasks.get_mut(name) else {
            return; // cancelled while the batch was in flight
        };
        if !Arc::ptr_eq(&task.cancel, &cancel) {
            return; // cancelled and replaced by a new task while the batch was in flight
        }
        task.busy = false;
        task.deleted += deleted;
        task.skipped += skipped;
        if let Some(&current) = batch.get(completed).or_else(|| batch.last()) {
            task.current = current;
        }
        let t = now();
        let starter = task.starter;
        let is_trim = task.spec.kind == TaskKind::Trim;
        let mut finish = false;
        let mut notice = None;
        if retrying {
            task.retry_next.extend(again);
            task.retry_cursor += batch.len();
            if task.retry_cursor >= task.retry.len() {
                task.retry = std::mem::take(&mut task.retry_next);
                task.retry_cursor = 0;
                task.retry_round += 1;
                task.next_retry = t + RETRY_INTERVAL_SECS;
                finish = task.retry.is_empty() || task.retry_round >= MAX_RETRY_ROUNDS;
            }
        } else {
            task.retry.extend(again);
            let processed = task.progress.processed() + completed as u64;
            task.progress.record(t, processed);
            if completed < batch.len() {
                // Later concurrent loads may have succeeded, but only the contiguous prefix is
                // safe to persist. Replaying the suffix also preserves the original CSV list.
                for &chunk in batch[completed..].iter().rev() {
                    task.replay.push_front(chunk);
                }
                task.paused = true;
                notice = Some(format!(
                    "[ChunkLoader] Task paused for {name}: could not load chunk {}, {}. Progress is saved. Use /chunkloader continue to retry.",
                    task.current.0, task.current.1
                ));
            } else if batch.is_empty() || processed >= task.progress.total() {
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
            (Some(line), None, starter)
        } else if notice.is_some() {
            stop_pump_if_idle(&mut st);
            save(&st);
            (notice, None, starter)
        } else {
            let mut message = None;
            let mut log_now = false;
            if t - task.last_log >= LOG_INTERVAL_SECS {
                task.last_log = t;
                log_now = true;
            }
            if !silent && starter.is_some() && t - task.last_msg >= interval {
                task.last_msg = t;
                message = Some(progress_line(name, task));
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
    if let Some(line) = finished_line {
        tracing::info!("{line}");
        tell(server, starter, &line);
    }
    if let Some(line) = message {
        tell(server, starter, &line);
    }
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
