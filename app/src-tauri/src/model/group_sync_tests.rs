use super::*;

fn timestamp_newer(a: &str, b: &str) -> bool {
    parse_rfc3339(a).unwrap() > parse_rfc3339(b).unwrap()
}

fn group(name: &str, color: &str, order: i32) -> GroupMeta {
    serde_json::from_value(serde_json::json!({
        "name":name, "color":color, "sortOrder":order
    }))
    .unwrap()
}

fn fixture<T: serde::de::DeserializeOwned>() -> T {
    serde_json::from_value(serde_json::json!({
        "groups":[{"name":"工作", "color":"red", "sortOrder":0},
            {"name":"保留", "color":null, "sortOrder":1}],
        "entries":[{
            "id":"entry", "group":"工作", "issuer":"Synthetic", "account":"test",
            "platform":"Synthetic", "username":"test", "algorithm":"SHA1", "digits":6,
            "period":30, "title":"Synthetic", "format":"markdown", "bodySha256":"",
            "assetHashes":[], "name":"Synthetic", "originalName":"sample.txt", "size":0,
            "sha256":"", "tags":[], "pinned":false, "sortOrder":0,
            "createdAt":"2026-12-01T00:00:00Z", "updatedAt":"2026-12-01T00:00:00Z"
        }]
    }))
    .unwrap()
}

// Exercise the exact mutation used by all four IPC commands, plus both merge directions.
macro_rules! group_lifecycle_test {
    ($name:ident, $data:ty, $merge:ident) => {
        #[test]
        fn $name() {
            let baseline: $data = fixture();
            assert!(baseline.deleted_groups.is_empty());
            assert!(baseline.groups[0].updated_at.is_empty());
            let mut edited = baseline.clone();
            edited
                .replace_groups(
                    vec![group("新工作", "blue", 1), group("保留", "green", 0)],
                    Some(&GroupRemap {
                        from: "工作".into(),
                        to: Some("新工作".into()),
                    }),
                )
                .unwrap();
            assert_eq!(edited.entries[0].updated_at, baseline.entries[0].updated_at);
            assert!(timestamp_newer(
                &edited.group_assignments["entry"].updated_at,
                &baseline.entries[0].updated_at
            ));
            assert_eq!(edited.entries[0].group.as_deref(), Some("新工作"));
            let renamed = $merge(baseline.clone(), edited.clone());
            let reverse = $merge(edited.clone(), baseline.clone());
            assert_eq!(
                serde_json::to_value(&renamed).unwrap(),
                serde_json::to_value(reverse).unwrap()
            );
            assert_eq!(
                renamed
                    .groups
                    .iter()
                    .map(|g| g.name.as_str())
                    .collect::<Vec<_>>(),
                ["保留", "新工作"]
            );
            assert_eq!(renamed.entries[0].group.as_deref(), Some("新工作"));
            assert_eq!(renamed.groups[0].color.as_deref(), Some("green"));

            // An independent content edit before the rename must win for content,
            // while the group-only assignment wins for group membership.
            let mut content_edit = baseline.clone();
            content_edit.entries[0].updated_at = "2026-12-01T01:00:00Z".into();
            let merged = $merge(content_edit.clone(), edited.clone());
            assert_eq!(
                merged.entries[0].updated_at,
                content_edit.entries[0].updated_at
            );
            assert_eq!(merged.entries[0].group.as_deref(), Some("新工作"));

            // An offline content edit must survive, but cannot recreate the deleted group.
            let mut offline = baseline.clone();
            offline.entries[0].id = "offline-only".into();
            offline.entries[0].updated_at = "2090-01-01T00:00:00Z".into();
            let merged = $merge(renamed.clone(), offline);
            let offline_entry = merged
                .entries
                .iter()
                .find(|e| e.id == "offline-only")
                .unwrap();
            assert_eq!(offline_entry.group.as_deref(), Some("新工作"));
            assert_eq!(offline_entry.updated_at, "2090-01-01T00:00:00Z");

            // Chained rename then delete also removes references from devices that missed both.
            edited
                .replace_groups(
                    vec![group("保留", "green", 0)],
                    Some(&GroupRemap {
                        from: "新工作".into(),
                        to: None,
                    }),
                )
                .unwrap();
            let deleted = $merge(baseline.clone(), edited.clone());
            assert_eq!(deleted.groups.len(), 1);
            assert_eq!(deleted.entries[0].group, None);
            assert_eq!(deleted.deleted_groups.len(), 2);
            assert_eq!(edited.entries[0].group, None);
            let roundtrip: $data =
                serde_json::from_slice(&serde_json::to_vec(&deleted).unwrap()).unwrap();
            assert_eq!($merge(roundtrip, baseline.clone()).groups, deleted.groups);

            // Explicit recreation is newer than the retained deletion marker.
            edited
                .replace_groups(
                    vec![group("新工作", "yellow", 0), group("保留", "green", 1)],
                    None,
                )
                .unwrap();
            let recreated = $merge(deleted.clone(), edited.clone());
            assert!(recreated.groups.iter().any(|g| g.name == "新工作"));
            assert_eq!(recreated.groups, $merge(edited, deleted).groups);
            // Recreating the name must not reattach entries removed by the deletion.
            assert_eq!($merge(baseline, recreated).entries[0].group, None);
        }
    };
}

group_lifecycle_test!(group_sync_totp_lifecycle, TotpData, merge_totp_data);
group_lifecycle_test!(
    group_sync_accounts_lifecycle,
    AccountData,
    merge_account_data
);
group_lifecycle_test!(group_sync_files_lifecycle, FileData, merge_file_data);
group_lifecycle_test!(group_sync_notes_lifecycle, NoteData, merge_note_data);

#[test]
fn group_sync_independent_edits_and_additions_survive_without_promoting_unchanged_groups() {
    let mut base = TotpData::default();
    base.replace_groups(vec![group("A", "red", 0), group("B", "red", 1)], None)
        .unwrap();
    let mut left = base.clone();
    let mut right = base.clone();
    left.replace_groups(
        vec![
            group("A", "blue", 0),
            group("B", "red", 1),
            group("C", "red", 2),
        ],
        None,
    )
    .unwrap();
    right
        .replace_groups(
            vec![
                group("A", "red", 0),
                group("B", "green", 1),
                group("D", "red", 2),
            ],
            None,
        )
        .unwrap();
    assert_eq!(left.groups[1].updated_at, base.groups[1].updated_at);
    assert_eq!(right.groups[0].updated_at, base.groups[0].updated_at);
    let merged = merge_totp_data(left.clone(), right.clone());
    assert_eq!(merged.groups.len(), 4);
    assert_eq!(merged.groups[0].color.as_deref(), Some("blue"));
    assert_eq!(merged.groups[1].color.as_deref(), Some("green"));
    assert_eq!(merged.groups, merge_totp_data(right, left).groups);
}

#[test]
fn group_sync_equal_time_edits_converge_and_equal_time_deletion_wins() {
    let mut left = TotpData::default();
    let mut a = group("A", "red", 0);
    a.updated_at = "2026-12-05T10:00:00Z".into();
    left.groups.push(a);
    let mut right = left.clone();
    right.groups[0].color = Some("blue".into());
    right.groups[0].updated_at = "2026-12-05T02:00:00-08:00".into();
    assert_eq!(
        merge_totp_data(left.clone(), right.clone()).groups,
        merge_totp_data(right.clone(), left.clone()).groups
    );
    right.groups.clear();
    right.deleted_groups.insert(
        "A".into(),
        GroupTombstone {
            updated_at: "2026-12-05T02:00:00-08:00".into(),
            replacement: None,
        },
    );
    assert!(merge_totp_data(left.clone(), right.clone())
        .groups
        .is_empty());
    assert!(merge_totp_data(right, left).groups.is_empty());
}

#[test]
fn group_sync_revision_advances_past_known_future_clock_and_ignores_ipc_revision() {
    let mut data: TotpData = fixture();
    data.groups[0].updated_at = "2090-01-01T00:00:00Z".into();
    let mut changed = data.groups.clone();
    changed[0].color = Some("blue".into());
    changed[0].updated_at = "1900-01-01T00:00:00Z".into();
    data.replace_groups(changed, None).unwrap();
    assert!(timestamp_newer(
        &data.groups[0].updated_at,
        "2090-01-01T00:00:00Z"
    ));
    let before = data.groups.clone();
    let mut unchanged = before.clone();
    unchanged[0].updated_at = "2100-01-01T00:00:00Z".into();
    data.replace_groups(unchanged, None).unwrap();
    assert_eq!(data.groups, before);
}

#[test]
fn group_sync_cyclic_rename_records_do_not_hang_or_restore_groups() {
    let mut data: TotpData = fixture();
    data.groups.clear();
    for (from, to) in [("工作", "B"), ("B", "工作")] {
        data.deleted_groups.insert(
            from.into(),
            GroupTombstone {
                updated_at: "2026-12-05T00:00:00Z".into(),
                replacement: Some(to.into()),
            },
        );
    }
    let merged = merge_totp_data(data, TotpData::default());
    assert_eq!(merged.entries[0].group, None);
}

#[test]
fn group_sync_newer_color_and_order_reach_a_stale_device() {
    let old: TotpData = serde_json::from_value(serde_json::json!({
        "entries": [], "groups": [{"name":"工作", "color":"red", "sortOrder":0}]
    }))
    .unwrap();
    let new: TotpData = serde_json::from_value(serde_json::json!({
        "entries": [], "groups": [{"name":"工作", "color":"blue", "sortOrder":2,
            "updatedAt":"2026-12-05T10:00:00Z"}]
    }))
    .unwrap();
    let merged = merge_totp_data(old, new);
    assert_eq!(merged.groups[0].color.as_deref(), Some("blue"));
    assert_eq!(merged.groups[0].sort_order, 2);
}

#[test]
fn group_sync_deleted_empty_group_does_not_return_from_stale_device() {
    let old: TotpData = serde_json::from_value(serde_json::json!({
        "entries": [], "groups": [{"name":"工作", "color":null, "sortOrder":0}]
    }))
    .unwrap();
    let deleted: TotpData = serde_json::from_value(serde_json::json!({
        "entries": [], "groups": [],
        "deletedGroups": {"工作": {"updatedAt":"2026-12-05T10:00:00Z", "replacement":null}}
    }))
    .unwrap();
    assert!(merge_totp_data(deleted.clone(), old.clone())
        .groups
        .is_empty());
    assert!(merge_totp_data(old, deleted).groups.is_empty());
}
