# OAuth 系统凭据库适配检查

直接引用应用实际的 `secure_store.rs` 与错误类型，验证平台适配的类型与依赖，不复制一份替代实现。用于没有对应桌面 SDK 的交叉检查。

在项目根目录执行：

```text
cargo check --manifest-path tools/oauth-platform-check/Cargo.toml --target aarch64-apple-darwin
cargo check --manifest-path tools/oauth-platform-check/Cargo.toml --target x86_64-unknown-linux-gnu
```

目标平台标准库和依赖所需工具链必须已安装。跨平台 check 通过不代表已运行系统凭据库，也不代表 Tauri 整包、签名或升级验收通过。

在真实目标系统上单独运行原生适配验证：

```text
cargo test --manifest-path tools/oauth-platform-check/Cargo.toml native_store_roundtrip_search_delete -- --ignored
```

测试仅操作随机 UUID 隔离的测试 service/target，不读取用户 GitHub token 或其他应用凭据。Windows 测试还检查 Local 持久化类型，避免使用 Enterprise 漫游策略。
