//! How a list searched by name uses `rex_rune::fuzzy`: a row matches when the query is in
//! its label as typed or as an abbreviation of its words. Within each of the list's groups,
//! which keep their order, labels that start with the query come first in the list's order,
//! then the rest best match first. An empty query leaves the list as it is.
//!
//! Queries are passed as typed (trimmed): every comparison here folds both sides with
//! `fuzzy::fold`, the matcher's own lower case, so a literal check and a fuzzy one never
//! disagree about a name (`ΟΣ` finds `ΟΣ`).
use super::panel::Entry;
use rex_rune::fuzzy;
use std::{cmp::Reverse, ops::Range};

/// Where a row sorts within its group: a better match, a tighter one, a shorter label.
pub type Key = (Reverse<i32>, usize, usize);

/// The key of a row found by something other than its label: after every label match, in
/// the list's own order.
pub const UNLIT: Key = (Reverse(i32::MIN), usize::MAX, usize::MAX);

/// The key of a label that starts with the query: before the other matches, in the list's
/// own order, as a list kept in order already reads best ("noto" lists the Noto families
/// alphabetically).
const PREFIX: Key = (Reverse(i32::MAX), 0, 0);

/// `query` in `label`, as a list shows it: the row's sort key and the bytes of `label` to
/// highlight. Every label matches an empty query, with one key and nothing lit, so the list
/// keeps its order.
pub fn find(query: &str, label: &str) -> Option<(Key, Vec<Range<usize>>)> {
    if query.is_empty() {
        return Some((PREFIX, Vec::new()));
    }
    let found = fuzzy::match_crisp(query, label)?;
    let key = if fuzzy::fold(label).starts_with(&fuzzy::fold(query)) {
        PREFIX
    } else {
        fuzzy::rank_key(&found, label.chars().count())
    };
    Some((key, found.ranges(label)))
}

/// [`find`] on a row's label, setting the row's highlights.
pub fn label(query: &str, entry: &mut Entry) -> Option<Key> {
    let (key, highlights) = find(query, &entry.label)?;
    entry.highlights = highlights;
    Some(key)
}

/// [`label`], or a row found by what it shows or carries beside its label (`fields`: a
/// host's name, a tab's place, a theme's ID), with nothing lit: the query as typed is in
/// them, or each of its words is in the label or in them ("dev tab", "s-label test-0").
pub fn label_or_fields(query: &str, entry: &mut Entry, fields: &str) -> Option<Key> {
    if let Some(key) = label(query, entry) {
        return Some(key);
    }
    let (query, name, fields) = (
        fuzzy::fold(query),
        fuzzy::fold(&entry.label),
        fuzzy::fold(fields),
    );
    (fields.contains(&query)
        || query
            .split_whitespace()
            .all(|word| name.contains(word) || fields.contains(word)))
    .then_some(UNLIT)
}

/// The rows best match first within each run of one group, the runs in their order. Ties
/// keep the list's order.
pub fn rank_in_groups(rows: Vec<(Entry, Key)>) -> Vec<Entry> {
    let mut run = 0usize;
    let mut keyed: Vec<(usize, Key, Entry)> = Vec::with_capacity(rows.len());
    for (entry, key) in rows {
        if keyed
            .last()
            .is_some_and(|(_, _, last)| last.group != entry.group)
        {
            run += 1;
        }
        keyed.push((run, key, entry));
    }
    keyed.sort_by_key(|(run, key, _)| (*run, *key));
    keyed.into_iter().map(|(_, _, entry)| entry).collect()
}
