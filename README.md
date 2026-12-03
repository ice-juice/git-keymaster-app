# 御钥师 (Git Keymaster)

仓库：[ice-juice/git-keymaster-app](https://github.com/ice-juice/git-keymaster-app)

> **本地加密的 Git 多身份工作站**：把 SSH 密钥、Host 别名、ssh-agent、提交身份、仓库归属，以及 2FA、隐私账号、文件附件与备忘录收进同一套保险库，在 Windows / macOS / Linux 上开箱使用。

从旧版 `git-account-manager` 升级时，请先按 [标识重命名与数据迁移](docs/标识重命名与数据迁移.md) 备份再安装，避免找不到工作空间。

---

## 为什么需要它

同一台电脑上同时用个人号、公司号、外包号或自建 Git 时，手工维护很容易出错：

- 密钥命名混乱，口令写在便签、聊天记录或不加密的文件里
- `~/.ssh/config` 漏配 `IdentitiesOnly yes`，认证串号，严重时被平台拉黑
- Windows 上 `ssh-agent` 停了就要重新输口令；终端、编辑器和 Git 还可能各走一套 agent
- 仓库忘了设局部 `user.name` / `user.email`，商业提交挂上个人邮箱
- 换机时用网盘或 U 盘拷私钥，既不安全，也没有成体系的加密备份

Git 配好了，旁边的机密往往仍是一盘散沙：

- **隐私账号**：同一平台多个号（GitHub 工作/个人、云控制台、邮箱）密码记混，改密后找不到上一版，登录还要另开一个验证器
- **文件保险库**：护照扫描件、恢复码截图、合同授权书、旧私钥备份要么裸放文件夹，要么锁进某个网盘，无法和工作空间一起换机
- **备忘录**：跳板机信息、机房位置、操作步骤和截图散在聊天或备忘 App 里，和密钥、账号对不上号

御钥师把这些收进同一套本机保险库：

- **一个 Git 身份**是可管理对象——密钥、Host 别名、agent、提交身份、关联仓库在一个界面，并能一键体检和修复
- **隐私账号**按平台聚合，密码二次验证、保留历史，并可联动本机 2FA
- **文件保险库**加密存放证件、备份和任意附件，自定义名称与备注，需要时再解密导出
- **备忘录**用 Markdown 记私密图文（环境说明、操作手册），图片随笔记加密，跟着同一把恢复密钥走

密钥、密码、附件和笔记只在本机加密保管；云同步只把密文放到**你自己的** S3 / R2，我们不运营中心服务器。

---

## 核心特性全景

### 1. 本地加密工作空间

- **双信封 + 本机指纹信封**：数据由随机 256 位主密钥（MK）保护。MK 分别被访问密码、恢复密钥封装；生物识别凭据使用平台系统密钥保护，不进云同步。实际硬件保障依赖平台及设备能力。
- **Argon2id + XChaCha20-Poly1305**：核心加解密在 Rust 中完成，主密钥和关键中间缓冲区使用 `zeroize`；不承诺能擦除操作系统或 WebView 的所有内部副本。
- **严格锁定**：「立即锁定」撤销主密钥及后台任务的共享会话，锁定期间暂停需要解密的同步，不会自动再弹指纹。开机免验证是独立的可选便利设置。
- **恢复凭据治理**：恢复码轮换每次重新验证密码，保存并输入新码确认后才生效；忘记访问密码时可以用恢复码重新设置。普通改密/换恢复码不更换 MK，无法撤销被复制的旧头部及其凭据。

### 2. 指纹 / 生物识别解锁

- **Windows**：Windows Hello（指纹 / 面部 / PIN），使用系统凭据操作；是否有 TPM 硬件保护以实际设备能力为准。
- **macOS / iOS**：使用绑定当前生物识别录入集、不可跨设备迁移的系统 Keychain ACL；不满足系统条件时失败关闭。升级前的旧绑定需重新启用。代码已做交叉类型检查，正式签名设备的系统认证仍需平台验收。
- **Linux**：v1 不提供指纹解锁，请用密码或恢复密钥。
- 解锁页优先指纹，可手动改用密码或恢复密钥；锁定后需用户主动点指纹图标，不会自动唤醒传感器。
- 查看 TOTP / 隐私密码也可选指纹重认证；导出 TOTP 原始密钥默认仍要访问密码。

![设置 → 安全与凭据：开机免验证、指纹解锁与查看机密时的二次认证](docs/screenshots/02-settings-security.png)

### 3. 身份总览与体检

- 每项身份显示密钥、SSH 配置、agent 驻留、远程 `ssh -T` 四维状态。
- 单项或批量连通性测试，确认免密认证是否指向正确账号。
- 改别名时检查已绑定仓库，避免断链。

![身份总览：密钥、配置、Agent 与连通性四维状态](docs/screenshots/03-identities.png)

### 4. SSH 密钥与配置

- 一键生成 Ed25519，或导入已有私钥；口令由保险库托管。
- 私钥投放到工作空间受控目录，Windows 用 `icacls` 收紧权限。
- 只改 `# ===== BEGIN/END managed by git-keymaster =====` 区块，区块外手写内容保留。
- `~/.ssh/config` 以 Include 指向工作空间正本，系统入口与正本分离。

**密钥管理**：库内密钥加密存放，可生成、导入、复制公钥。

![密钥管理](docs/screenshots/04-keys.png)

**SSH 配置 / 编辑**：工作空间正本、健康检查与托管区块内容。

![SSH 配置与编辑](docs/screenshots/04-ssh-config.png)

### 5. ssh-agent 托管

- 解锁后自动把私钥注入 agent，日常 `git push/pull` 不必反复输密。
- 本应用加载的 key 不再强制设置 15 分钟使用期限：加载一次后，在 agent 持续运行期间可继续用于 Git 操作。保险库自动锁定或退出应用不会卸载已加载的 key；重启电脑、重启 agent 或手动卸载后需重新加载。需要即时撤销时在 Agent 页卸载对应 key。
- 探测本机 OpenSSH / Git 自带工具链，按平台选择可用二进制。

![Agent 托管：本机工具链检测与已加载密钥](docs/screenshots/05-agent.png)

### 6. 仓库管理与智能克隆

- 识别 HTTPS、SSH、浏览器地址、`owner/repo`，按归属标识推荐身份并改写成 Host 别名。
- 集中管理已绑定仓库：打开目录、检查远程、切换身份。
- 克隆或初始化后写入正确的 `user.name` / `user.email`。

**仓库管理**：扫描本机带 remote 的目录并入库。

![仓库管理](docs/screenshots/06-repos.png)

**克隆仓库**：识别地址、推荐身份，再克隆或初始化到本地。

![克隆仓库：地址识别与身份推荐](docs/screenshots/06-clone.png)

### 7. 2FA / TOTP 与隐私账号

- TOTP 密钥加密存放，支持手动、otpauth URI、图片、屏幕扫码导入。
- 隐私账号按平台聚合，密码二次验证、历史版本、可联动 TOTP。
- 复制到系统剪贴板后按设置秒数自动清空。

**2FA / TOTP**：卡片或列表查看验证码，支持扫码与图片导入。

![2FA / TOTP](docs/screenshots/07-totp.png)

**隐私账号**：按平台折叠，密码与关联 2FA 默认掩码。

![隐私账号](docs/screenshots/07-vault-accounts.png)

### 8. 文件保险库与备忘录

- **文件保险库**：把证件扫描件、恢复码截图、授权书、旧私钥备份等任意附件加密入库；可自定义显示名与备注，导出时仍用原文件名；查看 / 导出需二次验证。
- **备忘录**：用 Markdown 写私密图文（环境说明、操作步骤、账号线索）；插入图片时对可优化位图做无损压缩，正文与图片一并加密；可导出 Markdown 或 PDF。
- 两者都支持分组检索，并走同一套零知识云同步，换机用恢复密钥即可带走。

**文件保险库**：列表只显示元数据，导出或查看才解密。

![文件保险库：分组、用量与附件导出](docs/screenshots/09-file-vault.png)

**备忘录**：左侧列表（标签、置顶），右侧 Markdown 源码 / 对比 / 预览。

![备忘录：列表、标签与 Markdown 编辑](docs/screenshots/09-notes.png)

### 9. 离线备份与云同步

- **离线**：导出 `.gambackup`，独立备份密码；完整性检查不通过则拒绝“完整备份”。预览包含账号、2FA、文件、笔记和附件计数；寄存记录与取回密钥包含在内，远端寄存文件字节需另行保存。
- **云同步**：兼容支持 ETag / 条件写入的 S3 API；内容版本对象加密上传，清单与恢复头部原子条件提交，下载核对摘要和长度。新同步格式要求所有设备升级，旧客户端安全拒绝，不能混用。
- 多端按身份 id 合并；SSH 正本按 alias 去重，避免恢复后 Host 重复。
- 恢复前保留 `backups/security-*` 加密恢复点。为防止错误回收，本地/云端 blob 暂不即时物理删除，存储空间可能增长；独立备份仍然必要。

安全修复、升级兼容性和平台验收状态见 [安全修复进度](docs/security-fixes/进度.md) 与 [升级与恢复指南](docs/security-fixes/升级与恢复指南.md)。配置自查不是整机无恶意软件或产品已获安全认证的证明。

![云端同步：推送 / 拉取、定时同步与自备 S3 / R2](docs/screenshots/08-cloud-sync.png)

### 10. 网络、更新与环境自查

- HTTP / HTTPS / SOCKS5 代理，更新、GitHub API、Git HTTPS、SSH、云同步共用。
- 从 GitHub Release 检查并安装更新（需签名校验）。
- 设置页可检查本机安全环境；单实例运行，第二个窗口会先通知已开实例锁定再退出。

**关于与更新**：当前版本、更新源（GitHub 仓库或自定义清单）与网络代理。

![设置 → 关于与更新：版本、更新源与代理](docs/screenshots/10-settings-update.png)

---

## 功能地图

侧栏对应的能力如下。设置与「立即锁定」在侧栏底部。

```text
解锁工作空间
    ├─ 指纹 / Windows Hello / Touch ID（需在设置中开启）
    ├─ 访问密码
    └─ 恢复密钥 GAM1-...
         │
         ▼
身份总览 ──────── 密钥、Config、Agent、ssh -T 体检
密钥管理 ──────── 生成 / 导入 / 部署 / 权限
SSH 配置 / 编辑 ── 工作空间正本 + 健康检查 + Diff
Agent ─────────── 加载 / 卸载 / 状态
仓库管理 ──────── 扫描、切换远程、打开目录
克隆仓库 ──────── 地址识别 → 选身份 → clone / 初始化
2FA / TOTP ────── 导入、查看验证码、取回密钥
隐私账号 ──────── 平台账号、密码、历史、联动 TOTP
文件保险库 ────── 加密附件、自定义名、二次验证导出
备忘录 ────────── Markdown 图文、无损压图、跟随同步
云端同步 ──────── 推送 / 拉取 / 快照恢复 / 离线备份
设置 ──────────── 安全（指纹、宽限期）、代理、更新、主题
立即锁定 ──────── 清内存 MK，回到解锁页（不自动验证）
```

```mermaid
flowchart LR
  subgraph ui [桌面界面]
    Unlock[解锁页]
    Ident[身份总览]
    Keys[密钥 / SSH / Agent]
    Repos[仓库 / 克隆]
    Secrets[TOTP / 账号 / 文件 / 备忘]
    Sync[云同步 / 备份]
    Settings[设置]
  end
  subgraph core [本机保险库]
    Vault[vault.json 双信封]
    Bio[biometric.env 本机指纹信封]
    WS[工作空间密钥与正本]
  end
  Unlock --> Vault
  Unlock --> Bio
  Ident --> WS
  Keys --> WS
  Repos --> WS
  Secrets --> Vault
  Sync --> Vault
  Settings --> Bio
```

---

## 技术框架与架构

| 层 | 技术 |
|---|---|
| 桌面壳 | Tauri 2（WebView + 系统托盘） |
| 界面 | React 19、TypeScript、Vite、Zustand |
| 后端 | Rust：保险库、SSH、同步、指纹 IPC |
| 加密 | Argon2id、XChaCha20-Poly1305、HKDF、zeroize |
| 指纹 | Windows Hello `KeyCredentialManager` + TPM；macOS Keychain / LocalAuthentication |
| 云同步 | 自研 S3 SigV4 客户端，用户自备存储桶 |
| 安装包 | Windows NSIS / MSI；macOS Universal DMG；Linux AppImage / deb / rpm |

```mermaid
flowchart TB
  UI[React 界面] -->|invoke IPC| CMD[commands 编排层]
  CMD --> Vault[Vault / 信封]
  CMD --> SSH[ssh::managed / config]
  CMD --> Agent[ssh-agent]
  CMD --> Git[仓库识别与 clone]
  CMD --> Sync[sync::engine]
  CMD --> Bio[biometric]
  Vault --> Disk[(工作空间密文)]
  Bio --> LocalEnv[(本机 biometric.env)]
  SSH --> WsConfig[(ssh/config 正本)]
  WsConfig --> HomeInc["~/.ssh/config Include"]
  Sync --> S3[(用户 S3 / R2)]
```

安全边界：

- 前端不接触私钥、访问密码、MK 明文。
- 指纹信封只写本机状态目录，不进 `vault.json`，不上传。
- 云端只有密文与 HMAC 对象名；换机用恢复密钥重建后再拉清单。

更细的设计见 `docs/`：`规划设计.md`、`密码与2FA管理设计.md`、`指纹识别解锁设计.md`、`程序更新功能设计.md`。

---

## 安装与使用

### 下载哪个文件

GitHub Release 里中英文成对出现。文件名都以 `Git.Keymaster_` 开头：

| 平台 | 推荐 | 说明 |
|---|---|---|
| Windows | `*_x64_zh-CN-setup.exe` | NSIS 安装向导；`zh-CN` 中文，`en-US` 英文 |
| Windows | `*_x64_*.msi` | 可选 |
| macOS | `*_universal_zh-CN.dmg` | Intel 与 Apple Silicon 同一包 |
| Linux | `*_amd64_zh-CN.AppImage` | 应用内更新只支持 AppImage |
| Linux | `.deb` / `.rpm` | 请用系统软件包更新 |

同名 `.sig` 和 `*.app.tar.gz` 给应用内更新用，一般不用手动下载。

从旧标识升级：先读 [标识重命名与数据迁移](docs/标识重命名与数据迁移.md)。工作空间目录不会跟着安装包走，卸程序通常不会删保险库。

### Windows

1. 运行 `Git.Keymaster_*_x64_zh-CN-setup.exe`（或 MSI）。NSIS 向导默认装到 `%LOCALAPPDATA%\GitKeymaster`，开始菜单和窗口标题仍是「御钥师」。
2. 首次启动先完成应用偏好引导，再选择或创建工作空间，记下 **恢复密钥**。新配置的截图防护默认关闭，引导中的推荐勾选在保存后才生效；也可以稍后设置。已有用户升级保留原配置。
3. 需要指纹时：先在 Windows 设置里登记 Hello，再在御钥师「设置 → 安全」用访问密码开启指纹解锁。
4. 本机需有 OpenSSH 客户端（Windows 可选功能或 Git for Windows）。

### macOS 如何正确安装

当前安装包**未做 Apple 公证**时，Gatekeeper 会拦截首次打开，这是预期行为，不是文件损坏。

1. 只下载 **Universal DMG**（`Git.Keymaster_*_universal_zh-CN.dmg` 或 `en-US`）。不要把 `*.app.tar.gz` 当安装包。
2. 打开 DMG，把「御钥师」拖到「应用程序」。不要从 DMG 里直接长期运行。
3. 第一次打开：
   - 在启动台或「应用程序」里找到御钥师；
   - **按住 Control 再点图标**（或右键）→ 选择「打开」→ 确认「打开」；
   - 或打开「系统设置 → 隐私与安全性」，在被拦截提示旁点「仍要打开」。
4. 若提示「已损坏，无法打开」，多半是隔离属性，在终端执行（路径按实际应用名调整）：

```bash
xattr -dr com.apple.quarantine /Applications/御钥师.app
```

英文包名称可能是 `Git Keymaster.app`，把路径换成实际名字即可。

5. 若仍无法打开：确认下载完整、来自本仓库 Release，不要用浏览器「隔空投送」过程中被二次隔离的残缺拷贝。
6. 指纹：先在「系统设置 → 触控 ID 与密码」登记指纹，再在御钥师设置里开启。换指纹或关闭 Touch ID 后需重新开启。
7. SSH：使用系统或 Homebrew 的 `ssh` / `ssh-add`。首次 `ssh -T` 仍可能询问主机指纹，在终端确认即可。

之后可用应用内「检查更新」。更新包是 `.app.tar.gz`，由程序自己替换，不必手装。

### Linux

- **AppImage**：`chmod +x` 后运行。应用内更新只支持这种形态。
- **deb / rpm**：用发行版软件库方式更新，不要指望应用内自更新。
- 屏幕扫码未编入部分发行版构建，请用图片或 otpauth URI 导入 TOTP。
- 指纹解锁 v1 不可用。

### 使用说明（第一次）

1. 创建工作空间，设置访问密码，**立刻保存恢复密钥**（`GAM1-...`）。丢了密码又丢了恢复密钥，密文无法找回。
2. 新建身份：平台、提交姓名/邮箱、生成或导入密钥，按提示把公钥加到 GitHub / GitLab。
3. 在「身份总览」跑一遍连通性；在「克隆仓库」用别名地址克隆，或把已有仓库扫进来。
4. 需要换机：配置自己的 S3 / R2 并推送一次；新机器用恢复密钥重建工作空间再拉取。也可使用离线 `.gambackup`。
5. 可选：设置里开启指纹、代理、开门动画、免验证天数。

### 注意事项

- **恢复密钥比密码更关键**。不要只存在这台电脑或本软件的备忘录里。
- **指纹不能换机、不能当唯一备份**。重装系统、换指纹、清 TPM / Keychain 后必须用密码或恢复密钥，再到设置里重新开启指纹。
- **「立即锁定」不会自动解锁。** 离开座位请锁定；回来再点指纹或输入密码。
- 只改托管区块。不要把手写 Host 和托管别名写成同一个名字，健康检查会报重复。
- 云同步是零知识：我们看不到内容，也帮不了「没恢复密钥」的找回。
- 严格模式：磁盘不留可复制的私钥，只在解锁后把密钥放进 agent；丢了工作空间且没有备份就无法再导出私钥。
- 不要同时开两个不同版本指向同一工作空间。
- 开发调试请在仓库 `app` 目录执行 `npm run tauri dev`（开发模式）。

---

## 从源码运行

- 操作系统：Windows 10/11、macOS 14+（Intel / Apple Silicon）、主流 Linux。此为当前源码候选支持线；正式签名包、最低系统和两架构实机验收见[修复验收记录](docs/验收记录-登录可靠性与macOS数据安全.md)。

### 登录、升级与本机数据安全

- 本机 gh 独立保管凭据。系统凭据库失败时 gh 可能回退明文配置，应用会在托管登录前提示；取消只停止本次尝试，不退出原账号。具体版本与只读查询边界见 [gh 兼容记录](docs/gh-cli-compatibility.md)。
- macOS 截图保护为尽力而为，系统截图与现代录屏仍可能包含窗口内容。自动锁屏会遮蔽窗口并锁定保险库，不会自动退出外部 gh 或卸载独立 ssh-agent 的密钥。
- 工作空间建议放在本地持久目录。iCloud等同步盘需要明确确认风险；临时目录或不可写位置不能新建。旧配置冲突可逐字段选择，旧目录丢失可重新定位已有库或从加密备份恢复。
- macOS 14以下系统不要直接安装此支持线的新包。旧客户端更新通道必须先完成[兼容过渡](docs/macOS支持线与升级通道过渡.md)，不能仅靠新清单字段阻止所有旧客户端自动安装。
- Node.js >= 20、Rust >= 1.88（原生 OAuth 系统凭据库驱动要求）
- Windows 还需 Visual Studio C++ 桌面生成工具

```bash
git clone https://github.com/ice-juice/git-keymaster-app.git
cd git-keymaster-app/app
npm install
npm run tauri dev
```

原生 GitHub 连接使用项目自己的 OAuth App。开发者先按 [创建与配置指引](docs/GitHub-OAuth-App创建与配置指引.md) 启用 Device Flow，并在构建前设置公开的 `GKM_GITHUB_OAUTH_CLIENT_ID`；无需 Client secret。未配置的构建保留原 PAT/gh 入口，原生连接显示未配置。当前专项的实现和验收范围见 [实施记录](docs/native-github-oauth-implementation.md)。

```bash
cd src-tauri
cargo test
```

生产安装包由 GitHub Actions 在 `release` 分支的 `v*` 标签上构建。本地 Windows 可打 NSIS：

```bash
cd app
npx tauri build --bundles nsis
```

发版步骤见 [发布新版本流程](docs/发布新版本流程.md)。日常开发在 `dev`，验证后再合并 `release`。

---

## 安全常见问题

**忘记访问密码？**  
用初始化时保存的恢复密钥解锁并重设密码。没有恢复密钥则无法解密。

**为什么要自己准备 R2 / S3？**  
数据只放在你的桶里。Cloudflare R2 有免费额度且出站流量通常为零，适合做加密异地备份。

**严格模式和普通模式？**  
普通模式：加密私钥在工作空间，再部署到 `ssh-keys/` 供 OpenSSH 使用。  
严格模式：磁盘只留公钥，解锁后注入 agent，降低私钥被整份拷走的风险。

**指纹丢了或换了电脑？**  
用密码或恢复密钥进入，在设置里关闭再重新开启指纹。云端不会同步指纹信封。

---

## 许可证

Copyright © 2026. All rights reserved.
