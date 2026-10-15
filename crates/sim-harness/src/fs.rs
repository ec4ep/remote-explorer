//! Fake file system of one device (SPEC.md §6.3). Its name model is written here, independent of
//! `path-model` in code and data: Ubuntu compares names code point by code point; Windows upcases
//! each character with the standard library's simple mapping and does not normalize (the NTFS
//! model until the oracle's NTFS sweep exists, SPEC-path-model §5.3 P3).
use std::collections::{BTreeMap, BTreeSet};

pub type Inode = u64;
pub const ROOT: Inode = 0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fold {
    Exact,
    Upcase,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Node {
    pub parent: Inode,
    pub name: String,
    pub dir: bool,
    /// File content, as a version tag; `None` for a directory.
    pub data: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FsError {
    Exists,
    NotFound,
    NotADir,
}

/// Content is only ever destroyed by the user (an overwrite) or kept: sync replaces and removes
/// through the trash. `seen` records every version that was ever on this disk, for I2.
#[derive(Clone, Debug)]
pub struct FakeFs {
    fold: Fold,
    nodes: BTreeMap<Inode, Node>,
    next: Inode,
    trash: Vec<u32>,
    overwritten_by_user: BTreeSet<u32>,
    seen: BTreeSet<u32>,
}

impl FakeFs {
    pub fn new(fold: Fold) -> Self {
        Self {
            fold,
            nodes: BTreeMap::new(),
            next: ROOT + 1,
            trash: Vec::new(),
            overwritten_by_user: BTreeSet::new(),
            seen: BTreeSet::new(),
        }
    }

    fn key(&self, name: &str) -> String {
        match self.fold {
            Fold::Exact => name.to_owned(),
            Fold::Upcase => name
                .chars()
                .map(|c| {
                    let mut upper = c.to_uppercase();
                    match (upper.next(), upper.next()) {
                        (Some(u), None) => u,
                        _ => c,
                    }
                })
                .collect(),
        }
    }

    pub fn node(&self, inode: Inode) -> Option<&Node> {
        self.nodes.get(&inode)
    }

    fn is_dir(&self, inode: Inode) -> bool {
        inode == ROOT || self.nodes.get(&inode).is_some_and(|node| node.dir)
    }

    pub fn children(&self, parent: Inode) -> Vec<Inode> {
        self.nodes
            .iter()
            .filter(|(_, node)| node.parent == parent)
            .map(|(inode, _)| *inode)
            .collect()
    }

    /// The entry of `parent` whose name has the same key as `name`.
    pub fn lookup(&self, parent: Inode, name: &str) -> Option<Inode> {
        let key = self.key(name);
        self.children(parent).into_iter().find(|inode| {
            self.nodes
                .get(inode)
                .is_some_and(|n| self.key(&n.name) == key)
        })
    }

    pub fn create(
        &mut self,
        parent: Inode,
        name: &str,
        data: Option<u32>,
    ) -> Result<Inode, FsError> {
        if !self.is_dir(parent) {
            return Err(FsError::NotADir);
        }
        if self.lookup(parent, name).is_some() {
            return Err(FsError::Exists);
        }
        let inode = self.next;
        self.next += 1;
        self.nodes.insert(
            inode,
            Node {
                parent,
                name: name.to_owned(),
                dir: data.is_none(),
                data,
            },
        );
        self.seen.extend(data);
        Ok(inode)
    }

    /// The user saves new content over a file: the old version is gone by the user's hand.
    pub fn write(&mut self, inode: Inode, data: u32) -> Result<(), FsError> {
        let node = self.nodes.get_mut(&inode).ok_or(FsError::NotFound)?;
        let old = node.data.ok_or(FsError::NotADir)?;
        node.data = Some(data);
        if old != data {
            self.overwritten_by_user.insert(old);
        }
        self.seen.insert(data);
        Ok(())
    }

    /// Sync replaces a file: the old version goes to the trash (ADR-007 §2, reason `replaced`).
    pub fn replace(&mut self, inode: Inode, data: u32) -> Result<(), FsError> {
        let node = self.nodes.get_mut(&inode).ok_or(FsError::NotFound)?;
        let old = node.data.ok_or(FsError::NotADir)?;
        node.data = Some(data);
        self.trash.push(old);
        self.seen.insert(data);
        Ok(())
    }

    /// Never replaces: an existing entry with the same key (other than `inode` itself, for a
    /// case-only rename) makes it fail.
    pub fn rename(&mut self, inode: Inode, parent: Inode, name: &str) -> Result<(), FsError> {
        if !self.nodes.contains_key(&inode) {
            return Err(FsError::NotFound);
        }
        if !self.is_dir(parent) || self.subtree(inode).contains(&parent) {
            return Err(FsError::NotADir);
        }
        if self
            .lookup(parent, name)
            .is_some_and(|other| other != inode)
        {
            return Err(FsError::Exists);
        }
        if let Some(node) = self.nodes.get_mut(&inode) {
            node.parent = parent;
            node.name = name.to_owned();
        }
        Ok(())
    }

    /// `inode` and everything below it.
    pub fn subtree(&self, inode: Inode) -> Vec<Inode> {
        let mut out = vec![inode];
        let mut i = 0;
        while let Some(&next) = out.get(i) {
            out.extend(self.children(next));
            i += 1;
        }
        out
    }

    /// Moves a subtree to the trash (user or sync alike); the contents stay recoverable.
    pub fn trash(&mut self, inode: Inode) -> Result<(), FsError> {
        if !self.nodes.contains_key(&inode) {
            return Err(FsError::NotFound);
        }
        for gone in self.subtree(inode) {
            if let Some(node) = self.nodes.remove(&gone) {
                self.trash.extend(node.data);
            }
        }
        Ok(())
    }

    pub fn path(&self, inode: Inode) -> Option<String> {
        let mut names = Vec::new();
        let mut at = inode;
        while at != ROOT {
            let node = self.nodes.get(&at)?;
            names.push(node.name.as_str());
            at = node.parent;
        }
        names.reverse();
        Some(names.join("/"))
    }

    /// Resolves a `/`-separated path with this file system's name model.
    pub fn resolve(&self, path: &str) -> Option<Inode> {
        path.split('/')
            .filter(|part| !part.is_empty())
            .try_fold(ROOT, |at, part| self.lookup(at, part))
    }

    /// Every path with its content (`None` for a directory), by exact spelling (I1).
    pub fn tree(&self) -> BTreeMap<String, Option<u32>> {
        self.nodes
            .iter()
            .filter_map(|(inode, node)| Some((self.path(*inode)?, node.data)))
            .collect()
    }

    /// I2: every version that was ever on this disk is still in a file or in the trash, unless
    /// the user overwrote it.
    pub fn lost_versions(&self) -> Vec<u32> {
        let kept: BTreeSet<u32> = self
            .nodes
            .values()
            .filter_map(|node| node.data)
            .chain(self.trash.iter().copied())
            .collect();
        self.seen
            .iter()
            .filter(|v| !kept.contains(v) && !self.overwritten_by_user.contains(v))
            .copied()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_platform_model() {
        let mut ubuntu = FakeFs::new(Fold::Exact);
        ubuntu.create(ROOT, "a.txt", Some(1)).unwrap();
        assert!(ubuntu.create(ROOT, "A.txt", Some(2)).is_ok());
        let mut windows = FakeFs::new(Fold::Upcase);
        let a = windows.create(ROOT, "a.txt", Some(1)).unwrap();
        assert_eq!(windows.create(ROOT, "A.TXT", Some(2)), Err(FsError::Exists));
        // NFD is another name on NTFS.
        windows.create(ROOT, "e\u{301}.txt", Some(3)).unwrap();
        assert!(windows.create(ROOT, "\u{e9}.txt", Some(4)).is_ok());
        // A case-only rename of the same file is allowed.
        windows.rename(a, ROOT, "A.txt").unwrap();
        assert_eq!(windows.resolve("a.TXT"), Some(a));
    }

    #[test]
    fn sync_keeps_what_it_replaces_and_the_user_may_overwrite() {
        let mut fs = FakeFs::new(Fold::Exact);
        let d = fs.create(ROOT, "d", None).unwrap();
        let f = fs.create(d, "f", Some(1)).unwrap();
        fs.replace(f, 2).unwrap();
        fs.write(f, 3).unwrap();
        assert_eq!(fs.lost_versions(), Vec::<u32>::new());
        assert_eq!(fs.rename(d, f, "x"), Err(FsError::NotADir));
        // Writing to a directory is refused and leaves it a directory.
        assert_eq!(fs.write(d, 9), Err(FsError::NotADir));
        assert_eq!(fs.replace(d, 9), Err(FsError::NotADir));
        assert_eq!(fs.node(d).unwrap().data, None);
        assert_eq!(fs.rename(d, d, "x"), Err(FsError::NotADir));
        fs.trash(d).unwrap();
        assert_eq!(fs.tree(), BTreeMap::new());
        assert_eq!(fs.lost_versions(), Vec::<u32>::new());
        // Removing a node behind the trash's back is what I2 catches.
        let mut lossy = FakeFs::new(Fold::Exact);
        let g = lossy.create(ROOT, "g", Some(7)).unwrap();
        lossy.nodes.remove(&g);
        assert_eq!(lossy.lost_versions(), vec![7]);
    }
}
