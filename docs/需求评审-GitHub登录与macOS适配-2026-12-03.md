# GitHub 登录与 macOS 适配需求评审

- 评审日期：2026-12-03。
- 评审基线：`main` / `origin/main`，提交 `3d73458818dcf46331a6937daf9233d4073774a0`，应用版本 `1.13.1`。
- 输入：[GitHub CLI 登录与授权方案](GitHub-CLI登录与授权方案.md)、[macOS 平台适配检查报告](macOS平台适配检查报告.md)。
- 证据范围：当前源码、锁定依赖源码、配置及发布工作流静态核对；在线核对 GitHub 官方 Device Flow、scope、CLI 登录/状态/退出/环境变量/credential helper 文档。
- 验证边界：本次在 Windows 上评审，未运行应用、构建或测试套件，未执行真实登录、权限修复、凭据写入和发布。原 macOS 报告的 353 项测试与 Debug 包检查属于旧基线，不能视为本次或当前版本通过。
- 本文是需求决策建议，不表示新增功能已获实施授权或已完成。仓库同步之外仅新增本评审文档。

## 1. 评审结论

**两份报告可作为问题输入，但暂不宜直接按原实施计划整体开发。** 现有登录问题可以先修；原生 OAuth 需要先确定凭据责任和业务范围；macOS 报告需要更新状态、修正优先级并补升级验收。

| 事项 | 评审意见 | 实施前条件 |
| --- | --- | --- |
| 现有 gh 登录可靠性 | 建议进入近期修复 | 补真实状态判断、取消隔离、配置目录诊断、进程结果与错误闭环 |
| 原生 Device Flow | 技术方向可行，有条件采纳 | 明确服务哪些业务、PAT 关系、账号归属、token 生命周期及 gh 兼容方式 |
| 自动把同一 OAuth token 写给 gh | 暂不作为默认行为 | 证明安全存储、刷新协作、账号替换及失败恢复均可满足要求 |
| macOS 基础功能修复 | 建议分批立项 | 用当前版本重建问题状态，优先数据连续性、安全能力真实性及权限恢复 |
| macOS 正式分发 | 单独设置发布门槛 | 当前候选包的签名、公证、最低版本、升级和生物识别实机证据 |

建议先完成现有 gh 修复和 macOS 安全/数据连续性问题，再推进原生 OAuth。PTY 是备选集成方式，不能自动解决失效账号误判、权限不足、凭据存储和取消逻辑问题。

## 2. GitHub 登录方案的关键评审项

### G01：先确定登录的业务目标和完成条件〔需求定稿阻断〕

当前 [界面文案](../app/src/locales/zh.json#L777) 的目标是让本机 gh 可供终端/Cursor 发布 Release，并声明“令牌由 gh 保管，不写入御钥师”。新方案扩大为应用持有 OAuth token、可直接调用 GitHub API，即使没有 gh 也能使用。这是新增凭据能力，不只是替换取设备码的方法。

需在需求中明确三项独立结果：

1. **应用内 GitHub 连接**：账号身份已校验、凭据可用，指定业务可操作。
2. **本机 gh 登录**：目标主机和目标活动账号验证成功。
3. **终端 HTTPS Git 集成**：credential helper 已按约定配置，并通过指定仓库的实际认证验收。

SSH 克隆/推送仍依赖 SSH 密钥与 agent，不能因为 OAuth/gh 登录成功就宣称“终端 Git 都可用”。原文“无 gh 也能用”与“成功必须 gh auth status 通过”应拆成不同验收分支。

建议本期保持 gh 集成目标；原生登录单独立项。若决定本期即支持应用内 OAuth，先列出具体 API 功能，不能仅以“登录成功”作为业务交付。

### G02：失效账号仍可能被判为已登录〔P1，近期修复〕

当前 [status_from_gh](../app/src-tauri/src/commands/gh_cli.rs#L117) 使用 `code == 0 || login.is_some()`；[账号解析](../app/src-tauri/src/commands/gh_cli.rs#L58) 只匹配 ` account ` 或 ` as `，未限定成功行。

例如 gh 返回“Failed to log in to github.com account alice”且退出码为 1，仍可解析到 alice 并报已登录。多账号时也不能把第一个解析到的名字当活动账号。该推导来自源码，尚未在真实账号上复现。

需求应规定：显示主机、活动账号、凭据来源与认证结果；网络不可达显示“暂时无法验证”，失效显示“需要重新登录”，不要合并为未登录或已登录。

优先采用受支持 gh 版本的结构化状态，按目标活动账号字段判定。官方文档特别说明：`gh auth status --json` 在认证有问题时也可能返回 0，因此“换成 JSON 后只判断退出码”仍不合格。应确定最低支持的 gh 版本及兼容路径，禁止 `--show-token`。

验收：失效 token、活动账号 A/非活动账号 B、环境变量账号 C、网络超时四类场景分别得到正确结果，不把 B/C 误标为 A。

### G03：“取消本次登录”不能退出原有账号〔P1，近期修复〕

当前 [run_cancel](../app/src-tauri/src/commands/gh_cli.rs#L285) 在终止登录进程后查询状态，只要发现已登录便执行 logout；它没有证明该账号是本次尝试新增的。原有 gh 登录可能被误退出。

需求必须拆开：取消本次尝试、应用本地断开、解除本机 gh 集成、远端撤销授权。它们的影响范围不同。

建议每次尝试绑定唯一会话 ID、目标主机和开始前的账号状态。取消只停止本次工作；旧请求迟到的成功结果不能写入凭据、修改界面或触发 gh 同步。重新登录失败不破坏旧的有效连接。

不能笼统承诺“gh logout 只删除本地信息”或“一定撤销自建 OAuth token”。本次查阅的最新版官方手册说明：默认撤销所选账号的 GitHub CLI OAuth token，其他类型/不识别的 token 可能只本地删除；支持 `--no-revoke`。旧版本及自建 OAuth App token 的行为必须列入支持矩阵。

验收：A 已登录时开始 B 登录并取消，A 仍可用；取消与成功回调并发、重复取消、取消后重试均不会误登出或误保存；远端撤销失败与本地断开有不同状态。

### G04：“token 只存钥匙串”与自动 gh 同步存在冲突〔需求定稿阻断〕

[原方案](GitHub-CLI登录与授权方案.md#L258) 要求 token 不写配置文件，但 [gh 官方登录手册](https://cli.github.com/manual/gh_auth_login) 明确说明：系统凭据库不存在或不可用时，会回退到明文文件。

因此，不能把 `gh auth login --with-token` 成功退出等同于安全保存；不传 `--insecure-storage` 也不能证明没有明文回退。仅在事后发现明文再删除，不能满足“从未明文落盘”的严格要求。

建议：

- 原生连接与 gh 集成分开，后者由用户主动启用。
- 原生 OAuth 的系统凭据库不可用时不落明文；保留可恢复错误，是否允许仅本次进程内使用需单独决定。
- 若无法证明指定 gh 版本的写入不会回退明文，就不自动导出该 token；可继续让 gh 独立登录，或另行设计不持久化 token 的调用模式。
- Windows、macOS、Linux 分别验证系统凭据库不可用/锁定/拒绝场景，不能只测 macOS Keychain 成功路径。
- token 只在原生进程内流转，以受控 stdin 写入子进程；不经 shell 命令拼接、命令行参数、前端 IPC、普通日志或诊断包。

### G05：过期和刷新不能遗漏〔需求定稿阻断〕

原文只有 access token 保存和登录时同步，未定义到期、刷新、撤销后的行为。当前 [GitHub 官方文档](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps#expiring-access-tokens) 已支持 OAuth App 返回过期 access token 与 refresh token；Device Flow 也适用。

官方文档还说明：刷新后旧 access token 和旧 refresh token 失效；Device Flow 生成的 token 刷新无需 client secret。因而“把 access token 复制给 gh 后只轮询状态”不足以覆盖生命周期。

需决定：支持哪些 token 类型、是否启用 expiring tokens、谁是唯一刷新执行者、并发刷新如何串行、写入失败如何恢复、gh 如何获得更新后的凭据。不能假设 gh 会替自建 OAuth App 刷新，只传 access token 也没有交付 refresh token/client 身份。

建议优先让 gh 保持独立授权；若坚持共享同一凭据，则先完成明确版本的兼容验证和凭据轮换设计。不能为图方便永久拒绝上游返回的过期 token，也不能遇到刷新失败后无限重复授权。

验收：过期前后应用内调用、并发调用、刷新中断、系统凭据库写失败、服务器撤销、gh 凭据过期均有确定状态与恢复入口；测试时不得使用真实业务 token 作为日志样例。

### G06：与现有 PAT、工作空间及多身份的关系缺失〔需求定稿阻断〕

现有 [GitHub PAT](../app/src-tauri/src/commands/repo.rs#L1154) 存于保险库，并通过现有同步流程传播；[组织查询](../app/src-tauri/src/commands/repo.rs#L1206) 和 [公钥上传](../app/src-tauri/src/commands/repo.rs#L1222) 仍读取该 PAT。原生 OAuth 存系统凭据库后，这些入口不会自动改用 OAuth。

建议需求默认值：

- OAuth 连接按设备和操作系统用户保存，以 GitHub 主机、稳定用户 ID、OAuth Client ID 标识；显示名称仅用于展示。
- 工作空间引用连接，不因切换工作空间就自动替换系统 gh 活动账号；新设备未登录时明确显示“需要连接”。
- 原有 PAT 保持可用；明确各业务选择 OAuth 或 PAT 的规则，避免失败后静默换账号重试。
- 新增 OAuth token 默认不进入云同步，不把系统凭据库条目和保险库 PAT 当成同一种数据。
- 应用内敏感操作继续遵守保险库锁定策略；独立 gh/终端凭据在保险库锁定后是否仍可用，应清楚告知用户。
- 用户登录 A、保险库 PAT 属于 B、终端 gh 属于 C 时，界面必须展示冲突和可选动作。

### G07：权限清单要按功能定义〔P1〕

`repo read:org gist` 是 gh `--with-token` 手册列出的最低 scope 集合，不能直接当作所有应用内功能的最小权限。原文“发布 Release 至少需要 repo”也过于笼统，公开仓库与私有仓库应区分。

| 业务 | 需求建议 |
| --- | --- |
| 仅识别账号/读取公开资料 | 不默认申请私有仓库读写权限 |
| 公开仓库写操作/Release | 按具体 API 评估 `public_repo`，不能直接升级为全量 `repo` |
| 私有仓库操作 | 说明 `repo` 的实际授权范围；有组织策略/SSO 时单独验证 |
| 读取私有组织成员信息 | 按需 `read:org` |
| 上传账号 SSH 公钥 | 当前业务已存在，OAuth 替代 PAT 时需评估 `write:public_key`；原方案 scope 未覆盖 |
| 写入 Gist | 仅在有对应业务时申请；如为 gh 兼容而增加，应明确原因 |
| 外部 gh 全功能兼容 | 遵守已选 gh 版本的 token/scope 约束，不能保证任意最小 scope 都可导入 |

实际授予 scope 必须验证；权限不足时说明受限功能。登录并不代表已获得某个仓库的 Release 权限。审批 OAuth App 注册的负责人、维护方式和滥用处置职责应在立项时确定；“公开 OAuth App 验证”须写明具体官方机制，不能作为未证实的通用认证步骤。

### G08：配置目录诊断不能默认递归修改整个 ~/.config〔P1〕

原文把某台 Mac 的 root 所有权问题推广为所有用户执行 `sudo chown -R ... ~/.config`。该目录包含其他应用配置，作为默认修复提示范围过大。

需求应按 [gh 官方配置优先级](https://cli.github.com/manual/gh_help_environment) 解析实际目录：`GH_CONFIG_DIR`，随后按环境选择 `$XDG_CONFIG_HOME/gh`、Windows `$AppData/GitHub CLI` 或 `$HOME/.config/gh`。

诊断应区分：目录不存在但父目录可创建、所有权错误、ACL 拒绝、只读卷、空间不足和凭据库故障。展示实际受影响路径和原因；修复提示仅针对核实后的目标及必要父目录，不自动 chmod/chown，不把要求管理员操作当所有平台通用流程。

若改用应用专属 `GH_CONFIG_DIR`，终端/Cursor 默认 gh 并不会读取该目录，必须明确配置传播方案，否则不能宣称终端已同步。

### G09：补全会话、进程与网络状态机〔P1〕

原方案列出了 pending/slow_down/expired/denied，但尚缺以下可验收约束：

- 前端只持有公开 `user_code`、验证 URL、到期时间与不透明会话 ID；真正用于兑换 token 的 `device_code` 保留在原生后端。
- 轮询由原生后端单一负责，使用服务端 `interval` 和 `expires_in`；`slow_down` 按返回值增加等待，不写死两秒或十五分钟。
- 区分设备码到期与登录后 access token 到期；处理错误 Client ID、Device Flow 未启用、限流、TLS/代理/网络失败。
- 取消、超时、应用退出和重试使旧会话失效；重复点击不同时创建多组授权，旧结果不得覆盖新会话。
- 旧 gh 路径需管理本次子进程和退出结果。目前 [remember_login_child](../app/src-tauri/src/commands/gh_cli.rs#L215) 仅记 PID 并遗忘 child；[run_login](../app/src-tauri/src/commands/gh_cli.rs#L296) 等取码结束即删除日志，未等待完整授权落盘结果。不能只增加“保留 stderr”文案而不补生命周期。
- 日志仅保留限长、脱敏、限期的诊断信息；禁用/隔离子进程 HTTP 调试输出。错误提示可操作且不暴露 token、refresh token、device_code 或代理密码。
- 前端与后端分工应表述为“token 不经过运营服务端及 WebView”；原文“token 不经过 Keymaster 后端”容易误解，本地 Rust 后端正是接收和保存 token 的位置。

验收至少覆盖：取消同时授权成功、快速重试两次、断网恢复、休眠超过设备码有效期、代理开启、子进程非零退出及应用退出。

### G10：gh/Git 集成应独立授权、限定影响范围〔P1〕

[gh auth setup-git](https://cli.github.com/manual/gh_auth_setup-git) 默认配置所有已认证主机的 credential helper。原文未限定主机，也没有定义对既有 helper、HTTPS 账号和 SSH 流程的影响。

需求建议：作为独立开关，执行前展示目标主机、账号和将修改的集成；使用明确的 hostname；保留可恢复的旧配置，断开时只撤销本应用拥有的变更。gh 同步失败不应把已经成功的应用内连接标为“登录失败”，更不应要求用户重新做整个 Device Flow。

建议状态示例：“GitHub 已连接 alice；本机 gh 尚未连接；原因：配置目录不可写；操作：修复后重试同步”。

## 3. macOS 报告的基线修正

### M01：P0-1 应拆成“新路径已修复”和“旧用户迁移待完成”

[resolve_config_base](../app/src-tauri/src/identity.rs#L82) 已在普通 macOS 环境选用 `~/Library/Application Support`，不能继续按“所有配置仍落临时目录”排重做任务。

但 [migrate_app_data](../app/src-tauri/src/identity.rs#L184) 只迁移同一新配置根下的旧产品名目录；[adopt_parent_app_config](../app/src-tauri/src/identity.rs#L208) 处理沙箱父目录，未覆盖原 macOS 临时目录到新持久目录的迁移。故报告顶部“已修复”不能代表旧版升级已验收；环境变量全缺失时也仍有 temp fallback。

要求：已有配置/工作空间/生物识别登记的恢复路径完整；新旧配置同时存在时不能静默覆盖；迁移中断可重试且保留原数据。若旧临时目录已被清理，应引导重新定位工作空间或从备份恢复，不能自动创建新保险库造成“原数据丢失”的误解。

建议列为**旧版升级交付的 P0 门槛**；正常新装的持久路径保留为已实现、待当前包回归。

### M02：旧版 Touch ID“已确认通过”结论不适用于当前实现

原报告称已避开 Data Protection Keychain entitlement 问题，但当前 [biometric/apple.rs](../app/src-tauri/src/biometric/apple.rs#L118) 在 macOS 保护条目上明确设置 `kSecUseDataProtectionKeychain`，并使用 [biometryCurrentSet 与 device-only ACL](../app/src-tauri/src/biometric/apple.rs#L180)。当前 README 也明确写有正式签名设备的系统认证仍待验收。

需求须补当前实现的签名/entitlements、钥匙串访问组和身份稳定性核验，以及启用、解锁、取消、指纹集变化、升级、密码/恢复密钥兜底的实机验收。不能复用旧实现的测试数或 Debug 包签名描述证明通过。

“不需要 Apple 开发者账号”可以限定为 GitHub Device Flow 本身；不应扩写为整套 macOS 生物识别、TCC 与正式分发均已无条件可用。

### M03：TCC 原因与修复效果需要拆开验证

用途说明缺失、工作空间位于受保护目录、构建签名变化和安装位置不同，是不同条件。补 plist 是合理需求，但不能承诺它能单独消除重复授权；也不能仅凭这些条件判定每次正常重启必然重新授权。

本次已核对 plist 缺少文件夹说明；Apple 对相关细节的当前文档正文未成功抽取，原文“缺少就可能静默拒绝/不出现设置项”等系统行为仍列为待实机与官方资料复核。

验收应分别覆盖同一已安装包重启、原地升级、开发重建、拒绝后重新授权。权限被拒绝时展示恢复入口，不自动重置 TCC，不跳转创建新保险库；`tccutil reset` 只作为明确说明影响的排障操作。

### M04：最低系统版本必须与截屏方案共同决策

当前 [tauri.conf.json](../app/src-tauri/tauri.conf.json#L55) 为 `10.15`，不是报告正文的 `10.13`；README 声明 `12+`。配置不一致仍成立。

建议先确定实际最低版本和架构矩阵，再选择截屏 API。ScreenCaptureKit 的框架及具体截图 API 有各自的可用版本要求，不能只写“升级 xcap/改 ScreenCaptureKit”就认为覆盖全部 macOS 12。

验收同时检查 README/下载说明、生成 plist、两种架构的二进制部署目标，并在最低受支持系统验证启动、扫码和降级路径。

## 4. macOS 全量条目的处置建议

下表沿用原编号以便追踪；“源码确认”不代表已复现对应 macOS 运行时现象。P0 指数据连续性或明确发布阻断，P1 指安全/主要功能问题，P2 指兼容与体验改进。

| 原编号 | 当前证据与评审意见 | 建议安排 |
| --- | --- | --- |
| P0-1 配置临时目录 | 新路径已实现；旧临时目录迁移未闭环，见 M01 | 拆项，升级连续性 P0 |
| P0-2 SSH 配置打开 | [assets.rs](../app/src-tauri/src/commands/assets.rs#L111) 仍无条件调用 notepad.exe；缺陷成立。单个编辑器入口有手动替代路径 | 调整为 P1；明确纯文本编辑、路径带空格/中文、打开失败与 Windows 回归 |
| P1-1 签名/公证 | 发布配置无 Apple 签名/公证接入；历史 Debug 签名不能代替当前发布包证据 | 正式分发门槛；与 M02 生物识别共同验收，和本地开发分开 |
| P1-2 截图保护 | [capability](../app/src-tauri/src/screen_protect/mod.rs#L32) 仍将 macOS 归为 Exclude；[自查](../app/src-tauri/src/security/mod.rs#L286) 给 Ok 且无限制说明 | P1；改能力/设置/引导/自查统一语义，不能只改一句提示；实测系统截图与现代录屏 |
| P1-3 屏幕扫码 | 同步 [Tauri 命令](../app/src-tauri/src/commands/totp.rs#L315) 调 xcap Monitor。锁定版本 0.9.8；依赖源码 monitor → capture 仍走 CGWindowListCreateImage，未见该路径权限预检 | P1；先定最低系统/API，补异步执行、权限恢复、取消、多屏及高分辨率验收 |
| P1-4 最低版本 | 当前 10.15 与 README 12+ 不一致 | P1；按 M04 统一，不能保留旧数值派发任务 |
| P1-5 文件夹用途说明 | [Info.plist](../app/src-tauri/Info.plist) 缺失；系统现象仍需实证 | 纳入 P1 权限恢复；目录使用说明中英文一致，按实际访问范围配置 |
| P1-6 Dock 恢复 | [run 事件](../app/src-tauri/src/lib.rs#L425) 无 Reopen 处理 | P1；有/无可见窗口、隐藏/最小化/锁定状态分别验收，恢复不得自动解锁 |
| P2-1 路径规则 | [workspace_path](../app/src-tauri/src/workspace_path.rs#L100) 对所有平台使用 Windows 非法字符/保留名规则 | P2；按平台与文件系统定义，允许合法绝对路径；目录分隔符不能被当作整条路径非法字符 |
| P2-2 iCloud 路径 | [SYNC_HITS](../app/src-tauri/src/workspace_path.rs#L19) 仅 icloud，不命中 com~apple~CloudDocs | 建议 P1；先覆盖真实路径和符号链接；产品需决定仅警告还是禁止，不用关键词命中证明所有同步盘均已检测 |
| P2-3 标题栏 | 全局 decorations=false，自绘按钮；具体圆角/双击现象需当前包验收 | P2；先确定平台交互标准，验收红绿灯/全屏/拖拽/缩放，勿提前绑死配置写法 |
| P2-4 托盘 | [tray.rs](../app/src-tauri/src/tray.rs#L10) 中文菜单且左键不显示菜单，无 template 设置 | P2；暗色/亮色、点击行为与语言切换一起验收 |
| P2-5 自动启动 | [autostart.rs](../app/src-tauri/src/autostart.rs#L53) 仍用 load/unload，状态以 plist 是否存在判断 | P2；状态必须反映系统实际启用；兼容最低版本和用户在系统设置中关闭 |
| P2-6 锁屏 | [workstation_locked](../app/src-tauri/src/autolock.rs#L68) 非 Windows 返回 None；休眠也由时钟跳变推断 | 建议升 P1；定义锁屏/睡眠/唤醒时点与锁定延迟，覆盖短休眠和返回前的敏感内容遮蔽 |
| P2-7 免验证 | [set_grace_days](../app/src-tauri/src/commands/vault.rs#L972) 先保存再尝试授权；[UI](../app/src/pages/Settings.shared.tsx#L1872) 没有 macOS 能力隐藏条件 | P2；前后端按真实能力限制，失败不留下“看似待生效”的配置 |
| P2-8 相机权限 | [camera_perm](../app/src-tauri/src/camera_perm.rs#L63) macOS 返回 granted=true，系统设置入口为空操作 | 与 P1 权限恢复合并；未询问/拒绝/受限/允许状态分别展示，避免虚报已授权 |
| P2-9 剪贴板约定 | [unix.rs](../app/src-tauri/src/clipboard/unix.rs) 未实现排除标记 | P2 安全增强；明确第三方协作约定，不能宣传系统强制防历史/同步；复制后清理不覆盖用户后续内容 |
| P2-10 原生菜单 | 入口未见自定义应用菜单；默认菜单实际语言/项目须当前包验证 | P2；先列 Cmd+,、更新、全屏等必须支持的动作，避免仅按英文外观判缺陷 |
| P2-11 本地打包 | createUpdaterArtifacts=true；构建缺私钥是预期配置约束 | P2 开发文档；用本地覆盖关闭 updater 产物，不向普通开发者分发生产私钥；正式更新校验保留 |
| P2-12 系统代理/根证书 | 已有应用代理配置与 Rustls；自动读取 macOS 系统代理/企业根证书不在当前实现中 | 明确企业网络是否本期范围；不能靠关闭 TLS 校验解决，原生 OAuth 必须接入现有代理策略 |
| P3-1 Face ID 描述 | macOS plist 中存在该 key | P3；与 iOS plist 分离后清理 |
| P3-2 单实例 PID | [is_running](../app/src-tauri/src/single_instance.rs#L351) 仅 kill -0，不校验 exe | P2/P3 健壮性；模拟陈旧锁/PID 复用，不能误判其他进程为本应用；保留现有受认证退出通道 |

P0-2 的确需要修复，但以加密保险库的产品目标看，旧数据迁移、失真安全承诺、锁屏不锁定应优先于默认编辑器和视觉原生化。

## 5. 建议实施批次及退出条件

| 批次 | 交付结果 | 依赖 | 退出条件 |
| --- | --- | --- | --- |
| A：冻结需求基线 | 更新后的问题状态、业务权限矩阵、凭据责任与平台支持决策 | 产品/维护者决策 | 原报告的旧版结论不再当作当前验收；下节决策有明确答案 |
| B：现有能力可靠性 | gh 状态/取消/进程/诊断修复；macOS 数据迁移、安全能力描述和权限恢复 | A 中相关范围已定 | 失败/取消不破坏已有账号或数据；当前候选包关键场景验收通过 |
| C：原生 OAuth（若立项） | Device Flow、系统凭据库、账号展示、既有业务接入、token 生命周期 | OAuth App 维护职责、scope、G04/G05/G06 方案已确定 | 无 gh 的应用内业务独立通过；gh 集成另测；安全存储与过期恢复无未决项 |
| D：macOS 发布与体验 | 最低系统一致、当前包签名/公证、生物识别、升级；其后做标题栏/菜单/托盘 | 目标硬件与系统、签名资源、B 相关修复 | 最低版本/当前版本及两架构有证据；无数据丢失、错误安全承诺和关键权限死路 |

## 6. 实施前应定稿的决策

| 决策 | 建议默认值 | 改选时的影响 |
| --- | --- | --- |
| GitHub 登录的本期目标 | 先稳定现有 gh 终端集成；原生应用连接单独立项 | 若合并实施，需一并改应用内 PAT 消费入口与账号展示 |
| 首期平台/主机 | Windows/macOS/Linux 桌面端、github.com；移动端/Enterprise 另评 | 扩大后需新增凭据库、端点与平台验收 |
| OAuth 和 gh 的凭据关系 | 各自独立授权，gh 集成可选 | 共享 token 必须先解决安全存储和刷新协作 |
| OAuth 与保险库/PAT | 设备级连接、工作空间显式引用、OAuth 默认不云同步 | 改为保险库存储需重新评审跨设备同步、锁定与冲突规则 |
| 公钥上传/Release/私有仓库范围 | 按真实功能逐项授权 | 默认全量 repo 会扩大公开用户授权范围 |
| macOS 最低版本 | 以实际 API 与依赖可支持的版本为准，统一所有声明 | 提升版本需明确老系统升级停止点；维持旧版本需提供 API 降级 |
| macOS 发布类型 | 开发预览与正式分发分开验收 | 自签名不能替代 Developer ID/公证的分发要求 |
| 企业代理与系统证书 | 本期复用应用代理，系统信任集成独立决定 | 若承诺企业网络开箱可用，需增加系统策略、证书和错误诊断测试 |

这些决策用于后续定稿，本次评审不依赖立即作答，也不据此执行账号注册、凭据导出或系统设置修改。

## 7. 最小验收集

| 用例 | 必须观察到的结果 |
| --- | --- |
| gh 未安装 | 原生连接若在范围内可独立完成；终端集成明确不可用，给安装入口 |
| gh 账号已失效 | 不误报成功；展示目标账号及重新登录入口 |
| 原有 A 登录，尝试 B 后取消 | A 保持原有可用状态；B 的迟到结果无副作用 |
| GH_TOKEN 指向不同账号 | 可说明环境来源与冲突；不静默覆盖或读取 token 展示 |
| gh 配置目录只读/不存在 | 区分可创建与不可写，提示精确路径；不默认递归 chown 其他应用配置 |
| 系统凭据库不可用 | 不降级明文；gh 导出若不能保证此点则不可自动执行 |
| slow_down/设备码过期/拒绝 | 遵守服务端间隔，终止正确，重试只使用新会话 |
| access token 刷新与同步失败 | 凭据不串账号，不用旧 token 假报成功；应用连接/gh 集成独立显示 |
| 网络超时/代理/企业证书错误 | 不当作已登出或无权限；有明确分类与恢复，TLS 校验不关闭 |
| scope 缺失/组织 SSO/无仓库写权限 | 身份连接仍准确，受限功能单独报告；不自动扩大授权或换账号 |
| gh helper 已由其他工具管理 | 影响可审阅、可恢复；不改无关主机和 SSH 配置 |
| 旧版 macOS 升级，新旧配置并存 | 原工作空间可定位、数据不覆盖；配置冲突有明确选择；中断可恢复 |
| Documents 权限拒绝后恢复 | 不误导初始化新保险库；重试成功后继续原工作空间 |
| 当前 Touch ID 实现升级 | 原签名条件、ACL、指纹变化/取消/错误均符合策略；恢复密钥路径可用 |
| 锁屏、短休眠、长休眠、唤醒 | 按定义时点锁定，返回前不短暂暴露敏感内容 |
| 系统截图与现代录屏 | 实测结果与设置、引导、安全自查一致，不承诺不可实现的阻断 |
| 屏幕/相机扫码权限拒绝、多屏、大图 | UI 可响应，可取消，有设置入口；无权限/无二维码/捕获失败可区分 |
| Dock 恢复与外部编辑器 | 窗口恢复不解锁；带中文/空格路径可按纯文本打开和保存 |
| 最低支持版本和两种 CPU 架构 | 安装/启动/关键权限/更新可验证，plist/二进制/文档版本声明一致 |
| 诊断数据检查 | 日志、配置、IPC、崩溃/支持包中无新增 OAuth token、refresh token 和 device_code |

原报告中的“所有测试通过”必须附对应提交、包版本、系统/架构、命令和日志；源码检查、模拟测试与真实系统授权要分别记录。Windows 上的本次评审不能替代 macOS 发布验收。

## 8. 本次在线核对的官方资料

- [GitHub OAuth 授权、Device Flow 与 token 刷新](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps)：设备码/用户码区分、服务端轮询间隔、错误码、过期 token 和刷新语义。
- [OAuth scopes](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/scopes-for-oauth-apps)：repo/public_repo、组织、公钥、Gist 的权限边界。
- [gh auth login](https://cli.github.com/manual/gh_auth_login)：系统凭据库失败时明文回退、stdin 导入与所需 scopes。
- [gh auth status](https://cli.github.com/manual/gh_auth_status)：活动账号与全部账号、认证错误和 JSON 退出码语义。
- [gh auth logout](https://cli.github.com/manual/gh_auth_logout)：本次最新版手册的撤销/本地移除差异；落地仍须锁定支持版本。
- [gh environment](https://cli.github.com/manual/gh_help_environment)：token 环境变量优先级与配置目录解析。
- [gh auth setup-git](https://cli.github.com/manual/gh_auth_setup-git)：默认所有已认证主机与指定 hostname 的影响范围。

以上是 2026-12-03 在线阅读结果，不表示本机已安装相同功能版本的 gh。实施时应记录目标 gh 版本并做兼容验证。
