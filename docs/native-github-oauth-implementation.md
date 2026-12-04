# 原生 GitHub OAuth 实施记录

> 2026-12-04 集中验收：已重新核对本专项全部包含于 dev，用户要求先合入再统一人工测试。当前版本选择、尚未关闭的异常退出及跨会话待测项，统一见[集中人工验收清单](集中人工验收清单-2026-12-04.md)。

> 后续整合：用户于2026-12-03明确要求所有分支合入dev并推送发布，本专项已纳入[1.14.0预览版](release-1.14.0.md)。本批未配置Client ID，原生入口保持禁用，配置后需要新构建。下文“不合入/不推送”保留为专项阶段记录；本次合并授权不代表缺失的真实OAuth、系统存储和正式包验收已经通过。

- 专项分支：`feat/native-github-oauth`。
- 分支基线：`dev` / `0eb3fa78ffd51e619f3a2a0751dd27dcaad3eb00`。
- 依据：[开发与实现评审](原生GitHub-OAuth开发与实现评审.md)。评审基于 main；已核对相关 OAuth 接入代码与 dev 一致，main 的 gh 设备码修复不作为本专项前置变更。
- 范围：应用内账号连接、组织查询/导入、公钥上传；gh 独立登录。
- 合并状态：专项最初要求先验收再合并；用户后续明确授权整合，现已合入dev。合并不代表真实账号和系统能力验收通过。
- 配置依赖：2026-12-03已收到项目应用公开Client ID并接入后续构建配置，官方设备码请求已确认Device Flow可用，见[创建与配置指引](GitHub-OAuth-App创建与配置指引.md)。已经发布的1.14.0包仍保持未配置状态；包含ID的Windows本地验收版已构建启动，真实账号授权、存储和刷新验收尚未完成。

## 2026-12-04 本地验收补记

**后续用户实测：首次真实 OAuth 连接通过。** 用户明确反馈连接成功，截图显示 `@ice-juice` 已验证并绑定当前工作空间，业务权限为 `read:org`、`write:public_key`。首次连接不再列为完全缺失证据；取消/选错账号、组织导入、公钥上传、重启恢复、刷新及其他平台仍待测。用户同时提出 OAuth、PAT、gh 三个并列入口难以区分，产品精简建议已记录于集中验收清单。以下启动和退出记录是此前时点的情况。

用户要求运行程序交由本人验收。本次源码为`6e72a7be9e44da94d79a55215cd47b1648665dd7`，构建时显式设置`GKM_GITHUB_OAUTH_CLIENT_ID`。前端生产构建成功；首次原生编译长时间停滞后停止本次自有构建进程，复用已生成前端资源与依赖，以`cargo build --locked --bins --features tauri/custom-protocol --jobs 1`完成Windows调试构建。保留一条既有未使用导入警告，不记作零警告。

本地可执行文件SHA-256为`1d03db0657030d381e2fd8a4e25b0cd4c2629f33691541785f40466b4a4a4e3d`，已检查含项目公开Client ID；窗口“御钥师”成功打开且响应正常，WebView加载`http://tauri.localhost/`。使用独立配置、profile、临时文件和WebView目录；这种进程环境隔离不等同Windows用户或系统凭据库隔离，不能据此补记真实系统存储验收通过。

用户随后报告异常退出。原始退出没有退出码记录，应用日志仅记录验收profile路径过长导致SSH agent Unix socket创建失败，Windows事件中未找到对应崩溃记录；该警告不能确认为退出根因。保留同一验收配置重启并增加stderr与退出码捕获后，监测实例于`2026-12-03T18:49:01.877333Z`以`0 / 0x00000000`结束，stderr出现WebView窗口类注销错误`1412`。这只说明后一次捕获到零退出码，不能证明前一次问题已修复，也不能确定具体退出操作。

记录时验收配置已完成引导，仍未绑定工作空间。没有真实账号授权、token兑换/刷新、凭据落盘恢复或公钥上传通过的证据，OAuth整体验收继续保持未完成。便携摘要见[本地启动记录](evidence/native-github-oauth/local-startup-2026-12-04.json)；本机运行日志、临时启动/监测脚本和可执行文件留在本地，不随此次提交上传。用户本次仅要求合入dev并推送，不创建新标签、安装包或Release。

## 实现状态

| 批次 | 状态 | 交付与边界 |
| --- | --- | --- |
| O0 协议/平台存储验证 | 部分完成 | Windows 原生存储与 Linux 容器 Secret Service 验证通过；真实 GitHub 响应、macOS 原生存储与桌面交互验收待完成 |
| O1 连接内核与恢复 | 已实现，自动化回归通过 | 会话取消、账号确认、完整凭据对替换、刷新保存重试、索引恢复、断开和清理 |
| O2 登录界面 | 已实现，模拟回归通过 | 中英文设备码/倒计时、账号确认、配置缺失、失败恢复、绑定和断开 |
| O3 组织/公钥业务接入 | 已实现，模拟回归通过 | OAuth 默认优先、多个账号显式选择、凭据管理集中到设置；组织分页保留手工输入、公钥指纹/标题确认、未知上传结果核对 |
| O4 三平台与用户验收 | 待验收 | Client ID及Windows本地启动已具备；真实账号、退出问题复现、目标系统与签名候选包仍待验收，已授权合并不替代这些证据 |

评审文档保留实现前结论；本记录说明当前实现和证据，二者的时间范围不同。复制到本分支的 gh/macOS 报告仅作评审依据，没有引入另一专项的业务修复。

## 实现决策

- 原生 Rust 管理登录与 GitHub API 请求。前端只接收设备展示码、实际账号、能力和状态；token、refresh token、device_code 不进入 IPC、身份草稿、普通配置或云同步。
- 固定 GitHub 官方 HTTPS 端点，禁止重定向和任意分页地址。申请 `read:org write:public_key offline_access`，REST 版本固定为 `2026-03-10`。使用既有有效应用代理和 TLS 校验。
- 协议采用 reqwest 的可测试单步请求，由管理器负责服务端 interval、slow_down、有限退避、总截止时间和取消。没有引入第二套自动轮询/自动重试引擎，避免未知刷新结果被再次消费。
- 构建变量 `GKM_GITHUB_OAUTH_CLIENT_ID` 控制本构建是否具备原生登录配置。值是公开标识；不提供 Client secret 字段，不借用 gh 的 Client ID。未配置时仍可查看、断开本机构建识别到的旧连接。
- 同一 Client ID 和稳定 GitHub 用户 ID 只对应一条本机连接，可显式绑定多个工作空间；账号改名不创建新主体。恢复索引后连接默认为未绑定，必须由用户选择工作空间。
- 连接索引位于 `<本机配置根>/github-oauth/index.json`。独占文件锁阻止两个进程同时消费刷新令牌；schema 不兼容、损坏或读写失败均保留原文件并报告错误。
- 系统凭据条目独立使用 `com.jeck.gitkeymaster.github-oauth.v1` 命名空间，与生物识别 KEK 和 gh 隔离。先持久化非秘密意图，再写入/读回完整凭据对，最后激活索引；旧版本凭据进入清理队列。
- 刷新前持久化意图。响应丢失时要求重连，不再次使用可能已被消费的旧 refresh token。已收到新凭据但保存失败时，仅在当前解锁会话内暂存两分钟，用户点击“验证连接”可重试保存同一对凭据；定时器、锁定、切换或断开均清理该暂存。待保存连接不能被选入新身份。
- 所有 OAuth 操作检查主窗口、解锁状态、工作空间及 session epoch。现有提升 epoch 的位置接入统一失效 hook；等待网络/系统凭据服务时不占用保险库互斥锁。清空前先校验既有确认与密码/恢复密钥，再清理本应用 OAuth 凭据；清理失败时不删除工作空间。
- 公钥上传请求带上用户在确认窗口核对的 `expectedFingerprint`。Rust 从当前保险库取得公钥快照后重新计算 SHA256 指纹；不一致时返回 `OAUTH_PUBLIC_KEY_CHANGED`，在读取 OAuth 凭据、访问 GitHub或建立远端操作记录前拒绝，要求重新确认。这样即使同一 keyId 的材料在确认后变化，也不会上传未经确认的另一把公钥。
- 公钥 POST 前持久化 operation ID。超时/断线后核对同一账号的公钥列表；更换 operation ID 也不能绕过未知结果。用户明确再次上传时必须带上前一未决操作 ID。取消或锁定不承诺撤回已发出的远端写入，也不自动删除远端公钥。
- 本地断开与 GitHub 撤销授权分开说明。凭据删除失败保留“已停用、待清理”状态；不冒充远端授权已撤销。

## 依赖与平台边界

| 组件 | 固定选择 | 当前证据 |
| --- | --- | --- |
| 通用凭据接口 | `keyring-core = 1.1.0` | 生产代码显式实例化后端，无 mock/文件回退 |
| Windows | `windows-native-keyring-store = 1.1.0`，Local 持久化 | 隔离测试 service 的写入、读回、替换、枚举、删除及 Local 属性断言通过 |
| macOS | `apple-native-keyring-store = 1.0.3`，`keychain` | 实际生产适配器通过 aarch64-apple-darwin 类型检查；未运行 Keychain/签名升级验收 |
| Linux | `dbus-secret-service-keyring-store = 1.1.0`，`crypto-rust`、`vendored` | Debian 12 / GNOME Keyring 42.1 容器内的真实存储、锁定失败、服务重启恢复和 D-Bus 缺失验证通过；完整桌面程序待验收 |
| Rust | 最低声明 `1.88` | Linux 适配检查实际使用 `1.88.0`；Windows 使用 `1.99.1`，完整应用的最低工具链验收仍未完成 |

跨平台检查入口为 [oauth-platform-check](../tools/oauth-platform-check/README.md)，它通过路径引用实际生产适配器。macOS 的 check 不包含完整 Tauri 包、系统 API 运行、签名、升级或最低 OS 验收。Linux 验证使用现有 Docker 引擎中的临时容器，依赖安装发生在容器内，没有在共享 WSL 系统安装工具链。

上述四个直接凭据库依赖的 Cargo 元数据均声明 `MIT OR Apache-2.0`。独立检查工具把 UUID 测试依赖从要求 Rust 1.89 的 1.29.3 固定到主应用锁定的 1.26.0，并已用 Rust 1.88.0 实际编译运行。

发布前仍需对照另一专项最终的 macOS 配置根、锁屏/休眠和签名方案联调。当前无 Client ID 的构建不会启用真实原生登录；不得把本记录当作三平台发布批准。

### Windows 原生启动验收限制

本轮进一步检查了仓库原有的隔离启动脚本。仅覆盖子进程的 APPDATA、USERPROFILE 和 SSH_AUTH_SOCK 不能证明启动过程与用户环境完全隔离：

- [启动引导](../app/src-tauri/src/commands/agent.rs#L123)会自动准备 SSH agent。
- [既有 agent 清理逻辑](../app/src-tauri/src/agent/mod.rs#L552)将含 `/.ssh/agent/` 且与本次固定 socket 不同的值判定为可清理。
- [用户级环境处理](../app/src-tauri/src/agent/mod.rs#L628)直接读取 Windows HKCU 的 Environment，命中时会删除 SSH_AUTH_SOCK/SSH_AGENT_PID；改变子进程 profile 不会隔离该注册表位置。

该逻辑与本分支基线 dev 相同，本专项没有修改它。本机检查确认用户级托管 agent 环境存在，因此未用原有隔离脚本启动候选程序，避免测试改变用户 SSH 配置。此限制不影响已经通过的随机 service 凭据库测试；也不能据此宣称原生窗口、真实 IPC 链路或锁屏/重启已经运行验收通过。

后续真实原生验收需要使用专用 Windows 用户/虚拟机，或待相邻登录可靠性专项解决这项隔离问题后再执行。不要为验证 OAuth 临时清空或替换用户级 SSH 环境变量，也不要仅靠 mock IPC 替代该项验收。

## 验证记录

本节均为专用临时目录、合成测试服务器或随机测试凭据命名空间。没有授权真实 GitHub 账号、上传真实公钥、修改 gh 登录、注入用户 SSH agent 或使用用户保险库进行测试。

| 检查 | 命令/证据 | 结果 |
| --- | --- | --- |
| 前端生产构建 | `cd app && npm run build`；[日志](evidence/native-github-oauth/frontend-build.log) | 通过；有既有大 bundle/动态导入提示 |
| 前端单元测试 | `npm run test:unit`；[日志](evidence/native-github-oauth/frontend-unit.log) | 181 通过，0 失败 |
| 前端 lint | `npm run lint`；新增/修改 OAuth 文件单独检查 | 命令通过；仓库其他文件仍有警告，OAuth 文件定向检查无警告 |
| OAuth Rust 测试 | `cargo test github_auth --lib --no-fail-fast`；[日志](evidence/native-github-oauth/oauth-unit.log) | 最终版本 30 通过、0 失败、1 项原生交互测试默认跳过 |
| 全部 Rust 库测试 | `cargo test --lib --no-fail-fast -- --test-threads=2`；[日志](evidence/native-github-oauth/rust-unit.log) | 535 通过、0 失败、2 跳过；包含保险库、恢复、迁移、同步等回归 |
| Windows 系统凭据库 | `cargo test --locked --manifest-path tools/oauth-platform-check/Cargo.toml --lib secure_store::tests::native_store_roundtrip_search_delete -- --ignored --exact`；[日志](evidence/native-github-oauth/windows-credential-store.log) | 显式执行 1 通过；包含真实后端 Local 属性断言，测试命名空间辅助修改后已复验 |
| Linux 系统凭据库 | `pwsh -NoProfile -File tools/oauth-platform-check/linux/run.ps1`；[日志](evidence/native-github-oauth/linux-native-store.log)、[输入及清理记录](evidence/native-github-oauth/linux-native-result.json)、[编译日志](evidence/native-github-oauth/linux-adapter-compile.log) | 全新容器内五阶段通过，容器已删除，宿主挂载数为零 |
| macOS 适配器编译 | `cargo check --manifest-path tools/oauth-platform-check/Cargo.toml --target aarch64-apple-darwin`；[日志](evidence/native-github-oauth/macos-adapter-check.log) | 通过，仅类型检查 |
| 真实 React 组件浏览器测试 | `node scripts/test-github-oauth-ui.cjs`；[结果](evidence/native-github-oauth/ui-results.json) | 10 场景通过；合成 IPC，中英文，980/390 px |
| Windows 完整应用调试构建 | Tauri `build --debug --no-bundle`；[日志](evidence/native-github-oauth/windows-build.log)、[候选清单](evidence/native-github-oauth/windows-candidate.json) | 源码 `3c08296` 构建通过，x64 PE；未签名、未打安装包、未启动程序 |

完整 Rust 回归在最后的 OAuth 恢复主体去重和公钥确认指纹调整前完成；这些调整之后已重跑全部 OAuth 测试，新增去重及指纹变化场景也通过。完整套件默认跳过的两项是系统凭据库和 SSH agent 原生测试：前者随后单独通过，后者本专项未执行。保留全部结果的范围，不将不同快照的通过数相加为同一次运行结果。

OAuth 自动化覆盖：明确账号确认后持久化；重连选错账号/取消不替换旧连接；保存竞态与锁定；并发调用只刷新一次；丢失刷新响应不重试；已签发凭据保存失败后只重试保存；待保存凭据超时/锁定清除；删除失败保留停用状态；索引丢失后的未绑定恢复；同主体恢复去重；上传未知结果去重与明确重试；分页地址和重定向约束；设备码总截止时间；清空后旧句柄不能重新写入凭据；合成秘密不出现在公共 DTO 或索引。

浏览器场景覆盖：中英文连接/取消/确认/断开，Client ID 缺失时禁用，系统保存失败的本地化错误且不切 PAT/gh，恢复后明确绑定与清理确认，待保存连接不能选择，公钥确认/未知结果核对，组织分页保留手工归属。截图已检查窄屏可读性；[公钥页](evidence/native-github-oauth/identity-public-key.png)、[组织导入页](evidence/native-github-oauth/identity-organizations.png)。

公钥确认指纹调整后，前端生产构建、相关文件 lint、全部 10 个界面场景和 30 个 OAuth Rust 测试均通过。浏览器测试检查提交的指纹等于确认窗口所示值；Rust 使用两把不同的真实 Ed25519 公钥，证明指纹不匹配时 GitHub 请求数为零，且不创建公钥操作记录。

Linux 五阶段分别验证原生读写/替换/枚举/删除、独立进程写入、锁定且没有图形解锁提示时安全失败、凭据服务 PID 变化后另一进程读回并删除、D-Bus 缺失时明确报错。凭据库使用非空的合成测试密码，所有条目位于随机测试命名空间。锁定阶段预期出现 GNOME 提示程序无法打开显示设备的日志；这不代表已完成真实桌面的授权弹窗、用户拒绝/同意、整机重启或完整 Linux Tauri 程序验收。新增命名空间辅助只在 `cfg(test)` 中编译，未开放生产环境的任意 service 配置入口。

Windows 调试候选为 `release/native-oauth-qa/git-keymaster-native-oauth-3c08296-debug.exe`，45,976,064 字节，SHA-256 为 `525e60b100c834d4622e73a9afb9d0209e4531939fde8d5cb88a5584d7a77adf`。构建复用了刚验证的前端生产输出，通过临时 Tauri 配置关闭重复前端构建和更新签名产物生成；确切配置及前端入口哈希已写入候选清单。二进制留在本地忽略目录，不提交仓库，也没有安装或运行。该候选未配置 Client ID，不能用于真实 GitHub 登录；得到测试 ID 后须重新构建。原有 `collect_blob_hashes` 未使用导入警告仍存在，构建成功不代表运行验收通过。

模拟服务器证明协议处理和应用行为，不证明 GitHub 当前实际授予 scope、组织 SSO 策略、真实刷新轮换、TLS/企业代理兼容或跨平台系统凭据行为。普通日志/DTO canary 检查也不等于进程崩溃转储、操作系统交换区或第三方 HTTP/TLS 临时缓冲区清零验证。

## 用户验收与合入条件

1. 按[创建指引](GitHub-OAuth-App创建与配置指引.md)注册专用测试 OAuth App，启用 Device Flow；提供公开 Client ID，不提供 secret/PAT/token。
2. 使用该 ID 重新构建原生端，在专用测试工作空间完成真实账号确认、重启恢复、组织分页和 SSH 公钥上传；核对账号、标题、指纹与 GitHub 实际结果。
3. 验证选错账号、拒绝授权、码过期、断网/代理失败、锁定/切换、刷新响应丢失和凭据服务拒绝。组织受 SSO/OAuth App 策略限制时应显示实际限制；不自行扩权。
4. 检查原 PAT/GitLab/Gitee/SSH 业务与 gh 原有账号。自动化只证明新增路径未调用 PAT/gh；真实原有账号回归仍需专用环境验收。
5. 在准备宣称支持的平台上补齐系统凭据库、完整构建、签名候选包、重启/升级与清空测试。macOS/Linux 不以 Windows 模拟结果代替验收。
6. 用户明确最终验收通过后，再核对最新 dev 与相邻专项接点、解决冲突并回归，最后合入 dev。当前不推送、不合并、不发布。

## 失败恢复与降级

- “保存待重试”：保持当前工作空间解锁，两分钟内点击“验证连接”。锁定/超时后若没有可恢复的已保存记录，需要重新授权。
- “清理待完成”：连接已停用；修复/解锁系统凭据服务后重试清理。不能将此状态当作 token 已删除。
- 索引丢失：先“查找并恢复本机连接”，核对账号后选择工作空间。清理无引用凭据需额外确认，恢复前不要直接清理。
- 索引损坏或 schema 更新：保留原文件，先排查与备份，不自动初始化空索引。
- 回退未集成 OAuth 的版本前，可在本版本中断开本机连接；旧版本或普通卸载不保证删除系统凭据。需要远端撤销时，由用户到 GitHub Authorized OAuth Apps 操作；不导出 OAuth token 冒充 PAT。

历史阶段约束为“未取得用户最终验收不得合并 dev”；用户随后已明确授权先合入 dev 再集中测试。本次合入依据见下方记录，未完成的真实业务和平台验收仍保留。

## 2026-12-04：新建身份连接区精简

根据最新反馈，身份总览不增加连接状态。上传公钥、导入组织使用简短连接状态，默认优先 OAuth，只有 PAT 时使用 PAT；连接维护统一在设置页。设置往返保留草稿、步骤和临时密钥。规则、自动化证据及原生待测边界见[新建身份连接状态精简](新建身份连接状态精简.md)。

## 2026-12-04：Git 平台账号统一设置

OAuth 连接维护移入“Git 平台账号”，常态只显示账号状态；权限、验证、重连和解绑按详情/更多操作折叠。PAT 保持原存储并放入其他连接方式，CLI 单独位于开发工具。同时修复未完成身份取消后残留草稿；见[设置与取消修复记录](Git平台账号设置与取消草稿修复.md)。

## 2026-12-04：合入 dev 授权

用户明确要求将本会话修改合入 dev。本次纳入 Git 平台账号设置、身份向导连接区精简、OAuth 默认优先、取消草稿修复，以及相关测试、文案和验收证据。合入前已核对上一轮独立候选的九个覆盖文件，仅整理一处文件末尾空行，功能代码一致；复用此前通过的构建与回归结果。本次仅提交本地 dev，不推送远端；不包含另一会话尚在修改的 Cloudflare/文件服务功能。合入授权不扩展为完整原生业务与多平台人工验收通过。
