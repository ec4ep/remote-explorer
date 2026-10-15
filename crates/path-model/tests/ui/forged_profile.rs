use cpfs_path_model::{Linux, RelPath, ValidPath};
fn main() {
    let _: ValidPath<Linux> = ValidPath { path: RelPath::parse("a").unwrap(), profile: std::marker::PhantomData };
}
