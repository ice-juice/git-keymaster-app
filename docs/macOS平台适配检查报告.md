# macOS 平台功能与适配检查报告

> 当前修复进度：后续实现遵循[定稿方案](修复方案-登录可靠性与macOS数据安全.md)，源码支持线为 macOS 14+。本文的旧包元数据、353项测试及旧Touch ID结论保留为历史证据，不代表当前候选通过；当前能力和未验证项见[验收记录](验收记录-登录可靠性与macOS数据安全.md)。新持久目录与旧用户迁移分别验收，Data Protection Keychain/ACL以当前签名包为准。

- 检查日期：2026-12-03
- 检查环境：macOS 26.7 (arm64)、Node.js 26.8.1、npm 11.19.0、Rust 1.100.1
- 检查范围：Tauri 配置、macOS 条件编译代码、bundle 元数据、签名、发布流程、窗口/托盘/权限/路径等平台行为
- 检查方式：代码审查 + 本地构建 + `cargo test` + 检查生成的 `.app`、`Info.plist` 与 `codesign`
- 说明：本次只做检查，未修改业务代码；问题状态均为“未修复”

> **合并后复核说明（2026-12-03）**：本报告最初基于合并 release 前的 `main`（v1.9.1）。现已合入 `origin/release`（v1.13.1）。复核结果：P0-1 已在 v1.13.1 修复（配置根目录改为 `~/Library/Application Support`，见 `resolve_config_base`）；P0-2、P1-2、P1-3、P1-5、P1-6 仍然存在；P1-4 的最低系统版本已从 10.13 调整为 10.15，仍低于 README 声明的 macOS 12+。下文行号与配置值以 v1.9.1 为准，引用前请按 v1.13.1 代码复核。

---

---

## 1. 结论摘要

macOS 桌面端具备可编译、可运行的基础：前端构建通过，Rust 353 个测试全部通过，Debug `.app` 能成功产出。macOS 专属实现（Touch ID、Keychain、ssh-agent、LaunchAgent、托盘、`open` 命令等）也都有对应代码。

但当前版本仍有 **2 个阻断级问题**、**6 个高优先级问题**，不建议直接作为 macOS 正式版发布：

1. 本机配置根目录在 macOS 上落到系统临时目录，配置、指纹登记和设置可能在系统清理临时目录后丢失。
2. “用记事本打开 SSH 配置”写死了 Windows 路径，macOS 上点击必然失败。
3. 发布链路没有 Apple Developer ID 签名与公证，ad-hoc 签名会导致 Gatekeeper 拦截，并可能让 TCC 授权与钥匙串访问在每次升级后重新弹窗。
4. “禁止系统截图”的安全承诺在 macOS 15+ 上不可靠。
5. 屏幕扫码依赖已废弃的 `CGWindowListCreateImage`，且没有屏幕录制权限预检与引导。
6. `LSMinimumSystemVersion` 是 10.13，与 README 声明的 macOS 12+ 不一致。
7. 缺少 Documents / Desktop / Downloads 等文件夹的 TCC 用途说明。
8. 隐藏到托盘后点击 Dock 图标无法恢复窗口（未处理 `Reopen`）。

---

## 2. 验证记录

### 2.1 构建与测试

| 命令 | 结果 | 说明 |
|---|---|---|
| `cd app && npm run build` | ✅ 通过 | TypeScript + Vite 构建成功，产出 `app/dist` |
| `cd app/src-tauri && cargo test` | ✅ 通过 | 353 个测试通过，0 失败 |
| `cd app && npx tauri build --debug --bundles app` | ⚠️ 部分通过 | `.app` 已生成，但最后因缺少 `TAURI_SIGNING_PRIVATE_KEY` 失败 |

打包失败输出：

```text
Bundling 御钥师.app (.../target/debug/bundle/macos/御钥师.app)
Bundling 御钥师.app.tar.gz (updater)
A public key has been found, but no private key.
Make sure to set `TAURI_SIGNING_PRIVATE_KEY` environment variable.
```

这不是 macOS 代码编译失败，而是 `createUpdaterArtifacts: true` 时本地缺少更新签名私钥导致的开发体验问题。

### 2.2 Bundle 元数据

对构建出的 `御钥师.app` 检查结果：

```text
CFBundleIdentifier        = com.jeck.gitkeymaster
CFBundleExecutable        = git-keymaster
CFBundleShortVersionString= 1.9.1
LSMinimumSystemVersion    = 10.13
CFBundleLocalizations     = zh_CN, en
CFBundleDisplayName       = 御钥师
```

```text
codesign -dv --verbose=4 御钥师.app
Signature=adhoc
Identifier=app
Info.plist=not bound
```

- Debug 产物是 `arm64` 单架构；CI 的 release 使用 `--target universal-apple-darwin`，这部分配置正确。
- `InfoPlist.strings` 的中英文资源已进入 `Contents/Resources`。
- 签名是 ad-hoc，且 bundle 本身没有 Developer ID 签名。

### 2.3 未覆盖的环境

本次只在 macOS 26.7 上验证，没有在 macOS 12 / 13 / 14 / 15 实机运行。涉及系统版本差异的结论（尤其是 ScreenCaptureKit、TCC 与钥匙串行为）建议在发布前补一轮最低支持版本测试。

---

## 3. 问题总览

优先级定义：

- **P0 阻断**：核心功能不可用，或存在明确的数据/配置丢失风险。
- **P1 高**：安全承诺失真、发布链路不可用、关键功能高风险。
- **P2 中**：非原生体验、边界行为、错误提示与恢复路径不完整。
- **P3 低**：信息项或可选优化。

| 编号 | 级别 | 问题 | 状态 |
|---|---|---|---|
| P0-1 | 阻断 | macOS 配置根目录落到系统临时目录 | 未修复 |
| P0-2 | 阻断 | “用记事本打开 SSH 配置”在 macOS 必然失败 | 未修复 |
| P1-1 | 高 | 无 Developer ID 签名/公证，TCC 与钥匙串身份随构建变化 | 未修复 |
| P1-2 | 高 | “禁止系统截图”在 macOS 15+ 不可靠 | 未修复 |
| P1-3 | 高 | 屏幕扫码使用废弃 API，无权限预检且阻塞主线程 | 未修复 |
| P1-4 | 高 | 最低系统版本 10.13 与 README 的 macOS 12+ 不一致 | 未修复 |
| P1-5 | 高 | 缺少文件夹类 TCC 用途说明 | 未修复 |
| P1-6 | 高 | 隐藏到托盘后 Dock 点击无法恢复窗口 | 未修复 |
| P2-1 | 中 | 工作空间路径校验使用 Windows 规则 | 未修复 |
| P2-2 | 中 | iCloud Drive 同步盘检测不命中真实路径 | 未修复 |
| P2-3 | 中 | 自绘标题栏不符合 macOS 原生习惯 | 未修复 |
| P2-4 | 中 | 托盘图标与菜单交互非原生 | 未修复 |
| P2-5 | 中 | 开机自启动使用已废弃的 `launchctl load` | 未修复 |
| P2-6 | 中 | 仅锁屏不睡时不会自动锁定 | 未修复 |
| P2-7 | 中 | 免验证设置 Windows-only，但 UI 始终展示 | 未修复 |
| P2-8 | 中 | 相机权限状态在 macOS 上恒为已授权 | 未修复 |
| P2-9 | 中 | 未使用 macOS 剪贴板排除约定 | 未修复 |
| P2-10 | 中 | 默认菜单未本地化，缺少偏好设置/检查更新入口 | 未修复 |
| P2-11 | 中 | 本地打包被更新签名私钥卡住 | 未修复 |
| P2-12 | 中 | 不读取 macOS 系统代理与系统根证书 | 未修复 |
| P3-1 | 低 | macOS Info.plist 包含无意义的 `NSFaceIDUsageDescription` | 未修复 |
| P3-2 | 低 | 非 Windows 的单实例检测存在 PID 复用误判 | 未修复 |

---

## 4. P0：阻断级问题

### P0-1 macOS 配置根目录落到系统临时目录

**位置**

- [`identity.rs`](../app/src-tauri/src/identity.rs#L69-L75)
- [`lib.rs`](../app/src-tauri/src/lib.rs#L288-L298)
- [`commands/vault.rs`](../app/src-tauri/src/commands/vault.rs#L128-L136)

**现象**

`config_base_dir()` 在未注入基准目录时使用 `%APPDATA%`，macOS 没有该环境变量，最终回退到 `std::env::temp_dir()`：

```text
APPDATA = Err(NotPresent)
temp_dir = /var/folders/99/.../T/
```

只有移动端在 `setup()` 里调用了 `identity::init_base_dir(dir)`；桌面端从未注入。于是 macOS 上：

- `config.json`
- `biometric.env`
- 免验证会话文件
- 以及其他基于 `config_dir()` 的本机状态

都会落在 `/var/folders/.../T/git-keymaster/` 下。

**影响**

macOS 清理临时目录后，用户会丢失：

- 工作空间路径记录，下次启动像首次使用
- 指纹 / 面容 ID 登记，需要重新开启
- 网络代理、自动锁定、更新源、启动项等设置
- 如果用户把工作空间选在临时目录下，保险库本身也会一起丢失

**修复建议**

1. 桌面端在 `AppState::new()` 之前注入持久目录：
   - macOS：`~/Library/Application Support`
   - Linux：`$XDG_DATA_HOME`（默认 `~/.local/share`）
   - Windows：保持 `%APPDATA%`
2. 或者直接使用 Tauri 的 `app.path().app_data_dir()`，但要注意它包含 bundle identifier，需确认与现有 `%APPDATA%/git-keymaster` 的兼容性。
3. 增加从旧临时目录到新目录的迁移，不能只改路径。
4. 为 `config_base_dir()` 增加 macOS 分支的单元测试，断言结果不是 `temp_dir()`。

**验收标准**

- macOS 全新启动后，`config.json` 位于持久目录。
- 重启 / 清理临时目录后，工作空间路径与指纹登记仍然存在。
- Windows 现有 `%APPDATA%/git-keymaster` 数据不被破坏。

---

### P0-2 “用记事本打开 SSH 配置”在 macOS 必然失败

**位置**

- [`commands/assets.rs`](../app/src-tauri/src/commands/assets.rs#L111-L138)
- [`ConfigPage.tsx`](../app/src/pages/ConfigPage.tsx#L45)
- [`zh.json`](../app/src/locales/zh.json#L1609)

**现象**

`open_ssh_config` 无条件拼出 Windows 记事本路径：

```rust
let notepad = Path::new(&env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()))
    .join("System32")
    .join("notepad.exe");
Command::new(notepad).arg(&path).spawn()
```

macOS 上 `SystemRoot` 不存在，最终尝试执行 `C:\Windows\System32\notepad.exe`，必然返回“无法启动记事本：No such file or directory”。前端按钮“用记事本打开并编辑”在 macOS 上等于坏按钮。

**影响**

- macOS 用户无法通过 UI 直接查看/编辑 SSH config 正本。
- 错误信息与 macOS 实际环境不符，用户不知道应该用什么编辑器。

**修复建议**

按平台分支：

```rust
#[cfg(target_os = "macos")]
Command::new("open").args(["-t", &path]).spawn()?;

#[cfg(all(unix, not(target_os = "macos")))]
Command::new("xdg-open").arg(&path).spawn()?;

#[cfg(windows)]
Command::new(notepad).arg(&path).spawn()?;
```

同时把按钮与提示文案从“用记事本打开”改成平台中性的“用文本编辑器打开”，或在 macOS 上显示“用默认编辑器打开”。

**验收标准**

- macOS 点击“用文本编辑器打开”能打开默认编辑器并显示工作空间内的 SSH config。
- Windows 行为不回退。

---

## 5. P1：高优先级问题

### P1-1 无 Developer ID 签名/公证，TCC 与钥匙串身份随构建变化

**位置**

- [`.github/workflows/release.yml`](../.github/workflows/release.yml#L160-L210)
- [`tauri.conf.json`](../app/src-tauri/tauri.conf.json#L54-L56)
- [`biometric/apple.rs`](../app/src-tauri/src/biometric/apple.rs#L1-L25)

**现象**

发布流程没有 Apple 证书、Hardened Runtime 或 notarization 步骤；`tauri.conf.json` 也没有 `signingIdentity`。本次构建出的 `.app` 是：

```text
Signature=adhoc
Identifier=app
Info.plist=not bound
```

Tauri 的 minisign 更新签名只保证更新包来源可信，和 Apple 代码签名/公证是两回事。

**影响**

- **Gatekeeper**：首次从 DMG 打开会被拦截，需要右键“打开”或去系统设置放行（README 已说明，但仍是分发体验问题）。
- **TCC 授权**：相机、屏幕录制、文件与文件夹权限按代码签名身份记录；ad-hoc 构建的 cdhash 每次变化，升级后可能重新弹权限或直接失效。
- **钥匙串**：`biometric/apple.rs` 把指纹 KEK 存进登录钥匙串；ad-hoc 签名的 ACL 绑定每次构建变化的 cdhash，升级后可能要求输入钥匙串密码，Touch ID 体验被打断。
- 应用内更新替换 bundle 后，新 bundle 仍然没有稳定签名，上述问题会反复出现。

**修复建议**

1. CI 增加 Developer ID Application 证书签名：
   - `APPLE_CERTIFICATE`
   - `APPLE_CERTIFICATE_PASSWORD`
   - `APPLE_SIGNING_IDENTITY`
2. 开启 Hardened Runtime，并按需配置 entitlements。
3. 增加 notarization：
   - `APPLE_ID`
   - `APPLE_PASSWORD`（App-Specific Password）
   - `APPLE_TEAM_ID`
4. 本地开发使用稳定的自签名证书，而不是每次重建的 ad-hoc 签名，避免钥匙串/TCC 反复弹窗。
5. 若短期无法上 Developer ID，至少在文档中明确 TCC/钥匙串会在升级后重置，并给出恢复步骤。

**验收标准**

- `codesign -dv --verbose=4` 显示 Developer ID，且 `Info.plist` 已绑定。
- `spctl -a -vv` 通过。
- 连续升级两个版本后，相机/屏幕录制授权与 Touch ID 钥匙串访问不重复弹窗。

---

### P1-2 “禁止系统截图”在 macOS 15+ 不可靠

**位置**

- [`screen_protect/macos.rs`](../app/src-tauri/src/screen_protect/macos.rs#L11-L25)
- [`screen_protect/mod.rs`](../app/src-tauri/src/screen_protect/mod.rs#L32-L35)
- [`security/mod.rs`](../app/src-tauri/src/security/mod.rs#L308-L315)
- [`zh.json`](../app/src/locales/zh.json#L456)

**现象**

macOS 实现是：

```objc
[window setSharingType:NSWindowSharingNone];
```

能力枚举返回 `ScreenCaptureCapability::Exclude`，设置页和安全自查写成“禁止系统截图、录屏和部分投屏捕获本应用画面”。

但 Apple 文档明确不建议用 `sharingType` 隐藏内容；macOS 15.4+ 的 ScreenCaptureKit 会忽略该设置，社区已在 Tauri 中记录该问题：[tauri-apps/tauri#14200](https://github.com/tauri-apps/tauri/issues/14200)。

**影响**

- 用户以为验证码/密钥不会被系统截图或录屏，但 `Cmd+Shift+3`、第三方录屏工具仍可能拍到。
- 安全自查给出 `Ok` 级别，和实际能力不符。
- 这是一处安全承诺失真，比单纯的 UI 文案问题更严重。

**修复建议**

1. 新增更准确的能力值，例如 `BestEffort`，或在 macOS 上保留 `Exclude` 但强制附带 limitation。
2. 文案改为“对遵守 `sharingType` 的抓取方生效；系统截图与基于 ScreenCaptureKit 的抓取仍可能拍到”。
3. 安全自查不要给 `Ok`，至少给 `Info` 并展示限制。
4. 不要承诺“禁止系统截图”；如果产品必须做到，需要评估 macOS 上是否根本不可行。

**验收标准**

- macOS 设置页明确说明限制。
- 安全自查不再声称“默认禁止截取”。
- 在 macOS 15+ 上用系统截图和 ScreenCaptureKit 工具实测，结果与文案一致。

---

### P1-3 屏幕扫码使用废弃 API，无权限预检且阻塞主线程

**位置**

- [`qrscan.rs`](../app/src-tauri/src/qrscan.rs#L130-L171)
- [`commands/totp.rs`](../app/src-tauri/src/commands/totp.rs#L297-L300)
- `xcap 0.9.8` 的 macOS `capture.rs`

**现象**

`scan_screen()` 使用 `xcap::Monitor::capture_image()`。`xcap 0.9.8` 的 macOS monitor 实现调用 `CGWindowListCreateImage`：

- 该 API 从 macOS 14 起废弃，macOS 15 起被 ScreenCaptureKit 取代。
- monitor 路径没有 `CGPreflightScreenCaptureAccess` / `CGRequestScreenCaptureAccess`。
- 未授权时可能返回空白或 `Failed to copy data` 之类的英文错误。
- `totp_scan_screen` 是同步 Tauri 命令，会在主线程执行多显示器截屏与二维码解码；首次触发屏幕录制授权弹窗时界面可能卡住。

**影响**

- 屏幕扫码在 macOS 15/26 上可能直接不可用，或只能得到空白图。
- 用户不知道是权限问题还是二维码问题，也没有“打开系统设置 → 屏幕录制”的入口。
- 多显示器或大分辨率下主线程阻塞明显。

**修复建议**

1. 改用 ScreenCaptureKit 的截屏实现，或升级到使用 ScreenCaptureKit 的 xcap 版本。
2. 调用前先 `CGPreflightScreenCaptureAccess()`；未授权时调用 `CGRequestScreenCaptureAccess()`。
3. 失败时提供“打开系统设置 → 隐私与安全性 → 屏幕录制”的按钮。
4. 把 `totp_scan_screen` 改成 `#[tauri::command(async)]` 或内部 `spawn_blocking`，不要阻塞主线程。
5. 错误信息中文化，并区分“权限未授予”“抓取失败”“未识别到二维码”。

**验收标准**

- 首次使用会弹出屏幕录制授权，授权后能识别屏幕上的二维码。
- 拒绝授权时给出明确原因和设置入口。
- 扫码时窗口仍可响应。

---

### P1-4 最低系统版本与 README 不一致

**位置**

- [`tauri.conf.json`](../app/src-tauri/tauri.conf.json#L54-L56)
- 生成的 `Info.plist`

**现象**

生成的 bundle：

```text
LSMinimumSystemVersion = 10.13
```

但 README 声明 macOS 12+，二进制实际 `VersionMin=11.0`。`bundle.macOS` 只配置了 `infoPlist`，没有 `minimumSystemVersion`。

**影响**

- 10.13 / 10.15 用户可能安装成功但启动失败。
- 系统版本与产品声明不一致，售后/排障成本增加。

**修复建议**

```json
"macOS": {
  "infoPlist": "Info.plist",
  "minimumSystemVersion": "12.0"
}
```

如果实际依赖要求更高（例如 ScreenCaptureKit 的某些 API），应设为 13.0 或 14.0，并同步 README 与下载页说明。

**验收标准**

- 生成的 `Info.plist` 中 `LSMinimumSystemVersion` 与 README 一致。
- 在最低支持版本上安装并启动验证。

---

### P1-5 缺少文件夹类 TCC 用途说明

**位置**

- [`Info.plist`](../app/src-tauri/Info.plist)

**现象**

当前只有：

- `NSCameraUsageDescription`
- `NSFaceIDUsageDescription`

缺少：

- `NSDocumentsFolderUsageDescription`
- `NSDesktopFolderUsageDescription`
- `NSDownloadsFolderUsageDescription`
- `NSRemovableVolumesUsageDescription`
- `NSNetworkVolumesUsageDescription`

工作空间可以选任意目录。Apple 文档说明这些用途说明虽为可选但强烈建议提供；缺少时系统可能静默拒绝访问，且应用不会出现在“隐私与安全性 → 文件与文件夹”中（[Apple 文档](https://developer.apple.com/documentation/bundleresources/information-property-list/nsdocumentsfolderusagedescription)）。

**影响**

- 用户把工作空间放在 Documents / Desktop / Downloads 时，可能无法读写。
- 系统设置里找不到应用，无法手动授权。
- 文件保险库导入/导出、仓库扫描等路径相关功能受影响。

**修复建议**

在 `Info.plist` 中按实际访问范围补齐用途说明，并在 `InfoPlist.strings` 中提供中英文版本。至少覆盖 Documents、Desktop、Downloads；如果支持外接盘/网络盘，再补 Removable / Network Volumes。

**验收标准**

- 把工作空间放在 Documents 下，首次访问出现系统授权提示。
- 拒绝后应用出现在“文件与文件夹”列表中，可重新开启。

---

### P1-6 隐藏到托盘后 Dock 点击无法恢复窗口

**位置**

- [`lib.rs`](../app/src-tauri/src/lib.rs#L357-L369)
- [`commands/window.rs`](../app/src-tauri/src/commands/window.rs#L343-L347)

**现象**

关闭行为选“最小化到托盘”时，窗口被 `hide()`。Tauri 的 macOS `RunEvent::Reopen` 没有处理：

```rust
.run(|app, event| match event {
    RunEvent::Ready => { ... }
    RunEvent::Exit => { ... }
    _ => {}
})
```

macOS 在用户点击 Dock 图标或重新激活应用时会发 `Reopen`；当前被 `_ => {}` 吞掉，窗口不会回来。

**影响**

- 应用看起来在运行，但点击 Dock 没反应。
- 用户只能去菜单栏托盘找“显示主窗口”，不符合 macOS 习惯。

**修复建议**

处理 `RunEvent::Reopen`：

```rust
#[cfg(target_os = "macos")]
tauri::RunEvent::Reopen { .. } => {
    crate::commands::window::restore_from_tray(app);
}
```

并根据 `has_visible_windows` 决定是否重新显示。注意不要在用户主动隐藏且没有托盘的情况下强制弹窗。

**验收标准**

- 选择“最小化到托盘”关闭窗口后，点击 Dock 图标能恢复窗口。
- 有可见窗口时点击 Dock 不重复触发异常。

---

## 6. P2/P3：中低优先级问题

### P2-1 工作空间路径校验使用 Windows 规则

**位置**：[`workspace_path.rs`](../app/src-tauri/src/workspace_path.rs#L95-L143)

当前逻辑会拒绝：

- 除 Windows 盘符外的所有冒号
- 以空格或小数点结尾的文件夹名
- Windows 保留名（CON、PRN、COM1 等）

这些在 macOS 上是合法路径。提示文案还写“例如 `D:\git-keymaster-ws`”，对 macOS 用户误导。

**建议**：把 Windows 专属规则放到 `#[cfg(windows)]`；macOS 只拒绝 `/`、NUL、控制字符等真正非法的内容；警告文案按平台生成。

### P2-2 iCloud Drive 同步盘检测不命中真实路径

**位置**：[`workspace_path.rs`](../app/src-tauri/src/workspace_path.rs#L22-L30)

当前关键词包含 `icloud`，但真实 iCloud Drive 路径是：

```text
~/Library/Mobile Documents/com~apple~CloudDocs/...
```

不含 `icloud`。测试中的路径 `/Users/me/Library/Mobile Documents/iCloud` 是人工构造的，不能代表真实路径。

**建议**：增加 `mobile documents`、`com~apple~clouddocs` 等关键词，或用 `URLResourceValues.isUbiquitousItem` 判断。

### P2-3 自绘标题栏不符合 macOS 原生习惯

**位置**：[`tauri.conf.json`](../app/src-tauri/tauri.conf.json#L13-L24)、[`TitleBar.tsx`](../app/src/ui/TitleBar.tsx#L48-L116)

`decorations: false` 在 macOS 上会：

- 去掉原生红绿灯按钮
- 去掉窗口圆角
- 让窗口看起来是直角边框
- 让用户无法使用绿色按钮进入全屏

同时自定义按钮在右上角，符合 Windows 习惯而不是 macOS。`data-tauri-drag-region` 的双击最大化在 Tauri 中只对 Windows/Linux 生效，macOS 上双击标题栏不会最大化，和 `TitleBar` 注释里的“双击最大化”不一致（参考 Tauri issue [#12042](https://github.com/tauri-apps/tauri/issues/12042)）。

**建议**：macOS 使用 `titleBarStyle: "Overlay"` + `hiddenTitle: true`，保留原生红绿灯和圆角；或者在 `tauri.macos.conf.json` 中单独覆盖窗口配置。若要保留自绘按钮，至少补上双击 zoom 与全屏入口。

### P2-4 托盘图标与菜单交互非原生

**位置**：[`tray.rs`](../app/src-tauri/src/tray.rs#L27-L53)

- 使用 32×32 彩色图标，没有 `icon_as_template(true)`；深色菜单栏下观感不一致。
- 左键恢复窗口、右键才显示菜单；macOS 菜单栏图标的常见行为是左键打开菜单。
- 菜单文案固定中文，不随 UI 语言切换。

**建议**：提供单色 template 图标（22pt / 44px @2x），按 macOS 习惯左键打开菜单，并保留双击/菜单项恢复窗口。

### P2-5 开机自启动使用已废弃的 `launchctl load`

**位置**：[`autostart.rs`](../app/src-tauri/src/autostart.rs#L53-L90)、[`autostart.rs`](../app/src-tauri/src/autostart.rs#L102-L108)

- `launchctl load -w` / `unload -w` 已废弃，macOS 13+ 推荐 `SMAppService` 或 `launchctl bootstrap gui/$UID`。
- `is_enabled()` 只检查 `~/Library/LaunchAgents/com.jeck.gitkeymaster.plist` 是否存在；用户如果在“登录项与扩展”里关闭，应用仍显示已开启。

**建议**：macOS 13+ 使用 `SMAppService.mainApp`；至少用 `launchctl print gui/$UID/com.jeck.gitkeymaster` 校验实际加载状态。

### P2-6 仅锁屏不睡时不会自动锁定

**位置**：[`autolock.rs`](../app/src-tauri/src/autolock.rs#L63-L82)

`workstation_locked()` 在 macOS 返回 `None`，目前只能通过挂钟跳变识别休眠；用户按 Ctrl+Cmd+Q 仅锁屏时，保险库仍保持解锁。安全自查的 limitation 已如实说明，但 `lock_on_sleep` 的命名和设置项容易让用户误解。

**建议**：监听 `NSWorkspace` 的屏幕锁/解锁通知，或用 `CGSessionCopyCurrentDictionary` 判断；同时把设置项文案改成“休眠/锁屏（本平台支持范围）”。

### P2-7 免验证设置 Windows-only，但 UI 始终展示

**位置**：[`session.rs`](../app/src-tauri/src/session.rs#L160-L174)、[`commands/vault.rs`](../app/src-tauri/src/commands/vault.rs#L653-L667)、[`Settings.shared.tsx`](../app/src/pages/Settings.shared.tsx#L1821-L1855)

`protect()` 在非 Windows 直接返回“免验证启动仅支持 Windows”。但设置卡片在 macOS 上仍显示，标题写着“(Windows DPAPI)”；用户填写天数后，`set_grace_days` 会先保存 `grace_days` 再调用 `grant_grace_if_configured`，授权失败后配置里仍留下非零天数，UI 显示“待生效”。

**建议**：macOS/Linux 隐藏或禁用该卡片，并给出“当前平台不支持”的说明；如果要保留配置，等授权成功后再保存。

### P2-8 相机权限状态在 macOS 上恒为已授权

**位置**：[`camera_perm.rs`](../app/src-tauri/src/camera_perm.rs#L60-L100)、[`QrScannerDialog.tsx`](../app/src/ui/QrScannerDialog.tsx#L95-L120)

桌面端直接返回：

```rust
CameraPermissionStatus {
    granted: true,
    permanently_denied: false,
}
```

`open_app_permission_settings` 在非 Android 平台是空操作。macOS 上相机会由 `getUserMedia` 触发 TCC 弹窗；如果用户拒绝，前端只能显示错误文字，桌面端没有“打开系统设置”按钮（该按钮只在移动端渲染）。

**建议**：macOS 用 `AVCaptureDevice.authorizationStatus(for: .video)` 查询，必要时 `requestAccess`；提供 `x-apple.systempreferences:com.apple.preference.security?Privacy_Camera` 深链。

### P2-9 未使用 macOS 剪贴板排除约定

**位置**：[`clipboard/unix.rs`](../app/src-tauri/src/clipboard/unix.rs)

当前注释认为 macOS 没有与 Windows 对等的排除格式。实际上 macOS 有 `org.nspasteboard.ConcealedType`（Maccy、Raycast 等会尊重）和 `org.nspasteboard.TransientType`，虽非系统强制，但比完全不打标记好。

**建议**：机密写入时通过 `NSPasteboard` 同时写入 `ConcealedType`；安全自查仍保留“协作式约定、不能防木马”的说明。

### P2-10 默认菜单未本地化，缺少偏好设置/检查更新入口

**位置**：Tauri 默认 macOS menu

- Tauri 自动创建的 File / Edit / Window / Help 菜单是英文，与应用中文 UI 不一致。
- 没有 `Cmd+,` 打开设置。
- 没有“检查更新”菜单项。
- 没有全屏菜单项（窗口又是无边框自绘标题栏，用户没有绿色按钮）。

**建议**：如果需要原生感，自建 macOS 菜单并按当前语言本地化；至少增加“设置…”（Cmd+,）、“检查更新”和“进入全屏”。

### P2-11 本地打包被更新签名私钥卡住

**位置**：[`tauri.conf.json`](../app/src-tauri/tauri.conf.json#L41)

`createUpdaterArtifacts: true` 时，本地没有 `TAURI_SIGNING_PRIVATE_KEY` 会在打包末尾失败，即使 `.app` 已生成。开发者第一次本地出包容易误以为构建失败。

**建议**：在 README 或开发文档中说明：

```bash
export TAURI_SIGNING_PRIVATE_KEY=...
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD=...
```

或本地临时关闭：

```bash
npx tauri build --config '{"bundle":{"createUpdaterArtifacts":false}}'
```

### P2-12 不读取 macOS 系统代理与系统根证书

**位置**：[`net/proxy.rs`](../app/src-tauri/src/net/proxy.rs)

网络代理只读应用内配置；`reqwest` 使用 `rustls-tls` 的 webpki 根证书，不读 macOS 系统钥匙串中的企业根证书。企业 Mac 上如果依赖系统代理或 MITM 根证书，GitHub API、S3 同步、更新检查可能失败。

**建议**：至少在文档中说明需在应用内配置代理；如需企业支持，可增加系统代理探测与 `rustls-native-certs`。

### P3-1 macOS Info.plist 包含无意义的 `NSFaceIDUsageDescription`

macOS 没有 Face ID；该 key 只对 iOS 有意义。保留不影响运行，但会误导审核/排障。建议从 macOS `Info.plist` 移除，iOS 侧单独配置。

### P3-2 非 Windows 的单实例检测存在 PID 复用误判

**位置**：[`single_instance.rs`](../app/src-tauri/src/single_instance.rs#L346-L361)

非 Windows 的 `is_running(pid, _exe)` 只用 `kill -0` 判断 PID 是否存在，不校验可执行文件路径。旧锁文件里的 PID 被系统复用后，可能误判“已有实例在运行”并弹出关闭对话框。概率低，但可以增加 `ps -p <pid> -o comm=` 或 `proc_pidpath` 校验。

---

## 7. 已确认通过项

- macOS 条件编译覆盖完整，`cargo test` 在 macOS 上 353 项全部通过。
- 前端 `npm run build` 通过。
- Touch ID 的 `LAContext` 调用、钥匙串存储、生物识别域状态校验逻辑完整；设计上避开了未签名应用使用 Data Protection Keychain 的 entitlement 问题。
- macOS `ssh-agent` 使用文件方式执行 `ssh-add`，规避了 Apple `ssh-add` 不认 stdin 的问题。
- 从 Finder 启动时补充 Homebrew PATH（`/opt/homebrew/bin`、`/usr/local/bin`）的处理已存在。
- 打开 URL、打开仓库目录、文件导出等路径使用了 macOS 的 `open` / 原生对话框。
- `InfoPlist.strings` 中英文资源已打进 bundle。
- `chmod 600` 收紧私钥/配置文件权限的实现存在。
- Universal 构建的 rust target 配置正确；`latest.json` 的 `darwin-aarch64` / `darwin-x86_64` / `darwin-universal` 由发版脚本映射到同一份 `.app.tar.gz`。
- 更新包 minisign 校验链路完整，和 Apple 代码签名是两套独立机制。

---

## 8. 建议修复顺序

1. **P0-1**：配置目录持久化 + 旧数据迁移。
2. **P0-2**：SSH 配置打开改为平台分支，修 UI 文案。
3. **P1-1**：Developer ID 签名 + 公证；本地改用稳定签名身份。
4. **P1-2**：防截屏能力降级为“尽力而为”，修安全自查文案。
5. **P1-3**：屏幕扫码改 ScreenCaptureKit + 权限预检 + async 命令。
6. **P1-4 / P1-5**：补 `minimumSystemVersion` 与文件夹用途说明。
7. **P1-6**：处理 `RunEvent::Reopen`。
8. **P2-1 / P2-2**：路径规则平台化，补 iCloud 真实路径。
9. **P2-3 / P2-4**：标题栏与托盘的原生适配。
10. **P2-5 至 P2-12**：按发布节奏排期。

---

## 9. 复现命令

```bash
# 前端构建
cd app
npm run build

# Rust 测试
cd app/src-tauri
cargo test

# 构建 macOS .app（会因缺少更新签名私钥在最后一步失败）
cd app
npx tauri build --debug --bundles app

# 检查 bundle 元数据
plutil -p "src-tauri/target/debug/bundle/macos/御钥师.app/Contents/Info.plist"

# 检查签名
codesign -dv --verbose=4 "src-tauri/target/debug/bundle/macos/御钥师.app"

# 确认 macOS 没有 APPDATA
printenv APPDATA || echo "APPDATA 未设置"
```

---

## 10. 检查方法说明

- 按 `target_os = "macos"`、`cfg!(target_os = "macos")` 枚举所有 macOS 分支，逐个核对调用链。
- 对前端 `platform/`、`TitleBar`、`QrScannerDialog`、`ConfigPage` 等入口检查是否按平台分流。
- 对 `tauri.conf.json`、`Info.plist`、`capabilities/default.json`、`Cargo.toml` 的 target 依赖做静态核对。
- 实际构建 bundle 并读取 `Info.plist`、`codesign` 输出，而不是只看配置。
- 对 macOS 15+ 的 ScreenCaptureKit、TCC、钥匙串等系统行为，结合 Apple 文档与 Tauri 上游 issue 交叉验证。

---

**报告结论**：macOS 端已有较好的平台分支基础，但“配置持久化、SSH 配置打开、签名/权限、防截屏承诺、屏幕扫码”是发布前必须处理的重点；其余问题以原生体验和边界行为为主。
