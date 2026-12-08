use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

fn scratch_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "meridian-locks-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn cross_process_helper_entry() {
    let Some(mode) = std::env::var_os("MERIDIAN_LOCK_CHILD_MODE") else {
        return;
    };
    let mode = mode.to_string_lossy();
    match mode.as_ref() {
        "hold_file" => {
            let lock_path =
                PathBuf::from(std::env::var_os("MERIDIAN_LOCK_PATH").expect("MERIDIAN_LOCK_PATH"));
            let _guard = acquire_file_lock(&lock_path).expect("child acquire file lock");
            println!("LOCKED");
            let _ = std::io::stdout().flush();
            let mut buf = Vec::new();
            let _ = std::io::stdin().read_to_end(&mut buf);
        }
        "hold_slot" => {
            let lock_dir =
                PathBuf::from(std::env::var_os("MERIDIAN_LOCK_DIR").expect("MERIDIAN_LOCK_DIR"));
            let gate_name = std::env::var("MERIDIAN_LOCK_GATE").expect("MERIDIAN_LOCK_GATE");
            let max_slots: usize = std::env::var("MERIDIAN_LOCK_SLOTS")
                .expect("MERIDIAN_LOCK_SLOTS")
                .parse()
                .expect("parse max_slots");
            let guard = acquire_gate_slot(&lock_dir, &gate_name, max_slots)
                .expect("child acquire gate slot");
            println!("LOCKED:{}", guard.slot());
            let _ = std::io::stdout().flush();
            let mut buf = Vec::new();
            let _ = std::io::stdin().read_to_end(&mut buf);
        }
        "handoff" => {
            let lock_path =
                PathBuf::from(std::env::var_os("MERIDIAN_LOCK_PATH").expect("MERIDIAN_LOCK_PATH"));
            let state_path = PathBuf::from(
                std::env::var_os("MERIDIAN_LOCK_STATE").expect("MERIDIAN_LOCK_STATE"),
            );
            let log_path =
                PathBuf::from(std::env::var_os("MERIDIAN_LOCK_LOG").expect("MERIDIAN_LOCK_LOG"));
            let go_path =
                PathBuf::from(std::env::var_os("MERIDIAN_LOCK_GO").expect("MERIDIAN_LOCK_GO"));
            let worker_id = std::env::var("MERIDIAN_LOCK_WORKER").expect("MERIDIAN_LOCK_WORKER");
            let rounds: usize = std::env::var("MERIDIAN_LOCK_ROUNDS")
                .expect("MERIDIAN_LOCK_ROUNDS")
                .parse()
                .expect("parse rounds");

            println!("READY:{worker_id}");
            let _ = std::io::stdout().flush();
            let deadline = Instant::now() + Duration::from_secs(15);
            while !go_path.exists() {
                assert!(Instant::now() < deadline, "timed out waiting for go signal");
                std::thread::sleep(Duration::from_millis(2));
            }

            for round in 0..rounds {
                let guard = acquire_file_lock(&lock_path).expect("acquire persistent lock");
                let prev = fs::read_to_string(&state_path).unwrap_or_default();
                assert!(
                    prev.trim().is_empty(),
                    "concurrent holder observed in {worker_id} round {round}: `{prev}`"
                );
                fs::write(&state_path, &worker_id).expect("write active holder");
                {
                    let mut log = OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&log_path)
                        .expect("open log");
                    writeln!(log, "ENTER {worker_id} {round}").expect("write enter");
                }
                std::thread::sleep(Duration::from_millis(8));
                let observed = fs::read_to_string(&state_path).expect("read active holder");
                assert_eq!(
                    observed.trim(),
                    worker_id,
                    "active holder overwritten mid-critical-section"
                );
                fs::write(&state_path, "").expect("clear active holder");
                {
                    let mut log = OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&log_path)
                        .expect("open log");
                    writeln!(log, "EXIT {worker_id} {round}").expect("write exit");
                }
                guard.unlock().expect("unlock persistent lock");
                std::thread::yield_now();
            }
        }
        other => panic!("unexpected MERIDIAN_LOCK_CHILD_MODE: {other}"),
    }
}

#[test]
fn host_file_lock_blocks_and_releases_across_processes() {
    let dir = scratch_dir("xproc-file");
    let lock_path = dir.join("locks").join("shared.lock");
    let exe = std::env::current_exe().unwrap();

    let mut child = Command::new(exe)
        .args([
            "--exact",
            "locks::tests::cross_process_helper_entry",
            "--nocapture",
        ])
        .env("MERIDIAN_LOCK_CHILD_MODE", "hold_file")
        .env("MERIDIAN_LOCK_PATH", &lock_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "child exited before signalling LOCKED");
        if line.trim() == "LOCKED" {
            break;
        }
    }

    assert!(
        try_acquire_file_lock(&lock_path).unwrap().is_none(),
        "parent must observe cross-process lock conflict while child holds lock"
    );

    drop(child.stdin.take());
    let status = child.wait().unwrap();
    drop(reader);
    assert!(status.success());

    let acquired = try_acquire_file_lock(&lock_path)
        .unwrap()
        .expect("parent should acquire lock immediately after child exits");
    acquired.unlock().unwrap();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gate_slot_guard_enforces_max_slots_across_processes() {
    let dir = scratch_dir("xproc-gate");
    let lock_dir = dir.join("locks");
    let exe = std::env::current_exe().unwrap();

    let spawn_holder = || {
        let mut child = Command::new(&exe)
            .args([
                "--exact",
                "locks::tests::cross_process_helper_entry",
                "--nocapture",
            ])
            .env("MERIDIAN_LOCK_CHILD_MODE", "hold_slot")
            .env("MERIDIAN_LOCK_DIR", &lock_dir)
            .env("MERIDIAN_LOCK_GATE", "render_gate")
            .env("MERIDIAN_LOCK_SLOTS", "2")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).unwrap();
            assert!(n > 0, "child exited before signalling LOCKED");
            if line.trim().starts_with("LOCKED:") {
                break;
            }
        }
        (child, reader)
    };

    let (mut c1, r1) = spawn_holder();
    let (mut c2, r2) = spawn_holder();

    assert!(
        try_acquire_gate_slot(&lock_dir, "render_gate", 2)
            .unwrap()
            .is_none(),
        "all 2 slots must be occupied across processes"
    );

    drop(c1.stdin.take());
    assert!(c1.wait().unwrap().success());
    drop(r1);

    let slot_guard = try_acquire_gate_slot(&lock_dir, "render_gate", 2)
        .unwrap()
        .expect("one slot must become free after first child releases");
    drop(slot_guard);

    drop(c2.stdin.take());
    assert!(c2.wait().unwrap().success());
    drop(r2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn three_process_lock_handoff_preserves_mutual_exclusion() {
    let dir = scratch_dir("xproc-handoff-3");
    let lock_path = dir.join("locks").join("persistent.lock");
    let state_path = dir.join("state.txt");
    let log_path = dir.join("handoff.log");
    let go_path = dir.join("go");
    fs::write(&state_path, "").unwrap();
    let exe = std::env::current_exe().unwrap();

    let rounds = 5usize;
    let mut children = Vec::new();
    for idx in 0..3 {
        let worker = format!("w{idx}");
        let mut child = Command::new(&exe)
            .args([
                "--exact",
                "locks::tests::cross_process_helper_entry",
                "--nocapture",
            ])
            .env("MERIDIAN_LOCK_CHILD_MODE", "handoff")
            .env("MERIDIAN_LOCK_PATH", &lock_path)
            .env("MERIDIAN_LOCK_STATE", &state_path)
            .env("MERIDIAN_LOCK_LOG", &log_path)
            .env("MERIDIAN_LOCK_GO", &go_path)
            .env("MERIDIAN_LOCK_WORKER", &worker)
            .env("MERIDIAN_LOCK_ROUNDS", rounds.to_string())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();

        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).unwrap();
            assert!(n > 0, "worker {worker} exited before READY");
            if line.trim() == format!("READY:{worker}") {
                break;
            }
        }
        children.push((worker, child, reader));
    }

    fs::write(&go_path, b"go").unwrap();
    for (worker, mut child, reader) in children {
        let status = child.wait().unwrap();
        drop(reader);
        assert!(status.success(), "worker {worker} failed: {status}");
    }

    assert!(
        lock_path.is_file(),
        "persistent lockfile must remain on disk across handoffs"
    );
    let log = fs::read_to_string(&log_path).unwrap();
    let lines: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 3 * rounds * 2);
    let mut active: Option<String> = None;
    for line in lines {
        let parts: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(parts.len(), 3, "unexpected log line: {line}");
        match parts[0] {
            "ENTER" => {
                assert!(
                    active.is_none(),
                    "mutual exclusion violated: {:?} entered while {:?} held lock",
                    parts[1],
                    active
                );
                active = Some(format!("{}:{}", parts[1], parts[2]));
            }
            "EXIT" => {
                assert_eq!(
                    active.as_deref(),
                    Some(format!("{}:{}", parts[1], parts[2]).as_str()),
                    "mismatched exit for {line}"
                );
                active = None;
            }
            other => panic!("unexpected event {other}"),
        }
    }
    assert!(active.is_none());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn target_lock_key_folds_leaf_case_and_uses_physical_parent_id() {
    let dir = scratch_dir("key");
    let sub = dir.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let k1 = target_lock_key(&sub.join("Voice.JSON")).unwrap();
    let k2 = target_lock_key(&dir.join("sub").join(".").join("voice.json")).unwrap();
    let k3 = target_lock_key(&sub.join("other.json")).unwrap();
    assert_eq!(k1, k2);
    assert_ne!(k1, k3);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn explicit_unlock_closes_the_file() {
    let dir = scratch_dir("explicit-close");
    let path = dir.join("lock");
    let guard = acquire_file_lock(&path).unwrap();
    #[cfg(unix)]
    let identity = {
        use std::os::fd::AsRawFd;
        let descriptor = guard.file.as_raw_fd();
        move || {
            let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
            // SAFETY: fstat accepts any descriptor number and initializes stat on success.
            if unsafe { libc::fstat(descriptor, stat.as_mut_ptr()) } == 0 {
                // SAFETY: the successful syscall filled the structure.
                let stat = unsafe { stat.assume_init() };
                Some((stat.st_dev, stat.st_ino))
            } else {
                assert_eq!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(libc::EBADF)
                );
                None
            }
        }
    };
    #[cfg(unix)]
    let original = identity().unwrap();
    guard.unlock().unwrap();
    #[cfg(unix)]
    // Another parallel test may already have reused the descriptor number.
    assert_ne!(identity(), Some(original));
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Exclusive sharing is denied while any lockfile handle remains open.
        OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
    }
    fs::remove_dir_all(dir).unwrap();
}
