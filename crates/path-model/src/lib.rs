//! Pure, bounded filename and path contracts shared by all three platforms.
#![forbid(unsafe_code)]

mod name;
pub use name::{Name, ParseError, RelPath};
mod key;
pub use key::{KEY_TABLES_VERSION, NameKey, PathKey};
mod collide;
mod conflict;
mod ignore;
mod target;
pub use collide::{Rename, classify_rename, collides, collision_groups};
pub use conflict::{ConflictError, conflict_name, truncate_name};
pub use ignore::is_ignored;
pub use target::{
    Android, Linux, Problem, Profile, RootLength, Strictest, TargetFs, ValidPath, Verdict, Warning,
    Windows, validate,
};
