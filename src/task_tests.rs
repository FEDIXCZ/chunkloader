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
fn inhabited_trim_never_loads_chunk_and_rechecks_after_loaded_retry() {
    let _guard = setup();
    let server = server();
    let cancel = AtomicBool::new(false);
    {
        let mut host = server.0.0.lock().unwrap();
        host.generated.insert((0, 0));
        host.loaded.insert((0, 0));
        host.inhabited.insert((0, 0), 0);
    }
    let result = trim_chunk(&server.0, &cancel, &trim(Some(10)), None, 0, 0)
        .now_or_never()
        .unwrap();
    assert!(matches!(result, Outcome::Retry));
    assert!(
        server.0.0.lock().unwrap().loads.is_empty(),
        "inhabited inspection must not load a chunk"
    );
    let mut s = spec();
    s.kind = TaskKind::Trim;
    s.trim = Some(trim(Some(10)));
    s.processed = 3;
    s.retry = vec![(0, 0)];
    let mut task = new_task(s, None, false, now(), None, 0);
    task.next_retry = 0.0;
    state().tasks.insert("world".into(), task);
    {
        let mut host = server.0.0.lock().unwrap();
        host.loaded.clear();
        host.inhabited.insert((0, 0), 11);
    }
    tick(&server);
    let host = server.0.0.lock().unwrap();
    assert!(host.generated.contains(&(0, 0)));
    assert!(
        host.deletes.is_empty(),
        "retry must retain a chunk that now exceeds inhabited limit"
    );
}

#[test]
fn inhabited_trim_retains_above_limit_and_deletes_at_limit_without_loading() {
    let _guard = setup();
    let server = server();
    let cancel = AtomicBool::new(false);
    {
        let mut host = server.0.0.lock().unwrap();
        host.generated.extend([(0, 0), (1, 0)]);
        host.inhabited.insert((0, 0), 11);
        host.inhabited.insert((1, 0), 10);
    }
    let above = trim_chunk(&server.0, &cancel, &trim(Some(10)), None, 0, 0)
        .now_or_never()
        .unwrap();
    let at = trim_chunk(&server.0, &cancel, &trim(Some(10)), None, 1, 0)
        .now_or_never()
        .unwrap();
    assert!(matches!(above, Outcome::Untouched));
    assert!(matches!(at, Outcome::Deleted));
    let host = server.0.0.lock().unwrap();
    assert!(host.loads.is_empty());
    assert_eq!(host.deletes, vec![(1, 0)]);
}

#[test]
fn inhabited_trim_failure_or_invalid_limit_never_falls_back_to_unconditional_delete() {
    let _guard = setup();
    let server = server();
    let cancel = AtomicBool::new(false);
    {
        let mut host = server.0.0.lock().unwrap();
        host.generated.insert((0, 0));
        host.fail_trim.insert((0, 0));
    }
    let failed = trim_chunk(&server.0, &cancel, &trim(Some(10)), None, 0, 0)
        .now_or_never()
        .unwrap();
    let invalid = trim_chunk(&server.0, &cancel, &trim(Some(-1)), None, 0, 0)
        .now_or_never()
        .unwrap();
    assert!(matches!(failed, Outcome::Skipped));
    assert!(matches!(invalid, Outcome::Untouched));
    let host = server.0.0.lock().unwrap();
    assert!(host.generated.contains(&(0, 0)));
    assert!(host.deletes.is_empty());
    assert!(host.loads.is_empty());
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
fn trim_retries_spend_same_rate_bucket_as_scan() {
    let _guard = setup();
    let mut s = spec();
    s.kind = TaskKind::Trim;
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
