//! 领域模型：身份、密钥记录、机密集合、以及加密落盘的数据容器。

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

mod groups;
use groups::{merge_assignments, merge_groups};
pub use groups::{GroupAssignment, GroupTombstone};

mod serde_maps {
    use serde::ser::{SerializeMap, Serializer};
    use serde::Serialize;
    use std::collections::HashMap;

    /// HashMap 的 JSON 键序不稳定，会导致云端清单哈希每次推送后对不上。
    pub fn ordered_string_map<S: Serializer>(
        map: &HashMap<String, String>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        ordered_map(map, serializer)
    }

    pub fn ordered_account_secret_map<S: Serializer>(
        map: &HashMap<String, super::AccountSecret>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        ordered_map(map, serializer)
    }

    fn ordered_map<S: Serializer, V: Serialize>(
        map: &HashMap<String, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut items: Vec<_> = map.iter().collect();
        items.sort_by(|a, b| a.0.cmp(b.0));
        let mut ser = serializer.serialize_map(Some(items.len()))?;
        for (k, v) in items {
            ser.serialize_entry(k, v)?;
        }
        ser.end()
    }
}

/// 一把密钥的元数据（公开信息，可展示；私钥密文单独存 keys/<id>.enc）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KeyRecord {
    pub id: String,
    pub name: String,
    pub algorithm: String,
    pub fingerprint: String,
    pub public_openssh: String,
    pub bits: Option<u32>,
    pub has_passphrase: bool,
    /// 是否弱密钥（RSA < 2048）。
    pub weak: bool,
    pub source_path: Option<String>,
    /// 工作空间 `ssh-keys/` 下的密钥路径。库内与云端存 `%GAM_WORKSPACE%/ssh-keys/...`，
    /// 本机 OpenSSH 落盘时再展开成当前工作空间绝对路径。
    #[serde(default)]
    pub deployed_path: Option<String>,
    pub imported_at: String,
    /// 未挂接时的密钥标签：`git` / `server` / `export`。
    /// 有身份引用这把钥匙后，分组以身份为准，此字段不再参与分组。旧数据缺省为空。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub purpose_intent: String,
}

/// 一个 Git 身份。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub host_alias: String,
    pub real_host: String,
    pub user: String,
    pub email: Option<String>,
    pub git_user_name: Option<String>,
    pub key_id: Option<String>,
    /// 归属标识（owner 前缀，支持通配 `vortaq-*`）。M5 使用。
    pub owners: Vec<String>,
    /// 严格模式：私钥仅存 agent，磁盘只留 .pub。
    pub strict_mode: bool,
    /// 最近一次编辑时间（RFC3339），多端合并时较新的覆盖较旧的。
    #[serde(default)]
    pub updated_at: String,
}

/// 纳入程序统一管理的本地 Git 仓库。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ManagedRepo {
    pub id: String,
    pub path: String,
    pub name: String,
    pub remote_url: Option<String>,
    pub identity_id: Option<String>,
    pub added_at: String,
    /// scan | clone | init | addRemote | manual
    pub source: String,
    /// 登记该仓库的本机安装实例。空值表示升级前的旧记录。
    #[serde(default)]
    pub machine_id: String,
}

/// 加密落盘的元数据容器（data/identities.enc）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VaultData {
    pub identities: Vec<Identity>,
    pub keys: Vec<KeyRecord>,
    /// 自动学习的克隆历史：owner(小写) → identity_id。
    #[serde(default, serialize_with = "serde_maps::ordered_string_map")]
    pub clone_history: HashMap<String, String>,
    /// 已登记的本地仓库。
    #[serde(default)]
    pub repos: Vec<ManagedRepo>,
    /// 已删除身份：id → 删除时间。多端拉取时用于真正去掉对端已删的身份。
    #[serde(default, serialize_with = "serde_maps::ordered_string_map")]
    pub deleted_identities: HashMap<String, String>,
    /// 已删除仓库：id → 删除时间。避免云端旧快照把本机刚移除的登记合并回来。
    #[serde(default, serialize_with = "serde_maps::ordered_string_map")]
    pub deleted_repos: HashMap<String, String>,
    /// 已删除密钥：id → 删除时间。云端旧快照不能把刚删掉的钥匙合并回来。
    #[serde(default, serialize_with = "serde_maps::ordered_string_map")]
    pub deleted_keys: HashMap<String, String>,
}

/// 机密集合（data/secrets.enc）——容器本身不跨 IPC。
/// 云同步 Secret Key / 代理密码经设置页 IPC 在已解锁时回填，锁定后清出内存。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Secrets {
    /// keyId -> 私钥口令。
    #[serde(serialize_with = "serde_maps::ordered_string_map")]
    pub key_passphrases: HashMap<String, String>,
    /// GitHub PAT。
    pub github_pat: Option<String>,
    /// GitLab PAT。
    #[serde(default)]
    pub gitlab_pat: Option<String>,
    /// Gitee PAT。
    #[serde(default)]
    pub gitee_pat: Option<String>,
    /// totpId -> Base32 种子。
    #[serde(default, serialize_with = "serde_maps::ordered_string_map")]
    pub totp_seeds: HashMap<String, String>,
    /// accountId -> 密码与历史。
    #[serde(default, serialize_with = "serde_maps::ordered_account_secret_map")]
    pub account_secrets: HashMap<String, AccountSecret>,
    /// S3/R2 Secret Access Key。不进本机 config.json：锁定/退出动不到那份明文。
    #[serde(default)]
    pub cloud_sync_secret_access_key: Option<String>,
    /// 网络代理密码。同样只进保险库信封。
    #[serde(default)]
    pub network_proxy_password: Option<String>,
    /// 文件寄存柜分享服务地址。跟着机密同步，方便同一账号的其他设备生成分享链接。
    #[serde(default)]
    pub locker_worker_base_url: Option<String>,
    /// 上次一键部署得到的 workers.dev 地址，与当前使用的地址分开。跟着机密同步。
    #[serde(default)]
    pub locker_worker_workers_dev_url: Option<String>,
    /// 文件寄存柜分享服务共享密钥。只进已加密的 secrets，不进本机明文配置。
    #[serde(default)]
    pub locker_worker_secret: Option<String>,
    /// A frozen locker connection, including its daily S3 credential. Synced only
    /// inside the encrypted secrets envelope; never a live alias of cloud_sync.
    #[serde(default)]
    pub locker_storage: Option<LockerStorageConfig>,
    /// Storage and Worker credentials are merged as one versioned connection.
    #[serde(default)]
    pub locker_connection_revision: Option<String>,
    #[serde(default)]
    pub locker_connection_updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LockerStorageConfig {
    pub config: crate::sync::s3::S3Config,
    /// `sync` denotes a copied snapshot, never an automatically following alias.
    pub source: String,
}

pub fn locker_connection_remote_wins(local: &Secrets, remote: &Secrets) -> bool {
    let Some(remote_revision) = remote.locker_connection_revision.as_deref() else { return false; };
    let Some(local_revision) = local.locker_connection_revision.as_deref() else { return true; };
    (remote.locker_connection_updated_at.as_deref().unwrap_or(""), remote_revision)
        > (local.locker_connection_updated_at.as_deref().unwrap_or(""), local_revision)
}

/// 一个 TOTP 条目（元数据；种子单独存 Secrets）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TotpEntry {
    pub id: String,
    pub issuer: String,
    pub account: String,
    pub note: Option<String>,
    pub url: Option<String>,
    pub group: Option<String>,
    pub algorithm: String,
    pub digits: u8,
    pub period: u32,
    pub icon: Option<String>,
    pub sort_order: i32,
    pub created_at: String,
    pub updated_at: String,
    /// 仅列表展示：种子是否还在 secrets 里。读盘时忽略，由 totp_list 现算后发给前端。
    #[serde(default, skip_deserializing)]
    pub has_seed: bool,
}

/// 一个隐私账号（元数据；密码单独存 Secrets）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountEntry {
    pub id: String,
    pub platform: String,
    pub username: String,
    pub display_name: Option<String>,
    pub url: Option<String>,
    pub note: Option<String>,
    pub group: Option<String>,
    pub tags: Vec<String>,
    pub icon: Option<String>,
    pub pinned: bool,
    pub sort_order: i32,
    pub totp_ref: Option<String>,
    pub last_used_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    /// 仅列表展示：密码是否还在 secrets 里。读盘时忽略，由账号列表现算后发给前端。
    #[serde(default, skip_deserializing)]
    pub has_password: bool,
    /// 仅列表展示：自定义字段键名（不含值）。读盘时忽略，由账号列表现算后发给前端。
    #[serde(default, skip_deserializing)]
    pub extra_field_keys: Vec<String>,
    /// 附件图片的内容哈希，按添加顺序保存。图片本体在加密 blob 里。
    #[serde(default)]
    pub image_hashes: Vec<String>,
}

/// 分组元数据。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GroupMeta {
    pub name: String,
    pub color: Option<String>,
    pub sort_order: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub updated_at: String,
}

/// 保存分组表时，把条目上的旧分组名改成新名或清空（未分组）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GroupRemap {
    pub from: String,
    pub to: Option<String>,
}

pub fn remap_entry_group(current: &mut Option<String>, remap: &GroupRemap) {
    let from = remap.from.trim();
    if from.is_empty() {
        return;
    }
    if current.as_deref() == Some(from) {
        *current = remap
            .to
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
    }
}

/// data/totp.enc
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TotpData {
    pub entries: Vec<TotpEntry>,
    pub groups: Vec<GroupMeta>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub deleted_groups: std::collections::BTreeMap<String, GroupTombstone>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub group_assignments: std::collections::BTreeMap<String, GroupAssignment>,
    #[serde(default, serialize_with = "serde_maps::ordered_string_map")]
    pub deleted_entries: HashMap<String, String>,
    /// Explicit decisions, encrypted with metadata and propagated to other devices.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub seed_resolutions: std::collections::BTreeSet<TotpSeedResolution>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub struct TotpSeedResolution {
    pub id: String,
    pub selected_seed: String,
    pub superseded_version: String,
}

/// data/accounts.enc
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AccountData {
    pub entries: Vec<AccountEntry>,
    pub groups: Vec<GroupMeta>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub deleted_groups: std::collections::BTreeMap<String, GroupTombstone>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub group_assignments: std::collections::BTreeMap<String, GroupAssignment>,
    #[serde(default, serialize_with = "serde_maps::ordered_string_map")]
    pub deleted_entries: HashMap<String, String>,
}

/// 保险库条目下的单个附件（内容寻址 blob）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileAttachment {
    pub id: String,
    pub original_name: String,
    pub mime: Option<String>,
    pub size: u64,
    pub sha256: String,
}

/// 文件保险库条目（元数据；密文内容按 sha256 存入内容寻址 blob 库）。
///
/// `original_name` / `mime` / `size` / `sha256` 是摘要字段：多附件时
/// `size` 为总和，其余取第一份，便于兼容旧客户端与检索。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub id: String,
    pub name: String,
    pub original_name: String,
    pub mime: Option<String>,
    pub size: u64,
    pub sha256: String,
    #[serde(default)]
    pub attachments: Vec<FileAttachment>,
    pub group: Option<String>,
    pub note: Option<String>,
    pub icon: Option<String>,
    pub sort_order: i32,
    pub created_at: String,
    pub updated_at: String,
}

impl FileEntry {
    /// 旧数据只有顶层 sha256、没有 attachments 时，合成一份附件。
    pub fn resolved_attachments(&self) -> Vec<FileAttachment> {
        if !self.attachments.is_empty() {
            return self.attachments.clone();
        }
        if self.sha256.is_empty() {
            return Vec::new();
        }
        vec![FileAttachment {
            id: self.sha256.clone(),
            original_name: self.original_name.clone(),
            mime: self.mime.clone(),
            size: self.size,
            sha256: self.sha256.clone(),
        }]
    }

    pub fn blob_hashes(&self) -> Vec<String> {
        if !self.attachments.is_empty() {
            return self
                .attachments
                .iter()
                .filter(|a| !a.sha256.is_empty())
                .map(|a| a.sha256.clone())
                .collect();
        }
        if self.sha256.is_empty() {
            Vec::new()
        } else {
            vec![self.sha256.clone()]
        }
    }

    pub fn total_size(&self) -> u64 {
        if !self.attachments.is_empty() {
            self.attachments
                .iter()
                .map(|a| a.size)
                .fold(0u64, |a, b| a.saturating_add(b))
        } else {
            self.size
        }
    }

    /// 把 attachments 写回摘要字段；空 attachments 且无旧 sha256 时保持为空。
    pub fn sync_summary(&mut self) {
        if self.attachments.is_empty() {
            return;
        }
        self.size = self.total_size();
        if let Some(first) = self.attachments.first() {
            self.original_name = if self.attachments.len() == 1 {
                first.original_name.clone()
            } else {
                self.attachments
                    .iter()
                    .map(|a| a.original_name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            self.mime = first.mime.clone();
            self.sha256 = first.sha256.clone();
        }
    }
}

/// data/files.enc
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FileData {
    pub entries: Vec<FileEntry>,
    pub groups: Vec<GroupMeta>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub deleted_groups: std::collections::BTreeMap<String, GroupTombstone>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub group_assignments: std::collections::BTreeMap<String, GroupAssignment>,
    #[serde(default, serialize_with = "serde_maps::ordered_string_map")]
    pub deleted_entries: HashMap<String, String>,
}

/// 备忘录条目（元数据；正文与图片单独加密）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NoteEntry {
    pub id: String,
    pub title: String,
    pub format: String,
    pub group: Option<String>,
    pub tags: Vec<String>,
    pub icon: Option<String>,
    pub pinned: bool,
    pub sort_order: i32,
    pub excerpt: Option<String>,
    pub body_sha256: String,
    pub asset_hashes: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// data/notes.enc
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct NoteData {
    pub entries: Vec<NoteEntry>,
    pub groups: Vec<GroupMeta>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub deleted_groups: std::collections::BTreeMap<String, GroupTombstone>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub group_assignments: std::collections::BTreeMap<String, GroupAssignment>,
    #[serde(default, serialize_with = "serde_maps::ordered_string_map")]
    pub deleted_entries: HashMap<String, String>,
}

/// 已分享项的短链登记。CK 不在这里，只在生成链接时从 wrap_self 解出来。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ShareMeta {
    pub slug: String,
    pub registered_at: String,
}

/// 寄存项（元数据；文件字节以随机 CK 加密后存 R2）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LockerEntry {
    pub id: String,
    pub name: String,
    pub original_name: String,
    #[serde(default)]
    pub mime: Option<String>,
    pub size: u64,
    pub object_name: String,
    pub pickup_code: String,
    pub code_hash: String,
    pub wrap_self: String,
    pub created_at: String,
    #[serde(default)]
    pub expire_at: Option<String>,
    #[serde(default)]
    pub max_pulls: Option<u32>,
    #[serde(default)]
    pub pulls_left: Option<u32>,
    #[serde(default)]
    pub share: Option<ShareMeta>,
    /// V2 authority binding is independent of an optional public sharing alias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<LockerService>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_binding: Option<LockerStorageBinding>,
    #[serde(default)]
    pub share_requested: bool,
    #[serde(default)]
    pub share_stopped: bool,
    #[serde(default)]
    pub share_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LockerStorageBinding {
    pub endpoint: String,
    pub bucket: String,
    pub region: String,
    pub prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LockerService {
    pub base_url: String,
    pub version: String,
    #[serde(default)]
    pub origin: Option<String>,
}

/// data/locker.enc
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LockerData {
    pub entries: Vec<LockerEntry>,
    #[serde(default, serialize_with = "serde_maps::ordered_string_map")]
    pub deleted_entries: HashMap<String, String>,
}

/// 每类二维码历史在本地界面上的上限。超出后丢掉最旧的，并打确定性墓碑，避免多端来回把被裁掉的记录写回来。
pub const QR_HISTORY_LIMIT: usize = 80;
/// 原文上限。二维码图片由原文重建，不进同步载荷。
pub const QR_HISTORY_TEXT_MAX: usize = 256 * 1024;

/// 扫描记录与生成记录分开存放。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrHistoryKind {
    Scan,
    Generate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrHistoryWriteError {
    Empty,
    TooLong,
}

/// 一条二维码历史。`text` 是复制与重新绘制二维码所需的原文，不保存图片。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct QrHistoryEntry {
    pub id: String,
    pub text: String,
    /// Unix 毫秒，界面展示用。
    pub at: i64,
    /// RFC3339，多端合并时较新的覆盖较旧的。
    pub updated_at: String,
}

/// data/qr-history.enc，云端对象 `data/qr-history.json`。
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct QrHistoryData {
    #[serde(default)]
    pub scans: Vec<QrHistoryEntry>,
    #[serde(default)]
    pub generations: Vec<QrHistoryEntry>,
    #[serde(default, serialize_with = "serde_maps::ordered_string_map")]
    pub deleted_scans: HashMap<String, String>,
    #[serde(default, serialize_with = "serde_maps::ordered_string_map")]
    pub deleted_generations: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountSecret {
    pub password: String,
    #[serde(default)]
    pub extra_fields: HashMap<String, String>,
    #[serde(default)]
    pub history: Vec<PasswordHistoryItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PasswordHistoryItem {
    pub password: String,
    pub replaced_at: String,
}

/// 多端合并：身份按 `updated_at` 取较新；墓碑用于传播删除；仓库并集，但尊重删除墓碑。
pub fn merge_vault_data(local: VaultData, remote: VaultData) -> VaultData {
    let mut deleted = local.deleted_identities;
    for (id, ts) in remote.deleted_identities {
        match deleted.get(&id) {
            Some(old) if old >= &ts => {}
            _ => {
                deleted.insert(id, ts);
            }
        }
    }

    let mut deleted_repos = local.deleted_repos;
    for (id, ts) in remote.deleted_repos {
        match deleted_repos.get(&id) {
            Some(old) if old >= &ts => {}
            _ => {
                deleted_repos.insert(id, ts);
            }
        }
    }

    let deleted_keys = merge_tombstones(local.deleted_keys, remote.deleted_keys);

    let mut identities: HashMap<String, Identity> = HashMap::new();
    for item in local.identities {
        identities.insert(item.id.clone(), item);
    }
    for item in remote.identities {
        match identities.get(&item.id) {
            Some(local_item) if timestamp_newer_or_eq(&local_item.updated_at, &item.updated_at) => {}
            _ => {
                identities.insert(item.id.clone(), item);
            }
        }
    }
    let identities: Vec<Identity> = identities
        .into_values()
        .filter(|item| match deleted.get(&item.id) {
            Some(ts) if timestamp_newer_or_eq(ts, &item.updated_at) => false,
            _ => true,
        })
        .collect();

    let mut keys: HashMap<String, KeyRecord> = HashMap::new();
    for item in local.keys {
        if deleted_keys.contains_key(&item.id) {
            continue;
        }
        keys.insert(item.id.clone(), item);
    }
    for item in remote.keys {
        if deleted_keys.contains_key(&item.id) {
            continue;
        }
        match keys.get(&item.id) {
            Some(local_item) if local_item.imported_at >= item.imported_at => {}
            _ => {
                keys.insert(item.id.clone(), item);
            }
        }
    }

    let mut repos = local.repos;
    repos.retain(|r| !deleted_repos.contains_key(&r.id));
    for repo in remote.repos {
        if deleted_repos.contains_key(&repo.id) {
            continue;
        }
        if !repos.iter().any(|r| r.id == repo.id) {
            repos.push(repo);
        }
    }

    let mut clone_history = local.clone_history;
    for (k, v) in remote.clone_history {
        clone_history.entry(k).or_insert(v);
    }

    VaultData {
        identities,
        keys: keys.into_values().collect(),
        clone_history,
        repos,
        deleted_identities: deleted,
        deleted_repos,
        deleted_keys,
    }
}

/// 把本地尚未打戳、且目录仍在的旧仓库记到当前机器。
/// 换机拉下来的失效路径保持无归属，随后会被 `keep_repos_for_machine` 丢掉且不打墓碑。
pub fn claim_unowned_repos(data: &mut VaultData, machine_id: &str) -> bool {
    let mut changed = false;
    for repo in &mut data.repos {
        if repo.machine_id.trim().is_empty() && std::path::Path::new(&repo.path).is_dir() {
            repo.machine_id = machine_id.to_string();
            changed = true;
        }
    }
    changed
}

/// 本机库只保留当前机器的仓库，外机路径不落本地。
pub fn keep_repos_for_machine(data: &mut VaultData, machine_id: &str) -> bool {
    let before = data.repos.len();
    data.repos.retain(|repo| repo.machine_id == machine_id);
    data.repos.len() != before
}

/// 恢复向导勾选「恢复仓库」时：把云端仓库改盖成本机归属。
pub fn adopt_repos_as_machine(data: &mut VaultData, remote: &VaultData, machine_id: &str) {
    for mut repo in remote.repos.clone() {
        if data.deleted_repos.contains_key(&repo.id) {
            continue;
        }
        repo.machine_id = machine_id.to_string();
        if let Some(existing) = data.repos.iter_mut().find(|item| item.id == repo.id) {
            *existing = repo;
        } else {
            data.repos.push(repo);
        }
    }
}

/// 推送时把本机仓库嵌回云端全集，保留其他机器的登记，避免互相覆盖。
pub fn compose_cloud_repos(local: &VaultData, remote: &VaultData, machine_id: &str) -> (Vec<ManagedRepo>, HashMap<String, String>) {
    let mut deleted = local.deleted_repos.clone();
    for (id, ts) in &remote.deleted_repos {
        match deleted.get(id) {
            Some(old) if old >= ts => {}
            _ => {
                deleted.insert(id.clone(), ts.clone());
            }
        }
    }
    let local_ids: std::collections::HashSet<&str> =
        local.repos.iter().map(|repo| repo.id.as_str()).collect();
    let mut repos: Vec<ManagedRepo> = remote
        .repos
        .iter()
        .filter(|repo| {
            if deleted.contains_key(&repo.id) {
                return false;
            }
            if repo.machine_id == machine_id {
                return false;
            }
            if repo.machine_id.trim().is_empty() && local_ids.contains(repo.id.as_str()) {
                return false;
            }
            true
        })
        .cloned()
        .collect();
    for repo in &local.repos {
        if repo.machine_id == machine_id && !deleted.contains_key(&repo.id) {
            repos.retain(|item| item.id != repo.id);
            repos.push(repo.clone());
        }
    }
    (repos, deleted)
}

fn merge_tombstones(mut a: HashMap<String, String>, b: HashMap<String, String>) -> HashMap<String, String> {
    for (id, ts) in b {
        match a.get(&id) {
            Some(old) if old >= &ts => {}
            _ => {
                a.insert(id, ts);
            }
        }
    }
    a
}

#[cfg(test)]
mod group_sync_tests;

/// TOTP 条目和分组按修改版本合并，墓碑传播删除及重命名。
pub fn merge_totp_data(local: TotpData, remote: TotpData) -> TotpData {
    let group_assignments = merge_assignments(local.group_assignments, remote.group_assignments);
    let (groups, deleted_groups) = merge_groups(
        local.groups, remote.groups, local.deleted_groups, remote.deleted_groups,
    );
    let deleted = merge_tombstones(local.deleted_entries, remote.deleted_entries);
    let mut entries: HashMap<String, TotpEntry> = HashMap::new();
    for item in local.entries {
        entries.insert(item.id.clone(), item);
    }
    for item in remote.entries {
        match entries.get(&item.id) {
            Some(local_item) if timestamp_newer_or_eq(&local_item.updated_at, &item.updated_at) => {}
            _ => {
                entries.insert(item.id.clone(), item);
            }
        }
    }
    let entries: Vec<TotpEntry> = entries
        .into_values()
        .filter(|item| match deleted.get(&item.id) {
            Some(ts) if timestamp_newer_or_eq(ts, &item.updated_at) => false,
            _ => true,
        })
        .collect();
    let mut merged = TotpData {
        entries,
        groups,
        deleted_groups,
        group_assignments,
        deleted_entries: deleted,
        seed_resolutions: local.seed_resolutions.union(&remote.seed_resolutions).cloned().collect(),
    };
    merged.reconcile_group_references();
    merged
}

/// 账号条目按 updated_at 取新，墓碑传播删除。
pub fn merge_account_data(local: AccountData, remote: AccountData) -> AccountData {
    let group_assignments = merge_assignments(local.group_assignments, remote.group_assignments);
    let (groups, deleted_groups) = merge_groups(
        local.groups, remote.groups, local.deleted_groups, remote.deleted_groups,
    );
    let deleted = merge_tombstones(local.deleted_entries, remote.deleted_entries);
    let mut entries: HashMap<String, AccountEntry> = HashMap::new();
    for item in local.entries {
        entries.insert(item.id.clone(), item);
    }
    for item in remote.entries {
        match entries.get(&item.id) {
            Some(local_item) if timestamp_newer_or_eq(&local_item.updated_at, &item.updated_at) => {}
            _ => {
                entries.insert(item.id.clone(), item);
            }
        }
    }
    let entries: Vec<AccountEntry> = entries
        .into_values()
        .filter(|item| match deleted.get(&item.id) {
            Some(ts) if timestamp_newer_or_eq(ts, &item.updated_at) => false,
            _ => true,
        })
        .collect();
    let mut merged = AccountData {
        entries,
        groups,
        deleted_groups,
        group_assignments,
        deleted_entries: deleted,
    };
    merged.reconcile_group_references();
    merged
}

fn merge_named_entries<T, FGetId, FGetUpdated>(
    local_entries: Vec<T>,
    remote_entries: Vec<T>,
    deleted: &HashMap<String, String>,
    get_id: FGetId,
    get_updated: FGetUpdated,
) -> Vec<T>
where
    FGetId: Fn(&T) -> &str,
    FGetUpdated: Fn(&T) -> &str,
{
    let mut entries: HashMap<String, T> = HashMap::new();
    for item in local_entries {
        entries.insert(get_id(&item).to_string(), item);
    }
    for item in remote_entries {
        match entries.get(get_id(&item)) {
            Some(local_item) if timestamp_newer_or_eq(get_updated(local_item), get_updated(&item)) => {}
            _ => {
                entries.insert(get_id(&item).to_string(), item);
            }
        }
    }
    entries
        .into_values()
        .filter(|item| match deleted.get(get_id(item)) {
            Some(ts) if timestamp_newer_or_eq(ts, get_updated(item)) => false,
            _ => true,
        })
        .collect()
}

/// 文件保险库条目按 updated_at 取新，墓碑传播删除。
pub fn merge_file_data(local: FileData, remote: FileData) -> FileData {
    let group_assignments = merge_assignments(local.group_assignments, remote.group_assignments);
    let (groups, deleted_groups) = merge_groups(
        local.groups, remote.groups, local.deleted_groups, remote.deleted_groups,
    );
    let deleted = merge_tombstones(local.deleted_entries, remote.deleted_entries);
    let mut merged = FileData {
        entries: merge_named_entries(
            local.entries,
            remote.entries,
            &deleted,
            |e| e.id.as_str(),
            |e| e.updated_at.as_str(),
        ),
        groups,
        deleted_groups,
        group_assignments,
        deleted_entries: deleted,
    };
    merged.reconcile_group_references();
    merged
}

/// 剩余次数取更小的一侧。`None` 表示不限，有限次数比不限更严。
fn min_pulls_left(a: Option<u32>, b: Option<u32>) -> Option<u32> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn pick_share(a: Option<ShareMeta>, b: Option<ShareMeta>) -> Option<ShareMeta> {
    match (a, b) {
        (None, None) => None,
        (Some(s), None) | (None, Some(s)) => Some(s),
        (Some(a), Some(b)) => {
            if timestamp_newer_or_eq(&a.registered_at, &b.registered_at) {
                Some(a)
            } else {
                Some(b)
            }
        }
    }
}

fn merge_locker_entry(local: LockerEntry, remote: LockerEntry) -> LockerEntry {
    let local_newer = timestamp_newer_or_eq(&local.created_at, &remote.created_at);
    let (newer, older) = if local_newer { (local, remote) } else { (remote, local) };
    let pulls_left = min_pulls_left(newer.pulls_left, older.pulls_left);
    let share = pick_share(newer.share.clone(), older.share);
    let service = newer.service.clone().or(older.service);
    let storage_binding = newer.storage_binding.clone().or(older.storage_binding);
    LockerEntry {
        pulls_left,
        share,
        service,
        storage_binding,
        ..newer
    }
}

/// 寄存项按 created_at 取新，墓碑传播删除；`pulls_left` 取更小值。
pub fn merge_locker_data(local: LockerData, remote: LockerData) -> LockerData {
    let deleted = merge_tombstones(local.deleted_entries, remote.deleted_entries);
    let mut entries: HashMap<String, LockerEntry> = HashMap::new();
    for item in local.entries {
        entries.insert(item.id.clone(), item);
    }
    for item in remote.entries {
        match entries.remove(&item.id) {
            Some(local_item) => {
                entries.insert(item.id.clone(), merge_locker_entry(local_item, item));
            }
            None => {
                entries.insert(item.id.clone(), item);
            }
        }
    }
    let mut entries: Vec<LockerEntry> = entries
        .into_values()
        .filter(|item| match deleted.get(&item.id) {
            Some(ts) if timestamp_newer_or_eq(ts, &item.created_at) => false,
            _ => true,
        })
        .collect();
    entries.sort_by(|a, b| a.id.cmp(&b.id));
    LockerData {
        entries,
        deleted_entries: deleted,
    }
}

/// 备忘录条目按 updated_at 取新，墓碑传播删除。
pub fn merge_note_data(local: NoteData, remote: NoteData) -> NoteData {
    let group_assignments = merge_assignments(local.group_assignments, remote.group_assignments);
    let (groups, deleted_groups) = merge_groups(
        local.groups, remote.groups, local.deleted_groups, remote.deleted_groups,
    );
    let deleted = merge_tombstones(local.deleted_entries, remote.deleted_entries);
    let mut merged = NoteData {
        entries: merge_named_entries(
            local.entries,
            remote.entries,
            &deleted,
            |e| e.id.as_str(),
            |e| e.updated_at.as_str(),
        ),
        groups,
        deleted_groups,
        group_assignments,
        deleted_entries: deleted,
    };
    merged.reconcile_group_references();
    merged
}

fn qr_parts(
    data: &mut QrHistoryData,
    kind: QrHistoryKind,
) -> (&mut Vec<QrHistoryEntry>, &mut HashMap<String, String>) {
    match kind {
        QrHistoryKind::Scan => (&mut data.scans, &mut data.deleted_scans),
        QrHistoryKind::Generate => (&mut data.generations, &mut data.deleted_generations),
    }
}

fn tombstone_covers(deleted: &HashMap<String, String>, entry: &QrHistoryEntry) -> bool {
    match deleted.get(&entry.id) {
        Some(ts) if timestamp_newer_or_eq(ts, &entry.updated_at) => true,
        _ => false,
    }
}

fn cmp_qr_newest(a: &QrHistoryEntry, b: &QrHistoryEntry) -> std::cmp::Ordering {
    let time = match (parse_rfc3339(&a.updated_at), parse_rfc3339(&b.updated_at)) {
        (Some(ta), Some(tb)) => tb.cmp(&ta),
        _ => b.updated_at.cmp(&a.updated_at),
    };
    time.then(b.at.cmp(&a.at)).then(a.id.cmp(&b.id))
}

fn cap_qr_list(entries: &mut Vec<QrHistoryEntry>, deleted: &mut HashMap<String, String>) {
    entries.retain(|entry| !tombstone_covers(deleted, entry));
    entries.sort_by(cmp_qr_newest);
    if entries.len() > QR_HISTORY_LIMIT {
        // 墓碑时间用条目自己的 updated_at，两边裁切结果一致，不会因为「现在」不同而反复推送。
        for extra in entries.split_off(QR_HISTORY_LIMIT) {
            deleted.insert(extra.id, extra.updated_at);
        }
    }
}

/// 排序、丢掉已墓碑条目，并裁到上限。可重复调用。
pub fn normalize_qr_history(data: &mut QrHistoryData) {
    cap_qr_list(&mut data.scans, &mut data.deleted_scans);
    cap_qr_list(&mut data.generations, &mut data.deleted_generations);
}

/// 扫描、生成各自按 id + updated_at 合并，墓碑传播删除。不会用一边的全量覆盖另一边。
pub fn merge_qr_history(local: QrHistoryData, remote: QrHistoryData) -> QrHistoryData {
    let deleted_scans = merge_tombstones(local.deleted_scans, remote.deleted_scans);
    let deleted_generations = merge_tombstones(local.deleted_generations, remote.deleted_generations);
    let mut data = QrHistoryData {
        scans: merge_named_entries(
            local.scans,
            remote.scans,
            &deleted_scans,
            |e| e.id.as_str(),
            |e| e.updated_at.as_str(),
        ),
        generations: merge_named_entries(
            local.generations,
            remote.generations,
            &deleted_generations,
            |e| e.id.as_str(),
            |e| e.updated_at.as_str(),
        ),
        deleted_scans,
        deleted_generations,
    };
    normalize_qr_history(&mut data);
    data
}

pub fn qr_updated_at_from_unix_ms(at: i64) -> String {
    let ms = at.max(0) as i128;
    time::OffsetDateTime::from_unix_timestamp_nanos(ms.saturating_mul(1_000_000))
        .ok()
        .and_then(|dt| dt.format(&time::format_description::well_known::Rfc3339).ok())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_string())
}

fn is_safe_qr_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// 旧 localStorage 的 id 能直接用就保留，否则按内容生成稳定 id，避免每次迁入都变成新记录。
pub fn canonical_qr_history_id(kind: &str, id: &str, at: i64, text: &str) -> String {
    let id = id.trim();
    if is_safe_qr_id(id) {
        return id.to_string();
    }
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(kind.as_bytes());
    hasher.update([0xff]);
    hasher.update(at.to_string().as_bytes());
    hasher.update([0xff]);
    hasher.update(text.trim().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in digest.iter().take(16) {
        hex.push_str(&format!("{byte:02x}"));
    }
    format!("legacy-{hex}")
}

fn apply_legacy_qr(
    entries: &mut Vec<QrHistoryEntry>,
    deleted: &mut HashMap<String, String>,
    incoming: Vec<QrHistoryEntry>,
) {
    for mut item in incoming {
        item.text = item.text.trim().to_string();
        if item.text.is_empty() || item.text.chars().count() > QR_HISTORY_TEXT_MAX || item.id.is_empty() {
            continue;
        }
        if let Some(ts) = deleted.get(&item.id) {
            if timestamp_newer_or_eq(ts, &item.updated_at) {
                continue;
            }
            deleted.remove(&item.id);
        }
        if let Some(existing) = entries.iter_mut().find(|entry| entry.id == item.id) {
            if timestamp_newer_or_eq(&existing.updated_at, &item.updated_at) {
                continue;
            }
            *existing = item;
        } else {
            entries.push(item);
        }
    }
}

/// 把仅本地的旧记录并进同步数据。已存在且不更旧的 id、以及墓碑盖住的 id 不会再次插入。
pub fn import_legacy_qr_history(
    data: &mut QrHistoryData,
    scans: Vec<QrHistoryEntry>,
    generations: Vec<QrHistoryEntry>,
) -> bool {
    let before = data.clone();
    apply_legacy_qr(&mut data.scans, &mut data.deleted_scans, scans);
    apply_legacy_qr(&mut data.generations, &mut data.deleted_generations, generations);
    normalize_qr_history(data);
    *data != before
}

pub fn insert_qr_history(
    data: &mut QrHistoryData,
    kind: QrHistoryKind,
    mut entry: QrHistoryEntry,
) -> Result<(), QrHistoryWriteError> {
    entry.text = entry.text.trim().to_string();
    if entry.text.is_empty() {
        return Err(QrHistoryWriteError::Empty);
    }
    if entry.text.chars().count() > QR_HISTORY_TEXT_MAX {
        return Err(QrHistoryWriteError::TooLong);
    }
    {
        let (entries, deleted) = qr_parts(data, kind);
        deleted.remove(&entry.id);
        entries.retain(|item| item.id != entry.id);
        entries.push(entry);
    }
    normalize_qr_history(data);
    Ok(())
}

pub fn delete_qr_history(data: &mut QrHistoryData, kind: QrHistoryKind, id: &str, now: &str) -> bool {
    let removed = {
        let (entries, deleted) = qr_parts(data, kind);
        let before = entries.len();
        entries.retain(|entry| entry.id != id);
        if entries.len() == before {
            false
        } else {
            deleted.insert(id.to_string(), now.to_string());
            true
        }
    };
    if removed {
        normalize_qr_history(data);
    }
    removed
}

pub fn clear_qr_history(data: &mut QrHistoryData, kind: QrHistoryKind, now: &str) {
    {
        let (entries, deleted) = qr_parts(data, kind);
        for entry in entries.drain(..) {
            deleted.insert(entry.id, now.to_string());
        }
    }
    normalize_qr_history(data);
}

/// 当前元数据仍引用的 blob 哈希（文件内容 + 备忘录正文/图片 + 账号附件图）。
pub fn collect_blob_hashes_all(files: &FileData, notes: &NoteData, accounts: &AccountData) -> HashSet<String> {
    let mut set = collect_blob_hashes(files, notes);
    for entry in &accounts.entries {
        for hash in &entry.image_hashes {
            if !hash.is_empty() {
                set.insert(hash.clone());
            }
        }
    }
    set
}

/// 当前元数据仍引用的 blob 哈希（文件内容 + 备忘录正文/图片）。
pub fn collect_blob_hashes(files: &FileData, notes: &NoteData) -> HashSet<String> {
    let mut set = collect_note_body_hashes(notes);
    for e in &files.entries {
        for h in e.blob_hashes() {
            set.insert(h);
        }
    }
    for e in &notes.entries {
        for h in &e.asset_hashes {
            if !h.is_empty() {
                set.insert(h.clone());
            }
        }
    }
    set
}

/// 备忘录正文文本 blob（即时发布可带上；附件/图片另走周期或手动同步）。
pub fn collect_note_body_hashes(notes: &NoteData) -> HashSet<String> {
    notes
        .entries
        .iter()
        .filter_map(|e| {
            if e.body_sha256.is_empty() {
                None
            } else {
                Some(e.body_sha256.clone())
            }
        })
        .collect()
}

/// 文件保险库已登记附件的明文总量（仅作展示，不拦截）。
pub fn file_usage_bytes(files: &FileData) -> u64 {
    files
        .entries
        .iter()
        .map(FileEntry::total_size)
        .fold(0, |a, b| a.saturating_add(b))
}

/// 机密并集：密钥口令/PAT 仍是本地优先补缺；TOTP/账号机密跟条目 `updated_at` 对齐。
pub fn merge_secrets(local: Secrets, remote: &Secrets) -> Secrets {
    merge_secrets_with_meta(local, remote, None, None, None, None)
}

pub fn merge_secrets_with_meta(
    mut local: Secrets,
    remote: &Secrets,
    local_totp: Option<&TotpData>,
    remote_totp: Option<&TotpData>,
    local_accounts: Option<&AccountData>,
    remote_accounts: Option<&AccountData>,
) -> Secrets {
    for (k, v) in remote.key_passphrases.clone() {
        local.key_passphrases.entry(k).or_insert(v);
    }
    if local.github_pat.is_none() {
        local.github_pat = remote.github_pat.clone();
    }
    if local.gitlab_pat.is_none() {
        local.gitlab_pat = remote.gitlab_pat.clone();
    }
    if local.gitee_pat.is_none() {
        local.gitee_pat = remote.gitee_pat.clone();
    }
    // 桶钥匙和代理密码是本机连接凭据：本地已有则不让对端旧值盖掉。
    if local
        .cloud_sync_secret_access_key
        .as_deref()
        .unwrap_or("")
        .trim()
        .is_empty()
    {
        local.cloud_sync_secret_access_key = remote.cloud_sync_secret_access_key.clone();
    }
    if local
        .network_proxy_password
        .as_deref()
        .unwrap_or("")
        .trim()
        .is_empty()
    {
        local.network_proxy_password = remote.network_proxy_password.clone();
    }
    if locker_connection_remote_wins(&local, remote) {
        local.locker_storage = remote.locker_storage.clone();
        local.locker_worker_base_url = remote.locker_worker_base_url.clone();
        local.locker_worker_workers_dev_url = remote.locker_worker_workers_dev_url.clone();
        local.locker_worker_secret = remote.locker_worker_secret.clone();
        local.locker_connection_revision = remote.locker_connection_revision.clone();
        local.locker_connection_updated_at = remote.locker_connection_updated_at.clone();
    }
    if local.locker_connection_revision.is_none() && local
        .locker_worker_base_url
        .as_deref()
        .unwrap_or("")
        .trim()
        .is_empty()
    {
        local.locker_worker_base_url = remote.locker_worker_base_url.clone();
    }
    if local.locker_connection_revision.is_none() && local
        .locker_worker_workers_dev_url
        .as_deref()
        .unwrap_or("")
        .trim()
        .is_empty()
    {
        local.locker_worker_workers_dev_url = remote.locker_worker_workers_dev_url.clone();
    }
    if local.locker_connection_revision.is_none() && local
        .locker_worker_secret
        .as_deref()
        .unwrap_or("")
        .trim()
        .is_empty()
    {
        local.locker_worker_secret = remote.locker_worker_secret.clone();
    }
    for (k, v) in remote.totp_seeds.clone() {
        if !usable_seed(&v) {
            continue;
        }
        if take_remote_secret(
            totp_updated_at(local_totp, &k),
            totp_updated_at(remote_totp, &k),
            local.totp_seeds.get(&k).is_some_and(|s| usable_seed(s)),
        ) {
            local.totp_seeds.insert(k, v);
        }
    }
    for (k, remote_secret) in &remote.account_secrets {
        let Some(local_secret) = local.account_secrets.get(k) else {
            local.account_secrets.insert(k.clone(), remote_secret.clone());
            continue;
        };
        let local_ts = account_updated_at(local_accounts, k);
        let remote_ts = account_updated_at(remote_accounts, k);
        let same_time = match (local_ts, remote_ts) {
            (Some(a), Some(b)) => timestamp_newer_or_eq(a, b) && timestamp_newer_or_eq(b, a),
            _ => false,
        };
        // Equal timestamps must converge on both peers, while retaining the
        // non-selected value. Never silently discard a conflicting password.
        let use_remote = usable_account_secret(remote_secret)
            && (take_remote_secret(local_ts, remote_ts, usable_account_secret(local_secret))
                || (same_time && remote_secret.password > local_secret.password));
        let (winner, other, replacement_at) = if use_remote {
            (remote_secret, local_secret, remote_ts)
        } else {
            (local_secret, remote_secret, local_ts)
        };
        let merged = merge_account_secret_history(winner, other, replacement_at);
        local.account_secrets.insert(k.clone(), merged);
    }
    local
}

fn usable_seed(secret: &str) -> bool {
    !secret.trim().is_empty()
}

fn usable_account_secret(secret: &AccountSecret) -> bool {
    !secret.password.is_empty()
}

fn merge_account_secret_history(winner: &AccountSecret, other: &AccountSecret, replacement_at: Option<&str>) -> AccountSecret {
    let mut result = winner.clone();
    let mut versions: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for item in winner.history.iter().chain(&other.history) {
        if item.password.is_empty() || item.password == winner.password { continue; }
        versions.entry(item.password.clone()).and_modify(|ts| {
            if timestamp_newer_or_eq(&item.replaced_at, ts) { *ts = item.replaced_at.clone(); }
        }).or_insert_with(|| item.replaced_at.clone());
    }
    if !other.password.is_empty() && other.password != winner.password {
        versions.entry(other.password.clone()).or_insert_with(|| replacement_at.unwrap_or("1970-01-01T00:00:00Z").to_owned());
    }
    result.history = versions.into_iter().map(|(password, replaced_at)| PasswordHistoryItem { password, replaced_at }).collect();
    result.history.sort_by(|a, b| {
        let time = match (parse_rfc3339(&a.replaced_at), parse_rfc3339(&b.replaced_at)) {
            (Some(a), Some(b)) => b.cmp(&a),
            _ => b.replaced_at.cmp(&a.replaced_at),
        };
        time.then(a.password.cmp(&b.password))
    });
    // User-configured edit history caps must not discard unreviewed sync
    // conflicts. Explicit history cleanup remains available after review.
    result
}

/// 本地条目还在，但对应密码/种子已经空了。推送前应先尝试从云端补回。
pub fn secrets_incomplete_for_entries(secrets: &Secrets, totp: &TotpData, accounts: &AccountData) -> bool {
    totp.entries
        .iter()
        .any(|e| !secrets.totp_seeds.get(&e.id).is_some_and(|s| usable_seed(s)))
        || accounts.entries.iter().any(|e| {
            !secrets
                .account_secrets
                .get(&e.id)
                .is_some_and(usable_account_secret)
        })
}

fn totp_updated_at<'a>(data: Option<&'a TotpData>, id: &str) -> Option<&'a str> {
    data.and_then(|d| d.entries.iter().find(|e| e.id == id).map(|e| e.updated_at.as_str()))
}

fn account_updated_at<'a>(data: Option<&'a AccountData>, id: &str) -> Option<&'a str> {
    data.and_then(|d| d.entries.iter().find(|e| e.id == id).map(|e| e.updated_at.as_str()))
}

/// 远程条目更新，或本地还没有这份机密时，采用远程。
fn take_remote_secret(local_ts: Option<&str>, remote_ts: Option<&str>, local_has: bool) -> bool {
    if !local_has {
        return true;
    }
    match (remote_ts, local_ts) {
        (Some(rt), Some(lt)) => !timestamp_newer_or_eq(lt, rt),
        (Some(_), None) => true,
        _ => false,
    }
}

pub fn timestamp_newer_or_eq(a: &str, b: &str) -> bool {
    match (parse_rfc3339(a), parse_rfc3339(b)) {
        (Some(ta), Some(tb)) => ta >= tb,
        _ => a >= b,
    }
}

fn parse_rfc3339(raw: &str) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::parse(raw, &time::format_description::well_known::Rfc3339).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_record_purpose_intent_defaults_empty_for_old_data() {
        let raw = r#"{
            "id":"k","name":"n","algorithm":"ed25519","fingerprint":"SHA256:x",
            "publicOpenssh":"ssh-ed25519 AAAA","bits":256,"hasPassphrase":true,
            "weak":false,"sourcePath":null,"deployedPath":null,"importedAt":"t"
        }"#;
        let mut rec: KeyRecord = serde_json::from_str(raw).unwrap();
        assert_eq!(rec.purpose_intent, "");
        let value = serde_json::to_value(&rec).unwrap();
        assert!(value.get("purposeIntent").is_none());
        rec.purpose_intent = "server".into();
        let value = serde_json::to_value(&rec).unwrap();
        assert_eq!(value.get("purposeIntent").and_then(|v| v.as_str()), Some("server"));
    }

    fn ident(id: &str, name: &str, updated_at: &str) -> Identity {
        Identity {
            id: id.into(),
            name: name.into(),
            platform: "github".into(),
            host_alias: format!("gh-{name}"),
            real_host: "github.com".into(),
            user: "git".into(),
            email: None,
            git_user_name: None,
            key_id: None,
            owners: vec![],
            strict_mode: false,
            updated_at: updated_at.into(),
        }
    }

    #[test]
    fn merge_prefers_newer_identity_and_honors_tombstone() {
        let local = VaultData {
            identities: vec![
                ident("a", "local-new", "2026-09-09T12:00:00Z"),
                ident("b", "local-old", "2026-09-01T00:00:00Z"),
            ],
            deleted_identities: HashMap::from([("c".into(), "2026-09-08T00:00:00Z".into())]),
            ..VaultData::default()
        };
        let remote = VaultData {
            identities: vec![
                ident("a", "remote-old", "2026-09-08T00:00:00Z"),
                ident("b", "remote-new", "2026-09-09T10:00:00Z"),
                ident("c", "should-drop", "2026-09-07T00:00:00Z"),
                ident("d", "remote-only", "2026-09-09T11:00:00Z"),
            ],
            ..VaultData::default()
        };
        let merged = merge_vault_data(local, remote);
        let names: HashMap<_, _> = merged
            .identities
            .iter()
            .map(|i| (i.id.as_str(), i.name.as_str()))
            .collect();
        assert_eq!(names.get("a"), Some(&"local-new"));
        assert_eq!(names.get("b"), Some(&"remote-new"));
        assert_eq!(names.get("d"), Some(&"remote-only"));
        assert!(!names.contains_key("c"));
    }

    fn key_rec(id: &str, imported_at: &str) -> KeyRecord {
        KeyRecord {
            id: id.into(),
            name: format!("id_ed25519_{id}"),
            algorithm: "ed25519".into(),
            fingerprint: format!("SHA256:{id}"),
            public_openssh: "ssh-ed25519 AAAA".into(),
            bits: Some(256),
            has_passphrase: true,
            weak: false,
            source_path: None,
            deployed_path: None,
            imported_at: imported_at.into(),
            purpose_intent: String::new(),
        }
    }

    #[test]
    fn merge_drops_key_covered_by_tombstone() {
        let local = VaultData {
            keys: vec![],
            deleted_keys: HashMap::from([("gone".into(), "2026-10-23T18:00:00Z".into())]),
            ..VaultData::default()
        };
        let remote = VaultData {
            keys: vec![key_rec("gone", "2026-10-23T17:00:00Z"), key_rec("keep", "2026-10-23T17:00:00Z")],
            ..VaultData::default()
        };
        let merged = merge_vault_data(local, remote);
        let ids: Vec<_> = merged.keys.iter().map(|k| k.id.as_str()).collect();
        assert!(!ids.contains(&"gone"));
        assert!(ids.contains(&"keep"));
        assert!(merged.deleted_keys.contains_key("gone"));
    }

    fn repo(id: &str, path: &str) -> ManagedRepo {
        ManagedRepo {
            id: id.into(),
            path: path.into(),
            name: id.into(),
            remote_url: None,
            identity_id: None,
            added_at: "2026-09-01T00:00:00Z".into(),
            source: "scan".into(),
            machine_id: String::new(),
        }
    }

    fn repo_on(id: &str, path: &str, machine: &str) -> ManagedRepo {
        let mut item = repo(id, path);
        item.machine_id = machine.into();
        item
    }

    #[test]
    fn merge_honors_repo_tombstone_and_keeps_new_remote() {
        let local = VaultData {
            repos: vec![repo("keep", "D:/keep")],
            deleted_repos: HashMap::from([("gone".into(), "2026-09-09T12:00:00Z".into())]),
            ..VaultData::default()
        };
        let remote = VaultData {
            repos: vec![
                repo("gone", "D:/gone"),
                repo("other", "D:/other"),
            ],
            ..VaultData::default()
        };
        let merged = merge_vault_data(local, remote);
        let ids: Vec<_> = merged.repos.iter().map(|r| r.id.as_str()).collect();
        assert!(ids.contains(&"keep"));
        assert!(ids.contains(&"other"));
        assert!(!ids.contains(&"gone"));
        assert!(merged.deleted_repos.contains_key("gone"));
    }

    #[test]
    fn claim_and_keep_and_compose_repos_by_machine() {
        let mut local = VaultData {
            repos: vec![
                repo_on("old", "D:/local", "pc-a"),
                repo_on("mine", "D:/mine", "pc-a"),
                repo_on("theirs", "E:/theirs", "pc-b"),
            ],
            ..VaultData::default()
        };
        assert!(!claim_unowned_repos(&mut local, "pc-a"));
        assert!(keep_repos_for_machine(&mut local, "pc-a"));
        assert_eq!(local.repos.len(), 2);
        assert!(local.repos.iter().all(|r| r.machine_id == "pc-a"));

        let existing = std::env::temp_dir();
        let mut orphan = VaultData {
            repos: vec![
                repo("ghost", "Z:/definitely-missing-gam-repo"),
                {
                    let mut item = repo("here", existing.to_string_lossy().as_ref());
                    item.machine_id.clear();
                    item
                },
            ],
            ..VaultData::default()
        };
        assert!(claim_unowned_repos(&mut orphan, "pc-a"));
        assert!(orphan.repos.iter().any(|r| r.id == "ghost" && r.machine_id.is_empty()));
        assert_eq!(
            orphan.repos.iter().find(|r| r.id == "here").unwrap().machine_id,
            "pc-a"
        );
        keep_repos_for_machine(&mut orphan, "pc-a");
        assert!(orphan.repos.iter().all(|r| r.id == "here"));

        let remote = VaultData {
            repos: vec![
                repo_on("mine", "D:/stale", "pc-a"),
                repo_on("theirs", "E:/theirs", "pc-b"),
                repo("legacy", "C:/legacy"),
            ],
            ..VaultData::default()
        };
        let (cloud, _) = compose_cloud_repos(&local, &remote, "pc-a");
        let ids: Vec<_> = cloud.iter().map(|r| r.id.as_str()).collect();
        assert!(ids.contains(&"old"));
        assert!(ids.contains(&"mine"));
        assert!(ids.contains(&"theirs"));
        assert!(ids.contains(&"legacy"));
        assert_eq!(
            cloud.iter().find(|r| r.id == "mine").unwrap().path,
            "D:/mine"
        );
    }

    #[test]
    fn adopt_remote_repos_stamps_current_machine() {
        let mut local = VaultData::default();
        let remote = VaultData {
            repos: vec![repo_on("r1", "D:/old-machine", "pc-old")],
            ..VaultData::default()
        };
        adopt_repos_as_machine(&mut local, &remote, "pc-new");
        keep_repos_for_machine(&mut local, "pc-new");
        assert_eq!(local.repos.len(), 1);
        assert_eq!(local.repos[0].machine_id, "pc-new");
    }

    #[test]
    fn vault_data_json_is_deterministic_with_maps() {
        let mut data = VaultData::default();
        data.clone_history.insert("zeta".into(), "id-z".into());
        data.clone_history.insert("alpha".into(), "id-a".into());
        data.deleted_identities.insert("b".into(), "t2".into());
        data.deleted_identities.insert("a".into(), "t1".into());
        let a = serde_json::to_vec(&data).unwrap();
        let b = serde_json::to_vec(&data).unwrap();
        assert_eq!(a, b);
        let text = String::from_utf8(a).unwrap();
        assert!(
            text.find("\"alpha\"").unwrap() < text.find("\"zeta\"").unwrap(),
            "clone_history 应按键名排序序列化"
        );
    }

    #[test]
    fn totp_has_seed_reaches_frontend_but_not_disk_read() {
        let mut e = totp("a", "GitHub", "2026-09-09T12:00:00Z");
        e.has_seed = true;
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(json.get("hasSeed").and_then(|v| v.as_bool()), Some(true));
        let loaded: TotpEntry = serde_json::from_value(json).unwrap();
        assert!(!loaded.has_seed, "读盘必须忽略 hasSeed，由 totp_list 现算");
    }

    #[test]
    fn account_has_password_reaches_frontend_but_not_disk_read() {
        let e = AccountEntry {
            id: "a".into(),
            platform: "GitHub".into(),
            username: "u".into(),
            display_name: None,
            url: None,
            note: None,
            group: None,
            tags: vec![],
            icon: None,
            pinned: false,
            sort_order: 0,
            totp_ref: None,
            last_used_at: None,
            created_at: "t".into(),
            updated_at: "t".into(),
            has_password: true,
            extra_field_keys: vec!["recovery".into()],
            image_hashes: vec![],
        };
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(json.get("hasPassword").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(
            json.get("extraFieldKeys")
                .and_then(|v| v.as_array())
                .map(|a| a.len()),
            Some(1)
        );
        let loaded: AccountEntry = serde_json::from_value(json).unwrap();
        assert!(!loaded.has_password, "读盘必须忽略 hasPassword，由 account_list 现算");
        assert!(
            loaded.extra_field_keys.is_empty(),
            "读盘必须忽略 extraFieldKeys，由 account_list 现算"
        );
    }

    #[test]
    fn account_secret_extra_fields_default_on_legacy() {
        let s: AccountSecret = serde_json::from_str(r#"{"password":"x"}"#).unwrap();
        assert!(s.extra_fields.is_empty());
    }

    fn totp(id: &str, issuer: &str, updated_at: &str) -> TotpEntry {
        TotpEntry {
            id: id.into(),
            issuer: issuer.into(),
            account: "a".into(),
            note: None,
            url: None,
            group: None,
            algorithm: "SHA1".into(),
            digits: 6,
            period: 30,
            icon: None,
            sort_order: 0,
            created_at: updated_at.into(),
            updated_at: updated_at.into(),
            has_seed: false,
        }
    }

    #[test]
    fn merge_totp_prefers_newer_and_tombstone() {
        let local = TotpData {
            entries: vec![totp("a", "local-new", "2026-09-09T12:00:00Z")],
            deleted_entries: HashMap::from([("c".into(), "2026-09-08T00:00:00Z".into())]),
            ..TotpData::default()
        };
        let remote = TotpData {
            entries: vec![
                totp("a", "remote-old", "2026-09-08T00:00:00Z"),
                totp("c", "should-drop", "2026-09-07T00:00:00Z"),
                totp("d", "remote-only", "2026-09-09T11:00:00Z"),
            ],
            ..TotpData::default()
        };
        let merged = merge_totp_data(local, remote);
        let names: HashMap<_, _> = merged.entries.iter().map(|e| (e.id.as_str(), e.issuer.as_str())).collect();
        assert_eq!(names.get("a"), Some(&"local-new"));
        assert_eq!(names.get("d"), Some(&"remote-only"));
        assert!(!names.contains_key("c"));
    }

    #[test]
    fn merge_totp_secret_follows_newer_entry() {
        let local_data = TotpData {
            entries: vec![totp("a", "local-old", "2026-09-08T00:00:00Z")],
            ..TotpData::default()
        };
        let remote_data = TotpData {
            entries: vec![totp("a", "remote-new", "2026-09-09T12:00:00Z")],
            ..TotpData::default()
        };
        let mut local = Secrets::default();
        local.totp_seeds.insert("a".into(), "LOCALSEED".into());
        let mut remote = Secrets::default();
        remote.totp_seeds.insert("a".into(), "REMOTESEED".into());
        remote.totp_seeds.insert("b".into(), "ONLYREMOTE".into());
        let merged = merge_secrets_with_meta(
            local,
            &remote,
            Some(&local_data),
            Some(&remote_data),
            None,
            None,
        );
        assert_eq!(merged.totp_seeds.get("a").map(String::as_str), Some("REMOTESEED"));
        assert_eq!(merged.totp_seeds.get("b").map(String::as_str), Some("ONLYREMOTE"));
    }

    #[test]
    fn merge_does_not_let_empty_remote_secret_wipe_local() {
        let local_data = TotpData {
            entries: vec![totp("a", "local", "2026-09-08T00:00:00Z")],
            ..TotpData::default()
        };
        let remote_data = TotpData {
            entries: vec![totp("a", "remote-newer", "2026-09-09T12:00:00Z")],
            ..TotpData::default()
        };
        let mut local = Secrets::default();
        local.totp_seeds.insert("a".into(), "LOCALSEED".into());
        local.account_secrets.insert(
            "acc".into(),
            AccountSecret {
                password: "local-pw".into(),
                extra_fields: HashMap::new(),
                history: vec![],
            },
        );
        let mut remote = Secrets::default();
        remote.totp_seeds.insert("a".into(), "".into());
        remote.account_secrets.insert("acc".into(), AccountSecret::default());
        let merged = merge_secrets_with_meta(
            local,
            &remote,
            Some(&local_data),
            Some(&remote_data),
            None,
            None,
        );
        assert_eq!(merged.totp_seeds.get("a").map(String::as_str), Some("LOCALSEED"));
        assert_eq!(
            merged.account_secrets.get("acc").map(|s| s.password.as_str()),
            Some("local-pw")
        );
    }

    fn account_metadata_for_merge(updated_at: &str) -> AccountData {
        let entry: AccountEntry = serde_json::from_value(serde_json::json!({
            "id":"acc", "platform":"test", "username":"test", "tags":[],
            "pinned":false, "sortOrder":0, "createdAt":updated_at, "updatedAt":updated_at
        })).unwrap();
        AccountData { entries: vec![entry], ..Default::default() }
    }

    #[test]
    fn conflicting_account_passwords_keep_both_histories_and_converge() {
        let older = account_metadata_for_merge("2026-11-14T00:00:00Z");
        let newer = account_metadata_for_merge("2026-11-15T00:00:00Z");
        let secret = |password: &str, history: &[&str]| AccountSecret {
            password: password.into(), extra_fields: HashMap::new(),
            history: history.iter().map(|value| PasswordHistoryItem {
                password: (*value).into(), replaced_at: "2026-11-13T00:00:00Z".into(),
            }).collect(),
        };
        let mut local = Secrets::default();
        local.account_secrets.insert("acc".into(), secret(" local ", &["old-a", "shared"]));
        let mut remote = Secrets::default();
        remote.account_secrets.insert("acc".into(), secret("remote", &["old-b", "shared"]));
        let forward = merge_secrets_with_meta(local.clone(), &remote, None, None, Some(&older), Some(&newer));
        let reverse = merge_secrets_with_meta(remote.clone(), &local, None, None, Some(&newer), Some(&older));
        assert_eq!(forward.account_secrets, reverse.account_secrets);
        let merged = &forward.account_secrets["acc"];
        assert_eq!(merged.password, "remote");
        let kept: std::collections::HashSet<_> = merged.history.iter().map(|h| h.password.as_str()).collect();
        assert_eq!(kept, std::collections::HashSet::from([" local ", "old-a", "old-b", "shared"]));
        assert_eq!(merged.history.len(), kept.len());
        let again = merge_secrets_with_meta(forward.clone(), &remote, None, None, Some(&newer), Some(&newer));
        assert_eq!(again.account_secrets, forward.account_secrets);
        let equal_forward = merge_secrets_with_meta(local.clone(), &remote, None, None, Some(&newer), Some(&newer));
        let equal_reverse = merge_secrets_with_meta(remote, &local, None, None, Some(&newer), Some(&newer));
        assert_eq!(equal_forward.account_secrets, equal_reverse.account_secrets);
    }

    #[test]
    fn whitespace_password_is_usable_and_old_history_survives_same_password_merge() {
        let mut local = Secrets::default();
        let mut remote = Secrets::default();
        local.account_secrets.insert("acc".into(), AccountSecret { password: "  ".into(), ..Default::default() });
        remote.account_secrets.insert("acc".into(), AccountSecret {
            password: "  ".into(),
            history: vec![PasswordHistoryItem { password: "older".into(), replaced_at: "2026-11-14T00:00:00Z".into() }],
            ..Default::default()
        });
        let merged = merge_secrets(local, &remote);
        assert!(usable_account_secret(&merged.account_secrets["acc"]));
        assert_eq!(merged.account_secrets["acc"].password, "  ");
        assert_eq!(merged.account_secrets["acc"].history[0].password, "older");
    }

    #[test]
    fn secrets_incomplete_when_entry_has_no_usable_secret() {
        let totp = TotpData {
            entries: vec![totp("a", "GitHub", "2026-09-09T12:00:00Z")],
            ..TotpData::default()
        };
        let accounts = AccountData {
            entries: vec![AccountEntry {
                id: "acc".into(),
                platform: "GitHub".into(),
                username: "u".into(),
                display_name: None,
                url: None,
                note: None,
                group: None,
                tags: vec![],
                icon: None,
                pinned: false,
                sort_order: 0,
                totp_ref: None,
                last_used_at: None,
                created_at: "t".into(),
                updated_at: "t".into(),
                has_password: false,
                extra_field_keys: vec![],
                image_hashes: vec![],
            }],
            ..AccountData::default()
        };
        let empty = Secrets::default();
        assert!(secrets_incomplete_for_entries(&empty, &totp, &accounts));
        let mut filled = Secrets::default();
        filled.totp_seeds.insert("a".into(), "SEED".into());
        filled.account_secrets.insert(
            "acc".into(),
            AccountSecret {
                password: "pw".into(),
                extra_fields: HashMap::new(),
                history: vec![],
            },
        );
        assert!(!secrets_incomplete_for_entries(&filled, &totp, &accounts));
    }

    fn file_entry(id: &str, name: &str, sha: &str, updated_at: &str) -> FileEntry {
        FileEntry {
            id: id.into(),
            name: name.into(),
            original_name: format!("{name}.bin"),
            mime: None,
            size: 8,
            sha256: sha.into(),
            attachments: vec![],
            group: None,
            note: Some("备注".into()),
            icon: None,
            sort_order: 0,
            created_at: updated_at.into(),
            updated_at: updated_at.into(),
        }
    }

    fn note_entry(id: &str, title: &str, body: &str, updated_at: &str) -> NoteEntry {
        NoteEntry {
            id: id.into(),
            title: title.into(),
            format: "markdown".into(),
            group: None,
            tags: vec![],
            icon: None,
            pinned: false,
            sort_order: 0,
            excerpt: Some(title.into()),
            body_sha256: body.into(),
            asset_hashes: vec!["pic1".into()],
            created_at: updated_at.into(),
            updated_at: updated_at.into(),
        }
    }

    #[test]
    fn merge_file_prefers_newer_and_tombstone() {
        let local = FileData {
            entries: vec![file_entry("a", "local-new", "sha-a", "2026-09-09T12:00:00Z")],
            deleted_entries: HashMap::from([("c".into(), "2026-09-08T00:00:00Z".into())]),
            ..FileData::default()
        };
        let remote = FileData {
            entries: vec![
                file_entry("a", "remote-old", "sha-old", "2026-09-08T00:00:00Z"),
                file_entry("c", "should-drop", "sha-c", "2026-09-07T00:00:00Z"),
                file_entry("d", "remote-only", "sha-d", "2026-09-09T11:00:00Z"),
            ],
            ..FileData::default()
        };
        let merged = merge_file_data(local, remote);
        let names: HashMap<_, _> = merged.entries.iter().map(|e| (e.id.as_str(), e.name.as_str())).collect();
        assert_eq!(names.get("a"), Some(&"local-new"));
        assert_eq!(names.get("d"), Some(&"remote-only"));
        assert!(!names.contains_key("c"));
        assert!(merged.deleted_entries.contains_key("c"));
    }

    #[test]
    fn merge_note_prefers_newer_and_tombstone() {
        let local = NoteData {
            entries: vec![note_entry("a", "local-new", "body-a", "2026-09-09T12:00:00Z")],
            deleted_entries: HashMap::from([("c".into(), "2026-09-08T00:00:00Z".into())]),
            ..NoteData::default()
        };
        let remote = NoteData {
            entries: vec![
                note_entry("a", "remote-old", "body-old", "2026-09-08T00:00:00Z"),
                note_entry("c", "should-drop", "body-c", "2026-09-07T00:00:00Z"),
                note_entry("d", "remote-only", "body-d", "2026-09-09T11:00:00Z"),
            ],
            ..NoteData::default()
        };
        let merged = merge_note_data(local, remote);
        let titles: HashMap<_, _> = merged.entries.iter().map(|e| (e.id.as_str(), e.title.as_str())).collect();
        assert_eq!(titles.get("a"), Some(&"local-new"));
        assert_eq!(titles.get("d"), Some(&"remote-only"));
        assert!(!titles.contains_key("c"));
    }

    #[test]
    fn collect_blob_hashes_and_usage() {
        let files = FileData {
            entries: vec![
                file_entry("a", "one", "sha-a", "t"),
                file_entry("b", "two", "sha-b", "t"),
            ],
            ..FileData::default()
        };
        let notes = NoteData {
            entries: vec![note_entry("n", "note", "body-n", "t")],
            ..NoteData::default()
        };
        let hashes = collect_blob_hashes(&files, &notes);
        assert!(hashes.contains("sha-a"));
        assert!(hashes.contains("sha-b"));
        assert!(hashes.contains("body-n"));
        assert!(hashes.contains("pic1"));
        let bodies = collect_note_body_hashes(&notes);
        assert_eq!(bodies.len(), 1);
        assert!(bodies.contains("body-n"));
        assert!(!bodies.contains("pic1"));
        assert_eq!(file_usage_bytes(&files), 16);
    }

    #[test]
    fn multi_attachment_hashes_and_usage() {
        let mut e = file_entry("a", "pack", "sha-first", "t");
        e.attachments = vec![
            FileAttachment {
                id: "1".into(),
                original_name: "a.pdf".into(),
                mime: None,
                size: 10,
                sha256: "sha-first".into(),
            },
            FileAttachment {
                id: "2".into(),
                original_name: "b.png".into(),
                mime: None,
                size: 5,
                sha256: "sha-second".into(),
            },
        ];
        e.sync_summary();
        assert_eq!(e.size, 15);
        assert_eq!(e.original_name, "a.pdf, b.png");
        assert_eq!(e.sha256, "sha-first");
        let files = FileData {
            entries: vec![e],
            ..FileData::default()
        };
        let hashes = collect_blob_hashes(&files, &NoteData::default());
        assert!(hashes.contains("sha-first"));
        assert!(hashes.contains("sha-second"));
        assert_eq!(file_usage_bytes(&files), 15);
    }

    #[test]
    fn file_data_json_is_deterministic_with_maps() {
        let mut data = FileData::default();
        data.deleted_entries.insert("b".into(), "t2".into());
        data.deleted_entries.insert("a".into(), "t1".into());
        let a = serde_json::to_vec(&data).unwrap();
        let b = serde_json::to_vec(&data).unwrap();
        assert_eq!(a, b);
        let text = String::from_utf8(a).unwrap();
        assert!(text.find("\"a\"").unwrap() < text.find("\"b\"").unwrap());
    }

    #[test]
    fn merge_secrets_fills_missing_forge_pats() {
        let local = Secrets::default();
        let remote = Secrets {
            github_pat: Some("ghp_r".into()),
            gitlab_pat: Some("glpat-r".into()),
            gitee_pat: Some("gitee_r".into()),
            ..Secrets::default()
        };
        let merged = merge_secrets(local, &remote);
        assert_eq!(merged.github_pat.as_deref(), Some("ghp_r"));
        assert_eq!(merged.gitlab_pat.as_deref(), Some("glpat-r"));
        assert_eq!(merged.gitee_pat.as_deref(), Some("gitee_r"));

        let keep_local = merge_secrets(
            Secrets {
                gitlab_pat: Some("glpat-local".into()),
                ..Secrets::default()
            },
            &remote,
        );
        assert_eq!(keep_local.gitlab_pat.as_deref(), Some("glpat-local"));
        assert_eq!(keep_local.gitee_pat.as_deref(), Some("gitee_r"));
    }

    #[test]
    fn secrets_missing_forge_pats_deserialize() {
        let s: Secrets = serde_json::from_str(r#"{"keyPassphrases":{},"githubPat":null}"#).unwrap();
        assert!(s.gitlab_pat.is_none());
        assert!(s.gitee_pat.is_none());
        assert!(s.locker_worker_workers_dev_url.is_none());
    }

    #[test]
    fn merge_secrets_fills_missing_locker_workers_dev_url() {
        let remote = Secrets {
            locker_worker_workers_dev_url: Some("https://file-locker.ex.workers.dev".into()),
            locker_worker_base_url: Some("https://share.example.com".into()),
            ..Secrets::default()
        };
        let merged = merge_secrets(Secrets::default(), &remote);
        assert_eq!(
            merged.locker_worker_workers_dev_url.as_deref(),
            Some("https://file-locker.ex.workers.dev")
        );
        assert_eq!(
            merged.locker_worker_base_url.as_deref(),
            Some("https://share.example.com")
        );

        let keep_local = merge_secrets(
            Secrets {
                locker_worker_workers_dev_url: Some("https://file-locker.local.workers.dev".into()),
                ..Secrets::default()
            },
            &remote,
        );
        assert_eq!(
            keep_local.locker_worker_workers_dev_url.as_deref(),
            Some("https://file-locker.local.workers.dev")
        );
        assert_eq!(
            keep_local.locker_worker_base_url.as_deref(),
            Some("https://share.example.com")
        );
    }

    #[test]
    fn remap_entry_group_renames_and_clears() {
        let remap = GroupRemap {
            from: "工作".into(),
            to: Some("家庭".into()),
        };
        let mut group = Some("工作".into());
        remap_entry_group(&mut group, &remap);
        assert_eq!(group.as_deref(), Some("家庭"));

        let mut other = Some("云服务".into());
        remap_entry_group(&mut other, &remap);
        assert_eq!(other.as_deref(), Some("云服务"));

        let clear = GroupRemap {
            from: "家庭".into(),
            to: None,
        };
        remap_entry_group(&mut group, &clear);
        assert_eq!(group, None);
    }

    fn qr_entry(id: &str, text: &str, at: i64) -> QrHistoryEntry {
        QrHistoryEntry {
            id: id.into(),
            text: text.into(),
            at,
            updated_at: qr_updated_at_from_unix_ms(at),
        }
    }

    #[test]
    fn merge_qr_history_keeps_both_kinds_and_newer_text() {
        let local = QrHistoryData {
            scans: vec![qr_entry("a", "scan-new", 2_000)],
            generations: vec![qr_entry("a", "gen-local", 2_000)],
            deleted_scans: HashMap::from([("c".into(), qr_updated_at_from_unix_ms(5_000))]),
            ..QrHistoryData::default()
        };
        let remote = QrHistoryData {
            scans: vec![
                qr_entry("a", "scan-old", 1_000),
                qr_entry("c", "scan-deleted", 1_000),
                qr_entry("d", "scan-remote", 3_000),
            ],
            generations: vec![qr_entry("g", "gen-remote", 3_000)],
            ..QrHistoryData::default()
        };
        let merged = merge_qr_history(local, remote);
        let scans: HashMap<_, _> = merged.scans.iter().map(|e| (e.id.as_str(), e.text.as_str())).collect();
        assert_eq!(scans.get("a"), Some(&"scan-new"));
        assert_eq!(scans.get("d"), Some(&"scan-remote"));
        assert!(!scans.contains_key("c"));
        assert!(merged.deleted_scans.contains_key("c"));
        let gens: HashMap<_, _> = merged
            .generations
            .iter()
            .map(|e| (e.id.as_str(), e.text.as_str()))
            .collect();
        assert_eq!(gens.get("a"), Some(&"gen-local"));
        assert_eq!(gens.get("g"), Some(&"gen-remote"));
    }

    #[test]
    fn qr_history_cap_tombstone_is_stable() {
        let mut data = QrHistoryData::default();
        for i in 0..81 {
            data.scans.push(qr_entry(&format!("s{i:03}"), &format!("t{i}"), 1_700_000_000_000 + i * 1000));
        }
        normalize_qr_history(&mut data);
        assert_eq!(data.scans.len(), QR_HISTORY_LIMIT);
        assert!(data.scans.iter().all(|e| e.id != "s000"));
        let tomb = data.deleted_scans.get("s000").cloned().unwrap();
        assert_eq!(tomb, qr_updated_at_from_unix_ms(1_700_000_000_000));
        let again = data.clone();
        normalize_qr_history(&mut data);
        assert_eq!(data, again);
        assert!(data.generations.is_empty());
        let bytes = serde_json::to_vec(&data).unwrap();
        let back: QrHistoryData = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(serde_json::to_vec(&back).unwrap(), bytes);
    }

    #[test]
    fn import_legacy_qr_history_is_idempotent_and_honors_tombstone() {
        let mut data = QrHistoryData::default();
        let scan = qr_entry("scan-1", " https://example.test ", 1_710_000_000_000);
        let gen = qr_entry("gen-1", "wifi:example", 1_710_000_100_000);
        assert!(import_legacy_qr_history(&mut data, vec![scan.clone()], vec![gen.clone()]));
        assert_eq!(data.scans.len(), 1);
        assert_eq!(data.scans[0].text, "https://example.test");
        assert_eq!(data.generations[0].text, "wifi:example");
        assert!(!import_legacy_qr_history(&mut data, vec![scan.clone()], vec![gen]));
        assert!(delete_qr_history(&mut data, QrHistoryKind::Scan, "scan-1", &qr_updated_at_from_unix_ms(1_720_000_000_000)));
        assert!(!import_legacy_qr_history(&mut data, vec![scan], vec![]));
        assert!(data.scans.is_empty());
        assert_eq!(data.generations.len(), 1);
    }

    #[test]
    fn canonical_qr_history_id_keeps_safe_and_stabilizes_unsafe() {
        assert_eq!(canonical_qr_history_id("scan", "ab-12", 1, "x"), "ab-12");
        let a = canonical_qr_history_id("scan", "../evil", 10, "same");
        let b = canonical_qr_history_id("scan", "../evil", 10, "same");
        let c = canonical_qr_history_id("generate", "../evil", 10, "same");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a.starts_with("legacy-"));
        let rest = &a["legacy-".len()..];
        assert_eq!(rest.len(), 32);
        assert!(rest.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    fn locker_entry(id: &str, created_at: &str, pulls_left: Option<u32>) -> LockerEntry {
        LockerEntry {
            id: id.into(),
            name: format!("n-{id}"),
            original_name: format!("{id}.bin"),
            mime: None,
            size: 4,
            object_name: format!("obj-{id}"),
            pickup_code: "482193".into(),
            code_hash: "hash".into(),
            wrap_self: "wrap".into(),
            created_at: created_at.into(),
            expire_at: None,
            max_pulls: pulls_left,
            pulls_left,
            share: None,
            service: None,
            storage_binding: None,
            share_requested: false,
            share_stopped: false,
            share_error: None,
        }
    }

    #[test]
    fn merge_locker_takes_newer_tombstone_and_smaller_pulls() {
        let mut local_a = locker_entry("a", "2026-10-16T03:00:00Z", Some(5));
        local_a.name = "local".into();
        let mut remote_a = locker_entry("a", "2026-10-16T01:00:00Z", Some(2));
        remote_a.name = "remote".into();
        remote_a.share = Some(ShareMeta {
            slug: "remoteSlug1".into(),
            registered_at: "2026-10-16T02:00:00Z".into(),
        });
        let local = LockerData {
            entries: vec![local_a, locker_entry("b", "2026-10-16T01:00:00Z", None)],
            deleted_entries: HashMap::from([("c".into(), "2026-10-16T00:00:00Z".into())]),
        };
        let remote = LockerData {
            entries: vec![
                remote_a,
                locker_entry("c", "2026-10-15T00:00:00Z", Some(1)),
                locker_entry("d", "2026-10-16T04:00:00Z", Some(9)),
            ],
            deleted_entries: HashMap::from([("b".into(), "2026-10-16T05:00:00Z".into())]),
        };
        let merged = merge_locker_data(local, remote);
        let a = merged.entries.iter().find(|e| e.id == "a").unwrap();
        assert_eq!(a.name, "local");
        assert_eq!(a.pulls_left, Some(2));
        assert_eq!(a.share.as_ref().unwrap().slug, "remoteSlug1");
        assert!(merged.entries.iter().all(|e| e.id != "b" && e.id != "c"));
        assert!(merged.entries.iter().any(|e| e.id == "d"));
        assert!(merged.deleted_entries.contains_key("b"));
        assert!(merged.deleted_entries.contains_key("c"));
    }

    #[test]
    fn merge_locker_unlimited_loses_to_a_finite_count() {
        let local = LockerData {
            entries: vec![locker_entry("a", "2026-10-16T01:00:00Z", None)],
            deleted_entries: HashMap::new(),
        };
        let remote = LockerData {
            entries: vec![locker_entry("a", "2026-10-16T01:00:00Z", Some(1))],
            deleted_entries: HashMap::new(),
        };
        let merged = merge_locker_data(local, remote);
        assert_eq!(merged.entries[0].pulls_left, Some(1));
    }
}
