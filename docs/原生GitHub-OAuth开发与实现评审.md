# 原生 GitHub OAuth 开发与实现评审

- 日期：2026-12-03。
- 源码基线：`main`，`3d73458818dcf46331a6937daf9233d4073774a0`，应用版本 `1.13.1`。
- 用户已确定首期目标：**应用内免 PAT 登录，支持账号、组织和公钥操作；gh 保持独立登录。**
- 前置资料：[需求评审](需求评审-GitHub登录与macOS适配-2026-12-03.md)、[原 GitHub CLI 登录方案](GitHub-CLI登录与授权方案.md)。
- 相邻工作：[登录可靠性与 macOS 数据安全修复方案](修复方案-登录可靠性与macOS数据安全.md)，由另一个会话负责；本方案只定义 OAuth 所需的接入边界。
- 本次交付是实现前的技术评审与设计建议。未注册 OAuth App、取得真实 token、修改业务代码、安装依赖或进行平台运行验收。

## 1. 推荐结论与首期范围

**推荐 GitHub OAuth App + Device Flow，由本地 Rust 后端完成授权、身份校验、凭据保存和刷新。** 首期接入已有账号识别、组织导入、SSH 公钥上传三条业务链。系统凭据库保存设备本地连接；保险库继续管理原有 PAT；界面明确选择使用哪一种凭据。

| 能力 | 首期交付 | 成功条件 |
| --- | --- | --- |
| 连接 GitHub 账号 | 系统浏览器授权，应用显示实际授权账号，用户确认后保存 | `/user` 返回稳定用户 ID；凭据与连接记录持久化成功 |
| 查询/导入组织 | 新建身份页可用所选 OAuth 连接导入组织 | 分页完整，展示权限/组织策略限制；导入结果供用户编辑确认 |
| 上传 SSH 公钥 | 展示目标账号、公钥指纹和标题后提交 | 远端成功或查证已存在；超时不伪报失败/成功、不盲目重发 |
| 保留 PAT 路径 | 现有用户继续使用，OAuth 用户无需填写 PAT | OAuth 失败不静默切换为另一个账号的 PAT |
| gh/终端 | 保持现有独立登录 | 新 OAuth 不写 gh 配置、token、活动账号或 credential helper |

首期平台建议为 Windows/macOS/Linux 桌面端、`github.com`。移动端、GitHub Enterprise、自建 OAuth 服务端、Release 操作、HTTPS Git credential helper、云盘 OAuth 均不在本次范围。GitHub 连接不是保险库解锁方式，不替代访问密码、恢复密钥或 Touch ID。

## 2. 协议与产品选型的依据

| 选项 | 本次核对的约束 | 结论 |
| --- | --- | --- |
| OAuth App Device Flow | 获取设备码及兑换 token 不需要 client secret；Device Flow 产生的 refresh token 刷新也有免 secret 规则 | 推荐，适合无运营服务端的本地应用 |
| OAuth App 授权码 + PKCE/loopback | 当前官方 Web Flow 的兑换接口仍把 client secret 列为必填；有 PKCE 不等于自动成为免 secret 公共客户端 | 本期不采用，不能照通用 PKCE 示例假设 GitHub 的产品规则 |
| GitHub App 用户授权 | 公钥 API 支持 GitHub App user token；但当前 `/user/orgs` 对 fine-grained token，包括 GitHub App user token，会返回 `200 + []` | 不能直接替换当前组织导入；如未来采用，须重新设计并验证组织发现能力 |
| 读取 gh token | 会把应用连接绑定到外部工具的账号、存储和版本，且违背已确定的独立登录目标 | 不采用 |

上述 GitHub App 结论是对当前接口组合的判断，不是说 GitHub App 普遍不支持组织相关业务。今后若增加仓库级权限，应重新比较 GitHub App 与 OAuth App，不把现在的选型扩展成永久结论。

首期注册独立的产品 OAuth App，开启 Device Flow；开发/测试与正式分发使用不同 Client ID。Client ID 可内置，但不能允许前端通过 IPC 随意改 issuer、token URL、scope 或 Client ID。应用维护者需负责注册、归属、权限变更、停用与滥用处置；正式注册是后续实施事项。

## 3. 权限清单与实际业务对应

| 业务 | API | 业务 scope |
| --- | --- | --- |
| 获取实际账号 | `GET /user` | 公开身份字段不需默认申请 `user`、`user:email` 或仓库权限 |
| 查询账号所属组织 | `GET /user/orgs` | `read:org`；不以返回成功推断“所有组织均可见” |
| 上传账号 SSH 公钥 | `POST /user/keys` | `write:public_key` |
| 上传结果核对 | `GET /user/keys`，必要时分页 | 按 scope 的包含关系验证读取公钥能力 |
| 过期凭据生命周期 | OAuth token endpoint | 建议请求 `offline_access`，它用于取得可刷新凭据，不是仓库业务权限 |

建议首期“连接 GitHub”一次声明并申请 `read:org write:public_key offline_access`，覆盖用户选定的三项能力。连接页用业务语言解释“读取所属组织、向账号添加 SSH 公钥”，上传仍需要一次具体操作确认。若以后提供只显示账号的独立产品入口，可拆分权限档位；本期不开放任意 scope 输入框。

不默认申请 `repo`、`gist`、`admin:org`、`admin:public_key`。本次核对公钥 API 后确认：**添加公钥只需 `write:public_key`，删除才需 `admin:public_key`**；当前 [github.rs 注释](../app/src-tauri/src/git/github.rs#L83) 将上传写成需 `admin:public_key`，后续接入时一并修正文档/提示。

实际授权范围以响应和 GitHub 的 scope 包含/归一化规则判断，不能做简单字符串集合相等检查。取得的权限少于业务需要时将连接标为受限，并禁止相应动作；若历史授权导致实际范围更大，界面如实展示，可引导用户去 GitHub 重置授权，不能声称客户端已替其缩小远端授权。

组织受 SSO/OAuth App 限制时，账号连接成功与组织访问成功应分别显示。不得自动扩大 scope、自动改组织策略或改用另一个 PAT 绕过失败。

## 4. 当前源码的接入点

| 现有位置 | 现状 | OAuth 接入要求 |
| --- | --- | --- |
| [Settings.shared.tsx](../app/src/pages/Settings.shared.tsx#L87) | PAT 的保存、展示、测试与 gh 设置同页存在 | 新增独立“GitHub 连接”区域，gh 仍标明是本机 CLI 登录 |
| [NewIdentity.tsx](../app/src/pages/NewIdentity.tsx#L392) | `savePat`、`uploadViaPat`、`importOrgs` 直接使用 PAT IPC | 展示凭据来源及账号，显式选择 OAuth 或 PAT；OAuth 模式不再提示先填 PAT |
| [commands/repo.rs](../app/src-tauri/src/commands/repo.rs#L1066) | `pat_of` 从保险库取令牌；组织与公钥操作共用平台分发 | 原 PAT IPC 保持兼容；OAuth 新入口复用底层业务能力，不伪装为 PAT |
| [git/github.rs](../app/src-tauri/src/git/github.rs#L24) | 阻塞 HTTP；whoami 只取 login；组织仅请求一页 | OAuth 路径需要稳定 user ID、分页、细化错误、写操作结果核对 |
| [AppState](../app/src-tauri/src/commands/mod.rs#L122) | 已有 `reset_busy`、`session_epoch` 和 vault mutex | 复用会话边界，另加 OAuth 管理器；不持 vault mutex 等网络/系统凭据库 |
| [lock_in_memory](../app/src-tauri/src/commands/vault.rs#L451) | 提升 epoch 并清缓存/临时机密 | 接入 OAuth 会话取消与缓存清除，不退出外部 gh 或卸载 agent |
| [VaultHeader](../app/src-tauri/src/vault/header.rs#L74) | 已有稳定 `workspace_id` | 本机绑定用该 ID；不把路径或 GitHub login 当工作空间主键 |
| [Secrets](../app/src-tauri/src/model/mod.rs#L127) | `github_pat` 在保险库 `data/secrets.enc` 内 | 不把 OAuth access/refresh token 新增到这里，避免进入现有云同步 |
| [factory_reset](../app/src-tauri/src/commands/vault.rs#L1074) | 现有清空流程管理本机与保险库状态 | 增加本应用 OAuth 命名空间清理及部分失败报告 |

特别注意：`ensure_writes_allowed` 只检查忙/写锁，**并不验证保险库已解锁**。新命令不能仅调用它就认为授权完成，仍需校验当前已解锁工作空间、epoch 和连接绑定。

## 5. 模块分工与依赖选择

以下是拟议结构，不表示文件已创建：

| 模块 | 职责 | 禁止承担的职责 |
| --- | --- | --- |
| `github_auth/protocol.rs` | GitHub Device Flow、token 响应和刷新协议 | 不更新 UI，不自动改 gh，不落普通文件 |
| `github_auth/manager.rs` | 登录尝试、连接版本、取消、刷新串行化与提交协调 | 不接受任意外部 URL 或任意 scope |
| `github_auth/store.rs` + 平台适配 | 本应用系统凭据库条目的读取/替换/删除/清理 | 不回退明文文件，不复用生物识别 KEK 的 ACL 策略 |
| `github_auth/catalog.rs` | 本机连接索引、工作空间绑定、待清理/刷新恢复标记 | 不保存 access/refresh/device code，不进入云同步 |
| `github_auth/client.rs` | 已验证连接的 GitHub API 客户端、分页与错误归类 | 不在失败时自行换成 PAT，不自动重发未知写操作 |
| `commands/github_auth.rs` | 面向前端的最小 IPC，检查会话/窗口/绑定 | 不返回 token，不提供通用“带认证发 HTTP”接口 |
| `GithubConnections`/登录对话框 | 设备码展示、账号确认、状态与恢复操作 | 不承担 OAuth 网络轮询，不持有兑换秘密 |

HTTP 建议复用当前 `reqwest 0.12` 与 `net::effective`/`apply_reqwest_async` 的代理策略，以异步请求实现 OAuth；系统凭据库同步调用使用受控 `spawn_blocking`。已有 PAT 的阻塞实现保留兼容，不在本期顺手重构全部 Git 平台。

协议实现优先评估 `oauth2` crate 的 Device Flow/refresh 类型和响应处理，由应用管理器控制取消、节流、持久化和会话。它支持 reqwest 0.12 接入；若其内置轮询不能满足 GitHub 的动态 interval、限流或结果未知处理，使用可测试的单步适配，不能因此丢掉必要协议语义。扩展 token 响应类型以接收 `refresh_token_expires_in` 等字段。

系统凭据库不能只写“加 keyring 依赖即可”。本次在线文档显示 `keyring 4.2.0` 已采用新的组合方式；需要明确控制平台存储的应用，文档建议使用 `keyring-core` 与具体存储适配。`keyring-core` 自带 mock/sample 不是生产安全存储，且其线程安全不代表底层同条目并发写可靠。建议通过本应用 `CredentialStore` 接口显式选择系统适配，并锁定依赖版本、feature、MSRV 和许可；不直接启用囊括全部平台后端的 CLI 功能。

实现前用最小验证确定：生产后端确实是目标系统凭据库；读取/写入/拒绝/锁定/删除/列举本应用条目及条目大小限制满足要求；没有文件或 mock 回退。依赖升级不是平台验收的替代品。

## 6. 连接数据与存储契约

以下字段是设计草案，不是现有 IPC/数据库结构：

```text
ConnectionMeta（本机索引，无 token）
  schemaVersion, connectionId, provider=github, host=github.com, clientId
  githubUserId: decimal-string, login, displayName?
  grantedCapabilities, credentialRevision, authState, lastVerifiedAt?
  workspaceBindings: [{workspaceId, identityId?}]
  refreshIntent?, storageIntent?, pendingCleanup?, disconnectedTombstone?

StoredCredential（仅系统凭据库）
  schemaVersion, connectionId, host, clientId, githubUserId, revision
  accessToken, refreshToken?
  grantedScopes, issuedAt, expiresAt?, refreshExpiresAt?

LoginAttempt（原生进程内）
  attemptId, workspaceId, sessionEpoch, generation, targetConnectionId?
  requestedCapabilities, userCode, deviceCode, pollInterval, deadline
  phase, confirmedUserId?, stagedCredential?, cancellation
```

`githubUserId` 用字符串传入 TypeScript，避免整数精度假设；GitHub login 可变，只是展示字段。同一主机/Client ID/用户 ID 对应一条本机连接，可绑定多个本机工作空间；新增不同账号不会替换其他账号。删除工作空间绑定与删除本机连接是两个动作。

连接索引放在统一、已通过健康检查的持久配置根下，例如 `<本机配置根>/github-oauth/index.json`；它是 OAuth 子模块索引，不是另一套配置根解析机制。复用原子写与配置损坏阻断原则；不能遇到不可读索引就当首次安装并覆盖。

系统凭据库采用独立 service/target 命名空间，例如 `com.jeck.gitkeymaster.github-oauth.v1`，与生物识别、gh、其他应用条目隔离。保存一份包含 access/refresh 的完整版本记录，避免分别更新两个 key 后组成不匹配的凭据对。索引不包含用户名路径等作为机密替代键；真实 OS 用户隔离由各平台存储保障。

工作空间绑定只保存在本机。恢复保险库到其他设备时显示“本机未连接”，不把本机 connectionId 写进已同步的 Identity 记录。若安全迁移生成新的 workspace_id，应明确引导重新绑定；不能用相同路径、相同 login 静默接管。

| 平台 | 目标存储 | 必须验证的限制 |
| --- | --- | --- |
| Windows | 当前用户 Credential Manager，选择不漫游的持久化策略 | 条目大小、读取拒绝、完整记录替换、命名空间枚举与清理 |
| macOS | 非同步的 Keychain OAuth 条目，独立于保险库生物识别 KEK | 签名升级后的访问、锁定/拒绝提示、条目不可用时的恢复；不可直接套用 biometryCurrentSet |
| Linux | Secret Service 等明确选定的系统服务后端 | D-Bus/服务缺失、collection 锁定、持久性；不能落明文或以进程 keyring 假装重启后仍已连接 |

首期不提供“系统凭据库失败就仅内存连接”的隐式降级；显示“无法安全保存连接”，保留重试或使用现有保险库 PAT 的显式入口。

系统凭据库解决静态凭据保存，不保证已攻陷的同用户进程无法访问。OAuth 不进入前端，并继续受应用的保险库会话门控；这两层责任必须分开描述。受控缓冲区使用 Zeroizing/Secret 类型，限制克隆与存活时间；不承诺第三方 HTTP/TLS 库内部的全部临时副本均已被清零。

## 7. 登录流程与 IPC 契约

建议流程：解锁工作空间 → 显示权限与用途 → 获取本次设备码 → 系统浏览器授权 → Rust 查询真实身份 → 用户确认账号 → 安全保存并绑定当前工作空间。

| IPC 草案 | 输入概要 | 返回/作用 |
| --- | --- | --- |
| `github_connections_list` | 当前会话 | 连接摘要、当前工作空间绑定、能力及状态；不因查看列表就刷新所有账号 |
| `github_device_start` | requestId、固定业务档位、可选 targetConnectionId | attemptId、公开 userCode、验证 URL、设备码到期时间；后台单一轮询 |
| `github_device_status` | attemptId | 阶段、已验证账号摘要、分类错误；仅查本地会话状态 |
| `github_device_cancel` | attemptId | 取消本次未提交尝试；不删除原连接 |
| `github_connection_confirm` | attemptId、expectedGithubUserId | 确认本次真实账号，持久化后返回 ConnectionSummary |
| `github_connection_bind` | connectionId、预期 workspaceId、可选 identityId | 校验当前已解锁工作空间后绑定；不能跨会话任意写绑定 |
| `github_connection_verify` | connectionId | 单连接的联网验证；网络失败与凭据失效区分 |
| `github_connection_disconnect` | connectionId、模式：仅当前绑定/本机连接 | 影响预览后按确定范围执行本地清理；远端授权状态另行说明 |
| `github_orgs_list` | connectionId、opaqueCursor? | 结构化组织页、是否完整、可重试错误；前端不传任意分页 URL |
| `github_public_key_add` | connectionId、keyId、title、operationId、预期账号 | 从当前保险库读取公钥，返回创建/已存在/结果未知及确认所用账号 |

普通命令均验证当前窗口和已解锁会话；平台不支持时返回明确错误。连接 ID 是引用，不是授权凭据，不能凭猜中 ID 使用其他工作空间的连接。Tauri capability 配置与 Rust 侧校验一起检查，不能把前端隐藏按钮当权限控制。

前端可通过面向主窗口的事件接收状态，丢事件后用 status 查询恢复；事件包含 attemptId、generation 和递增状态版本。真正的 device_code、token、refresh token 不进入 IPC、事件、浏览器 URL或日志。`user_code` 只用于用户展示/主动复制，不读取系统剪贴板猜码。

| 登录阶段 | 允许操作 | 核心约束 |
| --- | --- | --- |
| RequestingCode | 取消 | 一个工作空间同一时刻只保留一个有效尝试；重复 requestId 不再申请新码 |
| AwaitingUser | 打开授权页、复制本次码、取消 | 用服务端 expires_in/interval；到期停止，不自动循环申请新码 |
| CheckingIdentity | 取消 | GET /user 成功前不显示“已连接” |
| AwaitingConfirmation | 确认显示账号、换账号、取消 | token 仅暂存在原生内存，建议最长 2 分钟；重连 A 得到 B 时必须拒绝替换 A |
| Committing | 显示正在保存 | 短事务；取消与提交有唯一裁决点，不能两者同时报告成功 |
| Connected | 使用连接/显式断开 | 仅在凭据写入、读回核对和索引提交全部通过后进入 |
| Cancelled/Expired/Denied/Failed | 发起新尝试 | 终态结果不得被迟到回调复活 |

用户在浏览器选择了另一个账号时，后端取得的 `/user.id` 才是事实。已有 A 的重新授权若得到 B，不更新 A 的条目；界面可让用户重新选择浏览器账号或走“新增 B”操作。

已到达提交裁决点的确认不能再被前端“取消”逆转；若此时用户提出取消，返回“连接已保存，可断开”，走独立清理流程。尝试取消、锁定、退出都不等于 GitHub 远端撤销，已发往服务端的兑换也无法保证撤回。

提交裁决点应放在系统凭据暂存之后、正式激活绑定之前：用与会话失效协调的短临界区检查 epoch/取消状态并切换有效引用，不能只在异步写之前检查一次。锁定不等待系统凭据库 I/O。已经发出的暂存写可能在锁定后才结束，此时只登记待清理，禁止激活或向 UI 宣布连接成功；持久化意图记录保证崩溃后仍能清理。不能承诺取消可以撤销所有已经发生的磁盘/系统存储写入。

## 8. 锁定、工作空间切换与刷新并发

每个业务调用获取一个短期使用许可，绑定 `{workspaceId, sessionEpoch, connectionId, credentialRevision}`。检查时读锁当前 vault 状态，复制必要公开信息后释放锁；任何网络和系统凭据库等待都不能长期持有 vault mutex。

以下位置再次检查使用许可：向 GitHub 发起新请求前、敏感响应交付前、凭据或绑定提交前。锁定/切换/清空提升 epoch 后：

- 停止新登录/刷新/API 请求，取消当前尝试，清理受控内存 token；前端隐藏账号操作结果和设备码。
- 丢弃旧 epoch 的迟到登录成功结果，不创建本机连接。
- 旧连接的系统凭据库记录不因普通锁定被删除；解锁后按需读取/验证。
- 外部 gh、终端、ssh-agent 保持独立生命周期。
- 已发出的公钥上传可能已在 GitHub 生效；保存最小非机密操作标识，解锁同一上下文后核对，不宣称“取消即撤回”。

连接管理器对每条 connectionId 串行处理替换、刷新、断开；同一凭据存储条目不并发写。即使单实例启动检查失效，也应有本机独占管理器锁，避免两个进程同时消费 refresh token。第二个进程无法取得锁时返回 Busy，不破坏第一个进程的连接。

与 macOS 修复方案共同约定的接口是“提升 epoch/阻止新敏感操作 → 取消 OAuth → 清理缓存”；OAuth 不自行实现另一套系统锁屏检测。锁定动作不能等待长网络请求结束。

## 9. token 刷新和跨存储提交

### 9.1 生命周期规则

GitHub 当前文档支持 OAuth App 过期 token：access token 通常 8 小时，refresh token 在 6 个月未使用后过期；实现必须读取返回值，不硬编码这些时长。Device Flow 生成的 token 刷新不需要 client secret。请求 `offline_access` 后应处理可刷新凭据；若响应形状不符合首期正式环境约定，返回协议/配置不兼容，不能静默把它当永久 token。

使用前按 expiresAt 加保守时钟余量判断；内存计时使用单调时钟，持久到期时间使用明确 UTC。系统时钟异常时先验证/刷新，不因时钟回拨把凭据延长为永久有效。未使用的连接不后台无休止刷新；锁定时不主动刷新。

单个连接同时有多个 API 调用需要刷新时只发一次刷新请求，其他调用等待该结果。成功后校验响应与实际身份仍属于该连接，完整替换 access/refresh 对及 revision。scope 减少时更新能力，不能保留旧的“可上传”状态。

### 9.2 不能承诺 refresh token 的无条件重试

官方文档说明：刷新后旧 access token 和旧 refresh token 都失效。若服务端已完成刷新，但响应丢失或客户端尚未保存新 refresh token 就崩溃，旧凭据不能作为可靠回滚点。

| 情况 | 处理规则 |
| --- | --- |
| 可确认请求尚未发出 | 可以在有界退避后重试 |
| 已收到新凭据，系统存储写失败 | 标记保存失败，暂停后续业务；在相同已解锁会话内限次重试保存，不再次消费旧 refresh token |
| 响应超时/断线，无法确认是否刷新 | 进入 NeedsReconnect，不无限重试旧 refresh token |
| 刷新被锁定/退出打断 | 不把新秘密写回旧会话；若无法证明持久记录已更新，下一次使用需重连 |
| 远端拒绝/refresh token 过期 | 本地标为需重新授权；不自动发起浏览器登录 |
| 保存完成后索引更新失败 | 从相同 connectionId/主体及新 revision 的系统凭据记录恢复索引；未校验前不报告连接健康 |

这意味着“重连”是协议结果未知时必要的恢复方式，不能将所有刷新失败都包装成可自动修复。

### 9.3 提交与清理协议

系统凭据库和索引文件没有跨平台通用的原子事务。建议索引先写入不含秘密的操作意图，再由管理器进行系统凭据记录写入/替换，读回校验完整记录的主体与 revision，最后原子提交索引。具体适配的替换语义必须验证。

新连接未提交时取消或索引写失败，清理新建的本应用条目，原有连接保持可用。刷新则不能恢复旧 token，恢复时按上一表处理。启动恢复只在用户解锁后读取机密；不得仅凭“索引里有条目”显示认证成功。

本机断开先禁止新调用并建立可恢复的删除标记，再删除对应系统凭据，确认完成后清理索引。凭据库锁定/拒绝删除时显示“已停用，凭据清理待完成”，保留重试能力，不宣称 token 已清除。删除当前工作空间绑定时，不删除其他工作空间仍引用的连接。

必须能列举/清理本应用命名空间，处理索引丢失但钥匙串条目仍在的情况；不得扫描和删除其他软件的凭据。恢复出厂设置先完成或准确报告 OAuth 清理，再处理本机索引；仅删除应用目录不能代表钥匙串 token 已删除。普通卸载不保证系统凭据被同步删除，需提供清晰的连接断开入口和运维说明。

## 10. 本地断开与 GitHub 远端撤销

GitHub 的 `DELETE /applications/{client_id}/token` 要求使用 Client ID 与 client secret 做 Basic Authentication；删除整个授权的应用接口也不能被当作免 secret 的通用退出接口。当前无服务端、客户端不内置 secret 的方案不能据此实现自动远端撤销。

首期提供两个清晰动作：

1. **断开本机连接**：清理本应用设备侧凭据和绑定；不影响 gh；不声称 GitHub 远端授权已撤销。
2. **前往 GitHub 管理授权**：打开可信官方设置入口，由用户撤销对应 OAuth App 授权；说明这可能影响同一 App 在其他设备上的连接。用户返回后可执行校验，但“token 不可用”不等同已经证实所有授权均撤销。

不为补一个“一键撤销”按钮引入收集 token 的服务端；不把 client secret 放入安装包，也不调用无关的泄露凭据举报接口代替正常登出。

取消流程中服务端可能已签发但本机未提交的 token，也不保证能自动撤销：本机丢弃并清理受控副本；必要时引导管理授权。短期 token 降低长期残留，但不能把它描述为立即撤销。

## 11. 组织查询与公钥上传的业务闭环

### 11.1 组织查询

当前代码只有 `per_page=100`，没有完整翻页。OAuth 新入口必须明确分页游标和完成状态；若用 Link 头，后端验证分页目标仍是 GitHub API 允许的端点，不把 bearer token 跟随任意 URL。

只返回所选连接可见的组织；分页中断时标记部分结果，用户可以重试/继续，不能把部分列表当完整列表。导入到身份归属标识前保留用户已有输入，去重但不覆盖手工内容，采用当前 [importOrgs](../app/src/pages/NewIdentity.tsx#L468) 的用户编辑模式。

连接已认证、组织权限不足、组织政策限制、限流、没有可见组织是不同状态。原有 fine-grained PAT 路径可能在 `/user/orgs` 得到空列表，这属于已有能力边界；本期不借机重构全部 PAT 类型，但不能把 OAuth 的验收套用给它。

### 11.2 公钥上传

上传前展示 GitHub 实际账号、工作空间内公钥指纹和标题；后端以 keyId 从当前已解锁保险库读取公开材料，不接收前端任意 token。私钥从不发送 GitHub。

`operationId` 仅用于本应用去重，不能虚构 GitHub 支持该字段作为幂等键。上传遇到超时/连接中断时，先按原账号查询公钥列表并核对规范化公钥/指纹，确认后报告“已存在/上传成功”；不能确定则报告结果未知，并让用户核对后显式重试。

原 [upload_public_key](../app/src-tauri/src/git/github.rs#L104) 将 `key is already in use` 直接解释为“已在此账号中”过于确定。新路径必须先查证当前账号；同一 key 可能被其他账号或其他用途占用。不能为了“回滚取消”自动删除远端公钥，也不能因此增加 `admin:public_key` scope。

公钥上传失败不撤销已经建立的 OAuth 连接；登录成功也不自动执行上传。每次明确写操作独立完成，跨工作空间/账号切换时旧结果不写入新身份草稿。

## 12. 网络、错误和日志

- GitHub OAuth 请求、身份查询、组织和公钥 API 均走现有有效应用代理配置；锁定后清理代理密码与 OAuth token 的受控缓存。系统代理/企业信任链扩展继续属于相邻方案的独立决策。
- OAuth/token 客户端禁止自动重定向；API 分页和需要打开的浏览器链接做固定 HTTPS origin/用途校验。保持现有 TLS 验证，不为登录放宽全局校验或 WebView CSP。
- OAuth 的两个 POST 使用协议要求的表单参数、JSON Accept 与受控响应大小；HTTP 200 仍可能携带 OAuth error，不能直接解析为成功 token。
- 轮询遵守服务端最小 interval，slow_down 增加等待；429/5xx 有总截止时间与有界退避。设备码到期、access token 到期、refresh token 到期分别处理。
- 建议沿用现有连接超时量级：连接 8 秒、单请求 20 秒；整个授权受服务端 expires_in 限制。最终值在网络测试中确认，不能把单请求超时当整个授权有效期。
- 401 允许按策略触发一次串行刷新/身份校验，避免无限循环；403 区分 scope/组织策略/限流，404 不直接推断无权限或不存在。错误给出 code、操作阶段、可恢复方式、可选 retryAfter，不传原始响应正文。
- 只记 request/attempt/operation ID、阶段、HTTP 状态、分类、耗时；不记 Authorization、表单正文、token、refresh token、device_code、完整 user_code、代理密码。日志/诊断包使用白名单字段。
- token 与存储记录类型不自动派生可泄密的 Debug；只在受控存储层序列化秘密。结构化错误和 canary 检查覆盖日志、IPC、普通文件与崩溃诊断。

## 13. 与另一修复会话的交接边界

| 共享位置 | 相邻方案负责 | OAuth 方案接入要求 |
| --- | --- | --- |
| `commands/gh_cli.rs` | 现有 gh 登录状态、取消、进程、权限诊断 | OAuth 不依赖该文件来取得/保存 token，不修改其账号 |
| `identity.rs` / 配置加载 | macOS 持久目录、迁移与不可读状态 | OAuth 索引只使用已确认健康的根目录，不在迁移中另建默认连接目录 |
| `AppState.session_epoch` / 锁定链 | 锁屏、休眠、切换与清空的会话门控 | OAuth 取消/缓存 hook 在同一契约接入，避免重复或相反锁序 |
| 生物识别与签名 | 当前 Touch ID ACL、签名与平台验收 | OAuth 用独立 Keychain 条目，新增条目的包升级访问仍单独验收 |
| 设置页与 NewIdentity | 现有安全/平台 UI 修复 | OAuth 在独立连接组件落地；最终合并时做共同页面回归 |

两个方案可分别设计；实际编码前以最新已合入基线重审这些接点。不要让两个工作流同时修改共享 checkout 的同一业务文件。本文不调整另一会话的任务或成果。

## 14. 开发批次与退出条件

| 批次 | 交付 | 依赖/退出条件 |
| --- | --- | --- |
| O0：契约与平台最小验证 | 测试/正式 Client ID 归属、最小 scopes、存储适配与版本、API 错误样本 | Device Flow/刷新响应形状已验证；三平台生产存储无静默回退；组织/公钥 API 权限吻合 |
| O1：连接内核 | 管理器、协议、类型、会话隔离、凭据存储/索引恢复、断开 | 使用模拟服务/假存储完成取消、并发、崩溃与泄密检测；旧 PAT/gh 无行为变更 |
| O2：可用的登录界面 | 设备码、状态、真实账号确认、错误恢复、连接列表 | 无 PAT 完成一次连接；取消不破坏旧连接；锁定/切换结果不串会话 |
| O3：业务接入 | NewIdentity 的 OAuth/PAT 显式选择、组织分页、公钥写操作确认与核对 | 账号、组织、公钥三项闭环；权限不足与结果未知有可操作恢复 |
| O4：发布验收 | 当前签名候选包、升级/重启/凭据库异常、PAT/gh 回归 | Windows/macOS/Linux 支持声明均有证据；清空与断开没有遗漏本应用凭据 |

O0/O1 可以在相邻 macOS 修复继续推进时设计/验证；面向用户启用 OAuth 必须等持久配置根、锁定 hook、目标平台安全存储及签名候选包满足退出条件。不能为了抢先上线改成明文持久化或绕开锁定。

回退策略：新入口默认受功能开关控制；关闭入口后，已保存 OAuth 连接仍能查看和安全断开，不影响原 PAT。旧版本程序可能保留但不认识系统凭据库中的 OAuth 条目，降级说明要提供清理路径，不能通过把 token 导出为 PAT 完成降级。索引 schema 遇到更新版本时保留原文件并提示不兼容，不覆写。

## 15. 验收矩阵

| 场景 | 必须满足 |
| --- | --- |
| 新机器，无 PAT、无 gh | 应用内连接、组织查询、公钥上传可以完成；gh 仍显示自己的独立状态 |
| scope 检查 | 只申请首期声明能力；添加公钥无需 admin:public_key/repo/gist |
| 浏览器选错账号 | 显示实际账号，重连 A 时不能把 B 覆盖到 A；取消保留 A |
| 同时点击登录/双窗口请求 | 只有一个有效尝试；重复 requestId 不重复发码，旧事件不覆盖新会话 |
| 取消/锁定与授权成功竞态 | 裁决点之前不保存，之后明确已提交；无“取消成功却悄悄连接”的结果 |
| 工作空间切换/恢复相同 ID | 当前 epoch、根和绑定重新验证；不得把旧账号结果写入另一个工作空间 |
| pending/slow_down/设备码过期/拒绝 | 服务端节奏与截止时间生效，终态无后台轮询 |
| 未开启 Device Flow/错误 Client ID | 配置错误与用户拒绝分别显示，不引导用户反复重试无效流程 |
| 系统凭据库拒绝、缺失、锁定 | 不落明文、不假报已连接；重试保存/显式使用 PAT 有清晰入口 |
| 两个请求同时刷新 | 单次 refresh，完整版本对替换；并发线程不互相覆盖 |
| 刷新响应丢失/保存失败/崩溃 | 不反复使用已失效旧 refresh token；能够判定恢复或要求重连 |
| 删除连接时凭据库不可用 | 停止使用，显示清理待完成；重启后不会复活使用删除中的条目 |
| 索引丢失但系统凭据残留 | 只识别本应用命名空间，提供恢复/清理，不删除 gh 或其他应用凭据 |
| 账号改名 | 连接仍按稳定 user ID 识别；名称更新不生成另一份主体 |
| 多于 100 个组织/中途限流 | 分页完成或显式部分结果，不清空手工归属输入 |
| 无 scope/组织策略限制/网络未知 | 分别显示“受限”“需处理授权策略”“暂不可验证”，不退出/换 PAT |
| 上传响应丢失/重复 key | 核对所选账号的公钥；结果不明不盲重发，不把“已占用”都说成属于当前账号 |
| 锁定时公钥 POST 已发出 | 不承诺撤回；返回后在原上下文核对，不能污染新身份草稿 |
| 本地断开与 GitHub 撤销 | 两者语义和影响可区分；本地断开不改变 gh，远端入口不虚报已撤销 |
| token/Device Code 泄密检测 | 合成 canary 不出现在 IPC、事件、普通配置、日志和支持包 |
| 重启、升级、macOS 签名变化 | 正常持久连接可恢复；拒绝/失效有恢复入口，安全保证不降级 |
| 现有 PAT/GitLab/Gitee/SSH 回归 | 原有路径继续按原账号运行；显式选 OAuth 才调用新增能力 |

协议/状态机/故障注入可在 Windows 上先用模拟服务器和假存储验证；真实 scope、组织策略、系统凭据库、签名升级和真实账号副作用必须用专用测试账号与平台包验收。测试依赖记录精确版本；本次没有运行这些测试，不把阅读文档或静态检查记作通过。

## 16. 仍需实施前落实的少量事项

用户已确认功能范围与 gh 独立登录，这两项不再列为待确认。

1. **OAuth App 归属与运维**：建议由项目维护组织持有，开发/测试与生产分开；实施前取得 Client ID 并确认 Device Flow、过期 token 配置。
2. **三平台存储驱动及签名样本**：选择并锁定真实后端和版本，完成 O0 的无回退、清理与升级验证；有平台未满足时，应明确该平台暂不可启用。
3. **最低 macOS 版本与锁定 hook**：沿用相邻修复方案最终决策，合并前对照当前源码；本方案不另定一套版本下限。

其他细节已有推荐值，可据此编制实施任务；上述外部资源不足时仍可推进协议/状态机/界面模拟设计，但不能宣称真实登录与平台存储已验收。

## 17. 官方与实现参考

- [GitHub OAuth App 授权/Device Flow/刷新](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps)：当前已核对 client secret、interval、过期 token、刷新失效及身份复核要求。
- [OAuth scopes](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/scopes-for-oauth-apps)：权限范围与包含关系。
- [组织查询 API](https://docs.github.com/en/rest/orgs/orgs#list-organizations-for-the-authenticated-user)：read:org 要求、分页、fine-grained token 空列表行为。
- [账号 SSH 公钥 API](https://docs.github.com/en/rest/users/keys#create-a-public-ssh-key-for-the-authenticated-user)：添加/读取/删除的 scope 差异及 GitHub App user token 支持。
- [撤销应用 token API](https://docs.github.com/en/rest/apps/oauth-applications#delete-an-app-token)：Client ID/client secret Basic Authentication 要求。
- [oauth2 crate](https://docs.rs/oauth2/latest/oauth2/)：Device Flow、异步 HTTP、禁止重定向及依赖接口；通用示例不替代 GitHub 的特定规则。
- [keyring 4.2.0](https://docs.rs/keyring/4.2.0/keyring/) 与 [keyring-core](https://docs.rs/keyring-core/latest/keyring_core/)：明确选存储后端、mock/sample 边界与底层并发限制。

资料核对日期为 2026-12-03。GitHub REST 文档本次显示 API 版本 `2026-03-10`；实现应选定受支持版本头并在测试中固定，不将网页最新版本当作无须验证的依赖升级指令。
