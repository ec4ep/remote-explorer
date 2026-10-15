use cpfs_path_model::{validate, Linux, RelPath, RootLength, ValidPath};
fn linux(_: &ValidPath<Linux>) {}
fn main() { let p = validate::<Linux>(RelPath::parse("a").unwrap(),RootLength::ZERO).into_valid().unwrap(); linux(&p); }
