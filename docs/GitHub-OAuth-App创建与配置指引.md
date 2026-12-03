# GitHub OAuth App 创建与配置指引

本指引用于御钥师的原生 GitHub 连接：应用内识别账号、导入组织、上传 SSH 公钥。终端 gh 继续独立登录。

功能已从`feat/native-github-oauth`合入dev/release，模拟流程测试已通过。项目OAuth App已创建并配置公开Client ID；后续构建可使用该标识继续真实授权验收。已经发布的1.14.0包仍未内置该ID，不能通过刷新页面启用。当前验证范围见[实施记录](native-github-oauth-implementation.md)。

## 1. 打开创建页面

登录准备管理该应用的 GitHub 账号，打开：

- [OAuth Apps 管理页](https://github.com/settings/developers)
- [直接创建 OAuth App](https://github.com/settings/applications/new)

手动路径：右上角头像 → Settings → Developer settings → OAuth Apps → New OAuth App。

请选择 **OAuth Apps**。本方案使用 OAuth App Device Flow，不需要创建 GitHub App，也不需要生成 PAT。

本地开发先创建测试用应用。正式分发建议使用单独的正式 OAuth App，由项目长期维护账号或组织管理；不要让测试应用与正式用户共享同一个 Client ID。

## 2. 填写注册表单

测试应用可以直接按下表填写：

| 页面字段 | 建议填写值 |
| --- | --- |
| Application name | `御钥师（开发测试）` |
| Homepage URL | `https://github.com/ice-juice/git-keymaster-app` |
| Application description | `御钥师本地 Git 多身份管理工具：连接 GitHub 账号、读取所属组织，并在用户确认后上传 SSH 公钥。` |
| Authorization callback URL | `http://127.0.0.1` |

Device Flow 不使用浏览器回调地址；这里填写 loopback 地址是满足 OAuth App 注册表单要求。无需启动本地回调服务器、配置公网域名或部署后端。

正式应用可以命名为 `御钥师 Git Keymaster`，Homepage URL 继续使用可信的项目主页。

点击 **Register application** 完成注册。

## 3. 启用 Device Flow

进入刚创建应用的设置页面，找到 **Enable Device Flow**，勾选并保存。如果创建页已经提供该选项，可以在创建时启用；保存后仍应回到应用详情确认它已开启。

未开启时，御钥师申请设备码可能收到 `device_flow_disabled`。这属于应用配置问题，重新安装 gh 或反复输入设备码不能解决。

## 4. 获取需要交给开发侧的信息

复制应用详情中的 **Client ID**。

你可以在当前会话直接发送：

```text
OAuth App 名称：御钥师（开发测试）
Client ID：这里填写实际值
Enable Device Flow：已启用并保存
用途：开发测试
```

Client ID 是公开的应用标识，可以内置客户端。不要发送 Client secret、PAT、设备兑换码或授权后得到的 access/refresh token。本方案的 Device Flow 及其刷新流程不需要把 client secret 打进安装包，也不需要为此生成新的 secret。

## 5. 御钥师中的 Client ID 配置约定

专项实现使用构建变量 `GKM_GITHUB_OAUTH_CLIENT_ID` 注入公开 Client ID，固定使用 GitHub 官方授权端点。它不通过业务页面让终端用户随意修改授权服务器或权限。

2026-12-03已登记项目应用`御钥师 Git Keymaster`，公开Client ID为`Ov23liL3jYSsAM832zTE`。正常发布工作流优先使用同名GitHub Actions仓库变量；变量为空时使用这个项目默认ID。本地开发仍按下述方式显式设置环境变量。既有1.14.0修复工作流保持其原始空ID，以保留已发布产物的复现条件。

本次已使用应用实际请求的`read:org write:public_key offline_access`调用GitHub官方设备码端点，确认Client ID被接受且Device Flow已启用；未完成用户授权、令牌兑换或刷新，未输出或保存设备码、用户码，也未获取账号token。这个检查不等同完整登录通过。浏览器仓库变量保存未获成功读回，因此采用上述公开默认值，不将变量表单填写描述为已保存。

Windows PowerShell 在项目的 `app` 目录运行开发版本时：

```powershell
$env:GKM_GITHUB_OAUTH_CLIENT_ID = '你的开发测试ClientID'
npm run tauri dev
```

macOS/Linux 的同等开发命令：

```bash
GKM_GITHUB_OAUTH_CLIENT_ID='你的开发测试ClientID' npm run tauri dev
```

正式构建使用正式应用的 Client ID，并运行项目正常的构建流程。该变量在 Rust 构建时读取；修改它后需要重新构建原生端，仅刷新网页不能更换已编译应用的 Client ID。不要把生产签名密钥与这个公开 ID 混为一谈。

未配置 Client ID 的包应明确显示“当前构建尚未配置 GitHub 登录”，不能使用其他产品的 Client ID 代替。

## 6. 权限与过期 token

创建应用时不需要为它申请 GitHub 全站管理员权限。御钥师在授权请求中声明：

| 参数 | 用途 |
| --- | --- |
| `read:org` | 读取当前账号可访问的所属组织 |
| `write:public_key` | 在用户明确操作时添加账号 SSH 公钥 |
| `offline_access` | 请求可过期的 access token 和可轮换的 refresh token |

不需要默认申请 `repo`、`gist`、`admin:org` 或 `admin:public_key`。上传的是 SSH 公钥，私钥留在本机保险库。

当前 GitHub 官方文档支持通过 `offline_access` 为单次登录请求可刷新凭据，因此初次测试无需先为整个 OAuth App 强制切换所有用户 token 的过期策略。不要在刷新功能尚未验收时贸然改变已有正式应用的全局过期设置。若页面提供过期 token 相关配置，保留设置截图或文字记录供联调核对，不需要提供任何 secret。

## 7. 接入完成后怎样测试

1. 启动使用测试 Client ID 构建的御钥师，打开专门用于验收的工作空间并解锁。
2. 在“GitHub 连接”中发起连接，查看本次设备码，打开 GitHub 官方设备授权页并完成授权。
3. 返回御钥师，核对显示的真实 GitHub 账号；确认后再保存连接。若浏览器选择了错误账号，取消该尝试并重新授权。
4. 测试组织查询；空列表可能代表没有可见组织，也可能与组织 OAuth App/SSO 策略有关，应结合应用错误状态判断。
5. 使用专用测试 SSH 公钥，核对目标账号和指纹后测试上传；在 GitHub 的 SSH keys 设置中确认结果。
6. 测试取消、重试、锁定、重启恢复、断网、凭据库拒绝和 token 刷新。不要只验证一次成功登录。
7. 检查终端原有 `gh auth status` 所示账号保持原状。原生 OAuth 不应替换 gh 的账号或凭据。

应用内“断开本机连接”清理的是御钥师在该设备上的连接。要撤销 GitHub 侧授权，请到 [Applications 设置](https://github.com/settings/applications) 的 **Authorized OAuth Apps** 中选择对应应用并撤销；这可能影响同一应用在其他设备上的连接。

## 8. 常见问题

| 表现 | 检查方式 |
| --- | --- |
| `device_flow_disabled` | 回到正确的 OAuth App，启用并保存 Enable Device Flow |
| `incorrect_client_credentials` | 检查 Client ID 是否复制完整、是否属于刚创建的 OAuth App，并重新构建原生端 |
| 应用仍提示未配置 Client ID | 确认变量在启动构建的同一终端设置；仅 `npm run dev` 只启动前端 |
| GitHub 显示设备码无效/过期 | 使用当前尝试新生成的设备码，不重复使用此前的码 |
| 授权成功但账号不是预期账号 | 在应用最终确认前取消；在浏览器切换 GitHub 账号后重新开始 |
| 个人账号登录正常但组织不可见 | 检查组织对 OAuth App 的限制和 SSO；不要直接增加 repo/admin scope |
| 系统凭据库不可用 | 按应用提示解锁/修复系统凭据服务；不选择明文保存来绕过 |

## 9. 官方参考

- [创建 OAuth App](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/creating-an-oauth-app)
- [OAuth App Device Flow 与 token 刷新](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps#device-flow)
- [OAuth scopes](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/scopes-for-oauth-apps)
- [GitHub SSH 公钥 API](https://docs.github.com/en/rest/users/keys#create-a-public-ssh-key-for-the-authenticated-user)

创建页面和功能名称可能随 GitHub 更新调整；以实际 OAuth App 的 Client ID、Device Flow 开关及官方接口响应为准。
