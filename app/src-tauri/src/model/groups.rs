//! Per-name group revisions and persistent deletion/rename records.
//! Legacy groups have no revision; an explicit edit always supersedes them.
use super::{AccountData, FileData, GroupMeta, GroupRemap, NoteData, TotpData};
use crate::error::{AppError, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GroupTombstone {
    pub updated_at: String,
    /// A rename redirects old references; a deletion moves them to ungrouped.
    pub replacement: Option<String>,
}

/// Group-only changes must not advance the entry's content/secret revision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GroupAssignment {
    pub updated_at: String,
    pub group: Option<String>,
}

pub(super) fn merge_assignments(
    mut local: BTreeMap<String, GroupAssignment>,
    remote: BTreeMap<String, GroupAssignment>,
) -> BTreeMap<String, GroupAssignment> {
    for (id, assignment) in remote {
        let replace = local.get(&id).is_none_or(|old| {
            compare_time(&assignment.updated_at, &old.updated_at)
                .then_with(|| assignment.group.cmp(&old.group))
                .then_with(|| assignment.updated_at.cmp(&old.updated_at))
                == Ordering::Greater
        });
        if replace {
            local.insert(id, assignment);
        }
    }
    local
}

fn compare_time(a: &str, b: &str) -> Ordering {
    match (super::parse_rfc3339(a), super::parse_rfc3339(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => a.cmp(b),
    }
}

/// Advance past known revisions even if the device clock moved backwards.
fn next_revision<'a>(known: impl Iterator<Item = &'a str>) -> Result<String> {
    let mut at = time::OffsetDateTime::now_utc();
    for previous in known.filter_map(super::parse_rfc3339) {
        if previous >= at {
            at = previous
                .checked_add(time::Duration::nanoseconds(1))
                .ok_or_else(|| AppError::Invalid("分组修改时间超出支持范围".into()))?;
        }
    }
    at.format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| AppError::Invalid("分组修改时间超出支持范围".into()))
}

pub(super) fn merge_groups(
    local: Vec<GroupMeta>,
    remote: Vec<GroupMeta>,
    mut deleted: BTreeMap<String, GroupTombstone>,
    remote_deleted: BTreeMap<String, GroupTombstone>,
) -> (Vec<GroupMeta>, BTreeMap<String, GroupTombstone>) {
    for (name, tombstone) in remote_deleted {
        let replace = deleted.get(&name).is_none_or(|old| {
            // Equal-time deletes beat renames; ties never depend on sync direction.
            compare_time(&tombstone.updated_at, &old.updated_at)
                .then_with(|| old.replacement.cmp(&tombstone.replacement))
                .then_with(|| tombstone.updated_at.cmp(&old.updated_at))
                == Ordering::Greater
        });
        if replace {
            deleted.insert(name, tombstone);
        }
    }
    let mut groups: BTreeMap<String, GroupMeta> = BTreeMap::new();
    for group in local.into_iter().chain(remote) {
        let replace = groups.get(&group.name).is_none_or(|old| {
            compare_time(&group.updated_at, &old.updated_at)
                .then_with(|| (&group.color, group.sort_order).cmp(&(&old.color, old.sort_order)))
                .then_with(|| group.updated_at.cmp(&old.updated_at))
                == Ordering::Greater
        });
        if replace {
            groups.insert(group.name.clone(), group);
        }
    }
    let mut groups: Vec<_> = groups
        .into_values()
        .filter(|group| {
            deleted.get(&group.name).is_none_or(|tombstone| {
                compare_time(&group.updated_at, &tombstone.updated_at) == Ordering::Greater
            })
        })
        .collect();
    groups.sort_by(|a, b| {
        a.sort_order
            .cmp(&b.sort_order)
            .then_with(|| a.name.cmp(&b.name))
    });
    (groups, deleted)
}

fn reconcile_reference(
    current: &mut Option<String>,
    live: &HashSet<&str>,
    deleted: &BTreeMap<String, GroupTombstone>,
) {
    let mut visited = HashSet::new();
    while let Some(name) = current.as_deref() {
        if live.contains(name) {
            break;
        }
        let Some(tombstone) = deleted.get(name) else {
            break;
        };
        if !visited.insert(name.to_owned()) {
            *current = None;
            break;
        }
        *current = tombstone.replacement.clone();
    }
}

macro_rules! impl_group_data {
    ($($data:ty),+ $(,)?) => { $(
        impl $data {
            /// Called within the command's read/modify/write transaction.
            pub fn replace_groups(&mut self, mut groups: Vec<GroupMeta>, remap: Option<&GroupRemap>) -> Result<()> {
                let at = next_revision(self.groups.iter().map(|g| g.updated_at.as_str())
                    .chain(self.deleted_groups.values().map(|g| g.updated_at.as_str()))
                    .chain(self.group_assignments.values().map(|g| g.updated_at.as_str()))
                    .chain(self.entries.iter().map(|e| e.updated_at.as_str())))?;
                let names: HashSet<_> = groups.iter().map(|g| g.name.as_str()).collect();
                for old in &self.groups {
                    if !names.contains(old.name.as_str()) {
                        let replacement = remap.filter(|r| r.from.trim() == old.name)
                            .and_then(|r| r.to.as_deref()).map(str::trim)
                            .filter(|name| !name.is_empty()).map(str::to_owned);
                        self.deleted_groups.insert(old.name.clone(), GroupTombstone {
                            updated_at: at.clone(), replacement,
                        });
                    }
                }
                for group in &mut groups {
                    // Revision is owned by the backend, never trusted from an IPC draft.
                    group.updated_at = match self.groups.iter().find(|old| old.name == group.name) {
                        Some(old) if old.color == group.color && old.sort_order == group.sort_order => old.updated_at.clone(),
                        _ => at.clone(),
                    };
                }
                self.groups = groups;
                let live: HashSet<_> = self.groups.iter().map(|g| g.name.as_str()).collect();
                for entry in &mut self.entries {
                    let previous = entry.group.clone();
                    if let Some(remap) = remap { super::remap_entry_group(&mut entry.group, remap); }
                    reconcile_reference(&mut entry.group, &live, &self.deleted_groups);
                    if previous != entry.group {
                        self.group_assignments.insert(entry.id.clone(), GroupAssignment {
                            updated_at: at.clone(), group: entry.group.clone(),
                        });
                    }
                }
                Ok(())
            }

            pub(super) fn reconcile_group_references(&mut self) {
                let live: HashSet<_> = self.groups.iter().map(|g| g.name.as_str()).collect();
                for entry in &mut self.entries {
                    if let Some(assignment) = self.group_assignments.get(&entry.id) {
                        if compare_time(&assignment.updated_at, &entry.updated_at) != Ordering::Less {
                            entry.group = assignment.group.clone();
                        }
                    }
                    // Do not promote old content/secret revisions merely by receiving a rename.
                    reconcile_reference(&mut entry.group, &live, &self.deleted_groups);
                }
            }
        }
    )+ };
}
impl_group_data!(TotpData, AccountData, FileData, NoteData);
