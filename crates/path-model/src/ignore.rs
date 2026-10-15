use crate::{NameKey, RelPath};
pub fn is_ignored(path: &RelPath) -> bool {
    path.names()
        .any(|n| crate::target::ignored_key(NameKey::of(n).as_str()))
}
