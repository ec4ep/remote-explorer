//! fs-oracle (SPEC-path-model §5.3): tries real names on a real file system and compares what the
//! file system did with what path-model predicts.
//!
//! It writes only inside `--dir`, which must not exist yet: the tool creates it, and removes it at
//! the end unless `--keep` is given (D41). Names come from the fake-data fixture `names.txt`
//! (`--mode families`) or from a code point sweep (`--mode sweep`).
//!
//! Exit code: 1 when the report has a soundness violation or a miss; 3 when it has neither but
//! some evidence was inconclusive (an operation that failed its controls, an unidentified
//! "already exists", an error on a pair that matters); 0 otherwise; 2 when the run itself failed
//! (a partial report is still written).
//!
//! Every path the tool touches is `<run dir>/<part>/<name>`, built by appending text and checked
//! to keep that parent: on Windows, `Path::join` with `x:y.txt` would leave the run directory for
//! drive X:. A name with a host separator or one Win32 maps to a device is recorded, never opened.
use cpfs_path_model::{
    Android, Linux, Name, NameKey, ParseError, Problem, RelPath, RootLength, Windows, validate,
};
use icu_normalizer::DecomposingNormalizer;
use icu_properties::{CodePointMapData, props::GeneralCategory};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

const FAMILIES: &str = include_str!("../../../crates/path-model/tests/fixtures/names.txt");
const USAGE: &str = "usage: fs-oracle --mode families|sweep --target linux|windows|android \
--dir <new dir> --out <report> [--verbatim] [--keep]";
/// Name of the source entry of the rename tests; not a variant of any fixture name.
const SOURCE: &str = "cpfs-oracle-source";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Target {
    Linux,
    Windows,
    Android,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Families,
    Sweep,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    File,
    Dir,
}
impl Kind {
    fn code(self) -> &'static str {
        match self {
            Kind::File => "file",
            Kind::Dir => "dir",
        }
    }
}

struct Args {
    mode: Mode,
    target: Target,
    dir: PathBuf,
    out: PathBuf,
    verbatim: bool,
    keep: bool,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let (mut mode, mut target, mut dir, mut out) = (None, None, None, None);
    let (mut verbatim, mut keep) = (false, false);
    while let Some(flag) = args.next() {
        let mut value = || args.next().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--mode" => {
                mode = Some(match value()?.as_str() {
                    "families" => Mode::Families,
                    "sweep" => Mode::Sweep,
                    other => return Err(format!("unknown mode {other}")),
                })
            }
            "--target" => {
                target = Some(match value()?.as_str() {
                    "linux" => Target::Linux,
                    "windows" => Target::Windows,
                    "android" => Target::Android,
                    other => return Err(format!("unknown target {other}")),
                })
            }
            "--dir" => dir = Some(PathBuf::from(value()?)),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--verbatim" => verbatim = true,
            "--keep" => keep = true,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(Args {
        mode: mode.ok_or("--mode is required")?,
        target: target.ok_or("--target is required")?,
        dir: dir.ok_or("--dir is required")?,
        out: out.ok_or("--out is required")?,
        verbatim,
        keep,
    })
}

/// Reads `\u{hex}` and `\\` escapes of the fixture format.
fn unescape(text: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('u') if chars.next() == Some('{') => {
                let hex: String = chars.by_ref().take_while(|&c| c != '}').collect();
                let code =
                    u32::from_str_radix(&hex, 16).map_err(|_| format!("bad escape {hex}"))?;
                out.push(char::from_u32(code).ok_or(format!("not a scalar {hex}"))?);
            }
            _ => return Err(format!("bad escape in {text}")),
        }
    }
    Ok(out)
}

/// Report form of a name: printable ASCII stays, everything else becomes `\u{hex}`.
fn esc(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '!'..='~' => out.push(c),
            _ => out.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
        }
    }
    out
}

struct Plan {
    names: Vec<String>,
    families: Vec<Vec<usize>>,
}
impl Plan {
    fn add(&mut self, index: &mut BTreeMap<String, usize>, name: String) -> usize {
        *index.entry(name).or_insert_with_key(|name| {
            self.names.push(name.clone());
            self.names.len() - 1
        })
    }
}

fn families() -> Result<Plan, String> {
    let mut plan = Plan {
        names: Vec::new(),
        families: Vec::new(),
    };
    let mut index = BTreeMap::new();
    for line in FAMILIES.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut family = Vec::new();
        for variant in line.split('\t') {
            family.push(plan.add(&mut index, unescape(variant)?));
        }
        plan.families.push(family);
    }
    // Length limits: 255 UTF-8 bytes (Linux, Android) and 255 UTF-16 units (Windows).
    for long in [
        "a".repeat(255),
        "a".repeat(256),
        "é".repeat(127),
        "é".repeat(128),
        "中".repeat(85),
        "中".repeat(86),
        "😀".repeat(127) + "a",
        "😀".repeat(128),
    ] {
        let id = plan.add(&mut index, long);
        plan.families.push(vec![id]);
    }
    Ok(plan)
}

/// Names for `--mode sweep` (SPEC-path-model §5.3).
/// - Every target: each BMP UTF-16 unit except surrogates, as `a<c>.txt`. NTFS upcases unit by
///   unit and never folds a unit outside the BMP, so for Windows these plus a sample of
///   supplementary case scripts describe its whole case table.
/// - Linux and Android (kernel casefold works on NFD): also every assigned supplementary scalar
///   outside private use, and the NFD form of every scalar that decomposes.
fn sweep(target: Target) -> (Plan, String) {
    let sample = [
        0x10400..=0x1044f, // Deseret
        0x104b0..=0x104fb, // Osage
        0x10c80..=0x10cff, // Old Hungarian
        0x118a0..=0x118df, // Warang Citi
        0x16e40..=0x16e7f, // Medefaidrin
        0x1e900..=0x1e943, // Adlam
        0x1f600..=0x1f64f, // emoji, no case
    ];
    let category = CodePointMapData::<GeneralCategory>::new();
    let nfd = DecomposingNormalizer::new_nfd();
    let wide = target != Target::Windows;
    let mut names = Vec::new();
    let mut seen = BTreeSet::new();
    let (mut bmp, mut supplementary, mut decomposed) = (0usize, 0usize, 0usize);
    for c in (0..=0x10ffff).filter_map(char::from_u32) {
        let code = u32::from(c);
        let assigned = !matches!(
            category.get(c),
            GeneralCategory::Unassigned | GeneralCategory::PrivateUse
        );
        let take = code <= 0xffff
            || if wide {
                assigned
            } else {
                sample.iter().any(|range| range.contains(&code))
            };
        if !take {
            continue;
        }
        let name = format!("a{c}.txt");
        if seen.insert(name.clone()) {
            names.push(name);
            if code <= 0xffff {
                bmp += 1;
            } else {
                supplementary += 1;
            }
        }
        if wide {
            let form = nfd.normalize(c.encode_utf8(&mut [0; 4])).into_owned();
            let name = format!("a{form}.txt");
            if form.chars().count() > 1 && seen.insert(name.clone()) {
                names.push(name);
                decomposed += 1;
            }
        }
    }
    let coverage = format!("bmp={bmp} supplementary={supplementary} nfd={decomposed}");
    (
        Plan {
            names,
            families: Vec::new(),
        },
        coverage,
    )
}

/// Problem codes of `validate` for `name` on `target`; a name path-model cannot parse gives
/// its parse code. Empty means the product may write the name.
fn problem_codes(target: Target, name: &str, root: RootLength) -> Vec<String> {
    let path = match RelPath::parse(name) {
        Ok(path) => path,
        Err(error) => return vec![error.to_string()],
    };
    let list = match target {
        Target::Linux => validate::<Linux>(path, root).errors().to_vec(),
        Target::Windows => validate::<Windows>(path, root).errors().to_vec(),
        Target::Android => validate::<Android>(path, root).errors().to_vec(),
    };
    list.iter().map(Problem::to_string).collect()
}

fn name_key(name: &str) -> Option<String> {
    Name::parse(name)
        .ok()
        .map(|name| NameKey::of(&name).as_str().to_owned())
}

fn error_code(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(raw) => format!("{:?}/{raw}", error.kind()),
        None => format!("{:?}", error.kind()),
    }
}

fn mark(id: usize) -> String {
    format!("#{id}")
}

/// Where `name` lands under `dir`.
#[derive(Debug, PartialEq)]
enum Place {
    Path(PathBuf),
    /// The host would read the name as more than one component, or as another place.
    HostSeparator,
    /// Win32 maps the name to a device (`\\.\COM1`); it is never opened.
    Device,
}

fn child(dir: &Path, name: &str) -> Place {
    if name.chars().any(std::path::is_separator) {
        return Place::HostSeparator;
    }
    let mut text = OsString::from(dir.as_os_str());
    text.push(std::path::MAIN_SEPARATOR_STR);
    text.push(name);
    let path = PathBuf::from(text);
    if path.parent() != Some(dir) || path.file_name() != Some(OsStr::new(name)) {
        return Place::HostSeparator;
    }
    let verbatim = dir.as_os_str().to_string_lossy().starts_with(r"\\?\");
    if cfg!(windows) && !verbatim {
        // GetFullPathNameW names the device a plain Win32 path would open.
        match std::path::absolute(&path) {
            Ok(full) if full.as_os_str().to_string_lossy().starts_with(r"\\.\") => {
                return Place::Device;
            }
            Ok(_) => {}
            Err(_) => return Place::HostSeparator,
        }
    }
    Place::Path(path)
}

/// Creates `path` as a new entry carrying the mark of `id`: a file with that content, or a
/// directory with a file `id` inside.
fn make(path: &Path, kind: Kind, id: usize) -> io::Result<()> {
    let file = match kind {
        Kind::File => path.to_path_buf(),
        Kind::Dir => {
            fs::create_dir(path)?;
            path.join("id")
        }
    };
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(file)?;
    out.write_all(mark(id).as_bytes())
}

/// The mark behind `path`, read through that spelling. Anything that is not a small regular file
/// is never read: reading `CON` on Windows would wait for console input.
fn read_mark(path: &Path, kind: Kind) -> io::Result<Option<usize>> {
    let file = match kind {
        Kind::File => path.to_path_buf(),
        Kind::Dir if fs::metadata(path)?.is_dir() => path.join("id"),
        Kind::Dir => return Ok(None),
    };
    let meta = fs::metadata(&file)?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > 32 {
        return Ok(None);
    }
    let mut text = String::new();
    fs::File::open(&file)?.take(32).read_to_string(&mut text)?;
    Ok(text.strip_prefix('#').and_then(|n| n.parse().ok()))
}

fn entries(dir: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        names.push(match name.to_str() {
            Some(text) => text.to_owned(),
            None => format!("<not unicode: {}>", esc(&name.to_string_lossy())),
        });
    }
    names.sort();
    Ok(names)
}

#[derive(Clone, Debug, PartialEq)]
enum Outcome {
    /// Created, and the directory listing shows exactly this spelling.
    Exact,
    /// Created, but the listing shows another spelling, or nothing (a device, a stream).
    Transformed(Option<String>),
    /// "Already exists": the file system took this name for the earlier name `twin`.
    Collided(usize),
    /// Refused by the file system, or not expressible on this host (`host-separator`, `device`).
    Failed(String),
    /// "Already exists" without a readable mark: the run cannot tell what it hit.
    Unknown(String),
    /// Not a path-model name at all, so the product never asks for it.
    Skipped(ParseError),
}

fn create_all(dir: &Path, plan: &Plan, kind: Kind) -> io::Result<(Vec<Outcome>, Vec<String>)> {
    fs::create_dir(dir)?;
    let mut outcomes = Vec::with_capacity(plan.names.len());
    for (id, name) in plan.names.iter().enumerate() {
        if let Err(error) = Name::parse(name) {
            outcomes.push(Outcome::Skipped(error));
            continue;
        }
        let path = match child(dir, name) {
            Place::Path(path) => path,
            Place::HostSeparator => {
                outcomes.push(Outcome::Failed("host-separator".into()));
                continue;
            }
            Place::Device => {
                outcomes.push(Outcome::Failed("device".into()));
                continue;
            }
        };
        outcomes.push(match make(&path, kind, id) {
            Ok(()) => Outcome::Exact,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                match read_mark(&path, kind) {
                    Ok(Some(twin)) if twin < id => Outcome::Collided(twin),
                    Ok(_) => Outcome::Unknown("exists-unmarked".into()),
                    Err(error) => Outcome::Unknown(format!("exists-{}", error_code(&error))),
                }
            }
            Err(error) => Outcome::Failed(error_code(&error)),
        });
    }
    // Only an exact listing counts as success: `a:b.txt` makes a stream of `a`, `a.` becomes `a`.
    // Each listed entry is matched to its name through its mark.
    let mut listed = BTreeMap::new();
    let mut strays = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        match (name.to_str(), read_mark(&entry.path(), kind)) {
            (Some(text), Ok(Some(id))) if !listed.contains_key(&id) => {
                listed.insert(id, text.to_owned());
            }
            _ => strays.push(esc(&name.to_string_lossy())),
        }
    }
    for (id, outcome) in outcomes.iter_mut().enumerate() {
        if *outcome == Outcome::Exact && listed.get(&id) != Some(&plan.names[id]) {
            *outcome = Outcome::Transformed(listed.get(&id).cloned());
        }
    }
    strays.sort();
    Ok((outcomes, strays))
}

#[derive(Debug, PartialEq)]
enum Evidence {
    Same,
    Distinct,
    Other(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Open,
    Delete,
    RenameOnto,
    NoReplace,
}
impl Op {
    fn code(self) -> &'static str {
        match self {
            Op::Open => "open",
            Op::Delete => "delete",
            Op::RenameOnto => "rename-onto",
            Op::NoReplace => "rename-noreplace",
        }
    }
}

fn place(dir: &Path, name: &str) -> Result<PathBuf, Evidence> {
    match child(dir, name) {
        Place::Path(path) => Ok(path),
        Place::HostSeparator => Err(Evidence::Other("host-separator".into())),
        Place::Device => Err(Evidence::Other("device".into())),
    }
}

/// Runs one operation in the fresh directory `dir`: `a` exists, `b` is another spelling.
fn pair_op(dir: &Path, op: Op, kind: Kind, a: (usize, &str), b: &str) -> Evidence {
    let paths = place(dir, a.1).and_then(|pa| Ok((pa, place(dir, b)?, place(dir, SOURCE)?)));
    let (path_a, path_b, source) = match paths {
        Ok(paths) => paths,
        Err(evidence) => return evidence,
    };
    let setup = |error: io::Error| Evidence::Other(format!("setup-{}", error_code(&error)));
    // POSIX rename replaces only an empty directory, and remove_dir needs one.
    let empty_dir = kind == Kind::Dir && matches!(op, Op::Delete | Op::RenameOnto);
    let made = if empty_dir {
        fs::create_dir(&path_a)
    } else {
        make(&path_a, kind, a.0)
    };
    if let Err(error) = made {
        return setup(error);
    }
    let result = match op {
        Op::Open => {
            return match read_mark(&path_b, kind) {
                Ok(Some(id)) if id == a.0 => Evidence::Same,
                Ok(_) => Evidence::Other("unmarked".into()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Evidence::Distinct,
                Err(error) => Evidence::Other(error_code(&error)),
            };
        }
        Op::Delete => match kind {
            Kind::File => fs::remove_file(&path_b),
            Kind::Dir => fs::remove_dir(&path_b),
        },
        Op::RenameOnto | Op::NoReplace => {
            if let Err(error) = make(&source, kind, usize::MAX) {
                return setup(error);
            }
            if op == Op::RenameOnto {
                fs::rename(&source, &path_b)
            } else {
                rename_noreplace(&source, &path_b)
            }
        }
    };
    let left = match entries(dir) {
        Ok(left) => left.len(),
        Err(error) => return setup(error),
    };
    match (op, result) {
        (Op::Delete, Ok(())) if left == 0 => Evidence::Same,
        (Op::Delete, Err(error)) if error.kind() == io::ErrorKind::NotFound && left == 1 => {
            Evidence::Distinct
        }
        (Op::Delete, Ok(())) => Evidence::Other(format!("left-{left}")),
        // A replace leaves one entry (the data of `a` is gone); a new name leaves two.
        (_, Ok(())) if left == 1 => Evidence::Same,
        (_, Ok(())) if left == 2 => Evidence::Distinct,
        (_, Err(error)) if error.kind() == io::ErrorKind::AlreadyExists => Evidence::Same,
        (_, Ok(())) => Evidence::Other(format!("left-{left}")),
        (_, Err(error)) => Evidence::Other(error_code(&error)),
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(io::Error::from)
}
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn rename_noreplace(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Spelling-only rename (e1): `a` renamed to `b`, where the two share a key.
fn spelling_rename(dir: &Path, kind: Kind, a: (usize, &str), b: &str) -> String {
    let (path_a, path_b) = match (place(dir, a.1), place(dir, b)) {
        (Ok(path_a), Ok(path_b)) => (path_a, path_b),
        _ => return "host-path".into(),
    };
    let run = || -> io::Result<String> {
        make(&path_a, kind, a.0)?;
        if let Err(error) = fs::rename(&path_a, &path_b) {
            return Ok(format!("error-{}", error_code(&error)));
        }
        let left = entries(dir)?;
        Ok(if left == [b] {
            "renamed".into()
        } else if left == [a.1] {
            "kept".into()
        } else {
            format!("left-{}", left.len())
        })
    };
    run().unwrap_or_else(|error| format!("setup-{}", error_code(&error)))
}

struct Report {
    target: Target,
    root: RootLength,
    /// Seams for the controls: path-model's key and validate in a real run.
    key: fn(&str) -> Option<String>,
    problems: fn(Target, &str, RootLength) -> Vec<String>,
    lines: Vec<String>,
    violations: usize,
    misses: usize,
    inconclusive: usize,
}
impl Report {
    fn new(target: Target, root: RootLength) -> Self {
        Self {
            target,
            root,
            key: name_key,
            problems: problem_codes,
            lines: Vec::new(),
            violations: 0,
            misses: 0,
            inconclusive: 0,
        }
    }
    fn valid(&self, name: &str) -> bool {
        (self.problems)(self.target, name, self.root).is_empty()
    }
    /// Both names may be written by the product here, and their keys differ: the file system
    /// treating them as one would be a soundness violation.
    fn matters(&self, a: &str, b: &str) -> bool {
        (self.key)(a) != (self.key)(b) && self.valid(a) && self.valid(b)
    }
    fn same(&mut self, kind: Kind, op: &str, a: &str, b: &str) {
        let (k, ea, eb) = (kind.code(), esc(a), esc(b));
        self.lines.push(format!("same\t{k}\t{op}\t{ea}\t{eb}"));
        if self.matters(a, b) {
            self.violations += 1;
            self.lines.push(format!("violation\t{k}\t{op}\t{ea}\t{eb}"));
        }
    }
    fn evidence(&mut self, kind: Kind, op: Op, a: &str, b: &str, evidence: Evidence) {
        match evidence {
            Evidence::Same => self.same(kind, op.code(), a, b),
            Evidence::Distinct => {}
            Evidence::Other(code) => {
                if self.matters(a, b) {
                    self.inconclusive += 1;
                }
                let (k, o, ea, eb) = (kind.code(), op.code(), esc(a), esc(b));
                self.lines
                    .push(format!("error\t{k}\t{o}\t{ea}\t{eb}\t{code}"));
            }
        }
    }
    fn outcome(&mut self, kind: Kind, name: &str, outcome: &Outcome) {
        let (k, e) = (kind.code(), esc(name));
        let how = match outcome {
            Outcome::Exact => None,
            Outcome::Collided(_) => return,
            Outcome::Transformed(Some(to)) => Some(format!("transformed:{}", esc(to))),
            Outcome::Transformed(None) => Some("vanished".into()),
            Outcome::Failed(code) => Some(format!("error:{code}")),
            Outcome::Unknown(code) => {
                if self.valid(name) {
                    self.inconclusive += 1;
                }
                self.lines.push(format!("unknown\t{k}\t{e}\t{code}"));
                return;
            }
            Outcome::Skipped(error) => {
                self.lines.push(format!("skipped\t{k}\t{e}\t{error}"));
                return;
            }
        };
        let codes = (self.problems)(self.target, name, self.root);
        match how {
            Some(how) => {
                self.lines.push(format!("rejected\t{k}\t{e}\t{how}"));
                if codes.is_empty() {
                    self.misses += 1;
                    self.lines.push(format!("miss\t{k}\t{e}\t{how}"));
                }
            }
            None if !codes.is_empty() => {
                let codes = codes.join(",");
                self.lines.push(format!("cautious\t{k}\t{e}\t{codes}"));
            }
            None => {}
        }
    }
    /// Every name that collided into the same earlier entry is one file for this file system,
    /// so each pair inside the group is evidence, not only each name with its twin.
    fn groups(&mut self, kind: Kind, plan: &Plan, outcomes: &[Outcome]) {
        let mut groups = BTreeMap::<usize, Vec<usize>>::new();
        for (id, outcome) in outcomes.iter().enumerate() {
            if let Outcome::Collided(twin) = outcome {
                self.same(kind, "create", &plan.names[id], &plan.names[*twin]);
                groups.entry(*twin).or_default().push(id);
            }
        }
        for members in groups.values() {
            for (i, &x) in members.iter().enumerate() {
                // Pairs with equal keys add nothing to the twin lines already written.
                for &y in &members[i + 1..] {
                    let (a, b) = (&plan.names[x], &plan.names[y]);
                    if (self.key)(a) != (self.key)(b) {
                        self.same(kind, "create-group", a, b);
                    }
                }
            }
        }
    }
}

fn verbatim(dir: &Path) -> io::Result<PathBuf> {
    let text = dir
        .to_str()
        .ok_or_else(|| io::Error::other("--dir is not Unicode"))?;
    if !cfg!(windows) || text.starts_with(r"\\") {
        return Err(io::Error::other(
            "--verbatim needs a Windows drive-letter --dir",
        ));
    }
    Ok(PathBuf::from(format!(r"\\?\{text}")))
}

/// Kernel release where the system exposes it: casefold tables follow the kernel's Unicode.
fn kernel() -> String {
    fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|text| text.trim().to_owned())
        .unwrap_or_else(|_| "-".into())
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Clean,
    Failing,
    Inconclusive,
}

fn run(args: &Args) -> io::Result<Verdict> {
    let (plan, coverage) = match args.mode {
        Mode::Families => (families().map_err(io::Error::other)?, String::from("-")),
        Mode::Sweep => sweep(args.target),
    };
    if fs::symlink_metadata(&args.dir).is_ok() {
        return Err(io::Error::other(
            "--dir must not exist; the tool creates it",
        ));
    }
    // Created first, so a run never ends without a place for its report.
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&args.out)?;
    let dir = std::path::absolute(&args.dir)?;
    let base = if args.verbatim { verbatim(&dir)? } else { dir };
    fs::create_dir(&base)?;
    let mut report = Report::new(
        args.target,
        RootLength::of(&base.join("file").to_string_lossy()),
    );
    let result = measure(args.mode, &plan, &base, &mut report);
    if args.keep {
        println!("kept {}", base.display());
    } else if let Err(error) = fs::remove_dir_all(&base) {
        eprintln!("fs-oracle: could not remove the run directory: {error}");
    }
    writeln!(
        out,
        "# fs-oracle v2 target={:?} mode={:?} verbatim={} os={} kernel={} names={} coverage={}",
        args.target,
        args.mode,
        args.verbatim,
        std::env::consts::OS,
        kernel(),
        plan.names.len(),
        coverage
    )?;
    let mut counts = BTreeMap::<String, usize>::new();
    for line in &report.lines {
        let mut columns = line.split('\t');
        let kind = columns.next().unwrap_or("");
        let key = match (kind, line.rsplit('\t').next()) {
            ("e1", Some(how)) => format!("e1:{how}"),
            _ => kind.to_owned(),
        };
        *counts.entry(key).or_default() += 1;
    }
    writeln!(
        out,
        "# counts {counts:?} inconclusive={}",
        report.inconclusive
    )?;
    if let Err(error) = &result {
        writeln!(out, "# aborted {}", error_code(error))?;
    }
    for line in &report.lines {
        writeln!(out, "{line}")?;
    }
    println!("fs-oracle: {counts:?} inconclusive={}", report.inconclusive);
    result?;
    Ok(if report.violations + report.misses > 0 {
        Verdict::Failing
    } else if report.inconclusive > 0 {
        Verdict::Inconclusive
    } else {
        Verdict::Clean
    })
}

/// A fresh, numbered directory under `pairs` for one operation.
fn fresh(pairs: &Path, counter: &mut usize) -> io::Result<PathBuf> {
    *counter += 1;
    let dir = pairs.join(counter.to_string());
    fs::create_dir(&dir)?;
    Ok(dir)
}

/// Each operation where the answer is known: the same spelling must give Same, two unrelated
/// names Distinct. An operation that fails either cannot show evidence and is not used.
fn controls(pairs: &Path, counter: &mut usize, kind: Kind, op: Op) -> io::Result<Option<String>> {
    let id = 1_000_000;
    let same = pair_op(
        &fresh(pairs, counter)?,
        op,
        kind,
        (id, "ctl-a.txt"),
        "ctl-a.txt",
    );
    let distinct = pair_op(
        &fresh(pairs, counter)?,
        op,
        kind,
        (id, "ctl-a.txt"),
        "ctl-b.txt",
    );
    Ok(match (same, distinct) {
        (Evidence::Same, Evidence::Distinct) => None,
        (same, distinct) => Some(format!("same:{same:?} distinct:{distinct:?}")),
    })
}

fn measure(mode: Mode, plan: &Plan, base: &Path, report: &mut Report) -> io::Result<()> {
    let pairs = base.join("pairs");
    fs::create_dir(&pairs)?;
    let mut counter = 0usize;
    // A sweep measures names, which NTFS and Linux treat alike for files and directories; the
    // directory operations run in families mode.
    let kinds: &[Kind] = match mode {
        Mode::Families => &[Kind::File, Kind::Dir],
        Mode::Sweep => &[Kind::File],
    };
    for &kind in kinds {
        let (outcomes, strays) = create_all(&base.join(kind.code()), plan, kind)?;
        for (id, outcome) in outcomes.iter().enumerate() {
            report.outcome(kind, &plan.names[id], outcome);
        }
        report.groups(kind, plan, &outcomes);
        for stray in strays {
            report
                .lines
                .push(format!("stray\t{}\t{stray}", kind.code()));
        }
        if plan.families.is_empty() {
            continue;
        }
        let mut ops = Vec::new();
        for op in [Op::Open, Op::Delete, Op::RenameOnto, Op::NoReplace] {
            if op == Op::NoReplace && !cfg!(any(target_os = "linux", target_os = "android")) {
                continue;
            }
            match controls(&pairs, &mut counter, kind, op)? {
                None => ops.push(op),
                Some(why) => {
                    report.inconclusive += 1;
                    let (k, o) = (kind.code(), op.code());
                    report.lines.push(format!("blind\t{k}\t{o}\t{why}"));
                }
            }
        }
        let usable = |id: usize| matches!(outcomes[id], Outcome::Exact | Outcome::Collided(_));
        for family in &plan.families {
            for &a in family.iter().filter(|&&a| outcomes[a] == Outcome::Exact) {
                for &b in family.iter().filter(|&&b| b != a && usable(b)) {
                    let (name_a, name_b) = (plan.names[a].as_str(), plan.names[b].as_str());
                    for &op in &ops {
                        let evidence = match fresh(&pairs, &mut counter) {
                            Ok(dir) => pair_op(&dir, op, kind, (a, name_a), name_b),
                            Err(error) => Evidence::Other(format!("setup-{}", error_code(&error))),
                        };
                        report.evidence(kind, op, name_a, name_b, evidence);
                    }
                    if (report.key)(name_a) == (report.key)(name_b) {
                        let how = match fresh(&pairs, &mut counter) {
                            Ok(dir) => spelling_rename(&dir, kind, (a, name_a), name_b),
                            Err(error) => format!("setup-{}", error_code(&error)),
                        };
                        let (k, ea, eb) = (kind.code(), esc(name_a), esc(name_b));
                        report.lines.push(format!("e1\t{k}\t{ea}\t{eb}\t{how}"));
                    }
                }
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("fs-oracle: {error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(Verdict::Clean) => ExitCode::SUCCESS,
        Ok(Verdict::Failing) => ExitCode::from(1),
        Ok(Verdict::Inconclusive) => ExitCode::from(3),
        Err(error) => {
            eprintln!("fs-oracle: {error}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A fresh scratch directory under the system temp dir, removed by the caller.
    fn scratch() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("fs-oracle-test-{}-{n}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn escapes_round_trip_and_fixture_parses() {
        for text in ["a.txt", "x\\y", "Ba\u{301}o", "x\u{20}", "😀"] {
            assert_eq!(unescape(&esc(text)).unwrap(), text);
        }
        assert!(unescape("\\q").is_err());
        let plan = families().unwrap();
        assert!(plan.families.len() > 30);
        assert!(plan.names.contains(&"x\\y.txt".to_owned()));
        assert!(plan.names.contains(&"x ".to_owned()));
        // The long name comes first, so NTFS has a short name to alias.
        let long = plan.names.iter().position(|n| n == "abcdefghij.txt");
        let short = plan.names.iter().position(|n| n == "ABCDEF~1.TXT");
        assert!(long < short && long.is_some());
    }

    #[test]
    fn sweeps_cover_their_targets() {
        let (windows, _) = sweep(Target::Windows);
        let bmp = windows
            .names
            .iter()
            .filter(|n| n.chars().nth(1) < Some('\u{10000}'));
        assert_eq!(bmp.count(), 0x10000 - 0x800);
        assert!(!windows.names.contains(&"ae\u{301}.txt".to_owned()));
        let (linux, coverage) = sweep(Target::Linux);
        assert!(linux.names.contains(&"ae\u{301}.txt".to_owned()));
        assert!(linux.names.contains(&"a\u{20000}.txt".to_owned()));
        assert!(!linux.names.contains(&"a\u{f0000}.txt".to_owned()));
        assert!(coverage.starts_with("bmp=63488 "));
    }

    #[test]
    fn arguments_are_checked() {
        let args = |list: &[&str]| parse_args(list.iter().map(|s| s.to_string()));
        assert!(args(&["--mode", "sweep"]).is_err());
        assert!(args(&["--mode", "x", "--target", "linux"]).is_err());
        let ok = args(&[
            "--mode", "families", "--target", "windows", "--dir", "d", "--out", "o",
        ]);
        assert!(ok.is_ok_and(|a| a.target == Target::Windows && !a.verbatim));
    }

    #[test]
    fn children_stay_under_their_directory() {
        let dir = Path::new("/run/d");
        assert_eq!(
            child(dir, "a.txt"),
            Place::Path(PathBuf::from("/run/d/a.txt"))
        );
        assert_eq!(child(dir, "a/b"), Place::HostSeparator);
        assert!(matches!(child(dir, "x:y.txt"), Place::Path(p) if p.parent() == Some(dir)));
    }

    #[cfg(windows)]
    #[test]
    fn drive_letter_names_do_not_leave_the_directory() {
        let dir = Path::new(r"C:\run\d");
        let Place::Path(path) = child(dir, "x:y.txt") else {
            panic!("x:y.txt should stay a child");
        };
        assert_eq!(path.parent(), Some(dir));
        assert_eq!(child(dir, r"x\y.txt"), Place::HostSeparator);
        assert_eq!(child(dir, "COM1"), Place::Device);
    }

    /// The whole run on this host's file system: every name path-model accepts is kept exactly,
    /// nothing is inconclusive, and every operation passes its controls.
    #[test]
    fn a_families_run_on_the_host_is_clean() {
        let base = scratch().join("run");
        fs::create_dir(&base).unwrap();
        let plan = families().unwrap();
        let mut report = Report::new(Target::Linux, RootLength::of(&base.to_string_lossy()));
        measure(Mode::Families, &plan, &base, &mut report).unwrap();
        fs::remove_dir_all(base.parent().unwrap()).unwrap();
        let bad: Vec<_> = report
            .lines
            .iter()
            .filter(|l| {
                !l.starts_with("cautious") && !l.starts_with("e1") && !l.starts_with("rejected")
            })
            .filter(|l| !cfg!(target_os = "linux") || !l.starts_with("same"))
            .collect();
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(
            (report.violations, report.misses, report.inconclusive),
            (0, 0, 0)
        );
    }

    /// Positive controls of the scoring: an identity key turns a real collision into a violation,
    /// and an accept-all validate turns a rejected name into a miss.
    #[test]
    fn the_scoring_catches_a_wrong_key_and_a_lax_validate() {
        let mut report = Report::new(Target::Windows, RootLength::ZERO);
        report.same(Kind::File, "create", "a.txt", "A.txt");
        assert_eq!(report.violations, 0);
        report.key = |name| Some(name.to_owned());
        report.same(Kind::File, "create", "a.txt", "A.txt");
        assert_eq!(report.violations, 1);

        report.outcome(
            Kind::File,
            "a?.txt",
            &Outcome::Failed("InvalidFilename/123".into()),
        );
        assert_eq!(report.misses, 0);
        report.problems = |_, _, _| Vec::new();
        report.outcome(
            Kind::File,
            "a?.txt",
            &Outcome::Failed("InvalidFilename/123".into()),
        );
        assert_eq!(report.misses, 1);
        // Inconclusive evidence on a pair that matters is counted.
        report.evidence(
            Kind::File,
            Op::Open,
            "a.txt",
            "b.txt",
            Evidence::Other("x".into()),
        );
        assert_eq!(report.inconclusive, 1);
    }

    /// A real collision through the file system: the same spelling twice is one file.
    #[test]
    fn a_collision_is_traced_to_its_twin() {
        let base = scratch();
        let plan = Plan {
            names: vec![
                "a.txt".into(),
                "b.txt".into(),
                "a.txt".into(),
                "a.txt".into(),
            ],
            families: Vec::new(),
        };
        let (outcomes, strays) = create_all(&base.join("file"), &plan, Kind::File).unwrap();
        let mut report = Report::new(Target::Linux, RootLength::ZERO);
        report.groups(Kind::File, &plan, &outcomes);
        fs::remove_dir_all(&base).unwrap();
        assert_eq!(outcomes[2], Outcome::Collided(0));
        assert_eq!(outcomes[3], Outcome::Collided(0));
        assert!(strays.is_empty());
        assert_eq!(
            report
                .lines
                .iter()
                .filter(|l| l.starts_with("same"))
                .count(),
            2
        );
        // A group pair whose keys differ is evidence on its own.
        report.key = |name| Some(name.to_owned());
        let plan = Plan {
            names: vec!["a".into(), "b".into(), "c".into()],
            families: Vec::new(),
        };
        let outcomes = [Outcome::Exact, Outcome::Collided(0), Outcome::Collided(0)];
        report.groups(Kind::File, &plan, &outcomes);
        assert!(
            report
                .lines
                .iter()
                .any(|l| l.contains("create-group\tb\tc"))
        );
        assert_eq!(report.violations, 3);
    }

    #[test]
    fn every_operation_passes_its_controls_here() {
        let pairs = scratch();
        let mut counter = 0;
        for kind in [Kind::File, Kind::Dir] {
            for op in [Op::Open, Op::Delete, Op::RenameOnto] {
                assert_eq!(
                    controls(&pairs, &mut counter, kind, op).unwrap(),
                    None,
                    "{kind:?} {op:?}"
                );
            }
            if cfg!(target_os = "linux") {
                assert_eq!(
                    controls(&pairs, &mut counter, kind, Op::NoReplace).unwrap(),
                    None
                );
            }
        }
        fs::remove_dir_all(&pairs).unwrap();
    }
}
