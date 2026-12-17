use super::*;
use crate::task_test_support::{Host, fs};
use futures_util::FutureExt;

static SERIAL: Mutex<()> = Mutex::new(());

fn setup() -> MutexGuard<'static, ()> {
    let guard = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut st = state();
    st.tasks.clear();
    st.config = Config::DEFAULT;
    st.pump = None;
    fs::clear();
    guard
}

fn spec() -> TaskSpec {
    let mut s = Selection::default().to_spec("world".into());
    s.pattern = Pattern::Loop;
    s.shape = crate::shape::Shape::Rectangle;
    s.radius_x = 1;
    s.radius_z = 0;
    s
}

fn tick(server: &Server) {
    step(server, "world")
        .now_or_never()
        .expect("fake host should be ready");
}

fn server() -> Server {
    Server(World(Arc::new(Mutex::new(Host::default()))))
}

fn trim(max: Option<i64>) -> TrimSpec {
    TrimSpec {
        outside: false,
        inhabited_max: max,
        keep_shape: crate::shape::Shape::Square,
        keep_center_x: 0,
        keep_center_z: 0,
        keep_radius_x: 0,
        keep_radius_z: 0,
    }
}

#[test]
fn trim_retries_loaded_chunk_and_deletes_it_once_unloaded() {
    let _guard = setup();
    let mut s = spec();
    s.radius_x = 0;
    s.kind = TaskKind::Trim;
    s.trim = Some(trim(None));
    state()
        .tasks
        .insert("world".into(), new_task(s, None, false, now(), None, 0));
    let server = server();
    {
        let mut host = server.0.0.lock().unwrap();
        host.generated.insert((0, 0));
        host.loaded.insert((0, 0));
    }
    tick(&server);
    {
        let host = server.0.0.lock().unwrap();
        assert!(host.deletes.is_empty());
        assert!(host.generated.contains(&(0, 0)));
    }
    assert_eq!(state().tasks["world"].pending(), 1);
    server.0.0.lock().unwrap().loaded.clear();
    state().tasks.get_mut("world").unwrap().next_retry = 0.0;
    tick(&server);
    assert_eq!(server.0.0.lock().unwrap().deletes, vec![(0, 0)]);
    assert!(!has_task("world"));
}

fn legacy_file() -> TaskSpec {
    let mut s = spec();
    s.kind = TaskKind::Trim;
    s.pattern = Pattern::Region;
    s.trim = Some(trim(Some(600)));
    s
}

#[test]
fn saved_trim_with_inhabited_filter_never_deletes_and_can_be_cancelled() {
    let _guard = setup();
    write_saved(&[legacy_file()]);
    assert!(read_saved()[0].trim.unwrap().has_legacy_filter());
    state().config.continue_on_restart = true;
    assert_eq!(load_saved(), 1);
    let server = server();
    {
        let mut host = server.0.0.lock().unwrap();
        host.generated.extend([(-1, 0), (0, 0), (1, 0)]);
    }
    assert!(state().tasks["world"].paused);
    tick(&server);
    let (n, refused) = resume(Some("world"), None);
    assert_eq!(n, 0);
    assert!(refused[0].contains("/chunkloader cancel"));
    assert!(state().tasks["world"].paused);
    tick(&server);
    assert!(server.0.0.lock().unwrap().deletes.is_empty());
    // Still saved, with the filter value intact.
    assert_eq!(read_saved()[0].trim.unwrap().inhabited_max, Some(600));
    assert!(start(legacy_file(), None, None).is_err());
    assert_eq!(cancel(Some("world")), 1);
    assert!(!has_task("world"));
    assert!(read_saved().is_empty());
}

#[test]
fn generation_load_modes_report_none_as_failure_but_keep_intentional_skips() {
    let _guard = setup();
    // generated, only_existing, force_load, fails, success, requested load(generate)
    for (generated, existing, force, fails, success, load) in [
        (false, false, false, false, true, Some(true)),
        (false, false, false, true, false, Some(true)),
        (true, false, false, true, true, None),
        (false, true, false, true, true, None),
        (true, true, false, false, true, Some(false)),
        (true, true, false, true, false, Some(false)),
        (true, false, true, false, true, Some(false)),
        (true, false, true, true, false, Some(false)),
        (false, false, true, true, false, Some(true)),
    ] {
        let server = server();
        let cancel = AtomicBool::new(false);
        {
            let mut host = server.0.0.lock().unwrap();
            if generated {
                host.generated.insert((0, 0));
            }
            if fails {
                host.fail_load.insert((0, 0));
            }
        }
        let result = generate(&server.0, &cancel, existing, force, 0, 0)
            .now_or_never()
            .unwrap();
        assert_eq!(
            result, success,
            "generated={generated}, existing={existing}, force={force}, fails={fails}"
        );
        assert_eq!(
            server.0.0.lock().unwrap().loads,
            load.map(|flag| vec![(0, 0, flag)]).unwrap_or_default()
        );
    }
}

#[test]
fn trim_scan_tokens_are_not_reset_when_entering_retry_phase() {
    let _guard = setup();
    state().config.rate_limit = 1;
    let mut s = spec();
    s.radius_x = 0;
    s.kind = TaskKind::Trim;
    s.trim = Some(trim(None));
    state().tasks.insert(
        "world".into(),
        new_task(s, None, false, now() - 2.0, None, 1),
    );
    let server = server();
    {
        let mut host = server.0.0.lock().unwrap();
        host.generated.insert((0, 0));
        host.loaded.insert((0, 0));
    }
    tick(&server);
    {
        let mut st = state();
        let task = st.tasks.get_mut("world").unwrap();
        assert!(task.retrying);
        task.next_retry = 0.0;
    }
    server.0.0.lock().unwrap().loaded.clear();
    tick(&server);
    assert!(server.0.0.lock().unwrap().deletes.is_empty());
    assert_eq!(state().tasks["world"].pending(), 1);
}

#[test]
fn damaged_trim_save_without_spec_never_deletes_retries() {
    let _guard = setup();
    let mut s = spec();
    s.kind = TaskKind::Trim;
    s.processed = 3;
    s.retry = vec![(0, 0)];
    let mut task = new_task(s, None, false, now() - 2.0, None, 1);
    task.next_retry = 0.0;
    state().tasks.insert("world".into(), task);
    let server = server();
    server.0.0.lock().unwrap().generated.insert((0, 0));
    tick(&server);
    assert!(server.0.0.lock().unwrap().deletes.is_empty());
}

#[test]
fn trim_retries_spend_same_rate_bucket_as_scan() {
    let _guard = setup();
    state().config.rate_limit = 1;
    let mut s = spec();
    s.kind = TaskKind::Trim;
    s.trim = Some(trim(None));
    s.processed = 3;
    s.retry = vec![(-1, 0), (0, 0), (1, 0)];
    let mut task = new_task(s, None, false, now() - 2.0, None, 1);
    task.next_retry = 0.0;
    state().tasks.insert("world".into(), task);
    let server = server();
    server
        .0
        .0
        .lock()
        .unwrap()
        .generated
        .extend([(-1, 0), (0, 0), (1, 0)]);
    tick(&server);
    assert_eq!(server.0.0.lock().unwrap().deletes, vec![(-1, 0)]);
    tick(&server);
    assert_eq!(server.0.0.lock().unwrap().deletes, vec![(-1, 0)]);
    assert_eq!(state().tasks["world"].pending(), 2);
}

#[test]
fn failed_first_generation_load_pauses_without_finishing_or_advancing_saved_progress() {
    let _guard = setup();
    let s = spec();
    state().tasks.insert(
        "world".into(),
        new_task(s, None, false, now(), Some((1, 2)), 0),
    );
    let server = server();
    server.0.0.lock().unwrap().fail_load.insert((-1, 0));
    tick(&server);
    let st = state();
    let task = st
        .tasks
        .get("world")
        .expect("failed generation must remain resumable");
    assert!(task.paused);
    assert_eq!(task.progress.processed(), 0);
    assert_eq!(snapshot(&st)[0].processed, 0);
    drop(st);
    assert_eq!(read_saved()[0].processed, 0);
    let host = server.0.0.lock().unwrap();
    assert!(host.messages.iter().all(|m| !m.contains("finished")));
    assert!(host.messages.iter().any(|m| m.contains("paused")));
}

#[test]
fn failed_middle_generation_load_resumes_at_failed_position_and_finishes_after_success() {
    let _guard = setup();
    state().tasks.insert(
        "world".into(),
        new_task(spec(), None, false, now(), None, 0),
    );
    let server = server();
    server.0.0.lock().unwrap().fail_load.insert((0, 0));
    tick(&server);
    {
        let st = state();
        let task = st
            .tasks
            .get("world")
            .expect("a failed middle load cannot finish the task");
        assert!(task.paused);
        assert_eq!(task.progress.processed(), 1);
        assert_eq!(snapshot(&st)[0].processed, 1);
    }
    assert_eq!(read_saved()[0].processed, 1);
    // Keep failing once after resuming: the successful prefix must stay at one.
    assert_eq!(resume(Some("world"), None).0, 1);
    tick(&server);
    assert_eq!(state().tasks["world"].progress.processed(), 1);
    server.0.0.lock().unwrap().fail_load.clear();
    assert_eq!(resume(Some("world"), None).0, 1);
    tick(&server);
    assert!(!has_task("world"));
    assert!(read_saved().is_empty());
    let h = server.0.0.lock().unwrap();
    assert_eq!(
        h.loads
            .iter()
            .filter(|&&(x, z, _)| (x, z) == (0, 0))
            .count(),
        3
    );
    assert_eq!(
        h.loads
            .iter()
            .filter(|&&(x, z, _)| (x, z) == (-1, 0))
            .count(),
        1
    );
}

#[test]
fn failed_generation_restart_reloads_saved_prefix_and_retries_failed_chunk() {
    let _guard = setup();
    state().tasks.insert(
        "world".into(),
        new_task(spec(), None, false, now(), None, 0),
    );
    let server = server();
    server.0.0.lock().unwrap().fail_load.insert((0, 0));
    tick(&server);
    assert_eq!(read_saved()[0].processed, 1);
    state().tasks.clear();
    assert_eq!(load_saved(), 1);
    assert!(state().tasks["world"].paused);
    server.0.0.lock().unwrap().fail_load.clear();
    assert_eq!(resume(Some("world"), None).0, 1);
    tick(&server);
    assert!(!has_task("world"));
    assert_eq!(
        server
            .0
            .0
            .lock()
            .unwrap()
            .loads
            .iter()
            .filter(|&&(x, z, _)| (x, z) == (0, 0))
            .count(),
        2
    );
}

#[test]
fn csv_generation_failure_replays_original_list_and_preserves_held_reload_checks() {
    let _guard = setup();
    let mut s = spec();
    s.pattern = Pattern::Csv;
    s.csv = Some("chunks".into());
    let list = vec![(10, 20), (30, 40), (50, 60)];
    fs::write("data/chunks.csv", "10,20\n30,40\n50,60").unwrap();
    start(s, Some(list), None).unwrap();
    let server = server();
    server.0.0.lock().unwrap().fail_load.insert((30, 40));
    tick(&server);
    assert_eq!(read_saved()[0].processed, 1);
    // In-memory resume uses the original iterator even if the file disappears.
    fs::remove_file("data/chunks.csv").unwrap();
    server.0.0.lock().unwrap().fail_load.clear();
    state().config.batch_size = 1;
    assert_eq!(resume(Some("world"), None).0, 1);
    tick(&server);
    assert_eq!(state().tasks["world"].progress.processed(), 2);
    shutdown();
    state().tasks.clear();
    assert_eq!(load_saved(), 1);
    assert_eq!(read_saved()[0].processed, 2);
    assert!(state().tasks["world"].held.is_some());
    assert_eq!(resume(Some("world"), None).0, 0);
    fs::write("data/chunks.csv", "10,20\n99,99\n50,60").unwrap();
    assert_eq!(resume(Some("world"), None).0, 0);
    fs::write("data/chunks.csv", "10,20\n30,40\n50,60").unwrap();
    assert_eq!(resume(Some("world"), None).0, 1);
    tick(&server);
    assert!(!has_task("world"));
}

#[test]
fn players_online_pause_starts_nothing_until_the_server_is_empty() {
    let _guard = setup();
    state().config.players_online = PlayersOnline::Pause;
    state().tasks.insert(
        "world".into(),
        new_task(spec(), None, false, now(), None, 0),
    );
    let server = server();
    server.0.0.lock().unwrap().players = 1;
    tick(&server);
    assert!(server.0.0.lock().unwrap().loads.is_empty());
    assert_eq!(state().tasks["world"].waiting, Some(Wait::Players));
    assert!(status_lines()[0].contains("waiting while players are online"));
    server.0.0.lock().unwrap().players = 0;
    tick(&server);
    assert!(!has_task("world"));
}

#[test]
fn players_online_slow_caps_the_task_rate() {
    let _guard = setup();
    state().config.players_online = PlayersOnline::Slow;
    state().config.players_online_rate_limit = 3;
    state().tasks.insert(
        "world".into(),
        new_task(spec(), None, false, now(), None, 0),
    );
    let server = server();
    server.0.0.lock().unwrap().players = 2;
    tick(&server);
    assert_eq!(state().tasks["world"].bucket.rate(), 3);
    server.0.0.lock().unwrap().players = 0;
    tick(&server);
    assert!(!has_task("world"));
}

#[test]
fn lag_throttle_shrinks_the_window_and_holds_back() {
    let _guard = setup();
    state().config.batch_size = 4;
    let mut s = spec();
    s.radius_x = 20;
    state()
        .tasks
        .insert("world".into(), new_task(s, None, false, now(), None, 0));
    let server = server();
    server.0.0.lock().unwrap().mspt = 200.0;
    tick(&server);
    assert_eq!(state().tasks["world"].window, 2);
    assert_eq!(server.0.0.lock().unwrap().loads.len(), 2);
    for _ in 0..2 {
        state().tasks.get_mut("world").unwrap().next_throttle_check = 0.0;
        tick(&server);
    }
    let task = &state().tasks["world"];
    assert_eq!(task.window, 1);
    assert_eq!(task.waiting, Some(Wait::Lag));
}

#[test]
fn spiral_restart_resumes_after_the_saved_last_chunk() {
    let _guard = setup();
    state().config.batch_size = 5;
    let mut s = spec();
    s.pattern = Pattern::Spiral;
    s.shape = crate::shape::Shape::Square;
    s.radius_x = 2;
    s.radius_z = 2;
    let all: Vec<_> = s.iterator().collect();
    start(s, None, None).unwrap();
    let server = server();
    tick(&server);
    shutdown();
    let saved = read_saved();
    assert_eq!(saved[0].processed, 5);
    assert_eq!(saved[0].last, Some(all[4]));
    state().tasks.clear();
    assert_eq!(load_saved(), 1);
    assert_eq!(resume(Some("world"), None).0, 1);
    state().config.batch_size = 256;
    tick(&server);
    assert!(!has_task("world"));
    let loads: Vec<_> = server
        .0
        .0
        .lock()
        .unwrap()
        .loads
        .iter()
        .map(|&(x, z, _)| (x, z))
        .collect();
    assert_eq!(loads, all);
}

#[test]
fn progress_goes_to_the_boss_bar_and_is_hidden_on_cancel() {
    let _guard = setup();
    display::SHOWN.lock().unwrap().clear();
    display::HIDDEN.lock().unwrap().clear();
    state().config.batch_size = 1;
    let mut s = spec();
    s.radius_x = 10;
    let mut task = new_task(s, None, false, now(), Some((1, 2)), 0);
    task.last_msg = -10.0;
    state().tasks.insert("world".into(), task);
    let server = server();
    tick(&server);
    let shown = display::SHOWN.lock().unwrap().clone();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].0, "world");
    assert!(shown[0].2.contains("ChunkLoader world"));
    assert!(server.0.0.lock().unwrap().messages.is_empty());
    assert_eq!(cancel(Some("world")), 1);
    assert_eq!(display::HIDDEN.lock().unwrap().clone(), vec!["world"]);
}

#[test]
fn chat_progress_when_the_boss_bar_is_off() {
    let _guard = setup();
    state().config.progress_bossbar = false;
    state().config.batch_size = 1;
    let mut s = spec();
    s.radius_x = 10;
    let mut task = new_task(s, None, false, now(), Some((1, 2)), 0);
    task.last_msg = -10.0;
    state().tasks.insert("world".into(), task);
    let server = server();
    tick(&server);
    let messages = server.0.0.lock().unwrap().messages.clone();
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains("running for world"));
}

#[test]
fn bossbar_command_toggles_and_hides_bars() {
    let _guard = setup();
    display::HIDDEN.lock().unwrap().clear();
    let task = new_task(spec(), None, false, now(), Some((1, 2)), 0);
    state().tasks.insert("world".into(), task);
    assert!(!toggle_bossbar());
    assert!(!config().progress_bossbar);
    assert_eq!(display::HIDDEN.lock().unwrap().clone(), vec!["world"]);
    assert!(toggle_bossbar());
    assert!(config().progress_bossbar);
}
