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

#[cfg(all(test, not(target_family = "wasm")))]
use crate::task_test_support::{Server, TextComponent, World, fs, scheduler, uuid::Uuid};
use futures_util::{StreamExt, future::join_all, stream::FuturesUnordered};
#[cfg(target_family = "wasm")]
use pumpkin_plugin_api::{Server, TextComponent, World, scheduler, uuid::Uuid};
#[cfg(any(not(test), target_family = "wasm"))]
use std::fs;

use crate::{
    config::{Config, PlayersOnline},
    confirm::Pending,
    iterator::{ChunkIterator, Pattern, csv_path, parse_csv, validate_csv_name},
    lang::{Lang, Msg},
    limiter::{TokenBucket, throttle},
    model::{Selection, TaskKind, TaskSpec, TrimSpec, csv_fingerprint, decode_tasks, encode_tasks},
    msg,
    progress::{Progress, format_duration},
    shape::Poly,
};

/// Seconds between retry rounds for trim chunks that were loaded when the delete was tried.
const RETRY_INTERVAL_SECS: f64 = 10.0;
/// Retry rounds before the remaining loaded chunks are given up as skipped (about 5 minutes).
const MAX_RETRY_ROUNDS: u32 = 30;
/// Seconds between lag throttle adjustments (and how long it holds back when the server lags).
const THROTTLE_SECS: f64 = 1.0;
/// Seconds between periodic `tasks.json` writes while tasks run. A restart repeats at most this
/// much work, and finished chunks are skipped quickly then.
const TASKS_SAVE_SECS: f64 = 10.0;
/// Inhabited trim: an unloaded candidate is deleted only if its time was read this recently.
/// Players can add at most this much time unnoticed, so it bounds the filter's error.
const SEEN_SECS: f64 = 60.0;
/// The memory guard logs that a task waits at most this often.
const MEMORY_NOTE_SECS: f64 = 60.0;

/// Why a running task starts no new chunks right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    Players,
    Lag,
    Memory,
}

impl Wait {
    fn msg(self) -> Msg {
        match self {
            Self::Players => msg!("waiting while players are online"),
            Self::Lag => msg!("waiting for the server to catch up"),
            Self::Memory => msg!("waiting for loaded chunks to be unloaded"),
        }
    }
}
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
    waiting: Option<Wait>,
    /// Time of the next periodic world save, 0 until the first check sets it.
    next_save: f64,
    /// When the memory guard last said in the log that the task waits.
    memory_note: f64,
    /// Inhabited trim: when each candidate's time was last read. Not saved, so after a restart
    /// every candidate is read again before it can be deleted.
    seen: BTreeMap<(i32, i32), f64>,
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
    held: Option<Msg>,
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
    /// When `tasks.json` was last written by the periodic save.
    last_tasks_save: f64,
    /// Text of the last written `tasks.json`, so an unchanged state is not written again.
    last_written: String,
}

static STATE: Mutex<State> = Mutex::new(State {
    selections: BTreeMap::new(),
    tasks: BTreeMap::new(),
    pump: None,
    config: Config::DEFAULT,
    pending: Pending::new(),
    last_tasks_save: 0.0,
    last_written: String::new(),
});
static EPOCH: OnceLock<Instant> = OnceLock::new();
/// Language of console replies and log lines (`language` in the config), kept outside the state
/// lock so messages can be rendered while it is held.
static LOG_LANG: AtomicBool = AtomicBool::new(false);

/// The configured console and log language.
pub fn log_lang() -> Lang {
    if LOG_LANG.load(Ordering::Relaxed) {
        Lang::Cs
    } else {
        Lang::En
    }
}

fn log_info(m: &Msg) {
    tracing::info!("{}", m.render(log_lang()));
}

fn log_warn(m: &Msg) {
    tracing::warn!("{}", m.render(log_lang()));
}

fn state() -> MutexGuard<'static, State> {
    STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn now() -> f64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// The selection a sender starts with, from the `default_*` config keys.
fn default_selection(cfg: &Config) -> Selection {
    let mut sel = Selection {
        shape: cfg.default_shape,
        pattern: cfg.default_pattern,
        ..Selection::default()
    };
    sel.set_radius(cfg.default_radius, cfg.default_radius);
    sel
}

/// The sender's selection (defaults until they edit it).
pub fn selection(key: &str) -> Selection {
    let st = state();
    st.selections
        .get(key)
        .cloned()
        .unwrap_or_else(|| default_selection(&st.config))
}

pub fn edit_selection(key: &str, f: impl FnOnce(&mut Selection)) {
    let mut st = state();
    let defaults = default_selection(&st.config);
    f(st.selections.entry(key.to_string()).or_insert(defaults));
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
    LOG_LANG.store(cfg.language == Lang::Cs, Ordering::Relaxed);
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
pub fn reload_config() -> Option<Msg> {
    let (cfg, warning) = match fs::read_to_string(CONFIG_FILE) {
        Ok(text) => {
            let (cfg, warning) = Config::parse(&text);
            // An older file gets the new keys and the explanations written in, with its own
            // values kept.
            if warning.is_none() && Config::needs_rewrite(&text) {
                write_config(&cfg);
            }
            (cfg, warning)
        }
        Err(_) => {
            write_config(&Config::DEFAULT);
            (Config::DEFAULT, None)
        }
    };
    if let Some(w) = &warning {
        tracing::warn!("[ChunkLoader] {CONFIG_FILE}: {}", w.render(log_lang()));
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

/// Flips `chat_progress` and returns the new value.
pub fn toggle_chat_progress() -> bool {
    let cur = config().chat_progress;
    update_config(|c| c.chat_progress = !cur).chat_progress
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

/// Runs the sender's pending action. The message is the reply.
pub fn confirm(key: &str) -> Result<Msg, Msg> {
    match take_pending(key) {
        None => Err(msg!(
            "Nothing to confirm. A confirmation expires after 30 seconds."
        )),
        Some(Action::Cancel(world)) => match cancel(world.as_deref()) {
            0 => Err(msg!("No tasks to cancel.")),
            n => Ok(msg!("[ChunkLoader] Cancelled {0} task(s).", n)),
        },
        Some(Action::Trim(spec, starter)) => {
            let world = spec.world.clone();
            let total = start(*spec, None, starter)?;
            Ok(msg!(
                "[ChunkLoader] Trim started for {0} ({1} chunks to scan).",
                world,
                total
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
pub fn read_csv(name: &str) -> Result<Vec<(i32, i32)>, Msg> {
    validate_csv_name(name)?;
    let path = csv_path(name);
    let text = fs::read_to_string(&path)
        .map_err(|e| msg!("cannot read {0}: {1}", &path, e.to_string()))?;
    parse_csv(&text).map_err(|e| msg!("{0}: {1}", &path, e))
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

/// Writes `tasks.json` unless it would not change.
fn save(st: &mut State) {
    let specs = snapshot(st);
    if specs.is_empty() {
        st.last_written.clear();
        write_saved(&specs);
        return;
    }
    let text = encode_tasks(&specs);
    if text == st.last_written {
        return;
    }
    if let Err(e) = write_atomic(SAVE_FILE, &text) {
        tracing::warn!("[ChunkLoader] could not save tasks to {SAVE_FILE}: {e}");
        return;
    }
    st.last_written = text;
}

/// Reads the csv list of a saved task and checks it against the fingerprint taken at start.
fn load_csv_checked(spec: &TaskSpec, name: &str) -> Result<Vec<(i32, i32)>, Msg> {
    let list = read_csv(name)?;
    if let (Some(len), Some(hash)) = (spec.csv_len, spec.csv_hash)
        && csv_fingerprint(&list) != (len, hash)
    {
        return Err(msg!("{0} changed since the task started", csv_path(name)));
    }
    Ok(list)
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
        let task = if spec.pattern == Pattern::Csv {
            let loaded = match spec.csv.clone() {
                Some(name) => load_csv_checked(&spec, &name),
                None => Err(msg!("no csv file name saved")),
            };
            match loaded {
                Ok(list) => new_task(spec, Some(list), paused, t, None, rate),
                Err(e) => {
                    log_warn(&msg!(
                        "[ChunkLoader] Task for {0} stays paused and saved: {1}",
                        &spec.world,
                        &e
                    ));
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
fn held_task(spec: TaskSpec, why: Msg, t: f64, rate: u32) -> Task {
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
    held: Option<Msg>,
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
        next_save: 0.0,
        memory_note: f64::NEG_INFINITY,
        seen: BTreeMap::new(),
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

pub fn already_present(world: &str) -> Msg {
    msg!("A task is already present for {0}. Cancel it first.", world)
}

/// Starts a task and returns its total chunk count, or reports why it cannot start.
pub fn start(
    mut spec: TaskSpec,
    csv: Option<Vec<(i32, i32)>>,
    starter: Starter,
) -> Result<u64, Msg> {
    if has_task(&spec.world) {
        return Err(already_present(&spec.world));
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
        return Err(already_present(&task.spec.world));
    }
    st.tasks.insert(task.spec.world.clone(), task);
    ensure_pump(&mut st);
    save(&mut st);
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
    save(&mut st);
    n
}

/// Resumes paused tasks (all, or one world). Returns how many were resumed and a message for
/// each task that stays paused because its csv file cannot be read or changed.
pub fn resume(world: Option<&str>, starter: Starter) -> (usize, Vec<Msg>) {
    // Held tasks reload their csv list first, outside the state lock.
    let held: Vec<(String, TaskSpec)> = state()
        .tasks
        .iter()
        .filter(|(n, t)| t.paused && t.held.is_some() && selected(world, n))
        .map(|(n, t)| (n.clone(), t.spec.clone()))
        .collect();
    let mut reloaded: BTreeMap<String, Result<ChunkIterator, Msg>> = BTreeMap::new();
    for (name, spec) in held {
        let result = match spec.csv.as_deref() {
            Some(csv) => load_csv_checked(&spec, csv).map(|list| spec.iterator_with(Some(list))),
            None => Err(msg!("no csv file name saved")),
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
                        _ => msg!("csv list not reloaded"),
                    };
                    let line = msg!("[ChunkLoader] Task for {0} stays paused: {1}", name, &why);
                    log_warn(&line);
                    refused.push(line);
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
    save(&mut st);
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
    save(&mut st);
}

pub fn status_lines() -> Vec<Msg> {
    state()
        .tasks
        .iter()
        .map(|(world, t)| {
            if t.paused {
                let held = t
                    .held
                    .as_ref()
                    .map_or_else(|| Msg::text(""), |h| msg!(" ({0})", h));
                msg!(
                    "[ChunkLoader] {0} paused for {1}. Processed: {2} chunks ({3}%), Current: {4}, {5}{6}{7}",
                    kind_msg(t.spec.kind),
                    world,
                    t.progress.processed(),
                    format!("{:.2}", t.progress.percent()),
                    t.current.0,
                    t.current.1,
                    trim_counts(t),
                    held,
                )
            } else {
                progress_line(world, t)
            }
        })
        .collect()
}

fn kind_msg(kind: TaskKind) -> Msg {
    match kind {
        TaskKind::Generate => msg!("Task"),
        TaskKind::Trim => msg!("Trim"),
    }
}

fn trim_counts(t: &Task) -> Msg {
    if t.spec.kind != TaskKind::Trim {
        return Msg::text("");
    }
    let retry = match t.pending() {
        0 => Msg::text(""),
        n => msg!(
            ", Retrying: {0} (round {1}/{2})",
            n,
            t.retry_round + 1,
            MAX_RETRY_ROUNDS
        ),
    };
    msg!(
        ", Deleted: {0}, Skipped: {1}{2}",
        t.deleted,
        t.skipped,
        retry
    )
}

fn waiting_msg(t: &Task) -> Msg {
    t.waiting
        .map_or_else(|| Msg::text(""), |w| msg!(" ({0})", w.msg()))
}

fn progress_line(world: &str, t: &Task) -> Msg {
    msg!(
        "[ChunkLoader] {0} running for {1}{2}. Processed: {3} chunks ({4}%), ETA: {5}, Rate: {6} cps, Current: {7}, {8}{9}",
        kind_msg(t.spec.kind),
        world,
        waiting_msg(t),
        t.progress.processed(),
        format!("{:.2}", t.progress.percent()),
        t.progress.eta_msg(),
        format!("{:.1}", t.progress.rate()),
        t.current.0,
        t.current.1,
        trim_counts(t),
    )
}

// ---------------------------------------------------------------------- pump

/// Sends a message to the starting player, in their language, when they are online.
fn tell(server: &Server, starter: Starter, line: &Msg) {
    if let Some((high, low)) = starter
        && let Some(player) = server.get_player_by_uuid(Uuid { high, low })
    {
        let lang = Lang::from_locale(&player.get_locale());
        player.send_system_message(TextComponent::text(&line.render(lang)), false);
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
    /// Inhabited trim: the time was just read and is at most the limit. Tried again later, and
    /// deleted then if it is unloaded and the read is still fresh.
    Seen,
}

/// The work of one run: new scan chunks with their sequence numbers, or a retry batch.
enum Work {
    Scan(Vec<(u64, (i32, i32))>),
    /// Retry batch and, per chunk, whether its inhabited time was read within `SEEN_SECS`.
    Retry(Vec<(i32, i32)>, Vec<bool>),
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
    log_warn(&msg!(
        "[ChunkLoader] World '{0}' is not loaded, its task is paused and stays saved. Use /chunkloader continue once the world is back.",
        name
    ));
    stop_pump_if_idle(&mut st);
    save(&mut st);
}

/// Applies the players-online rule, the memory guard and the lag throttle. Returns false when the
/// task must not claim new chunks this tick. `loaded` is the world's loaded chunk count.
fn may_claim(task: &mut Task, cfg: &Config, players: u32, mspt: f64, loaded: u32, t: f64) -> bool {
    task.waiting = None;
    let rate = cfg.effective_rate(cfg.players_trigger(players));
    if task.bucket.rate() != rate {
        task.bucket.set_rate(rate, t);
    }
    let players_on = cfg.players_trigger(players);
    if players_on && cfg.players_online == PlayersOnline::Pause {
        task.waiting = Some(Wait::Players);
        return false;
    }
    if cfg.max_loaded_chunks != 0 && loaded > cfg.max_loaded_chunks {
        task.waiting = Some(Wait::Memory);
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
        task.waiting = Some(Wait::Lag);
        return false;
    }
    true
}

/// Claims new work for the task under the state lock. `None` when there is nothing to start.
fn claim(server: &Server, world: &World, name: &str) -> Option<Claim> {
    let (players, mspt) = (server.get_player_count(), server.get_mspt());
    let loaded = world.get_loaded_chunk_count();
    let mut st = state();
    let cfg = st.config.clone();
    let task = st.tasks.get_mut(name)?;
    if task.paused || task.held.is_some() {
        return None;
    }
    let t = now();
    if !may_claim(task, &cfg, players, mspt, loaded, t) {
        if task.waiting == Some(Wait::Memory) && t - task.memory_note >= MEMORY_NOTE_SECS {
            task.memory_note = t;
            log_info(&msg!(
                "[ChunkLoader] {0} holds {1} loaded chunks (limit {2}), waiting until Pumpkin unloads some.",
                name,
                loaded,
                cfg.max_loaded_chunks
            ));
        }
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
        let fresh = batch
            .iter()
            .map(|c| task.seen.get(c).is_some_and(|&s| t - s <= SEEN_SECS))
            .collect();
        Work::Retry(batch, fresh)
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
        Outcome::Seen => {
            task.retry.push(chunk);
            task.seen.insert(chunk, t);
        }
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

async fn run_retry(
    world: &World,
    claim: &Claim,
    batch: &[(i32, i32)],
    fresh: &[bool],
) -> Vec<Outcome> {
    let spec = claim.trim.as_ref().map(|(spec, _)| spec);
    join_all(
        batch
            .iter()
            .zip(fresh)
            .map(|(&(x, z), &fresh)| retry_chunk(world, &claim.cancel, spec, fresh, x, z)),
    )
    .await
}

async fn step(server: &Server, name: &str) {
    let Some(world) = server.get_world_by_name(name) else {
        world_missing(name);
        return;
    };
    if save_due(name) {
        save_world(&world, name).await;
    }
    // Claim under the lock, then release it before awaiting anything.
    let Some(claim) = claim(server, &world, name) else {
        return;
    };
    let retried = match &claim.work {
        Work::Scan(chunks) => {
            run_scan(&world, name, &claim, chunks).await;
            None
        }
        Work::Retry(batch, fresh) => Some(run_retry(&world, &claim, batch, fresh).await),
    };

    let (finished_line, message, starter, save_after) = {
        let mut st = state();
        let (silent, interval) = (st.config.silent, st.config.update_interval as f64);
        let chat = st.config.chat_progress;
        let log_interval = st.config.log_interval as f64;
        let Some(task) = own_task(&mut st, name, &claim.cancel) else {
            return; // cancelled while the chunks were in flight
        };
        let t = now();
        let starter = task.starter;
        let is_trim = task.spec.kind == TaskKind::Trim;
        let mut finish = false;
        let mut notice = None;
        if let (Some(outcomes), Work::Retry(batch, _)) = (retried, &claim.work) {
            task.inflight = 0;
            for (o, &chunk) in outcomes.into_iter().zip(batch) {
                match o {
                    Outcome::Deleted => task.deleted += 1,
                    Outcome::Skipped => task.skipped += 1,
                    Outcome::Retry => task.retry_next.push(chunk),
                    Outcome::Seen => {
                        task.retry_next.push(chunk);
                        task.seen.insert(chunk, t);
                    }
                    Outcome::Untouched => {}
                }
                if o != Outcome::Retry && o != Outcome::Seen {
                    task.seen.remove(&chunk);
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
            notice = Some(msg!(
                "[ChunkLoader] Task paused for {0}: could not load chunk {1}, {2}. Progress is saved. Use /chunkloader continue to retry.",
                name,
                task.current.0,
                task.current.1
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
                notice = Some(msg!(
                    "[ChunkLoader] Trim scan finished for {0}. Retrying {1} loaded chunk(s) every {2} s, up to {3} rounds.",
                    name,
                    task.retry.len(),
                    format!("{RETRY_INTERVAL_SECS:.0}"),
                    MAX_RETRY_ROUNDS
                ));
            } else {
                finish = true;
            }
        }
        if finish {
            // Chunks that stayed loaded through every round count as skipped.
            let skipped_total = task.skipped + task.pending() as u64;
            let extra = if is_trim {
                msg!(
                    ", Deleted: {0}, Skipped: {1}{2}",
                    task.deleted,
                    skipped_total,
                    ""
                )
            } else {
                Msg::text("")
            };
            let line = msg!(
                "[ChunkLoader] {0} finished for {1}. Processed: {2} chunks ({3}%){4}, Total time: {5}",
                kind_msg(task.spec.kind),
                name,
                task.progress.processed(),
                format!("{:.2}", task.progress.percent()),
                extra,
                format_duration((t - task.started).max(0.0) as u64),
            );
            let generated = task.spec.kind == TaskKind::Generate && st.config.save_interval != 0;
            st.tasks.remove(name);
            stop_pump_if_idle(&mut st);
            save(&mut st);
            (Some(line), None, starter, generated)
        } else if let Some(line) = notice {
            stop_pump_if_idle(&mut st);
            save(&mut st);
            (Some(line), None, starter, false)
        } else {
            let mut message = None;
            let mut log_now = false;
            if t - task.last_log >= log_interval {
                task.last_log = t;
                log_now = true;
            }
            if !silent && chat && starter.is_some() && t - task.last_msg >= interval {
                task.last_msg = t;
                message = Some(progress_line(name, task));
            }
            if log_now && !silent {
                log_info(&progress_line(name, task));
            }
            if t - st.last_tasks_save >= TASKS_SAVE_SECS {
                st.last_tasks_save = t;
                save(&mut st);
            }
            (None, message, starter, false)
        }
    };
    if let Some(line) = finished_line {
        log_info(&line);
        tell(server, starter, &line);
    }
    if save_after {
        save_world(&world, name).await;
    }
    if let Some(line) = message {
        tell(server, starter, &line);
    }
}

/// Whether the periodic world save of a running task is due. Moves the next save time forward
/// under the lock, so overlapping runs save once.
fn save_due(name: &str) -> bool {
    let mut st = state();
    let minutes = st.config.save_interval;
    let Some(task) = st.tasks.get_mut(name) else {
        return false;
    };
    if minutes == 0 || task.paused {
        return false;
    }
    let t = now();
    let period = minutes as f64 * 60.0;
    if task.next_save == 0.0 {
        task.next_save = t + period;
        return false;
    }
    if t < task.next_save {
        return false;
    }
    task.next_save = t + period;
    true
}

/// Writes the world's chunks to disk, so a crash loses at most `save_interval` minutes of work.
async fn save_world(world: &World, name: &str) {
    match world.save().await {
        Ok(()) => log_info(&msg!("[ChunkLoader] Saved world {0}.", name)),
        Err(e) => log_warn(&msg!(
            "[ChunkLoader] Could not save world {0}: {1}",
            name,
            e
        )),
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

/// Inhabited time of the chunk if it is loaded right now. The handle and the read happen without
/// an await in between: reading a chunk the host already unloaded is an error that stops the
/// plugin, so `is-loaded` is checked first.
fn loaded_inhabited(world: &World, x: i32, z: i32) -> Option<i64> {
    let chunk = world.get_chunk(x, z)?;
    chunk.is_loaded().then(|| chunk.get_inhabited_time())
}

/// Reads the inhabited time, loading the (generated) chunk without generating when needed.
async fn read_inhabited(world: &World, x: i32, z: i32) -> Option<i64> {
    if let Some(t) = loaded_inhabited(world, x, z) {
        return Some(t);
    }
    let chunk = world.load_chunk(x, z, false).await?;
    chunk.is_loaded().then(|| chunk.get_inhabited_time())
}

/// Sorts a chunk of an inhabited trim by its time: kept when players spent more than `max`
/// ticks (or it cannot be read), else `Seen`, a candidate that is deleted once it is unloaded.
async fn inhabited_outcome(world: &World, max: i64, x: i32, z: i32) -> Outcome {
    match read_inhabited(world, x, z).await {
        Some(t) if t <= max => Outcome::Seen,
        _ => Outcome::Untouched,
    }
}

/// Deletes a selected chunk. With an inhabited filter the chunk is only read here; it becomes a
/// candidate that the retry rounds delete after checking it again.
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
    if !world.is_chunk_generated(x, z).await {
        return Outcome::Untouched;
    }
    if let Some(max) = spec.inhabited_max {
        return inhabited_outcome(world, max, x, z).await;
    }
    if world.is_chunk_loaded(x, z) {
        return Outcome::Retry;
    }
    delete_chunk(world, cancel, x, z).await
}

/// Retries a selected chunk. With an inhabited filter an unloaded chunk is deleted only when its
/// time was read within the last `SEEN_SECS` (`fresh`); otherwise it is read again first, and a
/// loaded one is read again each round, so a player visiting it in between keeps it.
async fn retry_chunk(
    world: &World,
    cancel: &AtomicBool,
    spec: Option<&TrimSpec>,
    fresh: bool,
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
    if !world.is_chunk_generated(x, z).await {
        return Outcome::Untouched;
    }
    if let Some(max) = spec.inhabited_max {
        if world.is_chunk_loaded(x, z) {
            return match loaded_inhabited(world, x, z) {
                Some(t) if t > max => Outcome::Untouched,
                Some(_) => Outcome::Seen,
                None => Outcome::Retry,
            };
        }
        if !fresh {
            return inhabited_outcome(world, max, x, z).await;
        }
    } else if world.is_chunk_loaded(x, z) {
        return Outcome::Retry;
    }
    delete_chunk(world, cancel, x, z).await
}

#[cfg(all(test, not(target_family = "wasm")))]
#[path = "task_tests.rs"]
mod tests;
