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

## 在 Windows 上复验 Linux Secret Service

需要 PowerShell 7 和已运行的本地 Linux Docker 引擎。在项目根目录执行：

```powershell
pwsh -NoProfile -File tools/oauth-platform-check/linux/run.ps1
```

脚本校验 Rust 1.88.0 Debian Bookworm 镜像的固定摘要，创建有唯一归属标签的临时容器，只复制依赖锁文件、生产存储适配器、错误类型和验证程序；不挂载宿主目录、宿主 D-Bus 或 Docker socket。所有包安装、测试账号、会话 D-Bus 和 GNOME Keyring 均位于容器中。它直接使用 Docker run/exec，不依赖现有 BuildKit 构建器配置。

测试以 UID 10001 的临时账号运行，覆盖以下五个阶段：

1. 随机测试命名空间中的写入、读回、完整替换、枚举和删除。
2. 独立进程写入已知合成凭据。
3. 将 collection 锁定后，在无图形提示可用时确认读写返回 `OAUTH_STORAGE_UNAVAILABLE`。
4. 替换凭据服务并检查 PID 确实变化，在另一进程读回原数据，然后删除。
5. 指向不存在的 D-Bus socket，确认读、写、枚举均返回存储不可用。

结果、源文件 SHA-256 和完整日志保留在 `release/native-oauth-qa/linux-<随机标识>/`。无论成功或失败，脚本只按本次记录的 ID 和归属标签删除自己的容器；拉取的公开基础镜像缓存保留。`result.json` 的 `passed` 和 `containerRemoved` 都为 true 才是一次完整成功的验证。源码有未提交修改时，`sourceTreeDirty` 会标明这一点，实际输入以逐文件摘要为准。

`bootstrap.sh` 与 `run.sh` 由该容器脚本调用，不要直接在真实桌面用户下运行。Linux 阶段测试没有图形桌面：锁定阶段会出现无法打开解锁提示的 GNOME 日志，这是该失败场景的预期条件，不代表已验证桌面提示、用户拒绝/同意、整机重启、Tauri 完整程序或发布包。

适配检查工具的 UUID 测试依赖固定为与应用锁文件一致的 1.26.0；避免更新到要求 Rust 1.89 的版本后破坏本工具声明的 Rust 1.88 下限。
