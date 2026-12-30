// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! The names a batch rename gives its items, worked out before anything is renamed: all to one
//! typed name (the File Explorer's own numbering, [`super::batch_names`]), or by rules, a find
//! and replace, a case, a prefix or suffix and a number.
//!
//! Nothing here touches the file system. It is given what the listing says is in the folders
//! (`unselected` names, per folder, the items' own among them), and that is what it checks
//! against; a name that turns out to be taken where the listing doesn't show it is the
//! operation's to find out.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arke_core::path::{split_hidden_extension, validate_file_name, NameError};
use arke_core::site::off_disk;
use arke_core::tree;
use arke_core::{Entry, Fs};

use super::batch_names::BatchRename;

/// One item of a batch rename, in the order the list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchItem {
    /// Its row: its own name, or its path within a folder expanded in the list.
    pub row: Arc<str>,
    /// Its path.
    pub path: PathBuf,
    /// The folder it is in, in [`BatchSnapshot::folders`].
    pub folder: usize,
    /// The name it has in its folder.
    pub leaf: String,
    /// The extension it keeps, with the dot; empty for a folder and for a file without one.
    pub ext: String,
    /// A folder, or a link to one.
    pub is_dir: bool,
    /// Its name is what the folder's `desktop.ini` gives it (#370), not the name its path has:
    /// the rules here can't be applied to it.
    pub shown: bool,
    /// It is under a folder of the selection: renaming that folder first would move it, and
    /// renaming it under the old folder's name would be the wrong path.
    pub nested: bool,
}

/// What a batch rename is about: the items, in the order shown, and the folders they are in.
#[derive(Clone, Debug)]
pub struct BatchSnapshot {
    root: PathBuf,
    items: Vec<BatchItem>,
    folders: Vec<PathBuf>,
    cursor: Option<usize>,
}

impl BatchSnapshot {
    /// Makes a snapshot of `selected` (the list's rows, in the order it shows them), each by what
    /// `entries` says of it.
    pub fn new(
        root: &Path,
        selected: &[Arc<str>],
        entries: &[Entry],
        cursor: Option<&Arc<str>>,
    ) -> Self {
        let by_name: HashMap<&Arc<str>, &Entry> =
            entries.iter().map(|e| (&e.name, e)).collect();
        let selected_lower: HashSet<String> =
            selected.iter().map(|row| row.to_lowercase()).collect();

        let mut folders = Vec::new();
        let mut folder_of: HashMap<String, usize> = HashMap::new();
        let mut items = Vec::new();
        for row in selected {
            // The row the list has no entry for is left out: what it is decides how the rules
            // may take it, so it is not guessed at.
            let Some(entry) = by_name.get(row) else {
                continue;
            };
            // The folder is told by the parent as the row spells it, which is what the rename's
            // own numbering counts by too ([`super::batch_names`]): the two must go together.
            let parent = tree::parent(row).unwrap_or_default();
            let path = root.join(&**row);
            let folder = *folder_of.entry(parent.to_owned()).or_insert_with(|| {
                folders.push(path.parent().unwrap_or(root).to_path_buf());
                folders.len() - 1
            });
            let is_dir = entry.is_dir_like();
            let leaf = tree::leaf(row).to_owned();
            let ext = (!is_dir)
                .then(|| split_hidden_extension(&leaf).1.to_owned())
                .unwrap_or_default();
            items.push(BatchItem {
                row: Arc::clone(row),
                path,
                folder,
                leaf,
                ext,
                is_dir,
                shown: entry.shown.is_some(),
                nested: Self::under_selected(row, &selected_lower),
            });
        }
        // The cursor goes with names, not places, so a row left out moves none of the others.
        let cursor = cursor.and_then(|row| items.iter().position(|item| &item.row == row));
        Self {
            root: root.to_path_buf(),
            items,
            folders,
            cursor,
        }
    }

    fn under_selected(row: &Arc<str>, selected: &HashSet<String>) -> bool {
        let mut up = tree::parent(row);
        while let Some(parent) = up {
            if selected.contains(&parent.to_lowercase()) {
                return true;
            }
            up = tree::parent(parent);
        }
        false
    }

    pub fn items(&self) -> &[BatchItem] {
        &self.items
    }

    pub fn folders(&self) -> &[PathBuf] {
        &self.folders
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn cursor_item(&self) -> Option<&BatchItem> {
        self.cursor.and_then(|c| self.items.get(c))
    }

    /// The items' rows, in the order shown.
    pub fn rows(&self) -> Vec<Arc<str>> {
        self.items.iter().map(|i| Arc::clone(&i.row)).collect()
    }

    /// The row the keyboard was on (the one F2 was pressed on).
    pub fn cursor_row(&self) -> Option<Arc<str>> {
        self.cursor_item().map(|i| Arc::clone(&i.row))
    }

    /// What the folders hold that isn't one of the items: the names `loaded` (the list's rows)
    /// says of them, each in lowercase, per folder. A folder is told by the parent as the rows
    /// spell it, the same as [`BatchSnapshot::new`] tells the folders apart.
    pub fn unselected_names_from(
        &self,
        loaded: impl IntoIterator<Item = Arc<str>>,
    ) -> Vec<HashSet<String>> {
        let folder_of: HashMap<String, usize> = self
            .items
            .iter()
            .map(|i| {
                (
                    tree::parent(&i.row).unwrap_or_default().to_owned(),
                    i.folder,
                )
            })
            .collect();
        let mut names = vec![HashSet::new(); self.folders.len()];
        for row in loaded {
            let parent = tree::parent(&row).unwrap_or_default();
            if let Some(&folder) = folder_of.get(parent) {
                names[folder].insert(tree::leaf(&row).to_lowercase());
            }
        }
        for item in &self.items {
            names[item.folder].remove(&item.leaf.to_lowercase());
        }
        names
    }

    /// What the folders themselves hold, each listed: [`Self::unselected_names_from`] from the
    /// folder's own names. `None` where a folder can't be listed (a server, a phone, an archive)
    /// or isn't all of it.
    pub fn disk_names(fs: &dyn Fs, snapshot: &BatchSnapshot) -> Option<Vec<HashSet<String>>> {
        if snapshot.folders().iter().any(|folder| off_disk(folder)) {
            return None;
        }
        let mut names = vec![HashSet::new(); snapshot.folders().len()];
        for (ix, folder) in snapshot.folders().iter().enumerate() {
            for entry in fs.read_dir(folder).ok()?.filter_map(|entry| entry.ok()) {
                names[ix].insert(entry.name.to_lowercase());
            }
        }
        for item in snapshot.items() {
            names[item.folder].remove(&item.leaf.to_lowercase());
        }
        Some(names)
    }
}

/// A rename of a selection to one name: the typed name.
#[derive(Clone, Debug, Default)]
pub struct UnifiedRule {
    pub name: String,
}

/// The rules a selection is renamed by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleState {
    pub find: String,
    pub replace: String,
    pub match_case: bool,
    pub case_mode: CaseMode,
    pub prefix: String,
    pub suffix: String,
    pub numbering: bool,
    pub start: String,
    pub step: String,
    pub width: String,
}

impl RuleState {
    /// As the dialog shows it: the numbers read as their own text, so an empty one is a problem
    /// to show, not a guess.
    pub fn for_dialog() -> Self {
        Self {
            find: String::new(),
            replace: String::new(),
            match_case: false,
            case_mode: CaseMode::Keep,
            prefix: String::new(),
            suffix: String::new(),
            numbering: false,
            start: "1".to_owned(),
            step: "1".to_owned(),
            width: "1".to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CaseMode {
    #[default]
    Keep,
    Lower,
    Upper,
}

/// What keeps one name from being given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowProblem {
    /// Not a name the file system takes.
    Invalid(NameError),
    /// The rules left it with nothing to stand for.
    EmptyStem,
    /// Two items of the batch would come out the same.
    Duplicate,
    /// Something else in the folder has it.
    Taken,
    /// It is the name of another item of the batch: swapping or chaining them isn't supported.
    Occupies,
    /// It is a name a folder's `desktop.ini` gives it, which the rules can't touch (#370).
    Shown,
    /// It is in a folder of the same selection, which would be renamed out from under it.
    Nested,
}

/// What is wrong with the preview as a whole: what the dialog's number fields ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalProblem {
    /// The name is empty.
    EmptyName,
    /// The sequence's `start`, `step` or `width` isn't what it must be.
    Numbers,
}

/// The names a batch rename gives its items, in the order shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchPreview {
    pub rows: Vec<BatchRow>,
    /// How many would be renamed (not just given the name they have).
    pub changed: usize,
    /// How many have a problem that keeps them out.
    pub blocked: usize,
    /// What the dialog as a whole asks (an empty name, the numbers).
    pub global_problem: Option<GlobalProblem>,
}

/// One line of the preview: what the item has, what it gets, and why not, if it won't.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchRow {
    /// Where it is in the preview (and in the snapshot's items).
    pub index: usize,
    /// What it is called now, as the list has it (with its folder, where the list has it in one).
    pub old_name: Arc<str>,
    /// What it would be called, as the list has it.
    pub new_name: Arc<str>,
    /// What it would be called in its folder.
    pub new_leaf: String,
    /// It is already so named, and stays so.
    pub changed: bool,
    /// Why it won't be renamed; `None` when it will (or already is so named).
    pub problem: Option<RowProblem>,
}

impl BatchPreview {
    /// Whether it can be run: nothing blocked, nothing asked, and something to do.
    #[cfg(test)]
    pub fn can_apply(&self) -> bool {
        self.blocked == 0 && self.global_problem.is_none() && self.changed > 0
    }

    /// The items and their new names, the ones that would be renamed.
    pub fn renames(&self, snapshot: &BatchSnapshot) -> Vec<(PathBuf, String)> {
        self.rows
            .iter()
            .filter(|row| row.changed && row.problem.is_none())
            .map(|row| {
                (
                    snapshot.items()[row.index].path.clone(),
                    row.new_leaf.clone(),
                )
            })
            .collect()
    }
}

/// The names a batch of items gets under one typed name: the File Explorer's own (see
/// [`super::batch_names`]), so what is taken is passed over.
pub fn unified_preview(
    snapshot: &BatchSnapshot,
    rule: &UnifiedRule,
    edited_is_file: bool,
    unselected: &[HashSet<String>],
) -> BatchPreview {
    let name = rule.name.trim();
    // What the name becomes, without the extension the item it is edited on has (or none, when it
    // is a folder): the name the box has it.
    let stem = if name.is_empty() {
        String::new()
    } else if edited_is_file {
        std::path::Path::new(name)
            .file_stem()
            .map_or_else(|| name.to_owned(), |s| s.to_string_lossy().into_owned())
    } else {
        name.to_owned()
    };
    // The items' own names are among what is taken, as the numbering counts on them being: what
    // it gives one item must not be another's to give up. Each is put back, as the folder's
    // listing has it once the items themselves are left out of it.
    let mut taken = unselected.to_vec();
    for item in snapshot.items() {
        taken[item.folder].insert(item.leaf.to_lowercase());
    }
    let batch = BatchRename::new(
        snapshot.root(),
        stem,
        snapshot
            .items()
            .iter()
            .map(|i| (i.row.clone(), i.ext.clone(), i.is_dir)),
    );
    let names = batch.names_with_unselected(taken);
    let rows: Vec<BatchRow> = snapshot
        .items()
        .iter()
        .enumerate()
        .map(|(ix, item)| {
            let new_leaf = names[ix].clone();
            let new_name = tree::join(tree::parent(&item.row), &new_leaf);
            // What the box left as it typed it is what the file system is asked to take, so it is
            // checked as the rules' names are.
            let problem = name
                .is_empty()
                .then(|| RowProblem::Invalid(NameError::Empty))
                .or_else(|| validate_file_name(&new_leaf).err().map(RowProblem::Invalid));
            let changed = problem.is_none() && new_leaf != item.leaf;
            BatchRow {
                index: ix,
                old_name: Arc::clone(&item.row),
                new_name,
                new_leaf,
                changed,
                problem,
            }
        })
        .collect();
    let changed = rows.iter().filter(|row| row.changed).count();
    let blocked = rows.iter().filter(|row| row.problem.is_some()).count();
    BatchPreview {
        rows,
        changed,
        blocked,
        global_problem: (name.is_empty()).then_some(GlobalProblem::EmptyName),
    }
}

/// The names a batch of items gets under the rules: find and replace (over the name, so the
/// extension isn't looked at unless it is in the find), case, then the prefix and suffix
/// (where a `{n}` goes, and where the number is put when there is none of it). The names are
/// checked against what the folders already have and against each other, by case as the file
/// system does it.
pub fn rules_preview(
    snapshot: &BatchSnapshot,
    rules: &RuleState,
    unselected: &[HashSet<String>],
) -> BatchPreview {
    let (start, step, width, global) = number_of(rules);
    let has_token = rules.prefix.contains("{n}") || rules.suffix.contains("{n}");
    let items = snapshot.items();
    // Rows blocked in an earlier pass (a name taken or shared): they stay out of the batch and
    // their number is not kept, so the rows after them move up into the gap. The maps are keyed
    // by the row's index; the row itself is kept as it was, with the reason shown.
    let mut blocked: HashMap<usize, (String, RowProblem)> = HashMap::new();
    loop {
        let mut number = 0u64;
        let mut rows: Vec<BatchRow> = items
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                if let Some((leaf, problem)) = blocked.get(&ix) {
                    return BatchRow {
                        index: ix,
                        old_name: Arc::clone(&item.row),
                        new_name: tree::join(tree::parent(&item.row), leaf),
                        new_leaf: leaf.clone(),
                        changed: false,
                        problem: Some(*problem),
                    };
                }
                let (problem, new_leaf) = if item.shown {
                    (Some(RowProblem::Shown), item.leaf.clone())
                } else if item.nested {
                    (Some(RowProblem::Nested), item.leaf.clone())
                } else {
                    let (stem, ext) = if item.is_dir {
                        (item.leaf.clone(), String::new())
                    } else {
                        let (stem, ext) = split_hidden_extension(&item.leaf);
                        (stem.to_owned(), ext.to_owned())
                    };
                    let found = if rules.find.is_empty() {
                        stem.clone()
                    } else if rules.match_case {
                        stem.replace(&rules.find, &rules.replace)
                    } else {
                        find_replace_case_insensitive(&stem, &rules.find, &rules.replace)
                    };
                    let cased = match rules.case_mode {
                        CaseMode::Keep => found,
                        CaseMode::Lower => found.to_lowercase(),
                        CaseMode::Upper => found.to_uppercase(),
                    };
                    let mut new_stem = cased;
                    if rules.numbering {
                        let n = start.saturating_add(number.saturating_mul(step));
                        let n = format!("{n:0>width$}", width = width as usize);
                        let (prefix, suffix) = if has_token {
                            (
                                rules.prefix.replace("{n}", &n),
                                rules.suffix.replace("{n}", &n),
                            )
                        } else {
                            (
                                rules.prefix.clone(),
                                format!("{} ({n})", rules.suffix),
                            )
                        };
                        new_stem = format!("{prefix}{new_stem}{suffix}");
                    } else {
                        new_stem = format!("{}{new_stem}{}", rules.prefix, rules.suffix);
                    }
                    let new_leaf = format!("{new_stem}{ext}");
                    let problem = if new_stem.trim().is_empty() {
                        Some(RowProblem::EmptyStem)
                    } else {
                        validate_file_name(&new_leaf).err().map(RowProblem::Invalid)
                    };
                    (problem, new_leaf)
                };
                if rules.numbering && problem.is_none() {
                    number = number.saturating_add(1);
                }
                let changed = problem.is_none() && new_leaf != item.leaf;
                BatchRow {
                    index: ix,
                    old_name: Arc::clone(&item.row),
                    new_name: tree::join(tree::parent(&item.row), &new_leaf),
                    new_leaf,
                    changed,
                    problem,
                }
            })
            .collect();

        // What is already in the folders, and what the other items of the batch are called: a name
        // that is another's is taken until that one is renamed, and a name two come out with is
        // two's to share.
        let mut old_names: Vec<HashMap<String, Arc<str>>> =
            vec![HashMap::new(); snapshot.folders().len()];
        for item in items {
            old_names[item.folder].insert(item.leaf.to_lowercase(), Arc::clone(&item.row));
        }
        let mut newly_blocked: HashMap<usize, (String, RowProblem)> = HashMap::new();
        for row in rows.iter_mut() {
            if row.problem.is_some() || !row.changed {
                continue;
            }
            let folder = items[row.index].folder;
            let key = row.new_leaf.to_lowercase();
            let problem = if old_names[folder]
                .get(&key)
                .is_some_and(|owner| !Arc::ptr_eq(owner, &row.old_name))
            {
                Some(RowProblem::Occupies)
            } else if unselected[folder].contains(&key) {
                Some(RowProblem::Taken)
            } else {
                None
            };
            if let Some(problem) = problem {
                row.problem = Some(problem);
                row.changed = false;
                newly_blocked.insert(row.index, (row.new_leaf.clone(), problem));
            }
        }
        let mut dup: HashMap<(usize, String), usize> = HashMap::new();
        for row in &rows {
            if row.changed && row.problem.is_none() {
                *dup.entry((
                    items[row.index].folder,
                    row.new_leaf.to_lowercase(),
                ))
                .or_insert(0) += 1;
            }
        }
        for row in rows.iter_mut() {
            if row.changed && row.problem.is_none() {
                let key = (items[row.index].folder, row.new_leaf.to_lowercase());
                if dup.get(&key).is_some_and(|count| *count > 1) {
                    row.problem = Some(RowProblem::Duplicate);
                    row.changed = false;
                    newly_blocked.insert(row.index, (row.new_leaf.clone(), RowProblem::Duplicate));
                }
            }
        }
        if newly_blocked.is_empty() {
            let changed = rows.iter().filter(|row| row.changed).count();
            let blocked = rows.iter().filter(|row| row.problem.is_some()).count();
            return BatchPreview {
                rows,
                changed,
                blocked,
                global_problem: global,
            };
        }
        blocked.extend(newly_blocked);
    }
}

/// The rules' rename of a selection: the rules and what they are about. Before it is run, the
/// names are looked at against what the folders themselves hold: a name something the list
/// doesn't show occupies is looked at and the rules' names given over what the folders hold,
/// and whatever comes out a problem is left out, as the dialog's apply does.
#[derive(Clone, Debug)]
pub struct RulesRenaming {
    snapshot: BatchSnapshot,
    rules: RuleState,
}

impl RulesRenaming {
    pub(super) fn new(snapshot: BatchSnapshot, rules: RuleState) -> Self {
        Self { snapshot, rules }
    }

    pub(super) fn snapshot(&self) -> &BatchSnapshot {
        &self.snapshot
    }

    /// What the rules' `renames` (an item's path, and the name it is given) give once the
    /// folders themselves are listed: `None` when nothing they want is occupied by what the
    /// list doesn't show, and where a folder can't be listed (a server, a phone, an archive).
    /// Background thread.
    pub(super) fn preview_around_unlisted(
        &self,
        fs: &dyn Fs,
        renames: &[(PathBuf, String)],
    ) -> Option<BatchPreview> {
        // Not on a server, a phone or in an archive, where each look is a request of its own.
        if self.snapshot.folders().iter().any(|folder| off_disk(folder)) {
            return None;
        }
        // An item's own name counts as held, as the rename frees it: the looks are by it, not
        // by the name's case.
        let own: HashSet<(&Path, String)> = self
            .snapshot
            .items()
            .iter()
            .map(|item| (item.path.as_path(), item.leaf.to_lowercase()))
            .collect();
        let clash = renames.iter().any(|(path, name)| {
            !own.contains(&(path.as_path(), name.to_lowercase()))
                && fs.stat(&path.with_file_name(name)).is_ok()
        });
        if !clash {
            return None;
        }
        let taken = BatchSnapshot::disk_names(fs, &self.snapshot)?;
        Some(rules_preview(&self.snapshot, &self.rules, &taken))
    }
}

/// The sequence the rules use, and what is wrong with it: `start` a whole number, `step` at
/// least one, `width` one to twelve.
fn number_of(rules: &RuleState) -> (u64, u64, u32, Option<GlobalProblem>) {
    if !rules.numbering {
        return (0, 1, 1, None);
    }
    let parse = |text: &str, limit: Option<u64>| -> Option<u64> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let n = text.parse::<u64>().ok()?;
        limit.is_none_or(|l| n <= l).then_some(n)
    };
    let start = match parse(&rules.start, Some(999_999_999)) {
        Some(n) => n,
        None => return (0, 1, 1, Some(GlobalProblem::Numbers)),
    };
    let step = match parse(&rules.step, Some(999_999_999)) {
        Some(n) if n > 0 => n,
        _ => return (0, 1, 1, Some(GlobalProblem::Numbers)),
    };
    let width = match parse(&rules.width, Some(12)).filter(|n| *n >= 1) {
        Some(n) => n as u32,
        None => return (0, 1, 1, Some(GlobalProblem::Numbers)),
    };
    (start, step, width, None)
}

/// The find, as the name has it, put where it is: the replace for it. By the name's own letters
/// (the find's, as they are spelled), when the rules say it without case.
fn find_replace_case_insensitive(name: &str, find: &str, replace: &str) -> String {
    if find.is_empty() {
        return name.to_owned();
    }
    // The name's letters as they are spelled without case, and where each stands in the name, so
    // what isn't found is left as it is.
    let mut lowered: Vec<char> = Vec::new();
    let mut where_started = Vec::new();
    let mut where_ended = Vec::new();
    for (ix, ch) in name.char_indices() {
        let end = ix + ch.len_utf8();
        for lower in ch.to_lowercase() {
            lowered.push(lower);
            where_started.push(ix);
            where_ended.push(end);
        }
    }
    let mut find_lower: Vec<char> = Vec::new();
    for ch in find.chars() {
        find_lower.extend(ch.to_lowercase());
    }
    if find_lower.is_empty() {
        return name.to_owned();
    }
    let mut out = String::new();
    let mut last = 0;
    let mut ix = 0;
    while ix + find_lower.len() <= lowered.len() {
        if &lowered[ix..ix + find_lower.len()] == find_lower.as_slice() {
            let end = where_ended[ix + find_lower.len() - 1];
            out.push_str(&name[last..where_started[ix]]);
            out.push_str(replace);
            last = end;
            ix += find_lower.len();
        } else {
            ix += 1;
        }
    }
    out.push_str(&name[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use arke_core::fake::FakeFs;
    use arke_core::{Entry, EntryKind};

    /// `items` of one folder, by name; one ending in `/` is a folder.
    fn batch(root: &Path, selected: &[&str], others: &[&str]) -> BatchSnapshot {
        let all: Vec<&str> = selected.iter().copied().chain(others.iter().copied()).collect();
        let entries: Vec<Entry> = all
            .iter()
            .map(|item| {
                let is_dir = item.ends_with('/');
                let name = item.trim_end_matches('/');
                Entry::new(
                    name,
                    if is_dir {
                        EntryKind::Dir
                    } else {
                        EntryKind::File
                    },
                    1,
                    None,
                    0,
                )
            })
            .collect();
        let selected: Vec<Arc<str>> = selected.iter().map(|s| Arc::from(*s)).collect();
        BatchSnapshot::new(root, &selected, &entries, selected.first())
    }

    /// The names `selected` get in a folder that also holds `others`.
    fn named_unified(root: &Path, selected: &[&str], others: &[&str], name: &str) -> BatchPreview {
        let snapshot = batch(root, selected, others);
        let unselected = snapshot.unselected_names_from(
            others.iter().chain(selected.iter()).map(|n| {
                let name = n.trim_end_matches('/');
                Arc::from(*name)
            }),
        );
        unified_preview(
            &snapshot,
            &UnifiedRule {
                name: name.to_owned(),
            },
            true,
            &unselected,
        )
    }

    fn named_rules(root: &Path, selected: &[&str], others: &[&str], rules: &RuleState) -> BatchPreview {
        let snapshot = batch(root, selected, others);
        let loaded: Vec<Arc<str>> = selected
            .iter()
            .chain(others.iter())
            .map(|n| Arc::from(n.trim_end_matches('/')))
            .collect();
        rules_preview(&snapshot, rules, &snapshot.unselected_names_from(loaded))
    }

    /// What the preview says of what the folders are named: the one that isn't renamed keeps
    /// its name, the ones that would clash are held back.
    #[test]
    fn the_unified_preview_is_the_file_explorers() {
        let p = named_unified(
            Path::new("folder"),
            &["a.dat", "b.dat", "c.dat"],
            &[],
            "new",
        );
        assert_eq!(
            p.rows.iter().map(|row| row.new_leaf.clone()).collect::<Vec<_>>(),
            ["new (1).dat", "new (2).dat", "new (3).dat"]
        );
        assert_eq!(p.changed, 3);
        assert!(p.can_apply());
        // What another has is passed over, as in File Explorer (#1173).
        let p = named_unified(
            Path::new("folder"),
            &["a.dat", "b.dat"],
            &["new (1).dat"],
            "new",
        );
        assert_eq!(
            p.rows.iter().map(|row| row.new_leaf.clone()).collect::<Vec<_>>(),
            ["new (2).dat", "new (3).dat"]
        );
        // An empty name is the whole preview's problem.
        let p = named_unified(Path::new("folder"), &["a.dat"], &[], "");
        assert_eq!(p.global_problem, Some(GlobalProblem::EmptyName));
        assert!(!p.can_apply());
        // An item's own name is in the way of the numbering: it keeps it until it is renamed.
        let p = named_unified(
            Path::new("folder"),
            &["a.dat", "new (1).dat"],
            &[],
            "new",
        );
        assert_eq!(
            p.rows.iter().map(|row| row.new_leaf.clone()).collect::<Vec<_>>(),
            ["new (2).dat", "new (1).dat"]
        );
        assert_eq!(p.changed, 1);
        assert!(p.can_apply());
    }

    /// The find and replace is by the name's letters, and the case is of what stands for it:
    /// what isn't the find is left as it was, and the prefix and suffix are where the rule puts
    /// them.
    #[test]
    fn the_rules_find_replace_case_and_prefix_suffix() {
        let mut rules = RuleState::for_dialog();
        rules.find = "old".to_owned();
        rules.replace = "new".to_owned();
        rules.case_mode = CaseMode::Upper;
        rules.prefix = "img_".to_owned();
        rules.suffix = "_v1".to_owned();
        let p = named_rules(
            Path::new("folder"),
            &["Old Report.TXT", "old notes.txt"],
            &[],
            &rules,
        );
        assert_eq!(
            p.rows.iter().map(|row| row.new_leaf.clone()).collect::<Vec<_>>(),
            ["img_NEW REPORT_v1.TXT", "img_NEW NOTES_v1.txt"],
            "the case the rule asks for is of the name, not of the extension"
        );
    }

    /// The `{n}` of the prefix or suffix is the item's number, zeroed to the width; without one
    /// in either, the number is put at the end, in the File Explorer's own place.
    #[test]
    fn the_rules_number_goes_where_the_rule_says() {
        let root = Path::new("folder");
        let mut rules = RuleState::for_dialog();
        rules.numbering = true;
        rules.prefix = "img_{n}.".to_owned();
        rules.suffix = "_end".to_owned();
        rules.start = "10".to_owned();
        rules.step = "2".to_owned();
        rules.width = "3".to_owned();
        let p = named_rules(root, &["a.jpg", "b.jpg"], &[], &rules);
        assert_eq!(
            p.rows.iter().map(|row| row.new_leaf.clone()).collect::<Vec<_>>(),
            ["img_010.a_end.jpg", "img_012.b_end.jpg"],
            "the suffix stands before the extension, which the rules keep at the end"
        );

        rules.prefix = String::new();
        rules.suffix = String::new();
        rules.start = "1".to_owned();
        rules.step = "1".to_owned();
        rules.width = "1".to_owned();
        let p = named_rules(root, &["a.jpg", "b.jpg", "c.jpg"], &[], &rules);
        assert_eq!(
            p.rows.iter().map(|row| row.new_leaf.clone()).collect::<Vec<_>>(),
            ["a (1).jpg", "b (2).jpg", "c (3).jpg"]
        );
    }

    /// A name the other item of the batch has is its until that one is renamed: the one that
    /// would take it is held back, and the batch as a whole can't be run.
    #[test]
    fn a_name_the_other_item_has_is_blocked() {
        let mut rules = RuleState::for_dialog();
        rules.find = "a".to_owned();
        rules.replace = "b".to_owned();
        let p = named_rules(Path::new("folder"), &["a.dat", "b.dat"], &[], &rules);
        assert_eq!(p.rows[0].problem, Some(RowProblem::Occupies));
        assert_eq!(p.rows[1].problem, None);
        assert!(!p.can_apply());
    }

    /// What the folder already has is blocked too: a name something else has, and two that come
    /// out the same.
    #[test]
    fn a_name_the_folder_has_or_two_get_is_blocked() {
        let root = Path::new("folder");
        let mut rules = RuleState::for_dialog();
        rules.find = "a".to_owned();
        rules.replace = "other".to_owned();
        let p = named_rules(root, &["a.dat", "b.dat"], &["other.dat"], &rules);
        assert_eq!(p.rows[0].problem, Some(RowProblem::Taken));

        rules.find = "a".to_owned();
        rules.replace = "b".to_owned();
        let p = named_rules(root, &["a.dat", "b.dat"], &[], &rules);
        assert_eq!(p.rows[0].problem, Some(RowProblem::Occupies));
        assert!(!p.can_apply());
    }

    /// A row blocked by a taken name is not counted as something to rename, and it doesn't
    /// keep its number: the rows after it move up so the batch has no gap.
    #[test]
    fn a_blocked_row_is_not_changed_and_does_not_keep_its_number() {
        let root = Path::new("folder");
        let mut rules = RuleState::for_dialog();
        rules.numbering = true;
        let p = named_rules(root, &["a.dat", "b.dat", "c.dat"], &["a (1).dat"], &rules);
        assert_eq!(p.rows[0].problem, Some(RowProblem::Taken));
        assert!(!p.rows[0].changed, "a blocked row is not counted");
        assert_eq!(
            p.rows.iter().map(|row| row.new_leaf.clone()).collect::<Vec<_>>(),
            ["a (1).dat", "b (1).dat", "c (2).dat"],
            "the blocked row doesn't use up a number"
        );
        assert_eq!(p.changed, 2);
        assert_eq!(p.blocked, 1);
    }

    /// The case the file system has it by is what is looked at: `A.dat` renamed to `a.dat` is a
    /// rename of the case, and it goes.
    #[test]
    fn the_case_of_a_name_is_changed_as_the_file_system_has_it() {
        let mut rules = RuleState::for_dialog();
        rules.find = "a".to_owned();
        rules.replace = "A".to_owned();
        let p = named_rules(Path::new("folder"), &["a.dat"], &[], &rules);
        assert_eq!(p.rows[0].problem, None);
        assert!(p.rows[0].changed);
    }

    /// What a folder's `desktop.ini` names it, and an item under a folder of the selection,
    /// can't be renamed by the rules.
    #[test]
    fn the_unrenamable_items_are_left_alone() {
        let root = Path::new("folder");
        let shown_name = Arc::from("Shown Name");
        let entries = [
            Entry::new(
                shown_name.as_ref(),
                EntryKind::Dir,
                0,
                None,
                0,
            )
            .with_shown(Some(Arc::from("Shown Name")))
        ];
        let selected = [Arc::clone(&shown_name)];
        let snapshot = BatchSnapshot::new(root, &selected, &entries, Some(&selected[0]));
        let p = rules_preview(&snapshot, &RuleState::for_dialog(), &snapshot.unselected_names_from([]));
        assert_eq!(p.rows[0].problem, Some(RowProblem::Shown));
        assert!(!p.can_apply());

        let sub = tree::join(Some("sub"), "a.dat");
        let entries = [
            Entry::new("sub", EntryKind::Dir, 0, None, 0),
            Entry::new(sub.as_ref(), EntryKind::File, 1, None, 0),
        ];
        let selected = [Arc::from("sub"), Arc::clone(&sub)];
        let snapshot = BatchSnapshot::new(root, &selected, &entries, Some(&selected[0]));
        let p = rules_preview(&snapshot, &RuleState::for_dialog(), &snapshot.unselected_names_from([]));
        assert_eq!(p.rows[1].problem, Some(RowProblem::Nested));
        assert!(!p.can_apply());
    }

    /// The numbers are checked: a step of zero, a width past twelve, and the like are problems of
    /// the whole preview, and nothing is renamed.
    #[test]
    fn the_numbers_of_the_rules_are_checked() {
        for (start, step, width) in [
            ("", "1", "1"),
            ("1", "0", "1"),
            ("1", "1", "0"),
            ("1", "1", "13"),
            ("1", "1", "x"),
        ] {
            let mut rules = RuleState::for_dialog();
            rules.numbering = true;
            rules.start = start.to_owned();
            rules.step = step.to_owned();
            rules.width = width.to_owned();
            let p = named_rules(Path::new("folder"), &["a.dat"], &[], &rules);
            assert_eq!(p.global_problem, Some(GlobalProblem::Numbers), "{start}/{step}/{width}");
            assert!(!p.can_apply());
        }
    }

    /// What the folder itself holds is what is looked at, not the list: a name the list leaves
    /// out (a hidden item, for one) is passed over once the folder is listed.
    #[test]
    fn the_disk_listing_passes_over_what_the_list_leaves_out() {
        let fs = FakeFs::new();
        let folder = std::env::temp_dir().join("arke-rules-preview");
        fs.insert_dir(
            &folder,
            vec![
                Entry::new("a.dat", EntryKind::File, 1, None, 0),
                Entry::new("b.dat", EntryKind::File, 1, None, 0),
                Entry::new("new (2).dat", EntryKind::File, 1, None, 0),
            ],
        );
        let entries: Vec<Entry> = ["a.dat", "b.dat"]
            .into_iter()
            .map(|n| Entry::new(n, EntryKind::File, 1, None, 0))
            .collect();
        let selected: Vec<Arc<str>> = ["a.dat", "b.dat"].into_iter().map(Arc::from).collect();
        let snapshot = BatchSnapshot::new(&folder, &selected, &entries, None);
        let names = BatchSnapshot::disk_names(&fs, &snapshot).expect("listed");
        let preview = unified_preview(
            &snapshot,
            &UnifiedRule {
                name: "new".to_owned(),
            },
            true,
            &names,
        );
        assert_eq!(preview.rows[0].new_leaf, "new (1).dat");
        assert_eq!(preview.rows[1].new_leaf, "new (3).dat");
    }

    /// What a folder holds that the list leaves out is looked at before the rules' rename runs:
    /// the one that would take it is left out, and nothing is forced on.
    #[test]
    fn the_rules_are_checked_against_the_folder_itself() {
        let fs = FakeFs::new();
        let folder = std::env::temp_dir().join("arke-rules-check");
        fs.insert_dir(
            &folder,
            vec![
                Entry::new("a.dat", EntryKind::File, 1, None, 0),
                Entry::new("b.dat", EntryKind::File, 1, None, 0),
                Entry::new("c.dat", EntryKind::File, 1, None, 0),
                Entry::new("p.a.dat", EntryKind::File, 1, None, 0),
                Entry::new("p.b.dat", EntryKind::File, 1, None, 0),
            ],
        );
        // The list has no p.b.dat: only what it shows is what the rules are given at first.
        let list = ["a.dat", "b.dat", "c.dat", "p.a.dat"];
        let entries: Vec<Entry> = list
            .into_iter()
            .map(|n| Entry::new(n, EntryKind::File, 1, None, 0))
            .collect();
        let selected: Vec<Arc<str>> =
            ["a.dat", "b.dat", "c.dat"].into_iter().map(Arc::from).collect();
        let snapshot = BatchSnapshot::new(&folder, &selected, &entries, None);
        let mut rules = RuleState::for_dialog();
        rules.prefix = "p".to_owned();
        let known = snapshot.unselected_names_from(list.into_iter().map(Arc::from));
        let items = rules_preview(&snapshot, &rules, &known).renames(&snapshot);
        assert_eq!(items.len(), 2, "p.a.dat is in the list; p.b.dat isn't looked at");

        let check = RulesRenaming::new(snapshot.clone(), rules.clone());
        let now = check
            .preview_around_unlisted(&fs, &items)
            .expect("p.b.dat is held on the disk");
        assert_eq!(
            now.rows
                .iter()
                .map(|row| (row.new_leaf.clone(), row.problem))
                .collect::<Vec<_>>(),
            [
                ("p.a.dat".to_owned(), Some(RowProblem::Taken)),
                ("p.b.dat".to_owned(), Some(RowProblem::Taken)),
                ("p.c.dat".to_owned(), None),
            ]
        );
        assert_eq!(
            now.renames(check.snapshot()),
            [(folder.join("c.dat"), "p.c.dat".to_owned())]
        );

        // Where nothing the list leaves out is in the way, the re-look changes nothing.
        let plain = std::env::temp_dir().join("arke-rules-plain");
        fs.insert_dir(
            &plain,
            vec![
                Entry::new("a.dat", EntryKind::File, 1, None, 0),
                Entry::new("b.dat", EntryKind::File, 1, None, 0),
            ],
        );
        let list = ["a.dat", "b.dat"];
        let entries: Vec<Entry> = list
            .into_iter()
            .map(|n| Entry::new(n, EntryKind::File, 1, None, 0))
            .collect();
        let selected: Vec<Arc<str>> =
            ["a.dat", "b.dat"].into_iter().map(Arc::from).collect();
        let snapshot = BatchSnapshot::new(&plain, &selected, &entries, None);
        let items = rules_preview(
            &snapshot,
            &rules,
            &snapshot.unselected_names_from(list.into_iter().map(Arc::from)),
        )
        .renames(&snapshot);
        let check = RulesRenaming::new(snapshot, rules);
        assert!(check.preview_around_unlisted(&fs, &items).is_none());
    }
}
