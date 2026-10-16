//! The app's own trash on Windows (D51, GW6): `<root>\.cpfs-trash\<time>-<random>\<name>`.
//! The Recycle Bin is not used: `trash::delete` was seen to report success on a long path
//! without the file reaching the bin (windows-probe W3c). A rename on the same volume, through
//! the handle that checked the entry, cannot lose it. Names under `.cpfs` are never synced.
use super::{
    DIR, GuardError, GuardedRoot, How, Ident, Kind, LOOK, MARKER, MOVE, handle_meta, open_at,
    open_child_dir, open_entry, try_open_at,
    write::{Displaced, Held, rename_handle},
};
use cpfs_core_types::CivilDateTime;
use cpfs_path_model::{Profile, ValidPath};
use std::{
    fmt,
    os::windows::io::OwnedHandle,
    path::{Path, PathBuf},
};
use windows_sys::Wdk::Storage::FileSystem::{FILE_CREATE, FILE_OPEN_IF};

/// The trash directory at the top of the root.
pub const TRASH_DIR: &str = ".cpfs-trash";
/// Directories deeper than this are not walked (a corrupt or hostile tree).
const MAX_DEPTH: usize = 4096;

/// The app trash of one root, re-checked before every use.
pub struct TrashBin {
    path: PathBuf,
    dir: OwnedHandle,
    ident: Ident,
}

impl TrashBin {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// A trashed entry: the container it went into.
pub struct Trashed {
    name: String,
    matched: bool,
    durable: bool,
}

impl Trashed {
    /// The container's name under the trash directory.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// False when another entry had taken the path between the check and the move.
    pub fn matched(&self) -> bool {
        self.matched
    }
    pub fn durable(&self) -> bool {
        self.durable
    }
}

impl fmt::Debug for Trashed {
    /// Trash names hold file names and stay out of logs (PM13).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Trashed(matched: {})", self.matched)
    }
}

fn container_name(at: CivilDateTime) -> Result<String, GuardError> {
    let (y, m, d, h, min, s) = at.parts();
    let mut random = [0u8; 4];
    getrandom::fill(&mut random).map_err(|_| GuardError::Io)?;
    let hex: String = random.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{y:04}{m:02}{d:02}-{h:02}{min:02}{s:02}-{hex}"))
}

const NEW_DIR: How = How {
    disposition: FILE_CREATE,
    ..DIR
};

impl<P: Profile> GuardedRoot<P> {
    /// The trash for this root: `.cpfs-trash` at its top, created if missing. `home_trash`
    /// (the freedesktop trash on Linux) has no meaning here.
    pub fn open_trash(&self, _home_trash: &Path) -> Result<TrashBin, GuardError> {
        self.guard()?;
        let top = self.top()?;
        let created = open_at(
            &top,
            TRASH_DIR,
            How {
                disposition: FILE_OPEN_IF,
                ..DIR
            },
        );
        drop(created?);
        let dir = open_child_dir(&top, TRASH_DIR)?;
        let ident = handle_meta(&dir)?.ident;
        if ident.dev != self.ident.dev {
            return Err(GuardError::MountBoundary);
        }
        if try_open_at(&dir, MARKER, LOOK)?.is_some() {
            return Err(GuardError::NestedRoot);
        }
        Ok(TrashBin {
            path: self.path.join(TRASH_DIR),
            dir,
            ident,
        })
    }

    fn check_bin(&self, bin: &TrashBin) -> Result<(), GuardError> {
        let now = open_child_dir(&self.top()?, TRASH_DIR).map_err(|e| match e {
            GuardError::NotFound => GuardError::TrashChanged,
            other => other,
        })?;
        if handle_meta(&now)?.ident != bin.ident {
            return Err(GuardError::TrashChanged);
        }
        Ok(())
    }

    /// No link and no other item's root anywhere below `dir`: emptying the trash later can
    /// never reach outside what sync owns.
    fn check_subtree(&self, dir: OwnedHandle) -> Result<(), GuardError> {
        let mut stack = vec![(dir, 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if depth > MAX_DEPTH {
                return Err(GuardError::Unsupported);
            }
            if try_open_at(&dir, MARKER, LOOK)?.is_some() {
                return Err(GuardError::NestedRoot);
            }
            let listing = super::list_handle(&dir)?;
            // A name that is not valid UTF-16 cannot be looked at: refused, never moved blind
            // (security review of GW, M2).
            if listing.not_utf8 > 0 {
                return Err(GuardError::Unsupported);
            }
            for (name, meta) in listing.entries {
                match meta.kind {
                    Kind::File => {}
                    Kind::Dir => stack.push((open_child_dir(&dir, &name)?, depth + 1)),
                    Kind::Symlink | Kind::Other => return Err(GuardError::Symlink),
                }
            }
        }
        Ok(())
    }

    /// Whether the entry at `path` may move as a whole, still `expect`: a directory with a link
    /// or another item's root anywhere below it may not, since a move would carry them along
    /// (security review of S3, F2).
    pub fn check_movable(&self, path: &ValidPath<P>, expect: Ident) -> Result<(), GuardError> {
        self.guard()?;
        let (dir, leaf) = self.walk(path)?;
        let handle = open_entry(&dir, leaf, MOVE)?.ok_or(GuardError::NotFound)?;
        let current = handle_meta(&handle)?;
        if current.ident != expect {
            return Err(GuardError::Raced);
        }
        if current.kind != Kind::Dir {
            return Ok(());
        }
        let sub = open_child_dir(&dir, leaf)?;
        if handle_meta(&sub)?.ident != current.ident {
            return Err(GuardError::Raced);
        }
        self.check_subtree(sub)
    }

    /// Moves the entry at `path`, which must still be `expect`, into `bin`. Before the move
    /// any failure leaves the entry where it was; nothing is ever deleted (I2).
    pub fn trash(
        &self,
        bin: &TrashBin,
        path: &ValidPath<P>,
        expect: Ident,
        deleted_at: CivilDateTime,
    ) -> Result<Trashed, GuardError> {
        self.guard()?;
        self.check_bin(bin)?;
        let (dir, leaf) = self.walk(path)?;
        let handle = open_entry(&dir, leaf, MOVE)?.ok_or(GuardError::NotFound)?;
        let current = handle_meta(&handle)?;
        if current.ident != expect {
            return Err(GuardError::Raced);
        }
        match current.kind {
            Kind::File => {}
            Kind::Dir => {
                let sub = open_child_dir(&dir, leaf)?;
                // The tree checked must be the one about to move (security review of GW, L5).
                if handle_meta(&sub)?.ident != current.ident {
                    return Err(GuardError::Raced);
                }
                self.check_subtree(sub)?;
            }
            Kind::Symlink | Kind::Other => return Err(GuardError::NotAFile),
        }
        self.move_to_trash(bin, &handle, leaf, deleted_at)
    }

    /// Moves a version this layer moved aside (the old file of a replace) into `bin` under
    /// the name it had at `path`. On any failure the handle comes back to be kept.
    pub fn trash_displaced(
        &self,
        bin: &TrashBin,
        displaced: Displaced,
        path: &ValidPath<P>,
        deleted_at: CivilDateTime,
    ) -> Result<Trashed, Held> {
        let result = (|| {
            self.guard()?;
            self.check_bin(bin)?;
            let (dir, leaf) = self.walk(path)?;
            if leaf != displaced.leaf
                || handle_meta(&dir)?.ident != handle_meta(&displaced.dir)?.ident
            {
                return Err(GuardError::Raced);
            }
            let handle = displaced.open_held()?;
            if handle_meta(&handle)?.kind != Kind::File {
                return Err(GuardError::NotAFile);
            }
            self.move_to_trash(bin, &handle, leaf, deleted_at)
        })();
        result.map_err(|error| Held { error, displaced })
    }

    /// Creates a fresh container in the trash and renames `handle`'s entry into it as `leaf`.
    fn move_to_trash(
        &self,
        bin: &TrashBin,
        handle: &OwnedHandle,
        leaf: &str,
        deleted_at: CivilDateTime,
    ) -> Result<Trashed, GuardError> {
        let expect = handle_meta(handle)?.ident;
        let mut container = None;
        for _ in 0..8 {
            let name = container_name(deleted_at)?;
            match open_at(&bin.dir, &name, NEW_DIR) {
                Ok(dir) => {
                    container = Some((name, dir));
                    break;
                }
                Err(GuardError::Exists) => {}
                Err(e) => return Err(e),
            }
        }
        let (name, dir) = container.ok_or(GuardError::Exists)?;
        rename_handle(handle, &dir, leaf)?;
        // In the trash: from here on nothing is reported as a failure.
        let matched = handle_meta(handle).is_ok_and(|m| m.ident == expect);
        Ok(Trashed {
            name,
            matched,
            durable: true,
        })
    }
}
