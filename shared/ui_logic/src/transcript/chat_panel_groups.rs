use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use serde::Serialize;

use super::super::group::MIN_GROUP;

#[derive(Clone)]
pub(super) struct GroupEntry {
    pub key: String,
    pub run: Option<String>,
}

#[derive(Default)]
pub(super) struct GroupProjection {
    entries: Vec<GroupEntry>,
    index: HashMap<String, usize>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GroupChanges {
    #[serde(rename = "visibleSplices")]
    pub splices: Vec<VisibleSplice>,
    pub group_upsert: BTreeMap<String, Vec<String>>,
    pub group_remove: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct VisibleSplice {
    remove: Vec<String>,
    insert: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<String>,
}

fn same_run(left: &GroupEntry, right: &GroupEntry) -> bool {
    left.run.is_some() && left.run == right.run
}

fn layout(entries: &[GroupEntry]) -> (Vec<String>, BTreeMap<String, Vec<String>>) {
    let mut visible = Vec::new();
    let mut groups = BTreeMap::new();
    for chunk in entries.chunk_by(same_run) {
        let key = chunk[0].key.clone();
        visible.push(key.clone());
        if chunk.len() >= MIN_GROUP {
            groups.insert(key, chunk.iter().map(|entry| entry.key.clone()).collect());
        }
    }
    (visible, groups)
}

impl GroupProjection {
    pub fn rebuild(&mut self, entries: Vec<GroupEntry>) {
        self.index.clear();
        self.entries = entries;
        self.index_from(0);
    }

    fn index_from(&mut self, start: usize) {
        self.index.extend(
            self.entries[start..]
                .iter()
                .enumerate()
                .map(|(offset, entry)| (entry.key.clone(), start + offset)),
        );
    }

    pub fn layout(&self) -> (Vec<String>, BTreeMap<String, Vec<String>>) {
        layout(&self.entries)
    }

    pub fn position(&self, key: &str) -> Option<usize> {
        self.index.get(key).copied()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn update(&mut self, entry: GroupEntry, changes: &mut GroupChanges) {
        if let Some(index) = self.position(&entry.key) {
            if entry.run != self.entries[index].run {
                self.replace(index..index + 1, [entry], changes);
            }
        }
    }

    pub fn replace(
        &mut self,
        range: Range<usize>,
        new: impl IntoIterator<Item = GroupEntry>,
        changes: &mut GroupChanges,
    ) {
        // The neighboring runs can merge or split when the boundary changes.
        let mut start = range.start.saturating_sub(1);
        while start > 0 && same_run(&self.entries[start - 1], &self.entries[start]) {
            start -= 1;
        }
        let mut end = (range.end + 1).min(self.len());
        while end < self.len() && same_run(&self.entries[end - 1], &self.entries[end]) {
            end += 1;
        }
        let (old_visible, old_groups) = layout(&self.entries[start..end]);
        let removed = range.len();
        let position = range.start;
        for entry in &self.entries[range.clone()] {
            self.index.remove(&entry.key);
        }
        let previous_len = self.len();
        self.entries.splice(range, new);
        let inserted = self.len() + removed - previous_len;
        if removed == inserted {
            for (offset, entry) in self.entries[position..position + inserted]
                .iter()
                .enumerate()
            {
                self.index.insert(entry.key.clone(), position + offset);
            }
        } else {
            self.index_from(position);
        }
        let end = end + inserted - removed;
        let (new_visible, new_groups) = layout(&self.entries[start..end]);
        for key in old_groups
            .keys()
            .filter(|key| !new_groups.contains_key(*key))
        {
            changes.group_upsert.remove(key);
            changes.group_remove.push(key.clone());
        }
        for (key, members) in new_groups {
            if old_groups.get(&key) != Some(&members) {
                changes.group_upsert.insert(key, members);
            }
        }
        let prefix = old_visible
            .iter()
            .zip(&new_visible)
            .take_while(|(old, new)| old == new)
            .count();
        let old_suffix = &old_visible[prefix..];
        let new_suffix = &new_visible[prefix..];
        let trailing = old_suffix
            .iter()
            .rev()
            .zip(new_suffix.iter().rev())
            .take_while(|(old, new)| old == new)
            .count();
        let remove = &old_suffix[..old_suffix.len() - trailing];
        let insert = &new_suffix[..new_suffix.len() - trailing];
        if !remove.is_empty() || !insert.is_empty() {
            let before = new_suffix
                .get(insert.len())
                .cloned()
                .or_else(|| self.entries.get(end).map(|entry| entry.key.clone()));
            changes.splices.push(VisibleSplice {
                remove: remove.to_vec(),
                insert: insert.to_vec(),
                before,
            });
        }
    }
}
