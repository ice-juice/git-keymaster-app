# GitHub CLI 登录与授权方案

> 当前实施说明：下文是历史复盘与原始提案。本期 gh 修复遵循[已定稿修复方案](修复方案-登录可靠性与macOS数据安全.md)，保留独立 gh 凭据，不自动导出应用 token 或设置全局 credential helper。原生 OAuth 由独立工作流负责。本文的递归 chown、取消即 logout、无条件安全存储等旧建议不作为当前操作指令。精确版本及查询副作用修正见 [gh 兼容记录](gh-cli-compatibility.md)。

- 文档日期：2026-12-03
- 适用代码：`main` v1.13.1 及之后
- 状态：问题复盘 + 方案设计；设备码修复已实现，原生 OAuth 登录尚未实现
- 相关提交：`9298501 fix: 避免 GitHub CLI 登录误用旧设备码`

---

## 1. 问题复盘

### 1.1 设备码提示 “couldn't find anything”

**现象**

GitHub 设备登录页返回：

```text
Uh oh, we couldn't find anything
Please make sure you entered the user code correctly.
```

**根因**

旧实现直接轮询系统剪贴板：

- 启动 `gh auth login` 前后没有快照剪贴板。
- 剪贴板里如果还留着上一次登录的 `XXXX-XXXX`，会在 `gh` 写入新代码之前被读到。
- 前端、后端、`gh` 还会各自打开设备页，用户容易在旧页面填旧代码。
- GitHub 设备码约 15 分钟过期，过期/已使用都会报这个错。

**已实现修复**

- 启动 `gh` 前快照剪贴板，只接受登录开始后新出现的代码。
- 把 `gh` 的 stdout/stderr 写到临时日志，优先从当前进程输出解析设备码。
- 移除后端重复打开设备页的动作。
- 增加“打开 GitHub 设备页”入口和 15 分钟有效期提示。
- 增加旧代码忽略、新代码接受、当前 gh 输出解析等测试。

涉及文件：

- [`commands/gh_cli.rs`](../app/src-tauri/src/commands/gh_cli.rs)
- [`Settings.shared.tsx`](../app/src/pages/Settings.shared.tsx)
- [`zh.json`](../app/src/locales/zh.json)
- [`en.json`](../app/src/locales/en.json)

**仍存在的限制**

即使设备码正确，如果 `gh` 写不进配置目录，浏览器授权成功也不会变成已登录。见下一节。

---

### 1.2 浏览器显示 “Congratulations, you're all set!” 但 Keymaster 仍未登录

**现象**

- GitHub 授权页提示成功。
- Keymaster 的 GitHub CLI 状态一直是“已安装，未登录”。
- 终端执行 `gh auth status` 也提示未登录。

**根因**

macOS 上 `gh` 需要写：

```text
~/.config/gh/hosts.yml
```

但当前机器：

```text
/Users/tutu/.config   root:staff   drwxr-xr-x
```

`~/.config` 属于 root，普通用户无法创建 `~/.config/gh`，因此：

- 浏览器授权成功；
- `gh` 保存 token/hosts 配置失败；
- 钥匙串里即使有旧的 `gh:github.com` 条目，缺少 `hosts.yml` 时 `gh auth status` 仍会判定未登录。

**处理**

```bash
sudo chown -R "$(id -u):$(id -g)" ~/.config
```

验证：

```bash
ls -ld ~/.config
# 应显示当前用户所有

~/.local/bin/gh auth status --hostname github.com
```

修复后需要重新走一次设备登录；旧 token/旧设备码不能继续使用。

**应用侧应补的防护**

1. 登录前检查 `GH_CONFIG_DIR` 或 `~/.config` 是否可写；不可写时直接提示上述 `chown` 命令。
2. 保留 gh 登录日志；gh 非零退出时把 stderr 摘要展示给用户。
3. 不要只依赖“浏览器成功”判断，最终以 `gh auth status` 为准。

---

### 1.3 macOS 反复要求“文稿”访问权限

**现象**

每次重启/重新运行 Keymaster，macOS 都弹窗要求访问“文稿”文件夹。

**原因**

1. 工作空间位于：

   ```text
   /Users/tutu/Documents/gitKeyMasterWorkSpace
   ```

   应用启动会直接访问 `~/Documents`，属于 macOS TCC 的“文稿”保护范围。

2. 当前构建是 ad-hoc 签名：

   ```text
   Signature=adhoc
   Identifier=app
   Info.plist=not bound
   ```

   TCC 把授权绑定到代码签名身份；ad-hoc 构建的 cdhash 在每次重新构建/覆盖时变化，系统会当成新应用重新询问。

3. `Info.plist` 缺少文件夹用途说明：

   - `NSDocumentsFolderUsageDescription`
   - `NSDesktopFolderUsageDescription`
   - `NSDownloadsFolderUsageDescription`
   - `NSRemovableVolumesUsageDescription`

4. 如果应用从 DMG、下载目录或临时目录启动，App Translocation 会使用随机路径，也会导致授权不继承。

**处理方向**

- 正式分发：Developer ID 签名 + Hardened Runtime + 公证。
- 本地开发：使用持久的自签名 Code Signing 证书，配置 Tauri `signingIdentity`，不要用自动 ad-hoc。
- 固定安装到 `/Applications`，不要从 DMG/下载目录/临时目录运行。
- 补 `Info.plist` 文件夹用途说明。
- 需要时重置一次授权：

  ```bash
  tccutil reset SystemPolicyDocumentsFolder com.jeck.gitkeymaster
  ```

**补充**

v1.13.1 已把配置根目录从临时目录改到 `~/Library/Application Support/git-keymaster`（见 [`identity.rs`](../app/src-tauri/src/identity.rs) 的 `resolve_config_base`），因此“重启后配置丢失、重新选工作空间”不再是主要原因；剩余问题主要是签名身份与 Documents 位置。

---

## 2. 其他软件如何处理 GitHub 授权

成熟桌面 Git 客户端通常不解析 `gh auth login` 的输出，也不从剪贴板猜设备码。

### 2.1 自建 GitHub OAuth（GitHub Desktop、VS Code、GitKraken、Fork、Tower 等）

典型做法：

- 注册自己的 GitHub OAuth App / GitHub App。
- 使用浏览器回调（loopback + PKCE）或 Device Flow。
- token 存系统钥匙串（macOS Keychain / Windows Credential Manager / Linux Secret Service）。
- 配置 git credential helper，让终端 Git 也能用。
- `gh` 只是可选集成，不是登录前提。

优点：登录体验稳定，不依赖 gh 的交互和版本。
缺点：需要维护 OAuth App，token 安全和 scope 要自己负责。

### 2.2 复用 gh，但用 PTY/终端

适合“gh 包装器”类工具：

- 在应用内起伪终端跑 `gh auth login`。
- 读取 gh 正常输出的 one-time code。
- 或者让用户自己到终端登录，应用只读 `gh auth status`。
- 用户完成后，用 `gh auth status` / `gh auth token` 同步状态。

优点：不需要 OAuth App，token 由 gh 管理。
缺点：依赖 gh 安装、版本、配置目录和终端行为。

### 2.3 不推荐：剪贴板/日志文本猜测

当前 v1.13.1 的实现已经比旧版稳，但本质上仍是“从 gh 的交互输出猜代码”。

问题：

- 剪贴板可能被其他程序覆盖或残留旧代码。
- gh 的提示文案/输出目标可能随版本变化。
- 无法可靠获取 gh 失败原因。
- 多显示器/多浏览器标签容易混淆。

**结论：长期应改成自建 Device Flow，或至少改成 PTY 读取，不再依赖剪贴板。**

---

## 3. 推荐最终方案：自建 GitHub Device Flow + 同步给 gh

### 3.1 为什么选它

- 不需要 Apple 开发者账号。
- 不需要 gh 有 TTY，不需要解析 gh 输出。
- 设备码、有效期、取消、慢速轮询都由应用控制。
- token 存 Keychain，不经过 Keymaster 后端。
- 登录成功后再把 token 交给 `gh`，终端/Cursor 继续用 gh。

### 3.2 注册 GitHub OAuth App

1. GitHub → Settings → Developer settings → OAuth Apps → New OAuth App。
2. 填写：
   - Application name：`御钥师` / `Git Keymaster`
   - Homepage URL：项目主页
   - Authorization callback URL：`http://127.0.0.1`（Device Flow 不使用回调，但表单必填）
3. 勾选 **Enable Device Flow**。
4. 记录 **Client ID**。

说明：

- Client ID 是公开信息，可以内置于客户端。
- Device Flow 不需要 client secret。
- **不要把 client secret 打进客户端**；如果以后使用授权码流程，secret 只能放服务端。

### 3.3 登录流程

```text
Keymaster
  │
  ├─ POST https://github.com/login/device/code
  │    client_id=...
  │    scope=repo read:org gist
  │
  ├─ 显示 user_code；打开 https://github.com/login/device
  │
  ├─ 按 interval 轮询：
  │    POST https://github.com/login/oauth/access_token
  │    client_id=...
  │    device_code=...
  │    grant_type=urn:ietf:params:oauth:grant-type:device_code
  │    Accept: application/json
  │
  ├─ 处理 authorization_pending / slow_down / expired_token / access_denied
  │
  ├─ 拿到 access_token
  │    → 存系统钥匙串
  │
  └─ 同步给 gh：
       printf '%s' "$TOKEN" | gh auth login --with-token --hostname github.com
       gh auth setup-git
       gh auth status --hostname github.com
```

### 3.4 token 存储

- macOS：Keychain
- Windows：Credential Manager
- Linux：Secret Service

要求：

- 不写 `config.json`。
- 不写日志、不发给遥测。
- 使用后 `zeroize`。
- 退出登录时同时删除 Keychain 条目并执行 `gh auth logout`。
- 不要运营收集 token 的后端；Device Flow 在客户端完成，token 不经过服务器。

### 3.5 同步给 gh

```bash
printf '%s' "$TOKEN" | gh auth login --with-token --hostname github.com
gh auth setup-git
gh auth status --hostname github.com
```

注意：

- `gh auth login --with-token` 本身不会弹出 TTY 交互，适合 GUI 应用。
- 前提是 `~/.config`（或 `GH_CONFIG_DIR`）可写；否则同样会失败。
- 同步成功后，Keymaster 只需轮询 `gh auth status`，不再解析设备码。

### 3.6 降级方案

如果暂时不能注册 OAuth App：

- 用 `portable-pty` 在应用内跑 `gh auth login`，解析 PTY 输出中的 one-time code。
- 不读剪贴板。
- 保留 gh 日志，失败时展示 stderr。
- 仍然要保证 `~/.config` 可写。

PTY 方案可以作为过渡，但长期不如自建 Device Flow 稳定。

---

## 4. 没有 Apple 开发者账号可以吗？

**可以。**

GitHub OAuth Device Flow 是 GitHub 侧的机制，和 Apple 开发者账号无关。

不需要 Apple Developer Program 的部分：

- 创建 GitHub OAuth App
- Device Flow 登录
- macOS Keychain 存储 token
- `gh auth login --with-token` 同步
- 开发调试

Apple 开发者账号主要影响：

- Developer ID 签名
- notarization（公证）
- Gatekeeper 首次打开体验
- TCC 授权跨更新持久化

没有 Apple 账号时，可以：

- 本地开发用自签名 Code Signing 证书（免费，Keychain Access 可创建），保持稳定签名身份。
- 正式分发前再决定是否申请 Developer ID；不影响 OAuth 功能本身。

**结论：OAuth 登录方案不需要苹果开发者账号；TCC/公证是另一个独立问题。**

---

## 5. OAuth App 公开给其他用户的安全风险

### 5.1 不会发生什么

- Client ID 泄露不会让别人登录你的 GitHub 账号。
- Client ID 不是密钥；GitHub CLI、VS Code 等桌面应用的 Client ID 都是公开的。
- 别人不能读取已经发给用户的 token；token 发给发起轮询的客户端。

### 5.2 真正的风险

| 风险 | 说明 | 严重度 |
|---|---|---|
| Client ID 被其他应用复用 | 别人可用你的 Client ID 发起 Device Flow，授权页显示你的应用名，可能钓鱼/冒名；GitHub 可能限流或封禁 | 中 |
| Device Code 钓鱼 | 攻击者生成设备码诱导用户输入；用户授权后 token 落到攻击者手里 | 中 |
| scope 过大 | `repo` 可读写用户全部私有仓库；token 泄露后果严重 | 高 |
| token 存储不当 | 写日志/配置文件/明文，用户机器被入侵时被盗 | 高 |
| 后端收集 token | 服务端被攻破会影响所有用户 | 高 |
| 客户端被篡改 | 用户下载到被改过的安装包，token 被窃取 | 中 |
| 限流/滥用 | 别人用你的 Client ID 大量请求设备码，影响正常用户 | 低到中 |

### 5.3 缓解措施

1. **不内置 client secret**：Device Flow 不需要 secret。
2. **最小 scope**：发布 Release 至少需要 `repo`；不要申请 `admin:org`、`delete_repo` 等。
3. **token 只进 Keychain**：不写配置/日志/遥测。
4. **不做 token 后端**：客户端直接完成 Device Flow。
5. **公开分发时做 OAuth App 验证**：减少未验证警告，也便于被冒用时识别/举报。
6. **监控限流和滥用**：必要时 revoke 全部 token 或删除应用。
7. **发布包完整性**：至少使用稳定的本地签名；正式分发再补 Developer ID/公证。
8. **考虑 GitHub App**：如果未来需要更细粒度权限和短命 token，GitHub App + fine-grained permissions 比 OAuth App 的 `repo` 全量权限更安全。

### 5.4 Keymaster 的取舍

- 如果只自己用/小范围分发：自建 OAuth App + Device Flow + Keychain + 无后端，风险可控。
- 如果公开给大量用户：建议后续评估 GitHub App，或继续使用 gh 作为受信任的 OAuth 客户端（PTY 集成），减少自己维护 OAuth App 的责任。

---

## 6. 实施计划

### 阶段 1：原生 Device Flow（推荐）

新增：

- `app/src-tauri/src/github/device_flow.rs`
  - 请求 device code
  - 轮询 access token
  - 处理 pending/slow_down/expired/denied
- Keychain 存储模块（可复用/新增 `keyring` 依赖）
- Tauri 命令：
  - `github_device_start`
  - `github_device_poll` / `github_device_wait`
  - `github_sync_gh`
  - `github_logout`
- 前端设置页：
  - 显示 `user_code`、倒计时、取消、重试
  - 登录成功后显示账号
  - 失败时显示可操作错误

### 阶段 2：gh 同步与兼容

- 预检 `GH_CONFIG_DIR` / `~/.config` 可写。
- `gh auth login --with-token` + `gh auth setup-git`。
- 同步后轮询 `gh auth status`。
- 如果 gh 未安装：应用内仍可用 token 调 GitHub API，但提示“终端/Cursor 需要安装 gh”。
- PTY 方案作为 gh 路径的降级方案。

### 阶段 3：macOS 签名与权限

- `Info.plist` 补文件夹用途说明。
- 配置稳定签名身份；正式发布补 Developer ID + 公证。
- 文档写明 TCC 重置命令和固定安装路径要求。

### 验收标准

- 全新机器：无需 gh TTY，不读剪贴板，完成 GitHub 设备登录。
- 登录成功后：Keymaster 显示已登录；`gh auth status` 成功；终端 `git` 可用。
- 设备码过期、用户取消、网络失败、`slow_down` 都有明确提示。
- token 不出现在日志、配置文件和 IPC 返回值中。
- `~/.config` 不可写时，提示 `chown` 命令，而不是静默失败。
- 没有 Apple 开发者账号时，功能仍可完整使用（仅首次打开/分发体验受影响）。

---

## 7. 当前环境修复命令

```bash
# 1. 修复 gh 配置目录权限
sudo chown -R "$(id -u):$(id -g)" ~/.config

# 2. 验证
ls -ld ~/.config
~/.local/bin/gh auth status --hostname github.com

# 3. 需要时重置文稿授权
tccutil reset SystemPolicyDocumentsFolder com.jeck.gitkeymaster

# 4. 检查当前应用签名
codesign -dv --verbose=4 "/Applications/御钥师.app" 2>&1 | grep -E 'Identifier|Signature|CDHash'
```

---

## 8. 参考资料

- GitHub Device Flow 文档：<https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps#device-flow>
- GitHub CLI `auth login`：<https://cli.github.com/manual/gh_auth_login>
- Apple TCC / 文件与文件夹权限：<https://support.apple.com/guide/mac-help/control-access-to-files-and-folders-mchld5a35146/mac>
- Tauri macOS 签名与公证：<https://tauri.app/distribute/sign/macos/>

---

## 9. 结论

- 设备码误用旧代码：已在 v1.13.1 源码修复。
- `gh` 登录成功但 Keymaster 不更新：当前机器是 `~/.config` 权限问题，先 `chown`；应用应加配置目录预检。
- 反复请求“文稿”权限：ad-hoc 签名 + 工作空间在 Documents + 缺少用途说明；需稳定签名/固定路径/补 plist。
- 最终登录方案：Keymaster 自建 GitHub Device Flow，token 存 Keychain，再用 `gh auth login --with-token` 同步给 gh。
- 不需要 Apple 开发者账号；公开分发 OAuth App 的主要风险是滥用、钓鱼、scope 和 token 存储，需按第 5 节缓解。
