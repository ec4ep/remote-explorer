//! Spike P1.2 (throwaway): Windows 11 behaviour that matters for the sync agent. The owner runs it as a
//! normal user. It writes only inside %TEMP%\cpfs-spike with dummy files; the other checks are read-only
//! (a registry value, a Defender preference, attribute counts under the OneDrive folder, no file names
//! printed). The report goes to stdout and to %TEMP%\cpfs-spike-report.txt.
//!
//! APIs checked against the sources of trash 5.2.9 (src/windows.rs), windows-sys 0.61.2 and
//! embed-manifest 1.5.1. Behaviour references:
//! - <https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file>
//! - <https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation>
//! - <https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-replacefilew>
//! - <https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifileoperation-setoperationflags>

#[cfg(not(windows))]
fn main() {
    eprintln!("windows-probe only runs on Windows");
}

#[cfg(windows)]
fn main() {
    win::run();
}

#[cfg(windows)]
mod win {
    use std::ffi::{OsStr, OsString};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    use trash::os_limited::{list, purge_all, restore_all};
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_ALWAYS, CreateFileW, FILE_ATTRIBUTE_NORMAL, REPLACEFILE_IGNORE_MERGE_ERRORS, ReplaceFileW,
    };
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};

    struct Report {
        lines: Vec<String>,
    }

    impl Report {
        fn say(&mut self, line: impl Into<String>) {
            let line = line.into();
            println!("{line}");
            self.lines.push(line);
        }
        fn case(&mut self, name: &str, result: Result<String, String>) {
            match result {
                Ok(detail) => self.say(format!("PASS {name}: {detail}")),
                Err(detail) => self.say(format!("NOTE {name}: {detail}")),
            }
        }
    }

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn os_err(e: &std::io::Error) -> String {
        format!("{} (os error {:?})", e.kind(), e.raw_os_error())
    }

    /// Finds our item in the Recycle Bin by its unique file name (8.3 vs long temp paths make
    /// comparing parents unreliable).
    fn in_bin(name: &str) -> Result<Option<trash::TrashItem>, String> {
        let items = list().map_err(|e| format!("list: {e}"))?;
        Ok(items.into_iter().find(|i| i.name == OsString::from(name)))
    }

    fn token() -> String {
        let ns = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        format!("cpfs{}x{}", std::process::id(), ns % 1_000_000_000)
    }

    pub fn run() {
        let mut r = Report { lines: Vec::new() };
        let root = std::env::temp_dir().join("cpfs-spike");
        let _ = fs::remove_dir_all(&root);
        if let Err(e) = fs::create_dir_all(&root) {
            eprintln!("cannot create {}: {e}", root.display());
            return;
        }
        let t = token();
        r.say(format!("cpfs windows-probe {} | token {t}", env!("CARGO_PKG_VERSION")));
        r.say("Works only in %TEMP%\\cpfs-spike. If Windows asks to PERMANENTLY delete a file, answer NO.");
        environment(&mut r);

        let mut names = Vec::new(); // unique names that may end up in the Recycle Bin
        w1_recycle_restore(&mut r, &root, &t, &mut names);
        w2_restore_collision(&mut r, &root, &t, &mut names);
        w3_long_paths(&mut r, &root, &t, &mut names);
        w4_locked_file(&mut r, &root, &t, &mut names);
        w5_case_only(&mut r, &root);
        w6_forbidden_names(&mut r, &root);
        w7_unicode_forms(&mut r, &root);
        w8_onedrive(&mut r);
        w9_controlled_folder_access(&mut r);

        // Cleanup: purge only our own items from the Recycle Bin, then delete the test tree.
        let mut purged = 0;
        for name in &names {
            if let Ok(Some(item)) = in_bin(name) {
                if purge_all([item]).is_ok() {
                    purged += 1;
                }
            }
        }
        let removed = fs::remove_dir_all(&root).map(|_| "removed".to_string()).unwrap_or_else(|e| os_err(&e));
        r.say(format!("cleanup: purged {purged} of our Recycle Bin item(s); test tree {removed}"));
        let report = std::env::temp_dir().join("cpfs-spike-report.txt");
        if let Ok(mut f) = fs::File::create(&report) {
            let _ = f.write_all(r.lines.join("\r\n").as_bytes());
            println!("report saved to {}", report.display());
        }
        println!("Press Enter to close.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }

    fn environment(r: &mut Report) {
        let ver = Command::new("cmd").args(["/c", "ver"]).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        r.say(format!("windows: {}", ver.unwrap_or_else(|e| e.to_string())));
        let groups = Command::new("whoami").arg("/groups").output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        r.say(format!("member of Administrators: {}", groups.contains("S-1-5-32-544")));
        let mut value: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let key = wide(OsStr::new("SYSTEM\\CurrentControlSet\\Control\\FileSystem"));
        let name = wide(OsStr::new("LongPathsEnabled"));
        let rc = unsafe {
            RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(),
                         &mut value as *mut u32 as *mut core::ffi::c_void, &mut size)
        };
        if rc == 0 {
            r.say(format!("LongPathsEnabled = {value}"));
        } else {
            r.say(format!("LongPathsEnabled not readable (error {rc}), treat as 0"));
        }
    }

    fn w1_recycle_restore(r: &mut Report, root: &Path, t: &str, names: &mut Vec<String>) {
        let name = format!("w1-{t}.txt");
        let p = root.join("w1").join(&name);
        names.push(name.clone());
        let result = (|| {
            fs::create_dir_all(p.parent().unwrap()).map_err(|e| os_err(&e))?;
            fs::write(&p, "w1").map_err(|e| os_err(&e))?;
            trash::delete(&p).map_err(|e| format!("delete: {e}"))?;
            if p.exists() {
                return Err("still present after delete".into());
            }
            let item = in_bin(&name)?.ok_or("deleted but NOT in the Recycle Bin (permanently deleted?)")?;
            restore_all([item]).map_err(|e| format!("restore: {e}"))?;
            let back = fs::read_to_string(&p).map_err(|e| format!("after restore: {}", os_err(&e)))?;
            if back != "w1" {
                return Err("content changed".into());
            }
            Ok("recycled, listed, restored with the same content".to_string())
        })();
        r.case("W1 Recycle Bin delete + restore", result);
    }

    fn w2_restore_collision(r: &mut Report, root: &Path, t: &str, names: &mut Vec<String>) {
        let name = format!("w2-{t}.txt");
        let p = root.join("w2").join(&name);
        names.push(name.clone());
        let result = (|| {
            fs::create_dir_all(p.parent().unwrap()).map_err(|e| os_err(&e))?;
            fs::write(&p, "old").map_err(|e| os_err(&e))?;
            trash::delete(&p).map_err(|e| format!("delete: {e}"))?;
            fs::write(&p, "new").map_err(|e| os_err(&e))?;
            let item = in_bin(&name)?.ok_or("not in the Recycle Bin")?;
            let outcome = match restore_all([item]) {
                Err(trash::Error::RestoreCollision { .. }) => "RestoreCollision".to_string(),
                Err(e) => format!("other error: {e}"),
                Ok(()) => "restore SUCCEEDED onto an occupied path".to_string(),
            };
            let now = fs::read_to_string(&p).map_err(|e| os_err(&e))?;
            if now != "new" {
                return Err(format!("{outcome}; the newer file was OVERWRITTEN"));
            }
            Ok(format!("{outcome}; newer file kept"))
        })();
        r.case("W2 restore onto an occupied path", result);
    }

    fn w3_long_paths(r: &mut Report, root: &Path, t: &str, names: &mut Vec<String>) {
        let mut dir = root.join("w3");
        for i in 0..10 {
            dir.push(format!("segment-{i:02}-abcdefghijklmnopqrstu"));
        }
        let file = dir.join(format!("long-{t}.txt"));
        let len = file.as_os_str().len();
        let made = fs::create_dir_all(&dir).and_then(|_| fs::write(&file, "long"));
        r.case(&format!("W3a std create/write path of {len} chars (std adds \\\\?\\ itself)"),
               made.as_ref().map(|_| "ok".to_string()).map_err(os_err));
        if made.is_err() {
            return;
        }
        let plain = dir.join(format!("plain-{t}.txt"));
        let w = wide(plain.as_os_str());
        let h = unsafe {
            CreateFileW(w.as_ptr(), GENERIC_WRITE, 0, std::ptr::null(), CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut())
        };
        let plain_result = if h == INVALID_HANDLE_VALUE {
            Err(format!("failed, GetLastError {}", unsafe { GetLastError() }))
        } else {
            unsafe { CloseHandle(h) };
            Ok("ok".to_string())
        };
        r.case("W3b plain CreateFileW on a long path (manifest longPathAware=true)", plain_result);
        let name = format!("long-{t}.txt");
        names.push(name.clone());
        let deleted = trash::delete(&file);
        let verdict = match (&deleted, file.exists(), in_bin(&name)) {
            (Ok(()), false, Ok(Some(_))) => Ok("recycled".to_string()),
            (Ok(()), false, Ok(None)) => Err("DATA-LOSS RISK: delete returned Ok but the file is NOT in the Recycle Bin".to_string()),
            (Err(e), true, _) => Err(format!("refused, file kept: {e}")),
            (res, exists, bin) => Err(format!("unexpected: delete={res:?} exists={exists} bin={:?}", bin.map(|b| b.is_some()))),
        };
        r.case("W3c trash::delete on a long path", verdict);
    }

    fn w4_locked_file(r: &mut Report, root: &Path, t: &str, names: &mut Vec<String>) {
        let name = format!("w4-{t}.docx");
        let p = root.join("w4").join(&name);
        let other = root.join("w4").join("replacement.tmp");
        names.push(name.clone());
        let setup = fs::create_dir_all(p.parent().unwrap()).and_then(|_| fs::write(&p, "v1")).and_then(|_| fs::write(&other, "v2"));
        if let Err(e) = setup {
            r.case("W4 locked file", Err(os_err(&e)));
            return;
        }
        // Hold the file open without sharing, as Word does with an open document.
        let lock = OpenOptions::new().read(true).write(true).share_mode(0).open(&p);
        if let Err(e) = &lock {
            r.case("W4 locked file", Err(format!("could not lock: {}", os_err(e))));
            return;
        }
        let renamed = fs::rename(&p, root.join("w4").join("renamed.docx"));
        r.case("W4a rename while locked", renamed.map(|_| "UNEXPECTED: rename succeeded".to_string()).map_err(|e| os_err(&e)));
        let wp = wide(p.as_os_str());
        let wo = wide(other.as_os_str());
        let ok = unsafe {
            ReplaceFileW(wp.as_ptr(), wo.as_ptr(), std::ptr::null(), REPLACEFILE_IGNORE_MERGE_ERRORS, std::ptr::null(), std::ptr::null())
        };
        let code = if ok == 0 { unsafe { GetLastError() } } else { 0 };
        r.case("W4b ReplaceFileW while locked", if ok == 0 { Err(format!("failed, GetLastError {code}")) } else { Ok("UNEXPECTED: succeeded".into()) });
        let trashed = trash::delete(&p);
        r.case("W4c trash::delete while locked", match trashed {
            Ok(()) => Ok(format!("returned Ok; still on disk: {}", p.exists())),
            Err(e) => Err(format!("refused: {e}")),
        });
        drop(lock);
        let ok = unsafe {
            ReplaceFileW(wp.as_ptr(), wo.as_ptr(), std::ptr::null(), REPLACEFILE_IGNORE_MERGE_ERRORS, std::ptr::null(), std::ptr::null())
        };
        let after = fs::read_to_string(&p).unwrap_or_default();
        r.case("W4d ReplaceFileW after the lock is released",
               if ok != 0 && after == "v2" { Ok("replaced".into()) } else { Err(format!("ok={ok} err={} content={after:?}", unsafe { GetLastError() })) });
    }

    fn w5_case_only(r: &mut Report, root: &Path) {
        let d = root.join("w5");
        let result = (|| {
            fs::create_dir_all(&d).map_err(|e| os_err(&e))?;
            fs::write(d.join("A.txt"), "upper").map_err(|e| os_err(&e))?;
            let second = OpenOptions::new().write(true).create_new(true).open(d.join("a.txt"));
            let second = match second {
                Ok(_) => "a.txt created as a SECOND file".to_string(),
                Err(e) => format!("a.txt create_new -> {}", os_err(&e)),
            };
            fs::rename(d.join("A.txt"), d.join("a.txt")).map_err(|e| format!("case-only rename: {}", os_err(&e)))?;
            let listed: Vec<String> = fs::read_dir(&d).map_err(|e| os_err(&e))?
                .filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            Ok(format!("{second}; after rename A.txt -> a.txt the folder lists {listed:?}"))
        })();
        r.case("W5 names that differ only in case", result);
    }

    fn w6_forbidden_names(r: &mut Report, root: &Path) {
        let d = root.join("w6");
        if let Err(e) = fs::create_dir_all(&d) {
            r.case("W6 forbidden and reserved names", Err(os_err(&e)));
            return;
        }
        let names = ["a:b.txt", "a?b.txt", "a*b.txt", "a<b.txt", "a|b.txt", "a\"b.txt", "CON", "NUL.txt",
                     "com1.log", "LPT9.txt", "dot.", "space ", "tab\tname.txt"];
        let mut out = Vec::new();
        for n in names {
            let res = fs::write(d.join(n), "x");
            out.push(format!("{n:?}: {}", match res { Ok(()) => "write ok".to_string(), Err(e) => os_err(&e) }));
        }
        let listed: Vec<String> = fs::read_dir(&d).map(|it| it.filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        r.case("W6 forbidden and reserved names", Ok(format!("{}; folder now lists {listed:?}", out.join(" | "))));
    }

    fn w7_unicode_forms(r: &mut Report, root: &Path) {
        let d = root.join("w7");
        let result = (|| {
            fs::create_dir_all(&d).map_err(|e| os_err(&e))?;
            fs::write(d.join("B\u{e1}o.txt"), "nfc").map_err(|e| os_err(&e))?;
            fs::write(d.join("Ba\u{301}o.txt"), "nfd").map_err(|e| os_err(&e))?;
            let n = fs::read_dir(&d).map_err(|e| os_err(&e))?.count();
            Ok(format!("NFC and NFD spellings give {n} separate file(s)"))
        })();
        r.case("W7 Unicode NFC vs NFD names", result);
    }

    fn w8_onedrive(r: &mut Report) {
        const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
        const RECALL_ON_OPEN: u32 = 0x0004_0000;
        const OFFLINE: u32 = 0x0000_1000;
        const PINNED: u32 = 0x0008_0000;
        const UNPINNED: u32 = 0x0010_0000;
        let Some(od) = std::env::var_os("OneDrive").or_else(|| std::env::var_os("OneDriveConsumer")) else {
            r.case("W8 OneDrive placeholders", Ok("no OneDrive folder for this user".into()));
            return;
        };
        // Attributes come from the directory listing (FindNextFile data), so no file is opened or downloaded.
        let (mut files, mut on_data, mut on_open, mut offline, mut pinned, mut unpinned) = (0, 0, 0, 0, 0, 0);
        let mut stack = vec![(PathBuf::from(od), 0)];
        while let Some((dir, depth)) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for e in entries.filter_map(|e| e.ok()).take(2000) {
                let Ok(m) = e.metadata() else { continue };
                let a = m.file_attributes();
                if m.is_dir() {
                    if depth < 1 && a & (RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) == 0 {
                        stack.push((e.path(), depth + 1));
                    }
                    continue;
                }
                files += 1;
                on_data += (a & RECALL_ON_DATA_ACCESS != 0) as u32;
                on_open += (a & RECALL_ON_OPEN != 0) as u32;
                offline += (a & OFFLINE != 0) as u32;
                pinned += (a & PINNED != 0) as u32;
                unpinned += (a & UNPINNED != 0) as u32;
            }
        }
        r.case("W8 OneDrive placeholders (top two levels, counts only)", Ok(format!(
            "files {files}: recall-on-data-access {on_data}, recall-on-open {on_open}, offline {offline}, pinned {pinned}, unpinned {unpinned}")));
    }

    fn w9_controlled_folder_access(r: &mut Report) {
        let out = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", "(Get-MpPreference).EnableControlledFolderAccess"])
            .output();
        r.case("W9 Controlled Folder Access (0 off, 1 on, 2 audit)", match out {
            Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).trim().to_string()),
            Ok(o) => Err(format!("not readable: {}", String::from_utf8_lossy(&o.stderr).lines().next().unwrap_or(""))),
            Err(e) => Err(e.to_string()),
        });
    }
}
