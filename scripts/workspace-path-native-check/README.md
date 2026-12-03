# Unix工作空间路径验证

该最小crate通过 `#[path]` 编译应用真实 `workspace_path.rs`，仅替代应用错误包装类型，目录规则、SHA-256风险指纹、文件系统调用均为实际实现。不会连接iCloud或启动Tauri。

用已安装Rust musl目标和 `rust-lld` 交叉编译，在现有WSL中运行，无需安装WSL系统包：

```text
cargo test --manifest-path scripts/workspace-path-native-check/Cargo.toml --locked --no-run --target x86_64-unknown-linux-musl --target-dir .xiaojiu/workspace-path-native-check-target
```

Windows环境需将当前命令的 `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER` 指向本机Rust自带的 `rust-lld`。运行Cargo输出的实际二进制路径，传以下仅供测试的变量：

- `GKM_PATH_FIXTURE_PARENT`：可写、持久且可清理的测试父目录；测试只创建随机UUID子目录并清理自己的夹具。
- `GKM_PATH_READONLY_MOUNT`：已经存在的只读挂载目录，其Unix owner mode包含写位。测试先以 `statvfs` 确认 `ST_RDONLY`，再调用实际新建预检。缺少变量或挂载不符会失败，不伪装通过。

示意运行：`env GKM_PATH_FIXTURE_PARENT=<测试父目录> GKM_PATH_READONLY_MOUNT=<已有只读卷目录> timeout 60 <测试二进制> --nocapture`。

权限拒绝测试启动独立子测试进程；若当前测试用户是root，仅在子进程内清除补充组并降为uid/gid 65534，不更改宿主用户或父进程权限。测试CloudDocs目录为本地真实文件夹和符号链接夹具，验证路径/风险识别而非iCloud运行时。

同源Apple类型检查：

```text
cargo check --manifest-path scripts/workspace-path-native-check/Cargo.toml --locked --tests --target aarch64-apple-darwin --target-dir .xiaojiu/workspace-path-native-check-target
cargo check --manifest-path scripts/workspace-path-native-check/Cargo.toml --locked --tests --target x86_64-apple-darwin --target-dir .xiaojiu/workspace-path-native-check-target
```

这只证明模块类型和Unix文件系统行为，不能代替macOS真实TCC/iCloud、应用工作空间迁移或完整Tauri验收。
