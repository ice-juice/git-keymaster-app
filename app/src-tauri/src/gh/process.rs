//! Owned process groups, bounded pipes and deterministic reaping. Never kills a remembered PID.
use super::model::MAX_OUTPUT;
use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use zeroize::Zeroize;

// Constants audited against Darwin's wait.h and Linux libc. Keep the leader
// waitable until its process group has been terminated, preventing PID reuse.
#[cfg(target_os = "macos")]
pub(crate) const WAIT_OPTIONS: i32 = 0x1 | 0x4 | 0x20;
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) const WAIT_OPTIONS: i32 = 0x1 | 0x4 | 0x01000000;
#[cfg(unix)]
pub(crate) type WaitInfo = [u64; 32];

fn process_error(stage: &'static str, error: std::io::Error) -> std::io::Error {
    // Numeric OS diagnostics only: never include child output, arguments or credentials.
    log::warn!(
        "gh process stage={stage} os_error={:?} kind={:?}",
        error.raw_os_error(),
        error.kind()
    );
    #[cfg(test)]
    eprintln!(
        "gh process stage={stage} os_error={:?} kind={:?}",
        error.raw_os_error(),
        error.kind()
    );
    error
}

#[cfg(unix)]
fn peek_child_exited(pid: u32) -> std::io::Result<bool> {
    let mut info: WaitInfo = [0u64; 32];
    let result = unsafe { waitid(1, pid, info.as_mut_ptr().cast(), WAIT_OPTIONS) };
    if result < 0 {
        let error = std::io::Error::last_os_error();
        // A SIGCHLD from another concurrent child may interrupt waitid. Nothing
        // was reaped; the next bounded supervisor iteration will retry.
        if error.kind() == std::io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(process_error("waitid-peek", error));
    }
    Ok(unsafe { *info.as_ptr().cast::<i32>() } != 0)
}

#[cfg(target_os = "macos")]
fn darwin_group_has_only_exited_leader(pid: u32) -> std::io::Result<bool> {
    let mut members = [0i32; 16];
    // libproc returns a PID count; some syscall failures are translated to 0,
    // so inspect errno as well instead of treating every empty result as proof.
    unsafe {
        *__error() = 0;
    }
    let count = unsafe {
        proc_listpgrppids(
            pid as i32,
            members.as_mut_ptr().cast(),
            std::mem::size_of_val(&members) as i32,
        )
    };
    let errno = unsafe { *__error() };
    if count < 0 || errno != 0 {
        return Err(process_error(
            "darwin-group-members",
            std::io::Error::from_raw_os_error(errno),
        ));
    }
    Ok(group_snapshot_has_only_leader(pid, count, errno, &members))
}

#[cfg(any(target_os = "macos", test))]
fn group_snapshot_has_only_leader(pid: u32, count: i32, errno: i32, members: &[i32]) -> bool {
    // Full buffers are ambiguous and API errors may masquerade as an empty list.
    if count < 0 || errno != 0 || count as usize >= members.len() {
        return false;
    }
    members[..count as usize]
        .iter()
        .all(|member| *member == pid as i32)
}

#[cfg(unix)]
fn signal_owned_group(pid: u32, leader_exited: bool) -> std::io::Result<()> {
    if unsafe { kill(-(pid as i32), 9) } == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(3) {
        return Ok(());
    } // ESRCH: no group remains
    #[cfg(target_os = "macos")]
    if error.raw_os_error() == Some(1)
        && (leader_exited || peek_child_exited(pid)?)
        && darwin_group_has_only_exited_leader(pid)?
    {
        // Darwin killpg1 filters zombies before counting signal recipients and
        // returns EPERM for a group containing only our unreaped zombie leader.
        // waitid(WNOWAIT) still reserves its PID. Do not ignore EPERM when any
        // other member remains or the leader's exit has not been observed.
        return Ok(());
    }
    let _ = leader_exited;
    Err(process_error("kill-owned-group", error))
}

#[derive(Default)]
struct Bytes {
    data: Vec<u8>,
    truncated: bool,
}
impl Drop for Bytes {
    fn drop(&mut self) {
        self.data.zeroize();
    }
}

fn pipe_reader<R: Read + Send + 'static>(mut pipe: R, bytes: Arc<Mutex<Bytes>>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut b = bytes.lock().unwrap_or_else(|e| e.into_inner());
                    let take = n.min(MAX_OUTPUT.saturating_sub(b.data.len()));
                    b.data.extend_from_slice(&chunk[..take]);
                    b.truncated |= take < n;
                    chunk.zeroize();
                }
            }
        }
    })
}

pub struct Captured {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
    pub truncated: bool,
}
impl Drop for Captured {
    fn drop(&mut self) {
        self.stdout.zeroize();
        self.stderr.zeroize();
    }
}

pub struct OwnedProcess {
    child: Child,
    out: Arc<Mutex<Bytes>>,
    err: Arc<Mutex<Bytes>>,
    readers: Vec<JoinHandle<()>>,
    reaped: bool,
    #[cfg(windows)]
    job: windows_job::Job,
}

/// Strip trace hooks but retain the user's proxy and configuration context.
pub fn command(exe: &str, args: &[&str], saved_only: bool) -> Command {
    let mut c = Command::new(exe);
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in [
        "GH_DEBUG",
        "DEBUG",
        "GH_FORCE_TTY",
        "GIT_TRACE",
        "GIT_TRACE_CURL",
        "GIT_CURL_VERBOSE",
        "GH_BROWSER",
        "BROWSER",
    ] {
        c.env_remove(key);
    }
    c.env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .env("CLICOLOR", "0")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1");
    if saved_only {
        for key in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GH_ENTERPRISE_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN",
        ] {
            c.env_remove(key);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    c
}

impl OwnedProcess {
    pub fn spawn(mut cmd: Command) -> std::io::Result<Self> {
        let mut child = cmd.spawn()?;
        #[cfg(windows)]
        let job = match windows_job::Job::assign(&child) {
            Ok(j) => j,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        let out = Arc::new(Mutex::new(Bytes::default()));
        let err = Arc::new(Mutex::new(Bytes::default()));
        let mut readers = vec![];
        if let Some(p) = child.stdout.take() {
            readers.push(pipe_reader(p, out.clone()));
        }
        if let Some(p) = child.stderr.take() {
            readers.push(pipe_reader(p, err.clone()));
        }
        Ok(Self {
            child,
            out,
            err,
            readers,
            reaped: false,
            #[cfg(windows)]
            job,
        })
    }
    pub fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.err.lock().unwrap_or_else(|e| e.into_inner()).data)
            .into_owned()
    }
    pub fn poll(&mut self) -> std::io::Result<Option<ExitStatus>> {
        #[cfg(unix)]
        {
            if self.reaped {
                return self.child.try_wait();
            }
            // Peek without reaping: the leader's PID (and thus its process-group ID) stays
            // reserved until the owned group is stopped. This avoids signalling a reused PID.
            // siginfo_t is smaller than this aligned buffer on supported macOS/Linux targets.
            // Its first field is si_signo; waitid leaves it zero with WNOHANG and no event.
            if !peek_child_exited(self.child.id())? {
                return Ok(None);
            }
            signal_owned_group(self.child.id(), true)?;
            let status = self
                .child
                .wait()
                .map_err(|e| process_error("wait-after-exit", e))?;
            self.reaped = true;
            for reader in self.readers.drain(..) {
                let _ = reader.join();
            }
            return Ok(Some(status));
        }
        #[cfg(not(unix))]
        self.child.try_wait()
    }
    pub fn stop(&mut self) -> std::io::Result<()> {
        if self.reaped {
            return Ok(());
        }
        #[cfg(windows)]
        self.job.terminate()?;
        #[cfg(unix)]
        signal_owned_group(self.child.id(), false)?;
        let _ = self.child.kill();
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            if self.child.try_wait()?.is_some() {
                break;
            }
            if Instant::now() >= until {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "owned process cleanup incomplete",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.reaped = true;
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
        Ok(())
    }
    pub fn finish(&mut self, code: i32) -> std::io::Result<Captured> {
        self.stop()?;
        let out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        let err = self.err.lock().unwrap_or_else(|e| e.into_inner());
        Ok(Captured {
            stdout: String::from_utf8_lossy(&out.data).into_owned(),
            stderr: String::from_utf8_lossy(&err.data).into_owned(),
            code,
            truncated: out.truncated || err.truncated,
        })
    }
}
impl Drop for OwnedProcess {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn waitid(idtype: i32, id: u32, info: *mut std::ffi::c_void, options: i32) -> i32;
}

#[cfg(target_os = "macos")]
extern "C" {
    fn __error() -> *mut i32;
    fn proc_listpgrppids(pgrpid: i32, buffer: *mut std::ffi::c_void, buffersize: i32) -> i32;
}

pub fn run(
    cmd: Command,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<Captured, &'static str> {
    let mut p = OwnedProcess::spawn(cmd).map_err(|_| "spawnFailed")?;
    let started = Instant::now();
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            p.stop().map_err(|_| "cleanupFailed")?;
            return Err("cancelled");
        }
        if started.elapsed() > timeout {
            p.stop().map_err(|_| "cleanupFailed")?;
            return Err("timeout");
        }
        match p.poll() {
            Ok(Some(status)) => {
                return p
                    .finish(status.code().unwrap_or(-1))
                    .map_err(|_| "cleanupFailed")
            }
            Err(error) => {
                process_error("supervisor-poll", error);
                return Err("processWait");
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(35));
    }
}

pub fn probe_config(path: &std::path::Path) -> Result<(), &'static str> {
    if path.exists() && !path.is_dir() {
        return Err("notDirectory");
    }
    std::fs::create_dir_all(path).map_err(|e| io_class(&e))?;
    let probe = path.join(format!(".git-keymaster-probe-{}", uuid::Uuid::new_v4()));
    let mut opts = std::fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&probe).map_err(|e| io_class(&e))?;
    let result = f
        .write_all(b"probe")
        .and_then(|_| f.sync_all())
        .map_err(|e| io_class(&e));
    drop(f);
    let cleanup = std::fs::remove_file(&probe).map_err(|e| io_class(&e));
    result.and(cleanup)
}
fn io_class(e: &std::io::Error) -> &'static str {
    match e.raw_os_error() {
        Some(28 | 112) => "noSpace",
        Some(30 | 19) => "readOnlyVolume",
        _ => match e.kind() {
            std::io::ErrorKind::PermissionDenied => "permissionDenied",
            _ => "configIO",
        },
    }
}

#[cfg(windows)]
mod windows_job {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    type Handle = *mut c_void;
    #[repr(C)]
    #[derive(Default)]
    struct Basic {
        process_time: i64,
        job_time: i64,
        flags: u32,
        min_work: usize,
        max_work: usize,
        active: u32,
        affinity: usize,
        priority: u32,
        scheduling: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Io {
        read_ops: u64,
        write_ops: u64,
        other_ops: u64,
        read_bytes: u64,
        write_bytes: u64,
        other_bytes: u64,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Limits {
        basic: Basic,
        io: Io,
        process_memory: usize,
        job_memory: usize,
        peak_process: usize,
        peak_job: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            class: i32,
            info: *const c_void,
            length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn TerminateJobObject(job: Handle, exit_code: u32) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }
    pub struct Job(Handle);
    unsafe impl Send for Job {}
    impl Job {
        pub fn assign(child: &Child) -> std::io::Result<Self> {
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let job = Self(handle);
                let mut limits = Limits::default();
                limits.basic.flags = 0x2000;
                if SetInformationJobObject(
                    handle,
                    9,
                    &limits as *const _ as *const c_void,
                    std::mem::size_of::<Limits>() as u32,
                ) == 0
                    || AssignProcessToJobObject(handle, child.as_raw_handle()) == 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(job)
            }
        }
        pub fn terminate(&self) -> std::io::Result<()> {
            if unsafe { TerminateJobObject(self.0, 1) } == 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
    }
    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn configuration_probe_is_unique_and_leaves_no_file() {
        let root = std::env::temp_dir().join(format!("gkm-gh-probe-{}", uuid::Uuid::new_v4()));
        probe_config(&root).unwrap();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn configuration_file_is_not_a_directory() {
        let p = std::env::temp_dir().join(format!("gkm-gh-file-{}", uuid::Uuid::new_v4()));
        std::fs::write(&p, b"not gh credentials").unwrap();
        assert_eq!(probe_config(&p), Err("notDirectory"));
        std::fs::remove_file(p).unwrap();
    }
    #[test]
    fn cancelled_process_is_reaped() {
        #[cfg(windows)]
        let cmd = command("cmd.exe", &["/D", "/C", "ping -n 20 127.0.0.1 >nul"], true);
        #[cfg(unix)]
        let cmd = command("sh", &["-c", "sleep 20"], true);
        let cancel = AtomicBool::new(true);
        let now = Instant::now();
        assert!(matches!(
            run(cmd, Duration::from_secs(25), Some(&cancel)),
            Err("cancelled")
        ));
        assert!(now.elapsed() < Duration::from_secs(5));
    }
    #[test]
    fn process_timeout_is_not_logout() {
        #[cfg(windows)]
        let cmd = command("cmd.exe", &["/D", "/C", "ping -n 20 127.0.0.1 >nul"], true);
        #[cfg(unix)]
        let cmd = command("sh", &["-c", "sleep 20"], true);
        assert!(matches!(
            run(cmd, Duration::from_millis(100), None),
            Err("timeout")
        ));
    }
    #[test]
    fn captures_both_pipes_and_exit_code() {
        #[cfg(windows)]
        let cmd = command(
            "cmd.exe",
            &[
                "/D",
                "/C",
                "echo public-output & echo public-error 1>&2 & exit /b 7",
            ],
            true,
        );
        #[cfg(unix)]
        let cmd = command(
            "sh",
            &[
                "-c",
                "printf public-output; printf public-error >&2; exit 7",
            ],
            true,
        );
        let out = run(cmd, Duration::from_secs(5), None).unwrap();
        assert_eq!(out.code, 7);
        assert!(out.stdout.contains("public-output"));
        assert!(out.stderr.contains("public-error"));
    }
    #[test]
    fn huge_output_is_bounded_without_blocking_the_child() {
        #[cfg(windows)]
        let cmd = command(
            "cmd.exe",
            &[
                "/D",
                "/C",
                "for /L %i in (1,1,20000) do @echo synthetic-output",
            ],
            true,
        );
        #[cfg(unix)]
        let cmd = command(
            "sh",
            &[
                "-c",
                "i=0; while [ $i -lt 20000 ]; do printf 'synthetic-output\\n'; i=$((i+1)); done",
            ],
            true,
        );
        let out = run(cmd, Duration::from_secs(20), None).unwrap();
        assert_eq!(out.code, 0);
        assert!(out.truncated);
        assert_eq!(out.stdout.len(), MAX_OUTPUT);
    }
    #[test]
    fn cancellation_stops_owned_tree_and_preserves_other_process() {
        #[cfg(windows)]
        let make = || command("cmd.exe", &["/D", "/C", "ping -n 20 127.0.0.1 >nul"], true);
        #[cfg(unix)]
        let make = || command("sh", &["-c", "sleep 20"], true);
        let mut unrelated = OwnedProcess::spawn(make()).unwrap();
        let mut owned = OwnedProcess::spawn(make()).unwrap();
        let now = Instant::now();
        owned.stop().unwrap();
        assert!(now.elapsed() < Duration::from_secs(5));
        assert!(owned.poll().unwrap().is_some());
        assert!(unrelated.poll().unwrap().is_none());
        unrelated.stop().unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn exited_unreaped_leader_can_be_polled_and_keeps_original_exit_status() {
        let mut child =
            OwnedProcess::spawn(command("sh", &["-c", "printf done; exit 7"], true)).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while !peek_child_exited(child.child.id()).unwrap() {
            assert!(Instant::now() < until, "fixture did not exit");
            std::thread::sleep(Duration::from_millis(5));
        }
        #[cfg(target_os = "macos")]
        assert!(darwin_group_has_only_exited_leader(child.child.id()).unwrap());
        let status = child
            .poll()
            .unwrap()
            .expect("WNOWAIT child must remain waitable");
        assert_eq!(status.code(), Some(7));
        let captured = child.finish(7).unwrap();
        assert_eq!(captured.stdout, "done");
        assert!(child.reaped);
    }

    #[test]
    #[cfg(unix)]
    fn cancellation_after_child_exit_can_reap_without_leaking_an_owned_group() {
        let mut child = OwnedProcess::spawn(command("sh", &["-c", "exit 0"], true)).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while !peek_child_exited(child.child.id()).unwrap() {
            assert!(Instant::now() < until, "fixture did not exit");
            std::thread::sleep(Duration::from_millis(5));
        }
        child.stop().unwrap();
        assert!(child.reaped);
        assert_eq!(child.poll().unwrap().unwrap().code(), Some(0));
    }

    #[test]
    fn exited_group_exception_requires_complete_successful_member_inventory() {
        assert!(group_snapshot_has_only_leader(123, 1, 0, &[123, 0, 0]));
        assert!(group_snapshot_has_only_leader(123, 0, 0, &[0, 0, 0]));
        assert!(!group_snapshot_has_only_leader(123, 2, 0, &[123, 456, 0]));
        assert!(!group_snapshot_has_only_leader(123, 1, 0, &[456, 0, 0]));
        assert!(!group_snapshot_has_only_leader(123, 0, 1, &[0, 0, 0]));
        assert!(!group_snapshot_has_only_leader(123, 1, 1, &[123, 0, 0]));
        assert!(!group_snapshot_has_only_leader(123, -1, 0, &[0, 0, 0]));
        assert!(!group_snapshot_has_only_leader(123, 1, 0, &[123]));
    }

    #[test]
    #[cfg(unix)]
    fn exited_leader_still_terminates_live_descendant_holding_output_pipe() {
        let mut child = OwnedProcess::spawn(command(
            "sh",
            &["-c", "sleep 20 & printf descendant; exit 3"],
            true,
        ))
        .unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while !peek_child_exited(child.child.id()).unwrap() {
            assert!(Instant::now() < until, "fixture leader did not exit");
            std::thread::sleep(Duration::from_millis(5));
        }
        #[cfg(target_os = "macos")]
        assert!(
            !darwin_group_has_only_exited_leader(child.child.id()).unwrap(),
            "live descendant must prevent the zombie-only exception"
        );
        let now = Instant::now();
        let status = child.poll().unwrap().expect("leader must remain waitable");
        assert_eq!(status.code(), Some(3));
        assert!(
            now.elapsed() < Duration::from_secs(5),
            "descendant retained the output pipe"
        );
        assert_eq!(child.finish(3).unwrap().stdout, "descendant");
    }
}
