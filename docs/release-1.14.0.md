# 1.14.0 整合与发布记录

> 2026-12-04 后续进展：dev 已配置项目 OAuth Client ID，并已有内置 ID 的本地 Windows 验收版；本页所述已发布 1.14.0 包仍未内置 ID。真实授权与用户报告的异常退出尚未验收关闭。跨会话统一测试以[集中人工验收清单](集中人工验收清单-2026-12-04.md)为准，下文保留出包时的证据范围。

状态：**v1.14.0已于2026-12-03 13:09:34 UTC公开为预览版（Pre-release）；稳定Latest仍为v1.13.1。** [下载发布包](https://github.com/ice-juice/git-keymaster-app/releases/tag/v1.14.0)。全部本地分支已包含于dev并推送，工作树和原始资料保留；macOS正式签名/公证与真机验收、原生OAuth配置及真实授权仍未完成。

日期：2026-12-03。用户明确要求“所有分支合入dev分支，然后更新推送并发布新版本”。本次授权覆盖分支整合、提交、推送和现有发布流程；此前专项文档的“不得合入/不推送”属于当时阶段记录，不再阻止本次整合。授权不等于真实平台验收已经通过。

## 整合范围

| 来源 | 原提交/记录 | 本次处理 |
| --- | --- | --- |
| dev与release基线 | `0eb3fa7`，线上版本1.13.1 | 保留2FA冲突修复与历史发布 |
| dev工作区界面优化 | [界面记录](ui-copy-refinement.md)，本次整理为`6ec4188` | 中英文帮助气泡、动作文案和窄屏布局 |
| main | `3d73458` | 由安全分支祖先包含，保留gh旧设备码修复和评审资料 |
| fix/login-macos-safety | `6031d5a` | gh可靠性、迁移恢复、macOS安全权限、14+支持线和更新协议 |
| feat/native-github-oauth | `82fd0c5` | 独立OAuth连接、组织查询、公钥确认及原生凭据库 |

两个专项在独立整合工作树合并。保留最新版gh管理器，删除旧内联登录实现；设置同时保留精简文案和必须直接展示的安全限制。OAuth IPC与迁移/锁屏命令均注册。新增系统锁屏和配置恢复路径调用统一`advance_session_epoch`，清除待确认/待保存OAuth凭据并拒绝旧结果。保险库adoption仍保留写入前后epoch/generation核对和安全门控，不回退旧解锁行为。

候选版本统一为1.14.0；macOS最低14.0、Intel与Apple Silicon。发布资产合并现在在签名前从当前构建配置注入最低系统字段，校验tag/清单/构建版本一致，并禁止降低已存在的更高系统要求。OAuth公开Client ID从GitHub Actions仓库变量`GKM_GITHUB_OAUTH_CLIENT_ID`注入；空值保持原生登录未配置，不用其他产品ID或token代替。

## 验证状态

本次整合后的验证日志保存在`docs/evidence/release-1.14.0/`。专项历史测试数不当作合并候选通过；本节随实际执行更新。

- 更新清单契约：6项通过，包含CI部分清单的系统策略、版本不一致拒绝及较高系统要求保留。
- 前端：195项单元通过，生产构建通过；lint退出0，保留201项warning。
- 真实React组件与合成IPC：gh/恢复10场景、OAuth10场景、界面文案26组、首次引导14组、引导布局7种尺寸/语言、寄存柜16组、同步冲突980/390两种宽度通过。它们不接触真实保险库、GitHub账号或系统权限。
- 界面文案脚本第一次使用旧gh DTO夹具导致设置页异常，补齐新版字段后通过；引导布局第一次读取异步切换中的空布局框，增加可见性等待后保留原布局断言并通过。历史失败日志保留，不改写为首轮通过。
- [首次远端CI](https://github.com/ice-juice/git-keymaster-app/actions/runs/47084297751)，候选`1c998c4`：Windows和Linux通过；macOS完整应用编译成功、Rust588通过/2失败/1忽略。失败为gh进程正常退出的两个用例，均返回`processWait`，正在修复。这个真实macOS编译结果补充了此前仅有类型检查的证据，但不覆盖签名包和硬件能力。
- 新增主线程与OAuth并发修复`9171e7f`的Windows/Linux CI通过；该轮macOS任务随后被新提交的同分支并发策略取消，不计为通过。
- 最终代码`676cb5a`的[三平台CI](https://github.com/ice-juice/git-keymaster-app/actions/runs/47089561446)全部通过，耗时9分55秒；覆盖Windows、Ubuntu和macOS完整Rust测试。macOS退出清理只在已确认leader退出、组成员完整枚举成功且无其他成员时接受其特殊EPERM；并保留后台后代清理、枚举失败及错误码诊断回归。
- 修改后的实际gh模块在WSL运行21项通过，Apple arm64/x86_64类型检查通过；不等同真实官方gh授权。最终变更源码摘要见[evidence/release-1.14.0/source-sha256.json](evidence/release-1.14.0/source-sha256.json)。
- 本机Windows完整Rust命令在编译期间耗时异常，确认同提交Windows CI成功后主动停止；本机这次命令不记作通过。已完成前端验证见[validation.json](evidence/release-1.14.0/validation.json)。最终文档和证据提交不改变已经通过CI的应用、依赖、脚本与工作流代码。

## 发布边界

线上公开Latest已核对为`v1.13.1`，指向`0eb3fa7`。1.14.0可先通过现有`release`分支和新标签生成草稿候选包；工作流原有`releaseDraft: true`保持不变。`pin-legacy`只在当前候选tag中生成同内容语言别名，不改写1.13.1的资产。

正式公开与稳定更新仍需补齐[安全验收记录](验收记录-登录可靠性与macOS数据安全.md)及[OAuth实施记录](native-github-oauth-implementation.md)明确列出的真实环境证据：当前macOS两架构完整包、Touch ID/Keychain ACL、签名升级、TCC、锁屏和短休眠首帧、官方gh真实授权；原生OAuth启用还需专用Client ID和真实账号测试。

macOS14以下系统不能安装此候选。旧客户端可能不认识最低系统字段，不能把1.14.0直接设为原仓库稳定Latest来代替[独立支持线过渡](macOS支持线与升级通道过渡.md)。在通道过渡和真实平台验收未成立时，保持1.13.1稳定Latest；1.14.0仅进入草稿或明确标注的预览发布，不将出包成功描述为满足正式发布条件。

2026-12-03读取GitHub Actions配置元数据确认：仓库有Android与updater签名Secrets，未配置Apple签名/公证Secrets；仓库Variables为空，尚无`GKM_GITHUB_OAUTH_CLIENT_ID`。本轮未读取任何Secret值。现有发布流程无法据此产生满足已定Apple签名身份条件的候选；不得把updater签名当作Developer ID或公证。

没有删除其他工作树、改写旧tag、导出凭据或清理用户数据。回滚候选可以停止发布并保留原稳定通道；已有新数据需先加密备份并评估兼容，不通过覆盖旧保险库回退。

## 实际安装包与发布整理

[首次出包工作流](https://github.com/ice-juice/git-keymaster-app/actions/runs/47091636424)于本次执行完成，耗时31分24秒。它基于`676cb5a3d765da8f29cc005e7faa41e1c1379cdf`，也是既有`v1.14.0`标签指向的应用源；`7442903`只追加了文档证据。标签先于文档提交建立，后续不移动或重打标签。

首次出包包含macOS Universal、Linux、Android及Windows NSIS，iOS未签名IPA仅保存为Actions artifact。Windows任务虽然整体显示Success，但`tauri-action`容忍失败，MSI的WiX链接实际失败；因此不能把这一轮记为Windows完整包装通过。新增门禁要求Windows同时存在NSIS与MSI，缺任一格式均失败；已验证缺MSI、缺NSIS、空目录及以`.msi.sig`冒充MSI均被拒绝。

已用应用真实更新验证器和内置公钥验证首次Windows NSIS、macOS更新包及更新清单的minisign签名。macOS包静态检查确认plist最低14.0、Intel/Apple Silicon两个Mach-O切片均以14.0.0为最低目标，证据见[mac-static-verification.json](evidence/release-1.14.0/mac-static-verification.json)。这些检查不等同应用启动、安装、Developer ID、公证或硬件能力验收。

Windows MSI修复将英文界面保留为1033，同时把数据库与摘要代码页设置为936，以容纳中文产品名。最小夹具及实际MSI包装已证明代码页修复有效；但首次尝试从NSIS静态提取的exe带NSS类型标记，不能作为MSI正式产物。该本地MSI不上传、不发布，详见[WiX修复证据](evidence/wix-codepage-repair.md)。改为固定原应用源加明确打包配置overlay，在Windows CI重新构建两种安装器、验证签名和各自类型标记，再覆盖本候选草稿的Windows资产；不会修改其他版本资产。

发布整理仅删除9个与规范名称资产SHA-256完全相同的重复项，并把本次RPM规范化为`Git.Keymaster_1.14.0-1.x86_64.rpm`及对应签名；内容不变。下载指南和重命名脚本同步修正。网页说明与三份清单`notes`保持一致；仅更改说明不会改变签名载荷，已比较规范化载荷逐字节一致并重新验签，未导出私钥或伪造签名。

Windows修复[CI运行](https://github.com/ice-juice/git-keymaster-app/actions/runs/47106561298)已成功，来源为应用`676cb5a`和打包overlay `b672f7cdab6b3f55f36956d4c1affe0b055f1d6d`。构建/签名、真实公钥验签、MSI元数据、NSS/MSI类型标记及仅类型标记不同的payload一致性检查全部通过；12:41:40 UTC完成草稿上传，来源JSON随包保留。没有执行安装或真实用户保险库操作。

打包修复推送后的[dev三平台CI](https://github.com/ice-juice/git-keymaster-app/actions/runs/47106561138)与[release同提交CI](https://github.com/ice-juice/git-keymaster-app/actions/runs/47106561113)均成功。原应用代码、依赖和版本文件仍与`676cb5a`相同，新增打包校验和修复后的构建结果分别记录。

本次采用预览发布路径，保留稳定Latest为1.13.1；预览版本用于后续验收，不代表已满足本文件前述正式发布门槛。限定本版本的[收尾CI](https://github.com/ice-juice/git-keymaster-app/actions/runs/47112248141)已成功，提交为`8af71175ef8e1e2c08fdad27c8265f393206c481`。它核对Windows来源、五个安装/更新包真实签名，重建清单并验证六个平台槽位、macOS14下限、规范下载URL、引用签名与三份别名字节一致，然后发布为pre-release，并通过认证及匿名API回读确认`draft=false`、`prerelease=true`、Latest仍为1.13.1。首次收尾因按tag接口无法定位草稿而在只读前置检查停止；改为gh定位后按Release ID读取，保留全部安全条件，未重试结果不明的发布。

公开附件共20项，含8种安装/更新包：Windows NSIS/MSI、macOS Universal DMG/app.tar.gz、Linux AppImage/deb/rpm及Android ARM64 APK，以及签名、三份清单和两份来源/验收JSON。iOS未签名IPA仍只留Actions artifact。最终来源及哈希见[Windows打包来源](evidence/release-1.14.0/windows-v1.14.0-packaging-provenance.json)与[发布验收记录](evidence/release-1.14.0/finalize-v1.14.0-preview-verification.json)。

发布后又通过无认证公开地址下载清单与Windows NSIS，核对GitHub记录中的SHA-256、三份清单逐字节一致、notes与仓库源一致，并用应用真实公钥验证清单和NSIS签名。最终清单SHA-256为`26e0f7096ca55ee256c7cad9ee047009a46fce5b6936dfbed3e8212d0f5256fc`，NSIS为`b986a4ba1d5f9956a6881207e3b6eabb3c6a0a1c049f20996905b4291a8099e9`。公开发布页显示Pre-release，公开`/releases/latest`仍重定向到v1.13.1；这些交付检查不替代安装及真实账号/硬件验收。
