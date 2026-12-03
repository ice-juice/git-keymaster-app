# gh 原生过程验证

此最小crate直接包含应用真实 `gh/model.rs`、`gh/process.rs`，无Tauri和用户配置初始化，不运行真实gh、不读取用户凭据。

从 `<项目根目录>` 可做Apple类型/ABI检查：

```text
cargo check --manifest-path scripts/gh-native-check/Cargo.toml --locked --tests --target aarch64-apple-darwin --target-dir .xiaojiu/gh-native-check-target
cargo check --manifest-path scripts/gh-native-check/Cargo.toml --locked --tests --target x86_64-apple-darwin --target-dir .xiaojiu/gh-native-check-target
```

Windows上用已安装的 `x86_64-unknown-linux-musl` Rust目标和Rust自带 `rust-lld` 可交叉链接独立Linux测试：在当前命令的环境中把 `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER` 设为该工具链的 `rust-lld` 路径，再执行：

```text
cargo test --manifest-path scripts/gh-native-check/Cargo.toml --locked --no-run --target x86_64-unknown-linux-musl --target-dir .xiaojiu/gh-native-check-target
```

在WSL中运行本次命令输出的测试二进制，使用 `timeout 60 <binary> --nocapture`。哈希文件名由Cargo生成，不写死到自动化。也可在Linux机器直接对该manifest执行 `cargo test --locked`。测试只创建独占临时夹具和受控shell子进程，验证取消不影响另一个进程、waitid回收、输出限长、配置探针和账号状态解析。

Apple检查验证Rust类型和已声明ABI，并不执行或链接macOS应用；Linux测试验证实际Unix过程，不代表真实GitHub登录、系统凭据库或应用集成通过。更多证据见 [gh兼容记录](../../docs/gh-cli-compatibility.md)。
