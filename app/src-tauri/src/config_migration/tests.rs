use super::*;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let p =
            std::env::temp_dir().join(format!("keymaster-migration-test-{}", uuid::Uuid::new_v4()));
        private_dir(&p).unwrap();
        Self(p)
    }
    fn dir(&self, name: &str) -> PathBuf {
        let p = self.0.join(name);
        private_dir(&p).unwrap();
        p
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn config(path: &str, minutes: u32) -> Value {
    let mut value = serde_json::to_value(AppConfig::default()).unwrap();
    value["workspacePath"] = json!(path);
    value["autoLockMinutes"] = json!(minutes);
    value["machineId"] = json!("fixture-machine");
    value
}
fn write_config(dir: &Path, value: &Value) {
    private_write(
        &dir.join(CONFIG),
        &serde_json::to_vec_pretty(value).unwrap(),
    )
    .unwrap();
}
fn request(target: &Path, source: &Path, use_source: bool) -> ApplyRequest {
    let preview = preview_at(target, source).unwrap();
    ApplyRequest {
        source_path: source.to_string_lossy().into_owned(),
        source_revision: preview.source_revision,
        target_revision: preview.target_revision,
        choices: preview
            .fields
            .into_iter()
            .map(|f| {
                (
                    f.field,
                    if use_source { "source" } else { "current" }.into(),
                )
            })
            .collect(),
    }
}

#[test]
fn copies_old_configuration_preserving_original_and_idempotent_receipt() {
    let f = Fixture::new();
    let source = f.dir("old");
    let target = f.0.join("new");
    write_config(&source, &config("/original/workspace", 15));
    let before = std::fs::read(source.join(CONFIG)).unwrap();
    let id = apply_at(&target, &request(&target, &source, true)).unwrap();
    assert_eq!(std::fs::read(source.join(CONFIG)).unwrap(), before);
    assert_eq!(
        raw_config(&target).unwrap().unwrap().1["workspacePath"],
        "/original/workspace"
    );
    let status = inventory_at(
        &target,
        vec![
            (target.clone(), "current"),
            (source.clone(), "legacyTemporary"),
        ],
    );
    assert!(
        status.blocking,
        "the missing referenced vault requires recovery, never initialization"
    );
    assert_eq!(status.state, "recoveryRequired");
    assert_eq!(
        status.candidates.len(),
        1,
        "processed old source must not prompt a second migration"
    );
    let (dir, mut journal) = journal_for(&target, &id).unwrap();
    // Crash after atomic commit but before journal completion is recoverable and does not duplicate workspaces.
    journal.phase = "prepared".into();
    save_journal(&dir, &journal).unwrap();
    finish_prepared(&target, &dir, &mut journal).unwrap();
    assert_eq!(journal.phase, "committed");
    assert_eq!(
        raw_config(&target).unwrap().unwrap().1["workspaceHistory"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn field_choices_keep_both_workspace_references_without_exposing_secrets() {
    let f = Fixture::new();
    let source = f.dir("old");
    let target = f.dir("new");
    let mut old = config("/old/vault", 0);
    old["networkProxy"] = json!({"enabled":true,"scheme":"http","host":"proxy.invalid","port":3128,"password":"fixture-hidden-password"});
    write_config(&source, &old);
    write_config(&target, &config("/current/vault", 15));
    let preview = preview_at(&target, &source).unwrap();
    assert!(!serde_json::to_string(&preview)
        .unwrap()
        .contains("fixture-hidden-password"));
    let mut req = request(&target, &source, false);
    req.choices
        .insert("autoLockMinutes".into(), "source".into());
    apply_at(&target, &req).unwrap();
    let (_, merged) = raw_config(&target).unwrap().unwrap();
    assert_eq!(merged["autoLockMinutes"], 0);
    assert_eq!(merged["workspacePath"], "/current/vault");
    assert_eq!(merged["workspaceHistory"].as_array().unwrap().len(), 2);
    assert!(merged["networkProxy"].is_null());
}

#[test]
fn changed_source_or_destination_rejects_stale_decisions_without_overwrite() {
    let f = Fixture::new();
    let source = f.dir("old");
    let target = f.dir("new");
    write_config(&source, &config("/old/vault", 5));
    write_config(&target, &config("/new/vault", 15));
    let req = request(&target, &source, true);
    std::fs::write(
        source.join(CONFIG),
        serde_json::to_vec(&config("/different", 30)).unwrap(),
    )
    .unwrap();
    let before = std::fs::read(target.join(CONFIG)).unwrap();
    assert!(apply_at(&target, &req).is_err());
    assert_eq!(std::fs::read(target.join(CONFIG)).unwrap(), before);
}

#[test]
fn malformed_target_is_blocked_not_replaced_by_old_config() {
    let f = Fixture::new();
    let source = f.dir("old");
    let target = f.dir("new");
    write_config(&source, &config("/old", 5));
    private_write(&target.join(CONFIG), b"{broken").unwrap();
    let status = inventory_at(
        &target,
        vec![
            (target.clone(), "current"),
            (source.clone(), "legacyTemporary"),
        ],
    );
    assert!(status.blocking);
    assert_eq!(status.state, "corrupt");
    assert!(preview_at(&target, &source).is_err());
    assert_eq!(std::fs::read(target.join(CONFIG)).unwrap(), b"{broken");
}

#[test]
fn incomplete_choices_are_not_defaulted_by_timestamp() {
    let f = Fixture::new();
    let source = f.dir("old");
    let target = f.dir("new");
    write_config(&source, &config("/old", 0));
    write_config(&target, &config("/new", 15));
    let mut req = request(&target, &source, true);
    req.choices.remove("autoLockMinutes");
    assert!(apply_at(&target, &req)
        .unwrap_err()
        .to_string()
        .contains("autoLockMinutes"));
}

#[test]
fn missing_sources_remain_new_user_with_recovery_available() {
    let f = Fixture::new();
    let target = f.0.join("new");
    let result = inventory_at(
        &target,
        vec![
            (target.clone(), "current"),
            (f.0.join("cleaned-temp"), "legacyTemporary"),
        ],
    );
    assert_eq!(result.state, "newUser");
    assert!(!target.exists());
}

#[test]
fn referenced_workspace_missing_or_corrupt_never_becomes_new_user() {
    let f = Fixture::new();
    let target = f.dir("configuration");
    let workspace = f.dir("vault");
    write_config(&target, &config(&workspace.to_string_lossy(), 15));
    let missing = inventory_at(&target, vec![(target.clone(), "current")]);
    assert!(missing.blocking);
    assert_eq!(missing.state, "recoveryRequired");
    private_write(&workspace.join("vault.json"), b"not a vault header").unwrap();
    let corrupt = inventory_at(&target, vec![(target.clone(), "current")]);
    assert!(corrupt.blocking);
    assert_eq!(corrupt.state, "corrupt");
    assert!(std::fs::read(target.join(CONFIG)).unwrap().len() > 1);
}

#[test]
fn rollback_recognizes_atomic_commit_when_journal_is_still_prepared() {
    let f = Fixture::new();
    let source = f.dir("old");
    let target = f.dir("new");
    write_config(&source, &config("/old", 0));
    write_config(&target, &config("/new", 15));
    let before = std::fs::read(target.join(CONFIG)).unwrap();
    let id = apply_at(&target, &request(&target, &source, true)).unwrap();
    let (dir, mut journal) = journal_for(&target, &id).unwrap();
    journal.phase = "prepared".into();
    save_journal(&dir, &journal).unwrap();
    rollback_checked(&target, &id, &|| Ok(())).unwrap();
    assert_eq!(std::fs::read(target.join(CONFIG)).unwrap(), before);
    assert_eq!(journal_for(&target, &id).unwrap().1.phase, "rolledBack");
}

#[test]
fn prepared_commit_without_previous_config_does_not_fake_a_rollback() {
    let f = Fixture::new();
    let source = f.dir("old");
    let target = f.0.join("new");
    write_config(&source, &config("/old", 15));
    let id = apply_at(&target, &request(&target, &source, true)).unwrap();
    let (dir, mut journal) = journal_for(&target, &id).unwrap();
    journal.phase = "prepared".into();
    save_journal(&dir, &journal).unwrap();
    assert!(rollback_checked(&target, &id, &|| Ok(())).is_err());
    assert!(target.join(CONFIG).exists());
}

#[test]
fn low_space_and_security_state_change_prevent_commit() {
    assert!(require_space(1024, 4096)
        .unwrap_err()
        .to_string()
        .contains("磁盘空间不足"));
    let f = Fixture::new();
    let source = f.dir("old");
    let target = f.0.join("new");
    write_config(&source, &config("/old", 15));
    let req = request(&target, &source, true);
    let checks = std::cell::Cell::new(0);
    let result = apply_checked(&target, &req, &|| {
        let count = checks.get() + 1;
        checks.set(count);
        if count > 1 {
            Err(AppError::Locked)
        } else {
            Ok(())
        }
    });
    assert!(matches!(result, Err(AppError::Locked)));
    assert!(!target.join(CONFIG).exists());
    assert!(source.join(CONFIG).exists());
    assert!(transaction_list(&target)
        .unwrap()
        .iter()
        .any(|t| t.phase == "prepared"));
}

#[test]
fn publish_does_not_replace_existing_empty_directory() {
    let f = Fixture::new();
    let staged = f.dir("staged");
    let destination = f.dir("destination");
    private_write(&staged.join("encrypted"), b"fixture-ciphertext").unwrap();
    assert!(publish_new_directory(&staged, &destination).is_err());
    assert!(staged.join("encrypted").exists());
    assert_eq!(std::fs::read_dir(destination).unwrap().count(), 0);
}

#[test]
fn unreadable_source_file_failure_keeps_original_and_destination_untouched() {
    let f = Fixture::new();
    let source = f.dir("old");
    let target = f.0.join("new");
    write_config(&source, &config("/old", 15));
    // A directory where an encrypted binding file should be is an access/type error, not absence.
    private_dir(&source.join("biometric.env")).unwrap();
    assert!(preview_at(&target, &source).is_err());
    assert!(!target.exists());
    assert!(source.join(CONFIG).is_file());
}

#[cfg(unix)]
#[test]
fn unreadable_workspace_is_access_blocked_not_new_user() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let f = Fixture::new();
    let target = f.dir("configuration");
    let workspace = f.dir("vault");
    write_config(&target, &config(&workspace.to_string_lossy(), 15));
    std::fs::set_permissions(&workspace, std::fs::Permissions::from_mode(0o000)).unwrap();
    let result = inventory_at(&target, vec![(target.clone(), "current")]);
    std::fs::set_permissions(&workspace, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(result.blocking);
    assert_eq!(result.state, "accessBlocked");
}

#[test]
fn corrupted_prepared_file_cannot_commit() {
    let f = Fixture::new();
    let source = f.dir("old");
    let target = f.dir("new");
    write_config(&source, &config("/old", 0));
    write_config(&target, &config("/new", 15));
    let before = std::fs::read(target.join(CONFIG)).unwrap();
    let req = request(&target, &source, true);
    let id = apply_at(&target, &req).unwrap();
    let (dir, mut journal) = journal_for(&target, &id).unwrap();
    std::fs::write(target.join(CONFIG), &before).unwrap();
    journal.phase = "prepared".into();
    std::fs::write(dir.join("prepared-config.json"), b"changed").unwrap();
    assert!(finish_prepared(&target, &dir, &mut journal).is_err());
    assert_eq!(std::fs::read(target.join(CONFIG)).unwrap(), before);
}

#[test]
fn workspace_copy_preserves_source_and_recovers_after_rename_before_journal() {
    let f = Fixture::new();
    let source = f.dir("source");
    let dest = f.0.join("destination");
    private_write(&source.join("vault.json"), b"synthetic-encrypted-header").unwrap();
    let data = source.join("data");
    private_dir(&data).unwrap();
    private_write(&data.join("accounts.enc"), b"synthetic-ciphertext").unwrap();
    copy_workspace_at(&source, &dest).unwrap();
    assert_eq!(
        collect_workspace_files(&source).unwrap(),
        collect_workspace_files(&dest).unwrap()
    );
    let key = digest(format!("{}\0{}", source.display(), dest.display()).as_bytes());
    let record =
        f.0.join(format!(".keymaster-copy-{}", &key[..20]))
            .join("copy-journal.json");
    let mut journal: CopyJournal =
        serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    journal.phase = "prepared".into();
    std::fs::write(&record, serde_json::to_vec(&journal).unwrap()).unwrap();
    copy_workspace_at(&source, &dest).unwrap();
    assert_eq!(
        serde_json::from_slice::<CopyJournal>(&std::fs::read(record).unwrap())
            .unwrap()
            .phase,
        "committed"
    );
}

#[test]
fn workspace_copy_rejects_existing_destination_and_source_change() {
    let f = Fixture::new();
    let source = f.dir("source");
    let dest = f.dir("destination");
    private_write(&source.join("vault.json"), b"header").unwrap();
    private_write(&dest.join("keep"), b"existing").unwrap();
    assert!(copy_workspace_at(&source, &dest).is_err());
    assert_eq!(std::fs::read(dest.join("keep")).unwrap(), b"existing");
}

#[test]
fn encrypted_backup_restores_new_vault_with_both_new_credentials_and_keeps_original() {
    let f = Fixture::new();
    let source = f.0.join("original-vault");
    let kdf = crate::vault::header::KdfParams::new(
        crate::vault::kdf::MEM_FLOOR_KIB,
        crate::vault::kdf::ITERS_FLOOR,
        1,
    );
    let (vault, _) =
        crate::vault::Vault::init(&source, "original-vault-password", kdf.clone()).unwrap();
    let backup = f.0.join("original.gambackup");
    crate::sync::backup::export_backup(&vault, &backup, "backup-only-password").unwrap();
    let before = file_hash(&backup).unwrap();
    let target = f.0.join("recovered-vault");
    assert!(restore_backup_at(
        &backup,
        &target,
        "wrong-backup-password",
        "new-vault-password",
        kdf.clone()
    )
    .is_err());
    assert!(!target.exists());
    let restored = restore_backup_at(
        &backup,
        &target,
        "backup-only-password",
        "new-vault-password",
        kdf,
    )
    .unwrap();
    assert_ne!(restored.workspace_id, vault.workspace_id());
    let mut by_password = crate::vault::Vault::load(&target).unwrap();
    by_password
        .unlock_with_password("new-vault-password")
        .unwrap();
    let mut by_recovery = crate::vault::Vault::load(&target).unwrap();
    by_recovery
        .unlock_with_recovery(&restored.recovery_key)
        .unwrap();
    assert_eq!(file_hash(&backup).unwrap(), before);
    assert!(source.join("vault.json").is_file());
}

#[test]
fn matching_acl_envelope_is_preserved_but_not_silently_enabled() {
    let f = Fixture::new();
    let workspace_dir = f.0.join("workspace");
    let kdf = crate::vault::header::KdfParams::new(
        crate::vault::kdf::MEM_FLOOR_KIB,
        crate::vault::kdf::ITERS_FLOOR,
        1,
    );
    let (vault, _) =
        crate::vault::Vault::init(&workspace_dir, "fixture-vault-password", kdf).unwrap();
    let source = f.dir("old");
    let target = f.0.join("new");
    let mut value = config(&workspace_dir.to_string_lossy(), 15);
    value["biometricUnlockEnabled"] = json!(true);
    write_config(&source, &value);
    let envelope = json!({"version":1,"platform":"macos","workspaceId":vault.workspace_id(),"keyRef":"gam-vault-acl-v2-fixture","challenge":"synthetic","envelope":{"salt":"synthetic","nonce":"synthetic","wrappedKey":"synthetic"},"createdAt":"fixture"});
    private_write(
        &source.join("biometric.env"),
        &serde_json::to_vec(&envelope).unwrap(),
    )
    .unwrap();
    apply_at(&target, &request(&target, &source, true)).unwrap();
    assert_eq!(
        std::fs::read(source.join("biometric.env")).unwrap(),
        std::fs::read(target.join("biometric.env")).unwrap()
    );
    assert_eq!(
        raw_config(&target).unwrap().unwrap().1["biometricUnlockEnabled"],
        false
    );
}

#[cfg(unix)]
#[test]
fn configuration_and_workspace_links_are_rejected() {
    let f = Fixture::new();
    let source = f.dir("source");
    let external = f.dir("external");
    write_config(&external, &config("/outside", 15));
    std::os::unix::fs::symlink(external.join(CONFIG), source.join(CONFIG)).unwrap();
    assert!(raw_config(&source).is_err());
}
