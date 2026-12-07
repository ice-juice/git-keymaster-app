# 1.14.1 发布与更新验收

状态：v1.14.1 已重新公开为稳定 Latest，替换原先的 v1.13.1。[下载发布包](https://github.com/ice-juice/git-keymaster-app/releases/tag/v1.14.1)。Windows 1.14.0 → 1.14.1 的真实应用内升级已在 GitHub 托管临时 Windows 环境通过。

2026-12-07 发现 GitHub Release 对象已不在，标签 `v1.14.1` 仍指向 `4ba6e34`。已用该次构建产物中哈希一致的安装包重新挂回 Release，桌面签名沿用原文件，安卓包和更新清单用同一把应用公钥对应的私钥重签，并标为稳定版。公开后的 Windows NSIS 与 `.sig` 哈希和 12 月 5 日验收记录一致；三份更新清单字节相同，版本为 1.14.1，macOS 下限为 14.0。稳定通道地址 `/releases/latest/download/latest.json` 已指向这一版。

发布以已推送的 dev `31e6d26` 为基础，包含分组同步修复、平台账号设置与 Cloudflare 接入引导。版本文件统一为 1.14.1；固定发布标签指向 `4ba6e34faa9a62d5c74a24935d2e69a8770fbfee`。后续提交只完善测试与验收记录，不重打标签或替换已发布安装包。原工作目录的未提交生成文件和测试资料不纳入发布。

已按现有 `dev → release → v1.14.1` 流程完成跨平台 Rust 测试、Windows/macOS/Linux/Android 打包、签名及统一更新清单生成；iOS 未签名产物仅供测试。安装包完成后先验签、核对资产与更新清单，再公开为预览版。沿用 1.14 支持线约定，稳定 Latest 保持 1.13.1。

本次更新验收使用独立测试环境与指定预览清单：

`https://github.com/ice-juice/git-keymaster-app/releases/download/v1.14.1/latest.json`

新清单包含 macOS 14 下限并采用 v2 签名。旧版 v1 清单客户端不能直接使用该清单；不关闭验签或降低防回滚版本。PC 与移动端需要同时升级才能可靠传播分组删除。既有历史删除没有墓碑，已经恢复的旧分组需升级后重新删除。

## 验证记录

- 分组修复已通过 119 项相关 Rust 回归，其中 15 项分组专项覆盖双端加密同步、失败重试与并发修改保护。
- 包含修复的 1.14.0 本地测试构建已完成前端/原生编译并启动；此结果不等同于 1.14.1 发布包或真实手机验收。
- 当前版本品牌/打包不变量、6 项更新兼容契约、发布资产脚本自检、预览清单拒绝异常版本/地址/签名的校验通过；200 项前端单元测试通过。
- [发布流水线](https://github.com/ice-juice/git-keymaster-app/actions/runs/47561018848)全部成功，耗时 30 分 19 秒。Linux、macOS 完整 Rust 前置测试通过；Windows NSIS/MSI、macOS Universal DMG/app.tar.gz、Linux AppImage/deb/rpm、Android ARM64 APK 构建成功。iOS 未签名 IPA 仅作为 Actions 测试产物保留。
- `7650371` 的 [dev 三平台 CI](https://github.com/ice-juice/git-keymaster-app/actions/runs/47561525904)和 [release 三平台 CI](https://github.com/ice-juice/git-keymaster-app/actions/runs/47561525957)全部通过。
- 最终升级验收代码 `131243e` 的 [dev 三平台 CI](https://github.com/ice-juice/git-keymaster-app/actions/runs/47567206610)通过；后续证据归档和移除未使用测试脚本不改变已发布的应用代码、安装包或签名。
- 公开前，沿用应用真实公钥校验 5 种安装/更新载荷及 v2 清单签名；核对 8 种安装/更新包、6 个平台槽位、macOS 14 下限、版本、说明、下载 URL 和三份清单别名字节一致。[发布资产验证记录](evidence/release-1.14.1/release-verification.json)在公开前上传，因此其 `publication` 保留 `validated-draft`；实际公开状态由成功的发布步骤和发布页回读确认。CI 的隐藏目录证据上传曾提示无文件，后续已补 `include-hidden-files`，不将缺失的 artifact 当作已上传。
- 公开后通过无认证下载地址重新下载清单、语言别名、Windows NSIS 与签名，核对 SHA-256 与资产记录一致，再用应用实际验签器通过；确认 `/releases/latest` 仍指向 v1.13.1。[公开下载验证](evidence/release-1.14.1/public-verification.json)。
- [Windows 更新专项](https://github.com/ice-juice/git-keymaster-app/actions/runs/47567206599)成功，测试提交 `131243e`。在托管临时 runner 安装真实签名版 1.14.0，通过 Windows UI Automation 解锁合成保险库，依次操作设置、检查更新、查看更新及自动更新，调用应用真实更新逻辑。观察到 1.14.1 更新对话框，完成下载、验签、覆盖安装和自动重启；核对新 exe 文件版本为 1.14.1、窗口响应正常，并用真实加密存储代码重新解密核对原账号、密码、分组均保留。[详细结果](evidence/release-1.14.1/windows-update-verification.json)。未修改维护者本机的安装或用户数据。
- 保留失败历史：此前 4 轮远程调试式验收均未连接到 WebView2 调试端口，诊断确认旧应用窗口响应正常、WebView2 运行但未启用所请求的调试参数；没有进入应用更新。第 5 轮改为 Windows UI Automation，已发现新版，但因测试环境缺少 Pillow 在截图时停止，未执行安装。补齐依赖并完善重启窗口检查后，第 6 轮完成上述全链路。最终保留原生界面验收脚本，移除未使用的远程调试脚本；不修改签名包来开放调试或绕过更新校验。

macOS Developer ID、公证、Touch ID/TCC 等真实平台验收及 Cloudflare R2 开通后的真实资源流程仍以对应专项记录为准；本次发布流程不替代这些验收。
