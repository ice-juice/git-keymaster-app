# Cloudflare 接入实现契约

2026-12-04，用户已批准实施与真实环境验证。本契约用于本次并行开发，所有 JSON 均为 camelCase。配置中秘密不得进入日志、进度快照或测试报告。

## 自动接入

- `cloudflare_setup_start({request}) -> CloudflareSetupStatus`
- `cloudflare_setup_status({taskId?: string}) -> CloudflareSetupStatus | null`
- `cloudflare_setup_continue({taskId, accountId?: string}) -> CloudflareSetupStatus`
- `cloudflare_setup_cancel({taskId}) -> CloudflareSetupStatus`
- `cloudflare_setup_result({taskId}) -> CloudflareSetupResult`

```ts
type CloudflareSetupRequest = {
  target: 'sync' | 'locker';
  storageMode: 'new' | 'reuseSync';
  bucketName: string;
  prefix: string;
  accountId?: string;
};
type CloudflareAccount = { id: string; name: string };
type CloudflareSetupStatus = {
  taskId: string;
  target: 'sync' | 'locker';
  storageMode: 'new' | 'reuseSync';
  phase: 'preparing_tools' | 'authorizing' | 'selecting_account' | 'checking_r2'
    | 'awaiting_r2_activation' | 'creating_bucket' | 'creating_credentials'
    | 'deploying_service' | 'verifying' | 'ready' | 'failed' | 'cancelled';
  running: boolean;
  accounts: CloudflareAccount[];
  accountId: string | null;
  bucketName: string;
  message: string;
  errorCode: string | null;
  error: string | null;
  activationUrl: string | null;
  canResume: boolean;
};
type CloudflareSetupResult = {
  taskId: string;
  target: 'sync' | 'locker';
  storageMode: 'new' | 'reuseSync';
  config: S3Config;
  worker: { baseUrl: string; sharedSecret: string } | null;
};
```

`S3Config` 复用现有 Endpoint/Bucket/Region/Prefix/accessKeyId/secretAccessKey 契约。创建成功不自动写云同步配置；结果单独返回给当前解锁会话，前端必须验证原工作空间和原草稿版本。寄存柜复用现有配置时，结果仅供独立连接保存，不回写云同步。

阶段状态由后端实际进度驱动。未开通时保持原 taskId，continue 重新检查同一账号，检查通过才创建资源。账号选择在 selecting_account 时通过 continue 的 accountId 提交。failed 仅在 canResume 时继续，cancel 不能伪装回滚已创建资源。任务结果及必要秘密加密暂存；状态接口无秘密。会话变化后拒绝跨空间结果获取或配置写入，重新解锁后的恢复重新校验上下文。

## 寄存柜连接

- `locker_storage_get() -> LockerStorageState`
- `locker_storage_save({config, mode, expectedRevision, worker?}) -> LockerStorageState`
- `locker_storage_test({config?, mode?}) ->` 后端具体探测结果（与前端协调）

`mode` 为 `reuseSync | independent`。返回状态至少包含 `config`（已保存 Secret 必须清空）、`hasSecret`、`source`（`sync | independent | legacy | none`）、`revision`、`canSwitch`、`blockedReason`、`reusableSync`（不含 Secret 的摘要）。保存时 `worker` 可选，形状与自动接入结果相同；提供时存储和服务在同一加密元数据事务中应用。

内部读取：`crate::commands::locker::effective_storage_config(state, &vault) -> Result<Option<S3Config>>`。独立配置保存不得调用 cloud sync 保存接口。共享源复用固定连接快照，已有关联寄存或恢复/清理记录时拒绝改变目标；仍允许修复同一目标凭据。独立连接加入已有加密云同步，不主动开启同步；部署管理凭据不参加同步。

## 当前实施边界

按用户“按升级方案落地实现”的指令，采用方案对换桶和多设备的推荐规则。真实云验证由根代理统一进行；使用任务专用命名的资源，复用现有登录授权，不覆盖现有用户业务资源。模拟未开通测试必须标为模拟；真实开通回流证据需要实际未开通状态与回程检查，不得由模拟冒充。
