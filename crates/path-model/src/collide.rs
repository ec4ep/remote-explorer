use crate::{Name, NameKey};
use std::collections::BTreeMap;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rename {
    Same,
    SpellingOnly,
    Different,
}
pub fn collides(existing_keys: &[NameKey], name: &Name) -> bool {
    existing_keys.contains(&NameKey::of(name))
}
pub fn classify_rename(a: &Name, b: &Name) -> Rename {
    if a == b {
        Rename::Same
    } else if NameKey::of(a) == NameKey::of(b) {
        Rename::SpellingOnly
    } else {
        Rename::Different
    }
}
pub fn collision_groups(names: &[Name]) -> Vec<Vec<usize>> {
    let mut groups = BTreeMap::<NameKey, Vec<usize>>::new();
    for (index, name) in names.iter().enumerate() {
        groups.entry(NameKey::of(name)).or_default().push(index);
    }
    groups.into_values().filter(|v| v.len() > 1).collect()
}
