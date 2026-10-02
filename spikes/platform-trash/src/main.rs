//! Spike P1.2 (throwaway): freedesktop Trash behaviour of the `trash` crate on Ubuntu, with dummy data
//! only. Run with XDG_DATA_HOME pointing inside the test root so the owner's real home trash is never
//! touched; every restore/purge is limited to items whose original parent lies under a test root.
//!
//! Usage: platform-trash <home-mount test dir> <other-mount test dir> [...more other-mount dirs]
//!
//! Crate API checked against trash 5.2.9 sources (src/freedesktop.rs, src/lib.rs):
//! <https://docs.rs/trash/5.2.9/trash/os_limited/index.html>
//! Spec: <https://specifications.freedesktop.org/trash-spec/latest/>

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use trash::TrashItem;
use trash::os_limited::{list, purge_all, restore_all};

type R = Result<(), String>;

fn report(name: &str, result: R) -> bool {
    match &result {
        Ok(()) => println!("PASS {name}"),
        Err(e) => println!("FAIL {name}: {e}"),
    }
    result.is_ok()
}

fn ours(roots: &[PathBuf]) -> Result<Vec<TrashItem>, String> {
    let items = list().map_err(|e| format!("list: {e}"))?;
    Ok(items
        .into_iter()
        .filter(|i| roots.iter().any(|r| i.original_parent.starts_with(r)))
        .collect())
}

fn find(roots: &[PathBuf], original: &Path) -> Result<TrashItem, String> {
    ours(roots)?
        .into_iter()
        .find(|i| i.original_path() == original)
        .ok_or_else(|| format!("{} not listed in any trash", original.display()))
}

fn trash_dir_of(item: &TrashItem) -> PathBuf {
    // id is <trash>/info/<name>.trashinfo
    Path::new(&item.id)
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn write(path: &Path, body: &str) -> R {
    fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    fs::write(path, body).map_err(|e| e.to_string())
}

fn trash_and_restore(roots: &[PathBuf], path: &Path, body: &str, expect_trash: &Path) -> R {
    write(path, body)?;
    trash::delete(path).map_err(|e| format!("delete: {e}"))?;
    if path.exists() {
        return Err("file still at original path after delete".into());
    }
    let item = find(roots, path)?;
    let dir = trash_dir_of(&item);
    if dir != expect_trash {
        return Err(format!(
            "went to {} instead of {}",
            dir.display(),
            expect_trash.display()
        ));
    }
    let info = fs::read_to_string(&item.id).map_err(|e| e.to_string())?;
    println!(
        "  trash dir {}; trashinfo: {}",
        dir.display(),
        info.replace('\n', " | ")
    );
    restore_all([item]).map_err(|e| format!("restore: {e}"))?;
    let back = fs::read_to_string(path).map_err(|e| format!("read after restore: {e}"))?;
    if back != body {
        return Err("content changed after restore".into());
    }
    Ok(())
}

fn main() {
    let args: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    if args.len() < 2 || std::env::var_os("XDG_DATA_HOME").is_none() {
        eprintln!(
            "usage: XDG_DATA_HOME=<inside test root> platform-trash <home-mount dir> <other-mount dir>..."
        );
        std::process::exit(2);
    }
    let roots: Vec<PathBuf> = args
        .iter()
        .map(|p| {
            fs::create_dir_all(p).unwrap();
            fs::canonicalize(p).unwrap()
        })
        .collect();
    let home_trash = PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap()).join("Trash");
    let uid = unsafe { libc_getuid() };
    let (home, others) = (&roots[0], &roots[1..]);
    let mut ok = true;

    ok &= report(
        "T1 home mount -> home trash, restore",
        trash_and_restore(&roots, &home.join("t1/a.txt"), "t1", &home_trash),
    );
    for (n, other) in others.iter().enumerate() {
        let topdir = mount_point_of(other);
        let expect = topdir.join(format!(".Trash-{uid}"));
        ok &= report(
            &format!(
                "T2.{n} other mount {} -> $topdir/.Trash-$uid, restore",
                topdir.display()
            ),
            trash_and_restore(&roots, &other.join("t2/b.txt"), "t2", &expect),
        );
    }
    ok &= report(
        "T3 directory with files",
        (|| {
            let d = home.join("t3/dir");
            write(&d.join("x.txt"), "x")?;
            write(&d.join("sub/y.txt"), "y")?;
            trash::delete(&d).map_err(|e| e.to_string())?;
            restore_all([find(&roots, &d)?]).map_err(|e| e.to_string())?;
            if fs::read_to_string(d.join("sub/y.txt")).map_err(|e| e.to_string())? != "y" {
                return Err("nested file lost".into());
            }
            Ok(())
        })(),
    );
    ok &= report(
        "T4 same name from two folders -> distinct trash names, each restored to its origin",
        (|| {
            let (p1, p2) = (home.join("t4/one/same.txt"), home.join("t4/two/same.txt"));
            write(&p1, "one")?;
            write(&p2, "two")?;
            trash::delete_all([&p1, &p2]).map_err(|e| e.to_string())?;
            let (i1, i2) = (find(&roots, &p1)?, find(&roots, &p2)?);
            println!(
                "  trash ids: {} / {}",
                Path::new(&i1.id).display(),
                Path::new(&i2.id).display()
            );
            restore_all([i1, i2]).map_err(|e| e.to_string())?;
            if fs::read_to_string(&p1).unwrap() != "one"
                || fs::read_to_string(&p2).unwrap() != "two"
            {
                return Err("contents swapped".into());
            }
            Ok(())
        })(),
    );
    ok &= report(
        "T5 restore onto an occupied path -> RestoreCollision, nothing overwritten",
        (|| {
            let p = home.join("t5/c.txt");
            write(&p, "old")?;
            trash::delete(&p).map_err(|e| e.to_string())?;
            write(&p, "new")?;
            match restore_all([find(&roots, &p)?]) {
                Err(trash::Error::RestoreCollision { .. }) => {}
                other => return Err(format!("expected RestoreCollision, got {other:?}")),
            }
            if fs::read_to_string(&p).unwrap() != "new" {
                return Err("existing file was overwritten".into());
            }
            purge_all([find(&roots, &p)?]).map_err(|e| e.to_string())
        })(),
    );
    ok &= report(
        "T6 Vietnamese NFD name, spaces, 255-byte name",
        (|| {
            let nfd = "Ba\u{301}o ca\u{301}o tha\u{301}ng 9.txt"; // decomposed accents
            let long = format!("{}.txt", "đ".repeat(125)); // 125 x 2 bytes + 4 = 254 bytes
            for name in [nfd.to_string(), long] {
                let p = home.join("t6").join(&name);
                write(&p, "u")?;
                trash::delete(&p).map_err(|e| format!("{name}: {e}"))?;
                let item = find(&roots, &p)?;
                if item.name != std::ffi::OsString::from(&name) {
                    return Err(format!("name changed in listing: {:?}", item.name));
                }
                restore_all([item]).map_err(|e| e.to_string())?;
                if !p.exists() {
                    return Err(format!("{name} not restored byte-for-byte"));
                }
            }
            Ok(())
        })(),
    );
    ok &= report(
        "T7 symlink -> the link is trashed, the target stays",
        (|| {
            let target = home.join("t7/target.txt");
            let link = home.join("t7/link.txt");
            write(&target, "target")?;
            std::os::unix::fs::symlink(&target, &link).map_err(|e| e.to_string())?;
            trash::delete(&link).map_err(|e| e.to_string())?;
            if !target.exists() || link.symlink_metadata().is_ok() {
                return Err("target removed or link still present".into());
            }
            restore_all([find(&roots, &link)?]).map_err(|e| e.to_string())?;
            if !link
                .symlink_metadata()
                .map_err(|e| e.to_string())?
                .file_type()
                .is_symlink()
            {
                return Err("restored entry is not a symlink".into());
            }
            Ok(())
        })(),
    );
    ok &= report(
        "T8 interop: file trashed by `gio trash` is listed and restored by the crate",
        (|| {
            let p = home.join("t8/gio.txt");
            write(&p, "gio")?;
            let st = Command::new("gio")
                .arg("trash")
                .arg(&p)
                .status()
                .map_err(|e| e.to_string())?;
            if !st.success() {
                return Err(format!("gio trash exit {st}"));
            }
            let item = find(&roots, &p)?;
            if trash_dir_of(&item) != home_trash {
                return Err(format!(
                    "gio used {} (not our isolated home trash)",
                    trash_dir_of(&item).display()
                ));
            }
            restore_all([item]).map_err(|e| e.to_string())?;
            if fs::read_to_string(&p).map_err(|e| e.to_string())? != "gio" {
                return Err("content changed".into());
            }
            Ok(())
        })(),
    );

    // Leave nothing behind: purge any of our items still in a trash, then remove the test trees.
    if let Ok(left) = ours(&roots) {
        println!("cleanup: {} leftover trash item(s)", left.len());
        let _ = purge_all(left);
    }
    for r in &roots {
        let _ = fs::remove_dir_all(r);
    }
    println!("{}", if ok { "ALL PASS" } else { "SOME FAILED" });
    std::process::exit(if ok { 0 } else { 1 });
}

fn mount_point_of(path: &Path) -> PathBuf {
    let out = Command::new("findmnt")
        .args(["-n", "-o", "TARGET", "--target"])
        .arg(path)
        .output()
        .unwrap();
    PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
}

unsafe extern "C" {
    #[link_name = "getuid"]
    fn libc_getuid() -> u32;
}
