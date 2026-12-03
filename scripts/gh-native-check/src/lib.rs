//! The exact application sources, with no credential or application configuration glue.
#[path = "../../../app/src-tauri/src/gh/model.rs"]
pub mod model;
#[path = "../../../app/src-tauri/src/gh/process.rs"]
pub mod process;

#[cfg(all(test, unix))]
mod unix_abi {
    // Compile-time checks also execute during `cargo check --tests --target`.
    const _: () =
        assert!(super::process::WAIT_OPTIONS == libc::WNOHANG | libc::WEXITED | libc::WNOWAIT);
    const _: () = assert!(libc::P_PID == 1);
    const _: () = assert!(
        std::mem::size_of::<super::process::WaitInfo>() >= std::mem::size_of::<libc::siginfo_t>()
    );
    const _: () = assert!(
        std::mem::align_of::<super::process::WaitInfo>() >= std::mem::align_of::<libc::siginfo_t>()
    );
    const _: () = assert!(std::mem::offset_of!(libc::siginfo_t, si_signo) == 0);
}
