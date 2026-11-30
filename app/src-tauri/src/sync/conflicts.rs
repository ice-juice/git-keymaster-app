//! Explicit, version-bound TOTP conflict decisions. No seeds cross IPC.
use crate::error::{AppError, Result};
use crate::model::{Secrets, TotpData, TotpEntry, TotpSeedResolution};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConflictChoice {
    Local,
    Remote,
    Both,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictVersion {
    pub entry: TotpEntry,
    pub version: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TotpSyncConflict {
    pub id: String,
    pub local: ConflictVersion,
    pub remote: ConflictVersion,
    pub newer: Option<ConflictChoice>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConflictResolution {
    pub id: String,
    pub local_version: String,
    pub remote_version: String,
    pub choice: ConflictChoice,
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn version(entry: &TotpEntry, seed: &str) -> Result<String> {
    let mut entry = entry.clone();
    entry.has_seed = false;
    Ok(digest(&serde_json::to_vec(&(
        entry,
        digest(seed.as_bytes()),
    ))?))
}

fn preview_version(context: &str, entry: &TotpEntry, seed: &str) -> Result<ConflictVersion> {
    Ok(ConflictVersion {
        entry: entry.clone(),
        version: digest(&serde_json::to_vec(&(context, version(entry, seed)?))?),
    })
}

fn parsed_time(value: &str) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339).ok()
}

fn newer(local: &str, remote: &str) -> Option<ConflictChoice> {
    match parsed_time(local)?.cmp(&parsed_time(remote)?) {
        std::cmp::Ordering::Greater => Some(ConflictChoice::Local),
        std::cmp::Ordering::Less => Some(ConflictChoice::Remote),
        std::cmp::Ordering::Equal => None,
    }
}

fn acknowledged(data: &TotpData, id: &str, selected: &str, discarded: &str) -> bool {
    data.seed_resolutions.contains(&TotpSeedResolution {
        id: id.into(),
        selected_seed: digest(selected.as_bytes()),
        superseded_version: discarded.into(),
    })
}

struct Candidate {
    preview: TotpSyncConflict,
    acknowledged: Option<ConflictChoice>,
}

fn candidates(
    context: &str,
    local: &Secrets,
    remote: &Secrets,
    ld: &TotpData,
    rd: &TotpData,
) -> Result<Vec<Candidate>> {
    let mut result = Vec::new();
    // Only surviving entries can conflict; a stale tombstone must not hide a newer restored entry.
    let alive: HashSet<_> = crate::model::merge_totp_data(ld.clone(), rd.clone())
        .entries
        .into_iter()
        .map(|e| e.id)
        .collect();
    for le in &ld.entries {
        if !alive.contains(&le.id) {
            continue;
        }
        let Some(re) = rd.entries.iter().find(|e| e.id == le.id) else {
            continue;
        };
        let (Some(ls), Some(rs)) = (local.totp_seeds.get(&le.id), remote.totp_seeds.get(&le.id))
        else {
            continue;
        };
        if ls == rs {
            continue;
        }
        let l_ack = acknowledged(ld, &le.id, ls, &version(re, rs)?);
        let r_ack = acknowledged(rd, &le.id, rs, &version(le, ls)?);
        let ack = match (l_ack, r_ack) {
            (true, false) => Some(ConflictChoice::Local),
            (false, true) => Some(ConflictChoice::Remote),
            _ => None,
        };
        result.push(Candidate {
            preview: TotpSyncConflict {
                id: le.id.clone(),
                local: preview_version(context, le, ls)?,
                remote: preview_version(context, re, rs)?,
                newer: newer(&le.updated_at, &re.updated_at),
            },
            acknowledged: ack,
        });
    }
    result.sort_by(|a, b| a.preview.id.cmp(&b.preview.id));
    Ok(result)
}

/// Validate the entire batch before changing either snapshot. Tokens bind both versions and cloud scope.
pub fn prepare_merge(
    context: &str,
    local: &mut Secrets,
    remote: &mut Secrets,
    ld: &mut TotpData,
    rd: &mut TotpData,
    decisions: Option<&[ConflictResolution]>,
) -> Result<()> {
    let candidates = candidates(context, local, remote, ld, rd)?;
    let pending: Vec<_> = candidates
        .iter()
        .filter(|c| c.acknowledged.is_none())
        .map(|c| c.preview.clone())
        .collect();
    if let Some(decisions) = decisions {
        let unique: HashSet<_> = decisions.iter().map(|d| &d.id).collect();
        if decisions.is_empty()
            || unique.len() != decisions.len()
            || pending.len() != decisions.len()
            || pending.iter().any(|c| {
                !decisions.iter().any(|d| {
                    d.id == c.id
                        && d.local_version == c.local.version
                        && d.remote_version == c.remote.version
                })
            })
        {
            return Err(AppError::SyncConflictStale(pending));
        }
    } else if !pending.is_empty() {
        return Err(AppError::SyncConflicts(pending));
    }
    for candidate in candidates {
        let id = &candidate.preview.id;
        let choice = candidate.acknowledged.unwrap_or_else(|| {
            decisions
                .unwrap()
                .iter()
                .find(|d| &d.id == id)
                .unwrap()
                .choice
        });
        let le = candidate.preview.local.entry;
        let re = candidate.preview.remote.entry;
        let ls = local.totp_seeds[id].clone();
        let rs = remote.totp_seeds[id].clone();
        let (mut selected, seed, discarded, discarded_seed) = match choice {
            ConflictChoice::Remote => (re.clone(), rs.clone(), &le, &ls),
            _ => (le.clone(), ls.clone(), &re, &rs),
        };
        if candidate.acknowledged.is_none() {
            // Explicit decisions win even when one device's clock is ahead.
            let latest = [
                parsed_time(&le.updated_at),
                parsed_time(&re.updated_at),
                Some(time::OffsetDateTime::now_utc()),
            ]
            .into_iter()
            .flatten()
            .max()
            .unwrap();
            selected.updated_at = latest
                .checked_add(time::Duration::milliseconds(1))
                .ok_or_else(|| AppError::Invalid("2FA 修改时间超出范围".into()))?
                .format(&time::format_description::well_known::Rfc3339)
                .map_err(|_| AppError::Invalid("2FA 修改时间无效".into()))?;
            ld.seed_resolutions.insert(TotpSeedResolution {
                id: id.clone(),
                selected_seed: digest(seed.as_bytes()),
                superseded_version: version(discarded, discarded_seed)?,
            });
            if choice == ConflictChoice::Both {
                let mut copy = re.clone();
                copy.id = uuid::Uuid::new_v4().to_string();
                copy.issuer = format!("{}（冲突副本）", copy.issuer);
                copy.updated_at = selected.updated_at.clone();
                local.totp_seeds.insert(copy.id.clone(), rs);
                ld.entries.push(copy);
            }
        }
        // Align metadata and seed together before the normal metadata merge.
        for data in [&mut *ld, &mut *rd] {
            if let Some(entry) = data.entries.iter_mut().find(|e| &e.id == id) {
                *entry = selected.clone();
            }
        }
        local.totp_seeds.insert(id.clone(), seed.clone());
        remote.totp_seeds.insert(id.clone(), seed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, issuer: &str, at: &str) -> TotpEntry {
        serde_json::from_value(serde_json::json!({
            "id": id, "issuer": issuer, "account": "demo@example.test", "algorithm": "SHA1",
            "digits": 6, "period": 30, "sortOrder": 0, "createdAt": at, "updatedAt": at,
        }))
        .unwrap()
    }

    fn pair() -> (Secrets, Secrets, TotpData, TotpData) {
        let mut l = Secrets::default();
        let mut r = Secrets::default();
        l.totp_seeds
            .insert("a".into(), "LOCAL-SYNTHETIC-SEED".into());
        r.totp_seeds
            .insert("a".into(), "REMOTE-SYNTHETIC-SEED".into());
        let ld = TotpData {
            entries: vec![entry("a", "local service", "2026-11-01T01:00:00Z")],
            ..Default::default()
        };
        let mut rd = TotpData {
            entries: vec![entry("a", "cloud service", "2026-11-02T01:00:00Z")],
            ..Default::default()
        };
        rd.entries[0].digits = 8;
        (l, r, ld, rd)
    }

    fn decisions(
        l: &Secrets,
        r: &Secrets,
        ld: &TotpData,
        rd: &TotpData,
        choice: ConflictChoice,
    ) -> Vec<ConflictResolution> {
        candidates("test-scope", l, r, ld, rd)
            .unwrap()
            .into_iter()
            .filter(|c| c.acknowledged.is_none())
            .map(|c| ConflictResolution {
                id: c.preview.id,
                local_version: c.preview.local.version,
                remote_version: c.preview.remote.version,
                choice,
            })
            .collect()
    }

    #[test]
    fn unresolved_conflict_is_structured_and_never_exposes_seeds() {
        let (mut l, mut r, mut ld, mut rd) = pair();
        let before = serde_json::to_vec(&(&l, &ld)).unwrap();
        let err = prepare_merge("test-scope", &mut l, &mut r, &mut ld, &mut rd, None).unwrap_err();
        let wire = serde_json::to_string(&err).unwrap();
        assert!(wire.contains("SYNC_CONFLICT"));
        assert!(wire.contains("local service") && wire.contains("cloud service"));
        assert!(!wire.contains("SYNTHETIC-SEED") && !wire.contains("totpSeeds"));
        assert_eq!(before, serde_json::to_vec(&(&l, &ld)).unwrap());
    }

    #[test]
    fn chosen_seed_and_metadata_stay_together_for_both_directions() {
        for choice in [ConflictChoice::Local, ConflictChoice::Remote] {
            let (mut l, mut r, mut ld, mut rd) = pair();
            let picked = decisions(&l, &r, &ld, &rd, choice);
            prepare_merge(
                "test-scope",
                &mut l,
                &mut r,
                &mut ld,
                &mut rd,
                Some(&picked),
            )
            .unwrap();
            let secrets =
                crate::model::merge_secrets_with_meta(l, &r, Some(&ld), Some(&rd), None, None);
            let data = crate::model::merge_totp_data(ld, rd);
            assert_eq!(data.entries.len(), 1);
            let (seed, issuer, digits) = if choice == ConflictChoice::Local {
                ("LOCAL-SYNTHETIC-SEED", "local service", 6)
            } else {
                ("REMOTE-SYNTHETIC-SEED", "cloud service", 8)
            };
            assert_eq!(secrets.totp_seeds["a"], seed);
            assert_eq!(data.entries[0].issuer, issuer);
            assert_eq!(data.entries[0].digits, digits);
            assert_eq!(data.seed_resolutions.len(), 1);
        }
    }

    #[test]
    fn keep_both_preserves_remote_parameters_under_a_new_id() {
        let (mut l, mut r, mut ld, mut rd) = pair();
        let picked = decisions(&l, &r, &ld, &rd, ConflictChoice::Both);
        prepare_merge(
            "test-scope",
            &mut l,
            &mut r,
            &mut ld,
            &mut rd,
            Some(&picked),
        )
        .unwrap();
        assert_eq!(ld.entries.len(), 2);
        let copy = ld.entries.iter().find(|e| e.id != "a").unwrap();
        assert_eq!(copy.digits, 8);
        assert_eq!(l.totp_seeds[&copy.id], "REMOTE-SYNTHETIC-SEED");
        assert_eq!(l.totp_seeds["a"], "LOCAL-SYNTHETIC-SEED");
        assert!(copy.issuer.contains("冲突副本"));
    }

    #[test]
    fn decisions_propagate_to_stale_devices_and_retries_do_not_duplicate_copies() {
        for choice in [
            ConflictChoice::Local,
            ConflictChoice::Remote,
            ConflictChoice::Both,
        ] {
            let (mut l, mut r, mut ld, mut rd) = pair();
            let (old_l, old_r, old_ld, old_rd) = (l.clone(), r.clone(), ld.clone(), rd.clone());
            let picked = decisions(&l, &r, &ld, &rd, choice);
            prepare_merge(
                "test-scope",
                &mut l,
                &mut r,
                &mut ld,
                &mut rd,
                Some(&picked),
            )
            .unwrap();
            let selected = l.clone();
            let merged = crate::model::merge_totp_data(ld, rd);
            for (mut old, mut data) in [(old_l, old_ld), (old_r, old_rd)] {
                let mut cloud = selected.clone();
                let mut cloud_data = merged.clone();
                prepare_merge(
                    "test-scope",
                    &mut old,
                    &mut cloud,
                    &mut data,
                    &mut cloud_data,
                    None,
                )
                .unwrap();
                let once = crate::model::merge_totp_data(data, cloud_data.clone());
                assert_eq!(old.totp_seeds["a"], selected.totp_seeds["a"]);
                assert_eq!(
                    once.entries.len(),
                    if choice == ConflictChoice::Both { 2 } else { 1 }
                );
                let mut again = once.clone();
                prepare_merge(
                    "test-scope",
                    &mut old,
                    &mut cloud,
                    &mut again,
                    &mut cloud_data,
                    None,
                )
                .unwrap();
                assert_eq!(
                    crate::model::merge_totp_data(again, cloud_data)
                        .entries
                        .len(),
                    once.entries.len()
                );
            }
        }
    }

    #[test]
    fn changed_local_remote_or_scope_rejects_old_choices_without_mutation() {
        for change in 0..5 {
            let (mut l, mut r, mut ld, mut rd) = pair();
            let picked = decisions(&l, &r, &ld, &rd, ConflictChoice::Remote);
            match change {
                0 => {
                    ld.entries[0].note = Some("edited locally".into());
                }
                1 => {
                    rd.entries[0].account = "changed@example.test".into();
                }
                2 => {
                    l.totp_seeds.insert("a".into(), "NEW-LOCAL-SEED".into());
                }
                3 => {
                    r.totp_seeds.insert("a".into(), "NEW-REMOTE-SEED".into());
                }
                _ => {}
            }
            let before = serde_json::to_vec(&(&l, &r, &ld, &rd)).unwrap();
            let scope = if change == 4 {
                "another-workspace-or-bucket"
            } else {
                "test-scope"
            };
            assert!(matches!(
                prepare_merge(scope, &mut l, &mut r, &mut ld, &mut rd, Some(&picked)),
                Err(AppError::SyncConflictStale(_))
            ));
            assert_eq!(before, serde_json::to_vec(&(&l, &r, &ld, &rd)).unwrap());
        }
    }

    #[test]
    fn empty_duplicate_partial_and_extra_choices_are_rejected() {
        for mode in 0..4 {
            let (mut l, mut r, mut ld, mut rd) = pair();
            let mut picked = decisions(&l, &r, &ld, &rd, ConflictChoice::Both);
            match mode {
                0 => picked.clear(),
                1 => picked.push(picked[0].clone()),
                2 => {
                    ld.entries.push(entry("b", "other", "2026-11-01T01:00:00Z"));
                    rd.entries.push(entry("b", "other", "2026-11-01T01:00:00Z"));
                    l.totp_seeds.insert("b".into(), "L".into());
                    r.totp_seeds.insert("b".into(), "R".into());
                }
                _ => picked[0].id = "unknown".into(),
            }
            assert!(matches!(
                prepare_merge(
                    "test-scope",
                    &mut l,
                    &mut r,
                    &mut ld,
                    &mut rd,
                    Some(&picked)
                ),
                Err(AppError::SyncConflictStale(_))
            ));
            assert_eq!(l.totp_seeds["a"], "LOCAL-SYNTHETIC-SEED");
            assert!(ld.seed_resolutions.is_empty());
        }
    }

    #[test]
    fn deleted_entries_do_not_conflict_but_stale_tombstones_do_not_hide_restored_entries() {
        let (mut l, mut r, mut ld, mut rd) = pair();
        rd.deleted_entries
            .insert("a".into(), "2026-11-03T01:00:00Z".into());
        prepare_merge("test-scope", &mut l, &mut r, &mut ld, &mut rd, None).unwrap();
        ld.entries[0].updated_at = "2026-11-04T01:00:00Z".into();
        assert!(matches!(
            prepare_merge("test-scope", &mut l, &mut r, &mut ld, &mut rd, None),
            Err(AppError::SyncConflicts(_))
        ));
    }

    #[test]
    fn a_new_seed_after_resolution_requires_a_new_decision() {
        let (mut l, mut r, mut ld, mut rd) = pair();
        let (mut old, mut old_data) = (r.clone(), rd.clone());
        let picked = decisions(&l, &r, &ld, &rd, ConflictChoice::Local);
        prepare_merge(
            "test-scope",
            &mut l,
            &mut r,
            &mut ld,
            &mut rd,
            Some(&picked),
        )
        .unwrap();
        old.totp_seeds.insert("a".into(), "THIRD-SEED".into());
        assert!(matches!(
            prepare_merge("test-scope", &mut old, &mut l, &mut old_data, &mut ld, None),
            Err(AppError::SyncConflicts(_))
        ));
    }

    #[test]
    fn newer_selection_compares_instants_and_leaves_ties_or_invalid_times_unselected() {
        assert_eq!(
            newer("2026-11-01T08:00:00+08:00", "2026-11-01T00:00:00Z"),
            None
        );
        assert_eq!(
            newer("2026-11-01T08:00:00+08:00", "2026-11-01T01:00:00Z"),
            Some(ConflictChoice::Remote)
        );
        assert_eq!(newer("bad", "2026-11-01T01:00:00Z"), None);
    }
}
