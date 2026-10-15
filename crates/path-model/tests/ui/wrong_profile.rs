use cpfs_path_model::{validate, Linux, Windows, RelPath, RootLength, ValidPath};
fn linux(_: &ValidPath<Linux>) {}
fn main() {
    let path = RelPath::parse("a").unwrap();
    linux(&path);
    let windows = validate::<Windows>(path,RootLength::ZERO).into_valid().unwrap();
    linux(&windows);
}
