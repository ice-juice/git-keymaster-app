# 登录可靠性与 macOS 数据安全：实施与验证记录

> 后续整合验证：1.14.0已合并原生OAuth和界面优化，修复了真实macOS CI发现的gh退出清理差异；Windows/Linux/macOS完整CI通过，Windows打包修复及更新签名验收通过，已公开为预览版，稳定Latest仍为1.13.1。下文未提交/未发布、工具链与目标阻塞是专项当时的证据边界，最新进展见[1.14.0发布记录](release-1.14.0.md)。真实授权、硬件权限和正式Apple签名包验收仍不能由CI代替。

- 日期：2026-12-03；实施基线：`3d73458818dcf46331a6937daf9233d4073774a0`，分支 `fix/login-macos-safety`，候选源码版本仍为 `1.13.1`，未制作或发布新版本。
- 用户已授权按[定稿方案](修复方案-登录可靠性与macOS数据安全.md)分 subagent 实施并测试。三个分工分别负责 gh、迁移恢复、macOS 安全权限；主会话负责共用接口、更新兼容、跨模块审查和最终验证。
- 在独立工作树完成，本机原共享目录中的 `dev` 分支和其他会话未提交改动保留。未合并、提交、推送、修改生产更新源、证书或系统权限。
- 本文区分“实现与本机测试已完成”和“正式平台验收仍未完成”。旧报告的353项测试不计入本轮。最新代码文件摘要记录在 `evidence/login-macos-safety/source-sha256.json`，第一轮末次摘要保留为 `source-sha256-round1.json`；早期完整套件与后续定向复测分别列示，不能把早期日志当作最新代码全部重跑的证据。

## 1. 交付结果

| 范围 | 当前实现 | 主要证据 |
| --- | --- | --- |
| gh 可信状态 | 精确适配2.105.0/2.106.0；主机、活动/环境账号、凭据来源、错误/网络未知态；`--no-refresh`避免例行查询修改凭据；保存账号名和实际身份核验分开 | `gh/{model,mod}.rs`、[兼容说明](gh-cli-compatibility.md)、Windows gh测试和Linux model测试 |
| gh 会话与进程 | attempt/generation/序号隔离；取消不logout；自有Child/JobObject/Unix进程组回收；完整退出后验证；清理未完成不放行重试；受控输出、限长和诊断白名单 | Windows真实合成子进程及manager测试、Linux真实合成进程测试、界面取消场景 |
| gh 安全边界 | 登录前风险确认、严格不明文时禁用托管登录、禁止自动token导出和helper设置；只读查询与登录后可能刷新凭据的身份API区别明确 | 风险拒绝测试、终端说明、兼容文档；真实凭据库故障仍需测试账号验证 |
| 配置迁移与冲突 | 新/旧持久/临时候选盘点；缺失/损坏/访问受阻分别处理；字段选择、两库引用、摘要和journal、可中断/重试/回滚、原件与受保护备份保留 | `config_migration`测试、两宽度真实React冲突选择 |
| 数据恢复 | 原库密码/恢复密钥重定位；临时工作空间完整复制；真正 `.gambackup` 预验→新库恢复→新恢复密钥确认；独立弹窗响应手动/空闲/系统/托盘锁定及工作空间切换，清秘密并拒绝迟到结果；源数据不被覆盖 | 加密备份恢复测试、复制/并发目标/回滚测试、recoverySession单元测试及恢复弹窗场景 |
| 路径与云盘 | CloudDocs真实路径/规范化及平台路径规则；风险确认绑定路径；临时/不可写禁止新建；普通文件、悬空链接、只读挂载分别拒绝；只读盘点不写文件，明确新建时用私有独占探针确认可写 | Windows路径测试、Linux真实文件系统20项；真实iCloud占位/冲突仍需Mac验证 |
| macOS 安全真实性 | BestEffort及限制贯穿后端、设置、引导、自查；原生分享偏好是否应用独立展示；锁屏/休眠先遮罩、epoch撤销、同代次确认及真实锁态/系统恢复复核 | Windows状态机测试、前端gate测试、Apple适配器类型检查；系统捕获和唤醒时序未实测 |
| Touch ID | 唯一新key reference、真实ACL回读后提交、取消/失败保留旧绑定、跨工作空间不删原登记、受保护存储/签名元数据/错误诊断 | 临时文件登记测试、Apple两架构类型检查；当前签名包ACL未实测 |
| 权限与扫码 | macOS AVCaptureDevice真实授权；系统设置入口；相机权限请求ID及取消所有权；队列执行前重查取消/门控；SCScreenshotManager 14+异步逐屏捕获、限额、取消和不可取消回调单次占用；图片限制与替代导入 | 权限/扫码状态测试、拒绝及托盘锁定取消界面场景、Apple类型检查；真实TCC/SCK未实测 |
| 系统支持与更新 | macOS14.0，两架构；用途说明及生成器保持一致；已签名最低OS字段、检查/安装双校验；旧通道不得直接投放14+包 | 清单签名/字段篡改测试、4项脚本契约、发布源检查；[通道过渡](macOS支持线与升级通道过渡.md)仍需正式部署验证 |

本轮额外修复了测试实际发现的Windows长路径权限问题：对已创建文件使用扩展绝对路径调用 `SetFileSecurityW`，保持仅当前用户的受保护DACL；没有缩短测试覆盖范围或绕过权限设置。

第二轮审查进一步修复了独立React root不随主路由卸载而保留恢复秘密的问题；补全手动锁定、空闲事件、工作空间替换和托盘锁定的失效通知。恢复自己的原生暂停与外部锁定分别处理，显式锁定立即撤销等待结果。

Linux真实路径测试发现并修复了三类误判：把普通文件当目录、把悬空链接当不存在的目标、只检查权限位而漏掉只读挂载。CloudDocs形状路径、符号链接改指、无权限子进程及真正只读挂载均有隔离测试；这些不等同真实iCloud同步测试。

窗口显示入口增加原生保护检查，Ready/focus/Dock恢复复核门控，保护层建立失败保持隐藏。最后核对Tauri 2.11.5源码发现配置窗口先于setup创建，窗口事件现在先用`try_state`检查状态是否已注册，避免早期focus路径访问尚未存在的AppState。系统锁屏到首帧遮蔽的真实时序仍需macOS验收。

## 2. 已执行验证

执行环境：Windows x86_64，Node.js 26.8.1，Rust/Cargo 1.99.1。以下命令均相对 `<项目根目录>`；应用命令在 `app` 目录执行。

| 检查 | 结果 | 证据与边界 |
| --- | --- | --- |
| Rust完整lib套件：`cargo test --manifest-path app/src-tauri/Cargo.toml --lib -- --test-threads=1` | **560通过，0失败，1忽略** | [完整日志](evidence/login-macos-safety/rust-final.log)；忽略项需要隔离的本地Git OpenSSH agent，未启动真实用户agent |
| 第一轮末次安全相关Rust子集 | **124通过，0失败** | [定向日志](evidence/login-macos-safety/safety-final.log)；在完整套件之后补验gh、17项迁移、过期adoption、身份目录、权限/捕获/生物识别、更新、Windows ACL及路径。当时发现562个测试，438项未重跑 |
| 第二轮权限/锁屏/扫码/窗口/路径子集 | **29通过，0失败** | [日志](evidence/login-macos-safety/rust-round2.log)；当前编译发现565个测试，536项未在该命令中执行 |
| 第二轮迁移和路径子集 | **29通过，0失败** | [日志](evidence/login-macos-safety/migration-path-round2.log)；17项迁移和12项路径，与上一行覆盖重叠，不相加为58个独立用例；不能称“565项全部通过” |
| 窗口启动保护最后复测 | **11通过，0失败** | [日志](evidence/login-macos-safety/window-startup-final.log)；最终lib.rs通过Windows编译，复测autolock和commands::window；不代表真实macOS早期focus事件/首帧时序已测试 |
| Windows短/长路径ACL | **2通过** | [权限日志](evidence/login-macos-safety/windows-acl.log)；真实临时文件，检查仅单一allow ACE及protected DACL |
| 前端单元：`npm run test:unit` | **192通过** | [第二轮日志](evidence/login-macos-safety/frontend-unit-round2.log)，包含新增8项恢复会话测试；第一轮184项日志保留 |
| 前端构建：`npm run build` | **通过** | [第二轮日志](evidence/login-macos-safety/frontend-build-round2.log)；保留大chunk、静态与动态导入重叠及插件耗时提示 |
| 前端lint：`npm run lint` | **退出0，201项warning** | [第二轮日志](evidence/login-macos-safety/frontend-lint-round2.log)；不是零告警，也不将最新201项全部归为历史问题；第一轮199项日志保留 |
| 清单兼容：`node --test scripts/test-update-compatibility.mjs` | **4通过** | [日志](evidence/login-macos-safety/update-contracts.log)，覆盖签名绑定、旧协议拒绝、非法版本、合并后字段保留 |
| 发布脚本自测/源检查 | **通过** | `sign-update-manifest --test`、`rename-release-assets --test`、`sync-release-assets --test`、`check-release-invariants`与`--test`；均本地检查，无发布动作 |
| 真实React + 内存IPC界面测试 | **10场景通过** | [场景结果](evidence/login-macos-safety/ui-results.json)、[第二轮日志](evidence/login-macos-safety/ui-round2.log)；980/390宽度的gh风险/取消和迁移字段选择；关闭/系统锁定、手动锁定、空闲锁定、工作空间替换的恢复秘密清理与迟到隔离；相机拒绝、托盘锁定取消待处理权限 |
| Linux gh独立实际运行 | **17通过** | [日志](evidence/login-macos-safety/gh-linux-tests.log)；WSL Alpine x86_64，真实model/process源文件，10纯函数+2文件预检+5真实合成进程测试；不含Tauri/manager集成、不是真实授权 |
| Linux工作空间路径实际运行 | **20通过** | [日志](evidence/login-macos-safety/workspace-path-linux-tests.log)；直接引用实际workspace_path模块，含真实权限拒绝、悬空链接、符号链接改指及只读挂载，不是完整Tauri或iCloud |
| 工作空间路径Apple两架构类型检查 | **均通过** | [arm64](evidence/login-macos-safety/workspace-path-aarch64-apple-darwin.log)、[x86_64](evidence/login-macos-safety/workspace-path-x86_64-apple-darwin.log)；无macOS实际运行 |
| gh Apple两架构类型检查 | **均通过** | [arm64](evidence/login-macos-safety/gh-apple-arm64.log)、[x86_64](evidence/login-macos-safety/gh-apple-x64.log)；真实源码、libc ABI编译断言，无运行 |
| Apple安全适配器两架构类型检查 | **均通过** | [详细记录](evidence/macos-security-implementation.md)；`scripts/apple-native-check`直接引用实际5个Apple适配器，Tauri/应用胶水为桩，不是完整应用构建 |
| 完整macOS应用交叉检查 | **未完成** | Windows缺少Apple Objective-C `cc`工具链，停在依赖构建；不能记作应用通过 |
| 官方gh便携包契约运行 | **未执行** | ZIP哈希与官方一致；执行version/help/空隔离配置status的动作被自动审批以 `blocked by policy` 拒绝，无进一步原因，未绕过 |

失败处理记录：第二轮完整套件曾出现1项备份恢复失败，根因是Windows超长暂存路径设置ACL失败；已修复并通过定向、完整及最终安全子集复测。保留[历史失败日志](evidence/login-macos-safety/rust-tests.log)，不将旧失败隐藏或计为当前失败。

界面测试夹具曾因Vite热更新重复加载而重复挂载root，改为显式调用`mountSafetyHarness()`后通过；[历史夹具页面](evidence/login-macos-safety/ui-fixture-failure.html)仅含合成数据，不是产品运行截图。最新10场景均无页面异常。以上不同轮次/范围的通过数不能简单合计为完整验收数。

第二轮定向复验命令（在`<项目根目录>`执行，前端命令仍在`app`）：

```text
cargo test --manifest-path app/src-tauri/Cargo.toml --lib -- camera_perm:: autolock:: qrscan:: commands::window:: workspace_path:: --test-threads=1
cargo test --manifest-path app/src-tauri/Cargo.toml --lib -- config_migration:: workspace_path:: --test-threads=1
cargo test --manifest-path app/src-tauri/Cargo.toml --lib -- autolock:: commands::window:: --test-threads=1
node scripts/test-login-macos-safety-ui.cjs
```

界面脚本使用独立浏览器配置和合成IPC，需先在`app`启动`npm run dev -- --host 127.0.0.1 --port 15288 --strictPort`；可用`GKM_SAFETY_URL`指定隔离服务器、`PLAYWRIGHT_MODULE`指定现有Playwright安装、`CHROME_PATH`指定浏览器。不连接已登录用户浏览器。独立模块复验环境见[gh测试说明](../scripts/gh-native-check/README.md)、[路径测试说明](../scripts/workspace-path-native-check/README.md)与[Apple适配器记录](evidence/macos-security-implementation.md)。

## 3. 定稿验收矩阵对照

| 方案用例 | 当前证据 | 尚未成立的验收 |
| --- | --- | --- |
| G1/G2/G6：失效、JSON exit0、环境覆盖、网络/权限错误 | model纯函数、Windows/Linux测试及UI状态 | 三平台真实账号/过期凭据/SSO/代理故障 |
| G3–G5：A→B取消、落盘竞态、快速重试/迟到结果 | manager状态、进程回收与UI fixture | 真实浏览器授权落盘窗口 |
| G7/G8/G10：目录/凭据库/输出/风险确认 | 文件夹具、合成进程、超量输出、风险UI和错误分类 | 三平台真实凭据库锁定/拒绝/明文回退 |
| G9：退出和远端撤销 | 官方固定tag源码记录；取消未调用logout | 本期未新增远端撤销按钮；若未来提供，需专用测试账号验收，不以取消代替 |
| D1–D6：迁移/丢失/冲突/中断/路径 | 17项Windows迁移测试、Linux20项路径测试、加密备份恢复及真实React冲突选择 | macOS真实旧用户目录、TCC、macOS原子发布/权限、真实iCloud；Linux路径测试不覆盖macOS迁移全过程 |
| M1/M2：Touch ID及签名升级 | 实现、文件登记测试、两架构绑定类型检查 | 当前Developer ID签名包、钥匙串ACL、指纹变化、升级与恢复实机 |
| M3：锁屏/短睡/忙任务/首帧 | 状态机、gate、迟到初始化拒绝、恢复秘密隔离、手动/空闲/托盘/切库UI、窗口显示门控、Apple类型检查 | macOS事件时限、5秒短睡/长睡、窗口首帧真实录屏与同步并发 |
| M4：截图/录屏承诺 | BestEffort贯穿UI/后端，自查限制和原生应用状态分开 | Cmd+Shift+3/4/5、15.4+与现代ScreenCaptureKit工具实测 |
| M5/M6/M7：相机/录屏拒绝与恢复、扫码和TCC来源 | 权限状态与扫码测试、相机拒绝UI、待处理权限精确取消与迟到结果隔离、替代导入、Apple类型检查 | 当前安装身份/位置、真实拒绝后恢复、多屏及录像结果；已显示的系统授权框不能由应用关闭 |
| P1：最低系统及两CPU | 配置14.0、两目标类型检查、发布源规则 | macOS14 x86_64/arm64完整包安装、启动、权限、更新；Universal产物核验 |
| P2：旧系统更新连续性 | 已签名系统字段、双门控、篡改拒绝、通道过渡设计 | 独立发布通道地址/配置与旧客户端实际升级；未修改生产源/发布CI |

## 4. 后续平台验收与发布门槛

本轮没有可用的macOS完整开发/签名运行环境，不能完成TCC、Touch ID、截图能力和唤醒时序真机验收。两种架构的类型检查只证明绑定类型可编译，不证明运行成功。正式发布还需要Developer ID、Hardened Runtime、公证、staple/Gatekeeper、两架构最低系统及同身份升级证据。

gh受支持输出协议的实现候选为2.105.0和2.106.0；官方二进制执行检查被拒绝，真实登录/取消/凭据库测试也未执行，不能将源码适配或合成进程测试记为官方CLI端到端通过。

更新通道选择独立新支持线，保留旧通道；v2清单也会被旧Windows/Linux v1强制验签客户端拒绝，需手动安装或桥接后进入新通道。通道部署、证书、账号和正式发布仍为独立操作，本轮无此动作。

复验时先比对代码摘要、候选配置、系统/架构和gh版本，再复用本轮证据；有代码变化只针对受影响范围复测。不要把本轮Windows/fixture证据提升为整个macOS发行包已通过。

## 5. 完成性核对与阻塞恢复条件

2026-12-03续行核对：目标仍是“按定稿方案分别subagent实施代码修改，完成后运行相关测试并汇报结果”。三个实施分工均已结束，父会话已执行其要求的Windows复测；96个源码文件摘要与上轮最终快照一致，`git diff --check`通过，无待收取的测试进程结果。本轮只修正文档阶段措辞，未重新运行无变更范围的测试。

按方案第7节的退出条件核对，批次0的决策与方案交付完成；批次1已有固定版本源码适配、状态/取消fixtures及界面证据，但官方CLI运行资格仍未证实；批次2、3、4的实现及可用环境验证已经交付，其macOS升级、三平台真实gh及当前签名身份验收尚未完成。批次5的本地兼容性代码/协议测试与过渡文档已交付，候选包和发布条件尚不成立。缺失证据不能通过重复Windows测试或增加模拟桩补足，因此整体目标不记为完成。

| 持续阻塞 | 对应要求与当前边界 | 恢复工作所需条件 | 下一步可交付证据 |
| --- | --- | --- | --- |
| macOS完整应用与真实系统行为 | D1–D6、M3–M7、P1；当前执行宿主为Windows x64，Apple检查只覆盖独立模块类型 | 可用的macOS14 Intel与Apple Silicon测试环境、Touch ID硬件及当前候选源码；现代系统另按矩阵覆盖 | 完整应用构建/安装、旧目录迁移与恢复、真实TCC拒绝/恢复、截图/录屏结果、多屏取消、锁屏/短休眠首帧记录和两架构原生运行结果 |
| 当前签名身份与升级 | M1/M2、M3–M7的S层及批次5；没有当前Developer ID签名/公证候选包证据 | 由已授权的签名流程提供当前候选包及可比较的旧版包；不在此工作中自动购买账号、操作证书或发布CI | 包哈希、身份/entitlement/ACL、公证与Gatekeeper结果，同身份升级、指纹集变化、取消、密码及恢复密钥恢复实测 |
| 官方gh契约与真实授权 | G1–G8/G10的真实平台层及批次3；版本候选为2.105.0/2.106.0，现有测试是合成进程/输出 | 获准执行对应官方gh的隔离环境和专用测试账号，覆盖Windows/macOS/Linux及凭据库故障；不提供或导出用户真实token | 官方版本/schema、A→B取消、落盘竞态、过期凭据、环境账号覆盖、网络失败、凭据库回退及最终退出记录；G9保持版本行为核对，远端撤销只在单独授权测试中执行 |

上述同类外部阻塞已连续三个目标轮次存在；前两轮仍完成了进程、路径、恢复会话和窗口边界修复及复测，本轮完成最终证据核对后，没有能在当前环境补足这些验收的动作。目标应保持“阻塞”而非“完成”，待对应环境或可核验结果到位后继续原目标，不缩减验收范围。

独立更新通道的地址、部署和真实旧客户端过渡仍是P2/正式发布前置条件，不因本次实施自动获得生产操作授权。恢复时先对照候选源码摘要，再执行缺失矩阵；签名包与旧通道过渡未验收前不发布14+新包到原旧通道。

自动审批曾拒绝运行官方gh便携包的version/help/隔离空配置status检查，返回`blocked by policy`且没有进一步原因；未换执行路径重试或绕过。这一限制必须由正常授权/环境变化解决，源码阅读和ZIP哈希不能替代其运行证据。
