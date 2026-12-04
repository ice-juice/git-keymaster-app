//! Application-owned, versioned Cloudflare CLI. Never installs into the system Node.
use super::{cli::Guard, CfError, CfResult};
use crate::app_config::NetworkProxy;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

pub const CF_VERSION: &str = "1.0.0-rc.7";
pub const NODE_VERSION: &str = "22.23.0";
static INSTALL_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone)]
pub struct Toolchain {
    pub node: PathBuf,
    pub entry: PathBuf,
    pub root: PathBuf,
}

fn distribution() -> CfResult<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Ok((
            "win-x64.zip",
            "425a5bd68cc95e8eb16bcccd0a75081b48983fc6a26f67126bd4d6c7198231e8",
        )),
        ("windows", "aarch64") => Ok((
            "win-arm64.zip",
            "8d540a7a1eeb3ff6681f516c47d786964b874acdaa4fd83338d6898bbb4f68a4",
        )),
        ("macos", "x86_64") => Ok((
            "darwin-x64.tar.gz",
            "dc2ccab261fd70c347e4cc52085d8d226f471ccba1fc2a7252283949b31ca9f9",
        )),
        ("macos", "aarch64") => Ok((
            "darwin-arm64.tar.gz",
            "e0f383a215dd3093de6d2c74f87056dc2306a2e09ad494cbffdba28f89046f56",
        )),
        ("linux", "x86_64") => Ok((
            "linux-x64.tar.gz",
            "535eeb608ca1e0b71d49a0e36991d449d5f935fbb04eca61677519b010cd673a",
        )),
        ("linux", "aarch64") => Ok((
            "linux-arm64.tar.gz",
            "0c96aa074abd109e0b5da8d10202a9bbcea9bcf9ddb587b20944f71b8f21f8c8",
        )),
        _ => Err(CfError::new(
            "UNSUPPORTED_PLATFORM",
            "此平台暂不支持自动准备 Cloudflare 工具，请使用手动配置",
        )),
    }
}

pub fn paths(root: &Path) -> CfResult<Toolchain> {
    let (suffix, _) = distribution()?;
    let name = suffix.trim_end_matches(".zip").trim_end_matches(".tar.gz");
    let runtime = root.join(format!("node-v{NODE_VERSION}-{name}"));
    Ok(Toolchain {
        node: runtime.join(if cfg!(windows) {
            "node.exe"
        } else {
            "bin/node"
        }),
        entry: root.join(format!("cf-{CF_VERSION}/node_modules/cf/bin/cf.mjs")),
        root: root.to_path_buf(),
    })
}

pub fn ensure(
    root: &Path,
    proxy: Option<&NetworkProxy>,
    guard: &Guard,
    mut progress: impl FnMut(&str),
) -> CfResult<Toolchain> {
    guard.check()?;
    let _lock = loop {
        guard.check()?;
        match INSTALL_LOCK.try_lock() {
            Ok(lock) => break lock,
            Err(std::sync::TryLockError::Poisoned(error)) => break error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                std::thread::sleep(Duration::from_millis(100))
            }
        }
    };
    let mut tc = paths(root)?;
    std::fs::create_dir_all(root).map_err(CfError::io)?;
    crate::vault::restrict_dir_to_owner(root);
    // The process-local mutex is not enough when a second app/QA process shares
    // the managed cache. Hold the file lock until both completion markers exist.
    let install_lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(".install.lock"))
        .map_err(CfError::io)?;
    loop {
        guard.check()?;
        match fs2::FileExt::try_lock_exclusive(&install_lock) {
            Ok(()) => break,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100))
            }
            Err(e) => return Err(CfError::io(e)),
        }
    }
    let (suffix, expected) = distribution()?;
    let runtime = runtime_root(&tc)?;
    let runtime_npm = runtime.join(if cfg!(windows) {
        "node_modules/npm/bin/npm-cli.js"
    } else {
        "lib/node_modules/npm/bin/npm-cli.js"
    });
    let runtime_marker = runtime.join(".gkm-runtime-ready.json");
    let complete_runtime = runtime_stamp(&tc.node, &runtime_npm, expected)
        .ok()
        .is_some_and(|stamp| marker_matches(&runtime_marker, &stamp));
    if !complete_runtime {
        invalidate_marker(&runtime_marker)?;
        progress("正在准备应用专用 Node.js 运行环境");
        let name = format!("node-v{NODE_VERSION}-{suffix}");
        let archive = root.join(&name);
        download_archive(
            &format!("https://nodejs.org/dist/v{NODE_VERSION}/{name}"),
            &archive,
            expected,
            proxy,
            guard,
        )?;
        // Windows ships bsdtar; it handles zip as well as the Unix tar archives.
        let mut command = Command::new("tar");
        command.arg("-xf").arg(&archive).arg("-C").arg(root);
        command
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        crate::sys::hide_console(&mut command);
        let child = command.spawn().map_err(CfError::io)?;
        let exit = wait_tool(
            child,
            guard,
            Duration::from_secs(180),
            "Cloudflare runtime extraction",
        )?;
        if exit != 0 || !tc.node.is_file() {
            return Err(CfError::new(
                "TOOL_EXTRACT",
                "无法解压应用专用运行环境，请检查磁盘空间后重试",
            ));
        }
        check_tool_version(&tc.node, &[], &format!("v{NODE_VERSION}"), guard)?;
        check_tool_version(&tc.node, &[runtime_npm.as_path()], "", guard)?;
        write_marker(
            &runtime_marker,
            &runtime_stamp(&tc.node, &runtime_npm, expected)?,
        )?;
        let _ = std::fs::remove_file(&archive);
    }
    let cli_dir = root.join(format!("cf-{CF_VERSION}"));
    let cli_marker = cli_dir.join(".gkm-cli-ready.json");
    let package_file = cli_dir.join("node_modules/cf/package.json");
    if package_file.is_file() {
        if let Ok(value) = std::fs::read(&package_file)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .ok_or(())
        {
            if value.get("version").and_then(|v| v.as_str()) == Some(CF_VERSION) {
                if let Some(bin) = value
                    .get("bin")
                    .and_then(|b| b.get("cf"))
                    .and_then(|v| v.as_str())
                {
                    tc.entry = cli_dir.join("node_modules/cf").join(bin);
                    if cli_stamp(&tc.entry, &cli_dir.join("package-lock.json"))
                        .ok()
                        .is_some_and(|stamp| marker_matches(&cli_marker, &stamp))
                    {
                        return Ok(tc);
                    }
                }
            }
        }
    }
    progress("正在安装固定版本 Cloudflare CLI");
    guard.check()?;
    std::fs::create_dir_all(&cli_dir).map_err(CfError::io)?;
    invalidate_marker(&cli_marker)?;
    // A cancelled npm run can leave package.json and the entrypoint while many
    // dependencies are missing. Reinstall the owned dependency tree from scratch.
    clear_partial_cli(&cli_dir)?;
    let runtime = if cfg!(windows) {
        tc.node.parent()
    } else {
        tc.node.parent().and_then(Path::parent)
    }
    .ok_or_else(|| CfError::new("TOOL_PATH", "运行环境路径不可用"))?;
    let npm = runtime.join(if cfg!(windows) {
        "node_modules/npm/bin/npm-cli.js"
    } else {
        "lib/node_modules/npm/bin/npm-cli.js"
    });
    let mut command = Command::new(&tc.node);
    command
        .arg(npm)
        .args(["install", "--prefix"])
        .arg(&cli_dir)
        .args([
            "--no-audit",
            "--no-fund",
            "--ignore-scripts",
            "--save-exact",
            &format!("cf@{CF_VERSION}"),
        ])
        .env("npm_config_registry", "https://registry.npmjs.org/")
        .env("npm_config_cache", root.join("npm-cache"))
        .env_remove("NODE_OPTIONS")
        .current_dir(&cli_dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    crate::sys::hide_console(&mut command);
    let child = command.spawn().map_err(CfError::io)?;
    let exit = wait_tool(
        child,
        guard,
        Duration::from_secs(600),
        "Cloudflare CLI installation",
    )?;
    if exit != 0 {
        return Err(CfError::new(
            "TOOL_INSTALL",
            "Cloudflare 工具准备失败，请检查网络和磁盘空间后重试",
        ));
    }
    let value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(package_file).map_err(CfError::io)?)
            .map_err(|_| CfError::new("TOOL_INSTALL", "Cloudflare 工具清单无效"))?;
    if value.get("version").and_then(|v| v.as_str()) != Some(CF_VERSION) {
        return Err(CfError::new("TOOL_INTEGRITY", "Cloudflare 工具版本不匹配"));
    }
    let bin = value
        .get("bin")
        .and_then(|b| b.get("cf"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| CfError::new("TOOL_INSTALL", "Cloudflare 工具入口不存在"))?;
    tc.entry = cli_dir.join("node_modules/cf").join(bin);
    if !tc.entry.is_file() {
        return Err(CfError::new("TOOL_INSTALL", "Cloudflare 工具安装不完整"));
    }
    check_tool_version(&tc.node, &[tc.entry.as_path()], CF_VERSION, guard)?;
    write_marker(
        &cli_marker,
        &cli_stamp(&tc.entry, &cli_dir.join("package-lock.json"))?,
    )?;
    Ok(tc)
}

fn runtime_root(tc: &Toolchain) -> CfResult<PathBuf> {
    (if cfg!(windows) {
        tc.node.parent()
    } else {
        tc.node.parent().and_then(Path::parent)
    })
    .map(Path::to_path_buf)
    .ok_or_else(|| CfError::new("TOOL_PATH", "运行环境路径不可用"))
}
fn file_hash(path: &Path) -> CfResult<String> {
    let mut file = std::fs::File::open(path).map_err(CfError::io)?;
    let mut hash = Sha256::new();
    let mut block = [0u8; 65536];
    loop {
        let count = file.read(&mut block).map_err(CfError::io)?;
        if count == 0 {
            break;
        }
        hash.update(&block[..count]);
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn runtime_stamp(node: &Path, npm: &Path, archive_hash: &str) -> CfResult<serde_json::Value> {
    Ok(
        serde_json::json!({"schema":1,"nodeVersion":NODE_VERSION,"archiveSha256":archive_hash,"nodeSha256":file_hash(node)?,"npmEntrypointSha256":file_hash(npm)?}),
    )
}
fn cli_stamp(entry: &Path, lock: &Path) -> CfResult<serde_json::Value> {
    Ok(
        serde_json::json!({"schema":1,"cfVersion":CF_VERSION,"nodeVersion":NODE_VERSION,"entrypointSha256":file_hash(entry)?,"lockSha256":file_hash(lock)?}),
    )
}
fn marker_matches(path: &Path, stamp: &serde_json::Value) -> bool {
    std::fs::read(path)
        .ok()
        .filter(|bytes| bytes.len() < 4096)
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .as_ref()
        == Some(stamp)
}
fn invalidate_marker(path: &Path) -> CfResult<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(CfError::io(e)),
    }
}
fn write_marker(path: &Path, stamp: &serde_json::Value) -> CfResult<()> {
    let bytes = serde_json::to_vec(stamp)
        .map_err(|_| CfError::new("TOOL_INSTALL", "无法保存工具安装检查点"))?;
    crate::vault::atomic_write(path, &bytes).map_err(CfError::from_app)
}
fn clear_partial_cli(cli_dir: &Path) -> CfResult<()> {
    let modules = cli_dir.join("node_modules");
    if !modules.exists() {
        return Ok(());
    }
    let root = cli_dir.canonicalize().map_err(CfError::io)?;
    let target = modules.canonicalize().map_err(CfError::io)?;
    if !target.starts_with(&root)
        || target == root
        || std::fs::symlink_metadata(&modules)
            .map_err(CfError::io)?
            .file_type()
            .is_symlink()
    {
        return Err(CfError::new(
            "TOOL_PATH",
            "工具依赖目录归属不明确，未自动清理",
        ));
    }
    std::fs::remove_dir_all(&modules).map_err(CfError::io)
}
fn check_tool_version(node: &Path, entry: &[&Path], expected: &str, guard: &Guard) -> CfResult<()> {
    guard.check()?;
    let mut command = Command::new(node);
    command
        .args(entry)
        .arg("--version")
        .env_remove("NODE_OPTIONS")
        .env("CF_SEND_TELEMETRY", "false")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    crate::sys::hide_console(&mut command);
    let child = command.spawn().map_err(CfError::io)?;
    let (out, _, code) = wait_tool_output(
        child,
        guard,
        Duration::from_secs(30),
        "Cloudflare tool self-check",
    )?;
    if code != 0
        || (!expected.is_empty() && out.trim() != expected)
        || (expected.is_empty() && !out.trim().chars().all(|c| c.is_ascii_digit() || c == '.'))
        || out.trim().is_empty()
    {
        return Err(CfError::new(
            "TOOL_INTEGRITY",
            "工具版本自检失败，未将此次安装标记为完成",
        ));
    }
    Ok(())
}

fn wait_tool(
    child: std::process::Child,
    guard: &Guard,
    timeout: Duration,
    label: &str,
) -> CfResult<i32> {
    wait_tool_output(child, guard, timeout, label).map(|(_, _, code)| code)
}
fn wait_tool_output(
    child: std::process::Child,
    guard: &Guard,
    timeout: Duration,
    label: &str,
) -> CfResult<(String, String, i32)> {
    let pid = child.id();
    let finished = Arc::new(AtomicBool::new(false));
    let flag = finished.clone();
    let lease = guard.clone();
    let monitor = std::thread::spawn(move || {
        while !flag.load(Ordering::SeqCst) {
            if lease.check().is_err() {
                crate::sys::kill_pid(pid);
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let result = crate::sys::wait_output_timeout(child, timeout, label);
    finished.store(true, Ordering::SeqCst);
    let _ = monitor.join();
    guard.check()?;
    result.map_err(CfError::from_app)
}

/// A dropped async request closes the connection immediately. Blocking reqwest's
/// total timeout cannot provide prompt cancellation while waiting for headers.
fn download_archive(
    url: &str,
    path: &Path,
    expected: &str,
    proxy: Option<&NetworkProxy>,
    guard: &Guard,
) -> CfResult<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(CfError::io)?;
    let result = runtime.block_on(async {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(600));
        if let Some(proxy) = proxy {
            builder = crate::net::apply_reqwest_async(builder, proxy).map_err(CfError::from_app)?;
        }
        let client = builder.build().map_err(|_| CfError::network())?;
        let mut response = download_step(client.get(url).send(), guard).await?;
        if !response.status().is_success() {
            return Err(CfError::new(
                "TOOL_DOWNLOAD",
                "Node.js 下载失败，请检查网络后重试",
            ));
        }
        let mut file = std::fs::File::create(path).map_err(CfError::io)?;
        let mut hash = Sha256::new();
        let mut count = 0usize;
        while let Some(chunk) = download_step(response.chunk(), guard).await? {
            count += chunk.len();
            if count > 160 * 1024 * 1024 {
                return Err(CfError::new("TOOL_INTEGRITY", "运行环境下载超过预期大小"));
            }
            hash.update(&chunk);
            file.write_all(&chunk).map_err(CfError::io)?;
        }
        guard.check()?;
        file.sync_all().map_err(CfError::io)?;
        if format!("{:x}", hash.finalize()) != expected {
            return Err(CfError::new(
                "TOOL_INTEGRITY",
                "运行环境校验失败，未执行下载内容，请重试",
            ));
        }
        Ok(())
    });
    runtime.shutdown_timeout(Duration::from_millis(100));
    result
}
async fn download_step<T>(
    future: impl std::future::Future<Output = std::result::Result<T, reqwest::Error>>,
    guard: &Guard,
) -> CfResult<T> {
    guard.check()?;
    tokio::pin!(future);
    tokio::select! {
        result=&mut future=>result.map_err(|_|CfError::network()),
        _=tokio::time::sleep(Duration::from_secs(30))=>Err(CfError::new("TOOL_DOWNLOAD_TIMEOUT","运行环境下载响应超时，请检查网络后重试")),
        error=async {loop {tokio::time::sleep(Duration::from_millis(100)).await;if let Err(error)=guard.check(){break error;}}}=>Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_installation_never_satisfies_completion_marker() {
        let root =
            std::env::temp_dir().join(format!("gkm-cf-marker-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let node = root.join("node.exe");
        let npm = root.join("npm-cli.js");
        let marker = root.join("ready.json");
        std::fs::write(&node, b"partial-node").unwrap();
        assert!(runtime_stamp(&node, &npm, "trusted-archive").is_err());
        std::fs::write(&npm, b"complete-npm-entry").unwrap();
        let stamp = runtime_stamp(&node, &npm, "trusted-archive").unwrap();
        assert!(!marker_matches(&marker, &stamp));
        write_marker(&marker, &stamp).unwrap();
        assert!(marker_matches(&marker, &stamp));
        invalidate_marker(&marker).unwrap();
        assert!(!marker_matches(&marker, &stamp));
        write_marker(&marker, &stamp).unwrap();
        std::fs::write(&node, b"changed-node").unwrap();
        assert!(!marker_matches(
            &marker,
            &runtime_stamp(&node, &npm, "trusted-archive").unwrap()
        ));
        let entry = root.join("cf-entry");
        let package_lock = root.join("package-lock.json");
        std::fs::write(&entry, b"partial-cf-entry").unwrap();
        assert!(cli_stamp(&entry, &package_lock).is_err());
        std::fs::write(&package_lock, b"{}").unwrap();
        assert!(!marker_matches(
            &root.join("cli-ready.json"),
            &cli_stamp(&entry, &package_lock).unwrap()
        ));
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("gkm-cf-marker-test-"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn repairing_owned_cli_preserves_its_other_files() {
        let root =
            std::env::temp_dir().join(format!("gkm-cf-repair-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("node_modules/cf")).unwrap();
        std::fs::write(root.join("node_modules/cf/package.json"), b"partial").unwrap();
        std::fs::write(root.join("keep.json"), b"preserved").unwrap();
        clear_partial_cli(&root).unwrap();
        assert!(!root.join("node_modules").exists());
        assert_eq!(std::fs::read(root.join("keep.json")).unwrap(), b"preserved");
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("gkm-cf-repair-test-"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn cancellation_interrupts_stalled_headers_and_body() {
        use std::io::Read;
        for body_started in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let (tx, rx) = std::sync::mpsc::channel();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(4)))
                    .unwrap();
                let mut header = vec![];
                let mut byte = [0u8];
                while !header.ends_with(b"\r\n\r\n") {
                    stream.read_exact(&mut byte).unwrap();
                    header.push(byte[0]);
                }
                if body_started {
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 500000\r\n\r\n")
                        .unwrap();
                    stream.flush().unwrap();
                }
                tx.send(()).unwrap();
                let mut discarded = [0u8; 1024];
                let _ = stream.read(&mut discarded);
            });
            let cancel = Arc::new(AtomicBool::new(false));
            let signal = cancel.clone();
            let canceller = std::thread::spawn(move || {
                rx.recv_timeout(Duration::from_secs(4)).unwrap();
                std::thread::sleep(Duration::from_millis(150));
                signal.store(true, Ordering::SeqCst);
            });
            let path =
                std::env::temp_dir().join(format!("gkm-cf-download-test-{}", uuid::Uuid::new_v4()));
            let guard = Guard {
                cancel,
                valid: Arc::new(|| true),
            };
            let start = std::time::Instant::now();
            assert_eq!(
                download_archive(&url, &path, "unused", None, &guard)
                    .unwrap_err()
                    .code,
                "CANCELLED"
            );
            assert!(start.elapsed() < Duration::from_secs(3));
            canceller.join().unwrap();
            server.join().unwrap();
            let _ = std::fs::remove_file(path);
        }
    }
}
