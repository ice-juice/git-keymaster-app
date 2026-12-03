# gh 登录协议适配与验证记录

- 调查日期：2026-12-03；应用调查基线：`3d73458818dcf46331a6937daf9233d4073774a0`。
- 对应方案：[登录可靠性与 macOS 数据安全](修复方案-登录可靠性与macOS数据安全.md)。
- 本文记录来源契约及当前验证边界，不把源码核对当作真实登录通过。

## 支持范围

托管登录仅适配 `2.105.0` 与 `2.106.0` 正式版本。未知版本、开发版本或输出 schema 改变时提供升级/外部终端指引，不通过用户名字符串或退出码猜测成功。

| 官方版本 | 官方发布日期 | 状态协议 | logout 语义 |
| --- | --- | --- | --- |
| 2.105.0 | 2026-11-18 | `auth status --hostname github.com --json hosts --no-refresh`；账号含 state/active/host/login/tokenSource/error | 官方源码说明只本地删除，不撤销token；没有 `--no-revoke` |
| 2.106.0 | 2026-11-25 | 同上；认证失败JSON仍可能退出0 | 默认可能撤销GitHub CLI OAuth token；`--no-revoke`表示仅本地移除 |

取消只停止本次拥有的进程，没有调用任一版本的 logout。当前未新增“本地移除”“远端撤销”按钮，避免把取消或应用断开混为这些动作。

## 实现依据

以下为直接读取对应官方tag源码所得：

- [2.106.0 status](https://github.com/cli/cli/blob/v2.106.0/pkg/cmd/auth/status/status.go)、[2.105.0 status](https://github.com/cli/cli/blob/v2.105.0/pkg/cmd/auth/status/status.go)：JSON退出码不能证明认证成功；必须检查活动账号state。`--no-refresh`避免例行状态查询主动刷新/删除过期刷新凭据。JSON未指定show-token时不输出token。
- [2.106.0 login](https://github.com/cli/cli/blob/v2.106.0/pkg/cmd/auth/login/login.go)、[login flow](https://github.com/cli/cli/blob/v2.106.0/pkg/cmd/auth/shared/login_flow.go)、[auth flow](https://github.com/cli/cli/blob/v2.106.0/internal/authflow/flow.go)：非TTY且显式web模式可通过管道完成，不进入交互credential helper设置；`--clipboard=false`禁止读取/写入设备码剪贴板。应用只解析本次stderr中明确one-time code提示，页面由用户显式打开。
- login里的 `--secure-storage` 是兼容性隐藏no-op，不能用于保证禁止明文回退。系统凭据库失败可回退明文配置的原方案边界仍成立。
- [2.106.0 HTTP client](https://github.com/cli/cli/blob/v2.106.0/api/http_client.go)：`gh api`调用可通过 `ActiveTokenWithRefresh` 变更凭据。因此例行status、取消对账不追加api调用。仅用户发起的登录成功退出后，用 `gh api --hostname github.com user --jq .login` 做实际身份核验；这仍由gh管理自身刷新。
- [2.106.0 logout](https://github.com/cli/cli/blob/v2.106.0/pkg/cmd/auth/logout/logout.go)、[2.105.0 logout](https://github.com/cli/cli/blob/v2.105.0/pkg/cmd/auth/logout/logout.go)：不同版本撤销语义确有差别，不能统一宣称logout仅本地删除。

`identityAssurance=savedIdentity` 表示例行查询中的保存账号名来自gh配置，凭据是否有效由gh实际认证检测；`verifiedIdentity`表示环境账号被gh直接查询，或本次登录完成后的API身份核对通过。不得将保存账号名误表述为本次已向远端重新核验身份。

## 本阶段验证

- 前端 `node --experimental-strip-types --test app/src/shared/ghLogin.test.ts`：3项通过，覆盖取消后迟到成功、快速重试的旧会话隔离、诊断不含公开用户码。
- Rust测试：状态/配置优先级/错误分类/旧码隔离、取消终态与generation、真实模拟子进程的限长/超时/取消和回收；执行结果由总体验收记录收录。
- 实际Unix进程测试：`scripts/gh-native-check`以`#[path]`引用应用真实`gh/model.rs`和`gh/process.rs`，锁定与应用相同的直接依赖。在Windows使用Rust musl目标和自带rust-lld交叉链接，在WSL `kiri`（Alpine Linux 3.24.3，x86_64）运行，17/17通过，包含进程组取消、超时、两管道输出、限长及无关进程保留。没有安装WSL系统包，没有运行下载的gh。
- Apple源码类型检查：同一独立crate使用 `cargo check --tests --target aarch64-apple-darwin` 和 `x86_64-apple-darwin` 均通过；编译期断言核对`waitid`所用`WNOHANG/WEXITED/WNOWAIT/P_PID`与libc一致，`siginfo_t`缓冲大小、对齐及`si_signo`偏移符合目标ABI。此项不运行macOS代码、不证明真机授权行为。
- 上述独立检查日志：[Linux模拟进程测试](evidence/login-macos-safety/gh-linux-tests.log)、[Apple arm64类型检查](evidence/login-macos-safety/gh-apple-arm64.log)、[Apple x86_64类型检查](evidence/login-macos-safety/gh-apple-x64.log)。
- 下载的官方Windows amd64 ZIP与官方checksums相符：2.106.0为 `d406f442ca0baa3d3e9c695e9cded1aa48e67dad3294b8947e5ab84f980b4844`；2.105.0为 `8813a72c899900afaa10e3fec8fbc64b908c89dbfe837e95ed2fa500fc140627`。
- 尝试执行这些便携包的version/help以及空隔离配置status契约检查，被宿主自动审批以 `blocked by policy` 拒绝，命令未执行；没有换入口绕过。ZIP校验通过不能代替二进制运行验证。
- 未执行真实账号登录、远端撤销或用户凭据读取。macOS进程运行、三平台真实凭据库及授权落盘仍需发布前验证；Windows/Linux合成进程测试不能替代这些场景。

本机临时下载物位于任务隔离目录的 `.xiaojiu/gh-compatibility/`，不是应用依赖或发布文件。
