//! Reuse the loopback encrypted S3/CAS harness; never touch a user vault or cloud account.
use super::*;
use crate::model::{GroupMeta, GroupRemap};

fn group(name: &str, color: &str, order: i32) -> GroupMeta {
    serde_json::from_value(serde_json::json!({
        "name":name, "color":color, "sortOrder":order
    }))
    .unwrap()
}

fn group_devices() -> Devices {
    let devices = Devices::new();
    for vault in [&devices.local, &devices.remote] {
        store::save_totp(vault, &TotpData::default()).unwrap();
        store::save_secrets(vault, &Secrets::default()).unwrap();
    }
    devices
}

macro_rules! encrypted_group_sync_test {
    ($name:ident, $data:ty, $load:ident, $save:ident) => {
        #[test]
        fn $name() {
            let cloud = Cloud::new();
            let devices = group_devices();
            let mut data = <$data>::default();
            data.replace_groups(vec![group("工作", "red", 0), group("保留", "red", 1)], None)
                .unwrap();
            store::$save(&devices.local, &data).unwrap();

            // A vault containing only empty groups must be published on first sync.
            assert!(local_has_syncable_assets(&devices.local).unwrap());
            publish_after_edit(&devices.local, &cloud.client).unwrap();
            pull_then_maybe_push(&devices.remote, &cloud.client).unwrap();
            assert_eq!(store::$load(&devices.remote).unwrap().groups, data.groups);

            // Metadata-only changes must affect the upload decision.
            let before = cloud.manifest();
            data.replace_groups(
                vec![
                    group("保留", "green", 0),
                    group("工作", "blue", 1),
                    group("空分组", "red", 2),
                ],
                None,
            )
            .unwrap();
            store::$save(&devices.local, &data).unwrap();
            pull_then_maybe_push(&devices.local, &cloud.client).unwrap();
            assert_ne!(cloud.manifest(), before);
            pull_then_maybe_push(&devices.remote, &cloud.client).unwrap();
            assert_eq!(store::$load(&devices.remote).unwrap().groups, data.groups);

            let stale = store::$load(&devices.remote).unwrap();
            data.replace_groups(
                vec![
                    group("保留", "green", 0),
                    group("新工作", "blue", 1),
                    group("空分组", "red", 2),
                ],
                Some(&GroupRemap {
                    from: "工作".into(),
                    to: Some("新工作".into()),
                }),
            )
            .unwrap();
            store::$save(&devices.local, &data).unwrap();
            publish_after_edit(&devices.local, &cloud.client).unwrap();
            pull_then_maybe_push(&devices.remote, &cloud.client).unwrap();
            assert_eq!(store::$load(&devices.remote).unwrap().groups, data.groups);

            // Deleting all groups remains syncable, including after a failed cloud commit.
            data.replace_groups(Vec::new(), None).unwrap();
            store::$save(&devices.local, &data).unwrap();
            assert!(local_has_syncable_assets(&devices.local).unwrap());
            let before = cloud.manifest();
            cloud.objects.lock().unwrap().fail_commit = true;
            assert!(publish_after_edit(&devices.local, &cloud.client).is_err());
            assert_eq!(cloud.manifest(), before);
            assert!(store::$load(&devices.local).unwrap().groups.is_empty());
            pull_then_maybe_push(&devices.local, &cloud.client).unwrap();

            // Replay an offline device that missed both the rename and the deletion.
            store::$save(&devices.remote, &stale).unwrap();
            pull_then_maybe_push(&devices.remote, &cloud.client).unwrap();
            let received = store::$load(&devices.remote).unwrap();
            assert!(received.groups.is_empty());
            assert_eq!(received.deleted_groups, data.deleted_groups);
            let settled = cloud.manifest();
            pull_then_maybe_push(&devices.local, &cloud.client).unwrap();
            pull_then_maybe_push(&devices.remote, &cloud.client).unwrap();
            assert_eq!(
                cloud.manifest(),
                settled,
                "unchanged group state must not republish"
            );

            // Explicitly recreating a deleted name is allowed and reaches the other device.
            let mut recreated = store::$load(&devices.local).unwrap();
            recreated
                .replace_groups(vec![group("工作", "yellow", 0)], None)
                .unwrap();
            store::$save(&devices.local, &recreated).unwrap();
            publish_after_edit(&devices.local, &cloud.client).unwrap();
            pull_then_maybe_push(&devices.remote, &cloud.client).unwrap();
            assert_eq!(
                store::$load(&devices.remote).unwrap().groups,
                recreated.groups
            );

            // Names and deletion records must stay inside encrypted objects.
            for (bytes, _) in cloud.objects.lock().unwrap().items.values() {
                let text = String::from_utf8_lossy(bytes);
                assert!(!text.contains("工作"));
                assert!(!text.contains("deletedGroups"));
            }
        }
    };
}

encrypted_group_sync_test!(encrypted_group_sync_totp, TotpData, load_totp, save_totp);
encrypted_group_sync_test!(
    encrypted_group_sync_accounts,
    AccountData,
    load_accounts,
    save_accounts
);
encrypted_group_sync_test!(encrypted_group_sync_files, FileData, load_files, save_files);
encrypted_group_sync_test!(encrypted_group_sync_notes, NoteData, load_notes, save_notes);

#[test]
fn encrypted_group_sync_rename_preserves_other_devices_new_password_and_metadata() {
    let cloud = Cloud::new();
    let devices = group_devices();
    let baseline: AccountData = serde_json::from_value(serde_json::json!({
        "groups":[{"name":"工作", "color":null, "sortOrder":0}],
        "entries":[{"id":"account", "platform":"Synthetic", "username":"old-user",
            "group":"工作", "tags":[], "pinned":false, "sortOrder":0,
            "createdAt":"2026-12-01T00:00:00Z", "updatedAt":"2026-12-01T00:00:00Z"}]
    }))
    .unwrap();
    let mut secrets = Secrets::default();
    secrets.account_secrets.insert(
        "account".into(),
        crate::model::AccountSecret {
            password: "old-synthetic-password".into(),
            extra_fields: HashMap::new(),
            history: Vec::new(),
        },
    );
    for vault in [&devices.local, &devices.remote] {
        store::save_accounts(vault, &baseline).unwrap();
        store::save_secrets(vault, &secrets).unwrap();
    }
    push_to_cloud(&devices.remote, &cloud.client).unwrap();

    let mut remote = baseline.clone();
    remote.entries[0].username = "new-user".into();
    remote.entries[0].updated_at = crate::util::now_rfc3339();
    secrets.account_secrets.get_mut("account").unwrap().password = "new-synthetic-password".into();
    store::save_accounts(&devices.remote, &remote).unwrap();
    store::save_secrets(&devices.remote, &secrets).unwrap();
    publish_after_edit(&devices.remote, &cloud.client).unwrap();

    // This device is still offline/stale, but its group rename happens later.
    let mut local = baseline.clone();
    local
        .replace_groups(
            vec![group("新工作", "blue", 0)],
            Some(&GroupRemap {
                from: "工作".into(),
                to: Some("新工作".into()),
            }),
        )
        .unwrap();
    assert_eq!(local.entries[0].updated_at, baseline.entries[0].updated_at);
    store::save_accounts(&devices.local, &local).unwrap();
    publish_after_edit(&devices.local, &cloud.client).unwrap();
    pull_then_maybe_push(&devices.remote, &cloud.client).unwrap();
    for vault in [&devices.local, &devices.remote] {
        let account = store::load_accounts(vault).unwrap();
        assert_eq!(account.entries[0].username, "new-user");
        assert_eq!(account.entries[0].updated_at, remote.entries[0].updated_at);
        assert_eq!(account.entries[0].group.as_deref(), Some("新工作"));
        assert_eq!(
            store::load_secrets(vault).unwrap().account_secrets["account"].password,
            "new-synthetic-password"
        );
    }
}
