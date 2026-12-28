//! QuickRust's global artifact cache (fast mode).
//!
//! The rustc wrapper looks a compilation up before running rustc. On a hit it restores the
//! outputs into Cargo's output directory and replays rustc's stderr, so Cargo sees exactly
//! what a real compilation would have produced, minus the time. Dependencies (registry and git
//! sources, which cannot change under a name) are shared by every checkout; workspace units,
//! whose debug information names their checkout, only within it, and keyed by the content of
//! every file they read:
//!
//! - **key, level 1**: cache format version; rustc identity (and QuickRust's compiler driver, when
//!   it compiles the unit); every argument, with output and search paths removed and each
//!   `--extern` replaced by the identity of the artifact it names; Cargo's `CARGO_*`
//!   variables; the content of `OUT_DIR`. An artifact's identity is its content hash, except
//!   for the metadata a unit that links nothing compiles against when the driver built it:
//!   then it is the crate's interface hash (see `driver/`), which an edit inside a function
//!   body its dependents cannot observe leaves unchanged. Their entries are then hits: the
//!   rebuild stops at the edited crate (early cut-off), up to the units that link. A unit
//!   that links (binary, test, procedural macro) is keyed instead by what it links: each
//!   rlib's content and, recursively, the rlibs it was compiled against, which the linker
//!   finds through the search path without the command line naming them;
//! - **key, level 2**: level 1 plus the values of the environment variables rustc reported
//!   reading (`# env-dep:` in its dep-info), which are only known after one compilation;
//! - **store**: outputs are hard-linked into the entry when the cache shares their file
//!   system (rustc and the linkers write every output as a new file, so the next build of
//!   the unit leaves the entry's file alone), and copied otherwise. The dep-info is always
//!   copied: rustc rewrites it in place. Every file's content hash (BLAKE3) is kept with
//!   the entry, so its bookkeeping needs no fsync either;
//! - **hit**: outputs are copied (never linked: a later build of that unit, here or in
//!   another checkout, would see a modification time another checkout set) and so get a
//!   current modification time, which Cargo's staleness check expects; the dep-info and
//!   the replayed stderr have the output and `OUT_DIR` paths of the cached build replaced
//!   by this build's, because Cargo derives its own fingerprints and its pipelining
//!   (`artifact` notices) from them, and stores the diagnostics it replays as warnings.
//!   Every file is checked against its content hash as it is restored: a file rewritten in
//!   place through a link, torn by a crash or damaged on disk discards the entry.
//!
//! Any cache problem means "compile normally": the cache can only ever save time.
//!
//! Known difference: a crate that `include!`s files its build script generated is keyed by
//! the content of `OUT_DIR`, not its path, so a unit restored into another target directory
//! names the first one in panic locations and debug information for that generated code.

use crate::util;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const FORMAT: &str = "qrust-artifact-cache-3";

/// How far past the start of a crate's metadata root its crate hash may lie: the root begins
/// with the target triple (or a whole JSON target specification), then the hash. Metadata format
/// 10 and older (rustc 1.99 and older) keep the crate hash there.
const ROOT_HEADER_WINDOW: u64 = 64 * 1024;
/// Metadata formats 11 (rustc 1.100) and 12 (rustc 1.101) keep the crate hash at a fixed place in
/// the file's header, after the positions of its hashed and unhashed roots (two 64-bit
/// little-endian numbers).
const HEADER_CRATE_HASH_FORMATS: std::ops::RangeInclusive<u8> = 11..=12;
const HEADER_CRATE_HASH_AT: usize = 24;

/// One cacheable compilation, prepared before rustc runs.
pub struct Job {
    root: PathBuf,
    key1: String,
    out_dir: PathBuf,
    stem: String,
    out_dir_env: Option<String>,
    /// A workspace unit: its sources can change, so level 2 also hashes every input file.
    local: bool,
    /// Produces a linked output (binary, test executable, proc-macro).
    links: bool,
    cwd: PathBuf,
    /// For a binary or test executable whose code QuickRust can link again on its own: the level-1
    /// key of what its own object code depends on (its dependencies' interfaces, not what they
    /// link), under which the objects of its last compilation are relinked (see `relink`).
    compile_key1: Option<String>,
}

pub enum Lookup {
    /// Outputs restored and stderr to replay.
    /// `foreign_out_dir`: the unit includes code its build script generated, and was built
    /// with this other `OUT_DIR`, which panic locations and debug information in that code name.
    Hit { stderr: Vec<u8>, entry: String, foreign_out_dir: Option<String> },
    Miss,
}

fn value_of<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Option<&'a str> {
    let a = &args[*i];
    if a == flag {
        *i += 1;
        return args.get(*i).map(String::as_str);
    }
    a.strip_prefix(flag).map(|r| r.strip_prefix('=').unwrap_or(r))
}

/// Identity of a file's current content, without reading it: a rewrite changes its modification
/// time and usually its inode, as Cargo's own fingerprints assume.
fn content_identity(md: &fs::Metadata, path: &Path) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = path;
        format!("{}:{}:{}:{}", md.dev(), md.ino(), md.len(), util::mtime_ns(md))
    }
    #[cfg(not(unix))]
    {
        format!("{}:{}:{}", util::path_str(path), md.len(), util::mtime_ns(md))
    }
}

fn memo_path(root: &Path, md: &fs::Metadata, path: &Path) -> PathBuf {
    root.join("h").join(util::digest_parts([content_identity(md, path)]))
}

/// Content hash of an artifact, remembered per content identity. Every unit hashes the
/// dependencies it links against, and a binary links them all: tens of megabytes per lookup.
fn content_hash(root: &Path, path: &Path) -> std::io::Result<String> {
    let md = fs::metadata(path)?;
    let memo = memo_path(root, &md, path);
    if let Ok(h) = fs::read_to_string(&memo) {
        if h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(h);
        }
    }
    let h = util::blake3_file(path)?;
    remember_hash(root, path, &h)?;
    Ok(h)
}

/// Records the content hash of a file whose content is known (a restored artifact).
fn remember_hash(root: &Path, path: &Path, hash: &str) -> std::io::Result<()> {
    let md = fs::metadata(path)?;
    let memo = memo_path(root, &md, path);
    fs::create_dir_all(root.join("h"))?;
    util::write_atomic_fast(&memo, hash.as_bytes())
}

fn link_memo_path(root: &Path, md: &fs::Metadata, path: &Path) -> PathBuf {
    root.join("l").join(util::digest_parts([content_identity(md, path)]))
}

/// Records what the rlib a unit just produced (compiled or restored) was compiled against: the
/// dependencies named on its command line, which `link_identity` follows once every rlib a
/// linking unit needs is complete (a dependency's may still be in code generation when this
/// unit finishes). Nothing to record for a unit that produces no rlib.
pub fn record_link_inputs(root: &Path, args: &[String]) -> Result<(), String> {
    let (mut out_dir, mut name, mut extra, mut deps) = (None, None, "", Vec::new());
    let mut i = 0;
    while i < args.len() {
        if let Some(v) = value_of(args, &mut i, "--out-dir") {
            out_dir = Some(v);
        } else if let Some(v) = value_of(args, &mut i, "--crate-name") {
            name = Some(v);
        } else if let Some(v) = value_of(args, &mut i, "--extern") {
            if let Some((n, p)) = v.split_once('=') {
                deps.push(json!([n, util::path_str(&std::env::current_dir().map_err(|e| e.to_string())?.join(p))]));
            }
        } else if let Some(v) = value_of(args, &mut i, "-C") {
            if let Some(e) = v.strip_prefix("extra-filename=") {
                extra = e;
            }
        }
        i += 1;
    }
    let (Some(out_dir), Some(name)) = (out_dir, name) else { return Ok(()) };
    let rlib = Path::new(out_dir).join(format!("lib{}{}.rlib", name, extra));
    let Ok(md) = fs::metadata(&rlib) else { return Ok(()) };
    fs::create_dir_all(root.join("l")).map_err(|e| e.to_string())?;
    util::write_json_fast(&link_memo_path(root, &md, &rlib), &json!({ "rlib": util::path_str(&rlib), "deps": deps })).map_err(|e| e.to_string())
}

/// What a unit that links the artifact at `path` links, by content: an rlib's (named directly or
/// through its metadata) content and, recursively, what the dependencies it was compiled against
/// link; a dynamic library's or procedural macro's own content, which holds what it linked.
/// `None` when an rlib's inputs were never recorded (it was not built through this cache).
fn link_identity(root: &Path, path: &Path, seen: &mut std::collections::HashMap<PathBuf, String>) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let path = match name.strip_suffix(".rmeta") {
        Some(stem) => path.with_file_name(format!("{}.rlib", stem)),
        None => path.to_path_buf(),
    };
    if let Some(id) = seen.get(&path) {
        return Some(id.clone());
    }
    let content = content_hash(root, &path).ok()?;
    let id = if path.extension().is_some_and(|e| e == "rlib") {
        let memo_path = link_memo_path(root, &fs::metadata(&path).ok()?, &path);
        let memo = util::read_json(&memo_path)?;
        let mut parts = vec![format!("content={}", content)];
        for dep in memo["deps"].as_array()? {
            let (n, p) = (dep[0].as_str()?, dep[1].as_str()?);
            parts.push(format!("{}={}", n, link_identity(root, Path::new(p), seen)?));
        }
        util::digest_parts(parts)
    } else {
        content
    };
    seen.insert(path, id.clone());
    Some(id)
}

/// The object files in `out_dir` that the `.rlink` at `rlink` names (rustc writes their full
/// paths into it): `<stem>.<…>.rcgu.o`.
fn linked_objects(rlink: &Path, out_dir: &Path, stem: &str) -> Result<Vec<String>, String> {
    let bytes = fs::read(rlink).map_err(|e| format!("{} is unreadable: {}", rlink.display(), e))?;
    let prefix = format!("{}/{}.", util::path_str(out_dir), stem);
    let (mut found, mut named) = (std::collections::BTreeSet::new(), 0);
    let mut at = 0;
    while let Some(i) = find(&bytes[at..], prefix.as_bytes()).map(|i| i + at) {
        // A path ends where rustc's string encoding does (its sentinel byte is not ASCII).
        let rest = &bytes[i + prefix.len()..];
        let len = rest.iter().position(|b| !(b.is_ascii_alphanumeric() || *b == b'.' || *b == b'_' || *b == b'-')).unwrap_or(rest.len());
        let tail = String::from_utf8_lossy(&rest[..len]);
        if let Some(name) = tail.strip_suffix(".rcgu.o").map(|t| format!("{}.{}.rcgu.o", stem, t)) {
            found.insert(name);
            named += 1;
        }
        at = i + prefix.len();
    }
    // Every object it names must be one of these: one elsewhere could change unseen.
    let all = bytes.windows(b".rcgu.o".len()).filter(|w| *w == b".rcgu.o").count();
    if found.is_empty() || all != named {
        return Err(format!("{} names object files other than this unit's in its output directory", rlink.display()));
    }
    Ok(found.into_iter().collect())
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Outputs another unit can name in `--extern`, whose hashes are kept with a cache entry.
fn is_linkable(name: &str) -> bool {
    [".rlib", ".rmeta", ".so", ".dylib", ".dll"].iter().any(|e| name.ends_with(e))
}

/// What decides whether rustc's MIR inliner runs, which copies other crates' function bodies
/// into this one's MIR (and so into its metadata).
#[derive(Default)]
struct MirInlining {
    opt_level: String,
    mir_opt_level: Option<String>,
    inline_mir: Option<String>,
}

impl MirInlining {
    /// Takes in a `-C` option.
    fn read_codegen(&mut self, v: &str) {
        if let Some(level) = v.strip_prefix("opt-level=") {
            self.opt_level = level.to_string();
        }
    }

    /// Takes in a `-Z` option.
    fn read_unstable(&mut self, v: &str) {
        if let Some(level) = v.strip_prefix("mir-opt-level=") {
            self.mir_opt_level = Some(level.to_string());
        }
        if let Some(inline) = v.strip_prefix("inline-mir=") {
            self.inline_mir = Some(inline.to_string());
        } else if v == "inline-mir" {
            self.inline_mir = Some("yes".into());
        }
        // Passes switched on by name: the inliner among them inlines whatever the levels say.
        if v.strip_prefix("mir-enable-passes=").is_some_and(|passes| passes.split(',').any(|p| p.starts_with('+') && p.contains("Inline"))) {
            self.inline_mir = Some("yes".into());
        }
    }

    /// As rustc decides it (`Inline::is_enabled`); a setting it cannot read counts as inlining.
    fn inlines(&self, incremental: bool) -> bool {
        if let Some(v) = &self.inline_mir {
            return !matches!(v.as_str(), "no" | "n" | "off" | "false");
        }
        let opt_level = if self.opt_level.is_empty() { "0" } else { self.opt_level.as_str() };
        let mir_opt_level = match &self.mir_opt_level {
            Some(l) => match l.parse::<u32>() {
                Ok(l) => l,
                Err(_) => return true,
            },
            None if opt_level == "0" => 1,
            None => 2,
        };
        match mir_opt_level {
            0 | 1 => false,
            2 => matches!(opt_level, "2" | "3") && !incremental,
            _ => true,
        }
    }
}

/// Whether QuickRust finds, in the metadata at `rmeta`, the interface hash its compiler driver
/// recorded beside it; why not, when it does not. Asked once of every driver built
/// (`driver::obtain`): where the hash is not found, no edit is ever cut off.
pub fn confirm_interface_hash(rmeta: &Path) -> Result<(), String> {
    use std::io::Read;
    let mut head = [0u8; 8];
    fs::File::open(rmeta).and_then(|mut f| f.read_exact(&mut head)).map_err(|e| format!("cannot read the crate metadata this Rust writes ({}): {}", rmeta.display(), e))?;
    let newest = *HEADER_CRATE_HASH_FORMATS.end();
    if head[..7] == *b"rust\0\0\0" && head[7] > newest {
        return Err(format!("this Rust writes crate metadata in format {}, and this QuickRust knows formats up to {}", head[7], newest));
    }
    match interface_identity(rmeta) {
        Some(_) => Ok(()),
        None => Err("the crate metadata this Rust writes does not carry the interface hash the driver gives it".to_string()),
    }
}

/// The interface hash of the crate whose metadata is at `artifact` (its `.rmeta`, or its `.rlib`
/// through the metadata written beside it), as QuickRust's compiler driver recorded it next to the
/// metadata (`lib<crate><extra>.qrust-svh`), when that metadata carries it. The metadata is what
/// dependents compile against, so the record counts only if the metadata itself names the same
/// crate hash where its format keeps it: a record left by an earlier compilation, or a metadata
/// file written by another compiler since, is not this crate's interface. Neither is metadata of
/// a format newer than QuickRust knows, whose crate hash it cannot find (no driver is used with a
/// compiler that writes one: `confirm_interface_hash`).
fn interface_identity(artifact: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let name = artifact.file_name()?.to_str()?;
    let stem = name.strip_suffix(".rmeta").or_else(|| name.strip_suffix(".rlib"))?;
    let rmeta = artifact.with_file_name(format!("{}.rmeta", stem));
    let svh = u128::from_str_radix(fs::read_to_string(artifact.with_file_name(format!("{}.qrust-svh", stem))).ok()?.trim(), 16).ok()?;
    // The crate hash is encoded as its sixteen little-endian bytes.
    let hash = svh.to_le_bytes();
    // `rust\0\0\0` and the format version, then the root's position (64-bit little-endian).
    let mut f = fs::File::open(&rmeta).ok()?;
    let mut head = [0u8; HEADER_CRATE_HASH_AT + 16];
    f.read_exact(&mut head[..16]).ok()?;
    if &head[..7] != b"rust\0\0\0" {
        return None;
    }
    let carried = match head[7] {
        format if HEADER_CRATE_HASH_FORMATS.contains(&format) => {
            f.read_exact(&mut head[16..]).ok()?;
            head[HEADER_CRATE_HASH_AT..] == hash
        }
        format if format < *HEADER_CRATE_HASH_FORMATS.start() => {
            let root = u64::from_le_bytes(head[8..16].try_into().ok()?);
            f.seek(SeekFrom::Start(root)).ok()?;
            let mut window = Vec::new();
            f.take(ROOT_HEADER_WINDOW).read_to_end(&mut window).ok()?;
            window.windows(hash.len()).any(|w| w == hash)
        }
        _ => false,
    };
    carried.then(|| format!("{:032x}", svh))
}

/// Content digest of a directory tree: relative names and file contents, sorted.
fn tree_digest(root: &Path) -> Option<String> {
    let mut parts = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).ok()?.flatten() {
            let md = fs::symlink_metadata(e.path()).ok()?;
            let rel = util::path_str(e.path().strip_prefix(root).ok()?);
            if md.is_dir() {
                stack.push(e.path());
            } else {
                parts.push(format!("{}={}", rel, util::blake3_file(&e.path()).ok()?));
            }
        }
    }
    parts.sort();
    Some(util::digest_parts(parts))
}

/// Prepares a lookup, or says why this compilation is not cached.
/// `compiler` is the compiler's own account of itself (`rustc -vV`, see `rustc_info`);
/// `driver`, QuickRust's compiler driver when it compiles this unit instead of rustc.
pub fn prepare(root: Option<&Path>, compiler: &str, driver: Option<&Path>, args: &[String]) -> Result<Job, String> {
    let root = root.ok_or("the artifact cache is off")?.to_path_buf();
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").map_err(|_| "not a Cargo unit")?;
    let local = !crate::wrapper::is_external_source(Path::new(&manifest_dir));
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut key = vec![FORMAT.to_string(), format!("rustc={}", util::sha256_hex(compiler.as_bytes()))];
    if let Some(d) = driver {
        // The driver's directory names the compiler and the driver's own source.
        key.push(format!("driver={}", d.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    }
    if local {
        // Workspace units carry the checkout's absolute path in their debug information: they are
        // reused within the same checkout (after a clean, across branch switches, in CI with a
        // fixed path), never into another one.
        key.push(format!("workspace={}", util::path_str(&cwd)));
    }
    let mut test = false;
    let mut scheduled_by_cargo = false;
    let mut incremental = false;
    // What the compilation writes (`--emit`); rustc links when none is given.
    let mut emits: Option<String> = None;
    let (mut crate_name, mut out_dir, mut extra, mut types, mut externs) = (None, None, String::new(), Vec::new(), Vec::new());
    let mut mir = MirInlining::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a.starts_with('@') {
            return Err("arguments come from an argument file".into());
        }
        if let Some(v) = value_of(args, &mut i, "--out-dir") {
            out_dir = Some(PathBuf::from(v));
        } else if let Some(v) = value_of(args, &mut i, "--crate-name") {
            crate_name = Some(v.to_string());
            key.push(format!("--crate-name={}", v));
        } else if let Some(v) = value_of(args, &mut i, "--crate-type") {
            types.extend(v.split(',').map(str::to_string));
            key.push(format!("--crate-type={}", v));
        } else if let Some(v) = value_of(args, &mut i, "--extern") {
            // Keyed below, once it is known whether this unit links.
            externs.push(v.to_string());
        } else if let Some(v) = value_of(args, &mut i, "-L") {
            // Where to look for dependencies is not what is compiled; native search paths are.
            if !v.starts_with("dependency=") {
                return Err("links against native libraries".into());
            }
        } else if value_of(args, &mut i, "-l").is_some() || a.starts_with("--print") {
            return Err("links native libraries or prints compiler information".into());
        } else if let Some(v) = value_of(args, &mut i, "-C") {
            if v.starts_with("incremental") {
                incremental = true;
                // rustc revalidates its incremental state against the inputs on every compilation,
                // so outputs may be restored without it; only whether it is on changes the output.
                key.push("-Cincremental".into());
                i += 1;
                continue;
            }
            if let Some(e) = v.strip_prefix("extra-filename=") {
                extra = e.to_string();
            }
            mir.read_codegen(v);
            scheduled_by_cargo |= v.starts_with("metadata=");
            key.push(format!("-C{}", v));
        } else if a.starts_with("-Zthreads") {
            // How many threads rustc's frontend uses does not change what it produces.
        } else if let Some(v) = value_of(args, &mut i, "-Z") {
            mir.read_unstable(v);
            key.push(format!("-Z{}", v));
        } else if a == "-O" {
            mir.read_codegen("opt-level=3");
            key.push(a.to_string());
        } else if let Some(v) = value_of(args, &mut i, "--emit") {
            emits = Some(v.to_string());
            key.push(format!("--emit={}", v));
        } else if a == "--test" {
            test = true;
            key.push(a.to_string());
        } else if value_of(args, &mut i, "--diagnostic-width").is_some() {
            // Terminal width of the build that ran first; never part of the identity.
        } else {
            key.push(args[i].clone());
        }
        i += 1;
    }
    // Build scripts run rustc themselves to probe the compiler (autocfg, version checks); those
    // must run every time. Cargo passes `-C metadata` to every unit it schedules, probes never.
    if !scheduled_by_cargo {
        return Err("a compiler probe run by a build script, not a unit Cargo scheduled".into());
    }
    let crate_name = crate_name.ok_or("no crate name")?;
    let out_dir = out_dir.ok_or("no output directory")?;
    if let Some(t) = types.iter().find(|t| !matches!(t.as_str(), "lib" | "rlib" | "proc-macro" | "bin")) {
        return Err(format!("crate type {} is not cached", t));
    }
    if (test || types.iter().any(|t| t == "bin")) && !local && !crate_name.starts_with("build_script_") {
        return Err("dependency binaries other than build scripts are not cached".into());
    }
    // What Cargo sets for the unit itself. Variables describing where this particular build
    // lives (target directory, Cargo home, current directory) are left out: when rustc or a
    // macro reads one of them through `env!`, dep-info reports it and level 2 keys on it.
    const UNIT_ENV: &[&str] = &["CARGO_PKG_", "CARGO_CRATE_NAME", "CARGO_MANIFEST_DIR", "CARGO_MANIFEST_PATH", "CARGO_MANIFEST_LINKS", "CARGO_PRIMARY_PACKAGE", "CARGO_BIN_NAME", "CARGO_CFG_"];
    let mut env: Vec<String> = std::env::vars().filter(|(k, _)| UNIT_ENV.iter().any(|p| k.starts_with(p))).map(|(k, v)| format!("{}={}", k, v)).collect();
    env.sort();
    key.extend(env);
    let out_dir_env = std::env::var("OUT_DIR").ok();
    if let Some(o) = &out_dir_env {
        key.push(format!("OUT_DIR=sha:{}", tree_digest(Path::new(o)).ok_or("OUT_DIR is unreadable")?));
    }
    // A unit that writes no linked output (`cargo check`'s binaries) links nothing.
    let emits_link = emits.as_deref().map_or(true, |e| e.split(',').any(|k| k == "link" || k.starts_with("link=")));
    let links = emits_link && (test || types.iter().any(|t| matches!(t.as_str(), "bin" | "proc-macro")));
    // The artifact each dependency resolves to: identical inputs, identical output. A unit that
    // links compiles the dependencies' code into its output, and the code of everything they
    // were compiled against: it is keyed by what it links.
    // A binary's own object code depends on what it compiles against, like any unit's: QuickRust's
    // driver compiles it apart from linking, so that the objects can be linked again alone.
    let executable = emits_link && (test || types.iter().any(|t| t == "bin"));
    let mut compile_key: Option<Vec<String>> = (executable && driver.is_some() && !mir.inlines(incremental)).then(|| {
        let mut k = key.clone();
        k.push("stage=objects".into());
        k
    });
    let mut seen = std::collections::HashMap::new();
    for v in externs {
        match v.split_once('=') {
            Some((name, path)) => {
                // Nor may a unit inline their MIR: it would carry spans whose expansions the
                // interface hash identifies by kind, not by number (see `driver/`).
                let interface = if driver.is_some() && !mir.inlines(incremental) { interface_identity(Path::new(path)) } else { None };
                let compiled_against = match interface {
                    Some(svh) => format!("--extern={}=svh:{}", name, svh),
                    None => format!("--extern={}=sha:{}", name, content_hash(&root, Path::new(path)).map_err(|e| format!("dependency {} is unreadable: {}", path, e))?),
                };
                if links {
                    match link_identity(&root, Path::new(path), &mut seen) {
                        Some(id) => key.push(format!("--extern={}=link:{}", name, id)),
                        None => return Err(format!("what dependency {} links was not recorded", path)),
                    }
                    if let Some(k) = compile_key.as_mut() {
                        k.push(compiled_against);
                    }
                } else {
                    key.push(compiled_against);
                }
            }
            None => {
                key.push(format!("--extern={}", v));
                if let Some(k) = compile_key.as_mut() {
                    k.push(format!("--extern={}", v));
                }
            }
        }
    }
    Ok(Job { root, key1: util::digest_parts(key), out_dir: cwd.join(out_dir), stem: format!("{}{}", crate_name, extra), out_dir_env, local, links, cwd, compile_key1: compile_key.map(util::digest_parts) })
}

/// Level 2: the values of the variables rustc read, and for workspace units the content of
/// every input file it read. `None` when an input has gone (a miss, then a fresh compilation).
/// `span_deps`: the artifacts of the crates whose spans the unit's metadata carries as byte
/// offsets (see `driver/`'s `record`), by content: their interface hash leaves offsets out.
fn level2(root: &Path, key1: &str, names: &[String], inputs: &[String], span_deps: &[String], cwd: &Path) -> Option<String> {
    let mut parts = vec![env_digest(key1, names)];
    for dep in span_deps {
        parts.push(format!("spans-of={}", content_hash(root, Path::new(dep)).ok()?));
    }
    for f in inputs {
        // Files below OUT_DIR are covered by its content digest in level 1.
        if f.starts_with("<OUT_DIR>") {
            continue;
        }
        parts.push(format!("{}={}", f, util::blake3_file(&cwd.join(f)).ok()?));
    }
    Some(util::digest_parts(parts))
}

fn env_digest(key1: &str, names: &[String]) -> String {
    util::digest_parts(std::iter::once(key1.to_string()).chain(names.iter().map(|n| {
        // `include!(concat!(env!("OUT_DIR"), …))` reads OUT_DIR: what matters is the directory's
        // content, already in level 1; its path differs in every target directory.
        if n == "OUT_DIR" {
            return "OUT_DIR=<content>".to_string();
        }
        format!("{}={}", n, std::env::var(n).map(|v| format!("set:{}", v)).unwrap_or_else(|_| "unset".into()))
    })))
}

/// Replaces the cached build's paths with this build's (longest first).
fn rewrite(text: &[u8], pairs: &[(String, String)]) -> Vec<u8> {
    let mut s = String::from_utf8_lossy(text).into_owned();
    for (from, to) in pairs {
        if !from.is_empty() && from != to {
            s = s.replace(from.as_str(), to);
        }
    }
    s.into_bytes()
}

impl Job {
    /// A workspace unit (sources can change), as opposed to a dependency.
    pub fn is_local(&self) -> bool {
        self.local
    }

    /// Produces a linked output: binary, test executable or proc-macro.
    pub fn links(&self) -> bool {
        self.links
    }

    fn manifest(&self) -> PathBuf {
        self.root.join("m").join(format!("{}.json", self.key1))
    }

    /// Whether this unit compiled quickly from scratch before and was not stored for it: a small
    /// linked workspace output. It is compiled again after every clean; the parallel frontend
    /// would only add its start-up cost to it.
    pub fn known_quick(&self) -> bool {
        self.quick_marker().exists()
    }

    /// Records that this unit compiled quickly from scratch and was not stored for it.
    pub fn remember_quick(&self) -> std::io::Result<()> {
        fs::create_dir_all(self.root.join("q"))?;
        util::write_atomic_fast(&self.quick_marker(), b"")
    }

    /// Withdraws the record: the unit was just compiled from scratch, not quickly.
    pub fn forget_quick(&self) {
        let _ = fs::remove_file(self.quick_marker());
    }

    /// Keyed by the unit as Cargo names it (its output directory and file stem, which carries
    /// Cargo's unit hash), not by the cache key: a unit stays small across edits of its own
    /// sources and its dependencies.
    fn quick_marker(&self) -> PathBuf {
        self.root.join("q").join(util::digest_parts([util::path_str(&self.out_dir), self.stem.clone()]))
    }

    fn entry_dir(&self, key2: &str) -> PathBuf {
        self.root.join("e").join(key2)
    }

    pub fn lookup(&self) -> Lookup {
        let Some(m) = util::read_json(&self.manifest()) else { return Lookup::Miss };
        let list = |k: &str| -> Vec<String> { m[k].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect() };
        let Some(key2) = level2(&self.root, &self.key1, &list("env_deps"), &list("inputs"), &list("span_deps"), &self.cwd) else { return Lookup::Miss };
        let dir = self.entry_dir(&key2);
        let Some(entry) = util::read_json(&dir.join("entry.json")) else { return Lookup::Miss };
        let pairs = vec![
            (util::vstr(&entry, "out_dir"), util::path_str(&self.out_dir)),
            (util::vstr(&entry, "out_dir_env"), self.out_dir_env.clone().unwrap_or_default()),
        ];
        let restore = || -> std::io::Result<Vec<u8>> {
            for f in entry["files"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                let bytes = fs::read(dir.join(f))?;
                if Some(blake3::hash(&bytes).to_hex().as_str()) != entry["hashes"][f].as_str() {
                    return Err(std::io::Error::other(format!("{} does not have the content it was stored with", f)));
                }
                let bytes = if f.ends_with(".d") { rewrite(&bytes, &pairs) } else { bytes };
                // A fresh file, so Cargo's mtime-based staleness check sees a new output.
                util::write_atomic_fast(&self.out_dir.join(f), &bytes)?;
                // Its content is known: dependents hashing it for their own keys need not read it.
                if is_linkable(f) {
                    remember_hash(&self.root, &self.out_dir.join(f), entry["hashes"][f].as_str().unwrap_or_default())?;
                }
                #[cfg(unix)]
                if entry["executable"].as_array().into_iter().flatten().any(|x| x.as_str() == Some(f)) {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(self.out_dir.join(f), fs::Permissions::from_mode(0o755))?;
                }
            }
            Ok(rewrite(&fs::read(dir.join("stderr"))?, &pairs))
        };
        match restore() {
            Ok(stderr) => {
                // When it was last used, which the cache's collection weighs (`space`).
                let _ = fs::File::options().write(true).open(dir.join("entry.json")).and_then(|f| f.set_modified(std::time::SystemTime::now()));
                let built_in = util::vstr(&entry, "out_dir_env");
                let reads_out_dir = entry["env_deps"].as_array().into_iter().flatten().any(|n| n == "OUT_DIR");
                let foreign_out_dir = (reads_out_dir && !built_in.is_empty() && Some(&built_in) != self.out_dir_env.as_ref()).then_some(built_in);
                Lookup::Hit { stderr, entry: key2, foreign_out_dir }
            }
            // A damaged entry is a miss; the compilation that follows overwrites the outputs and,
            // with the entry gone, stores it again. One that cannot be removed now is a miss all
            // the same, and the compilation's store replaces it.
            Err(_) => {
                let _ = discard(&self.root, &dir);
                Lookup::Miss
            }
        }
    }

    /// Stores the outputs of a successful compilation that started at `start_wall_ns`.
    /// What the compilation that started at `start_wall_ns` read, from its dep-info: the
    /// variables (`# env-dep:`), and for a workspace unit its input files (relative to the
    /// workspace root, or below OUT_DIR).
    fn read_inputs(&self, start_wall_ns: u64) -> Result<(Vec<String>, Vec<String>), String> {
        let dep_info = self.out_dir.join(format!("{}.d", self.stem));
        let text = fs::read_to_string(&dep_info).map_err(|e| format!("no dep-info: {}", e))?;
        let mut names: Vec<String> = text.lines().filter_map(|l| l.strip_prefix("# env-dep:")).map(|r| r.split_once('=').map(|(n, _)| n).unwrap_or(r).to_string()).collect();
        names.sort();
        names.dedup();
        let mut inputs = Vec::new();
        if self.local {
            let rule = text.lines().find(|l| !l.starts_with('#') && l.contains(": ")).ok_or("dep-info lists no inputs")?;
            for f in crate::wrapper::split_depinfo_paths(rule.split_once(": ").map(|(_, b)| b).unwrap_or("")) {
                let p = self.cwd.join(&f);
                // An input that changed while rustc ran: the outputs may not match its current content.
                let md = fs::metadata(&p).map_err(|e| format!("input {} is unreadable: {}", f, e))?;
                if util::mtime_ns(&md) >= start_wall_ns {
                    return Err(format!("{} changed during the compilation", f));
                }
                match self.out_dir_env.as_deref().and_then(|o| util::path_str(&p).strip_prefix(o).map(str::to_string)) {
                    Some(rel) => inputs.push(format!("<OUT_DIR>{}", rel)),
                    None => inputs.push(f),
                }
            }
            inputs.sort();
            inputs.dedup();
        }
        Ok((names, inputs))
    }

    /// What the compilation that started at `start_wall_ns` recorded of the crates whose spans
    /// its metadata carries (QuickRust's driver writes `lib<stem>.qrust-span-deps`); none when it wrote
    /// no such record (rustc compiled it, or it has no metadata).
    fn span_deps(&self, start_wall_ns: u64) -> Vec<String> {
        let path = self.out_dir.join(format!("lib{}.qrust-span-deps", self.stem));
        match fs::metadata(&path) {
            Ok(md) if util::mtime_ns(&md) + 1_000_000_000 >= start_wall_ns => fs::read_to_string(&path).unwrap_or_default().lines().filter(|l| !l.is_empty()).map(str::to_string).collect(),
            _ => Vec::new(),
        }
    }

    /// Clears what an earlier compilation kept for relinking, before the driver compiles the
    /// unit again: what is there afterwards is this compilation's, or nothing.
    pub fn forget_kept_objects(&self) {
        let _ = fs::remove_file(self.relink_marker());
        let _ = fs::remove_file(self.rlink_path());
        let _ = fs::remove_dir_all(self.kept_objects());
    }

    /// Whether this unit's code can be linked again on its own (see `relink`).
    pub fn relinkable(&self) -> bool {
        self.compile_key1.is_some()
    }

    /// Where the compilation of a unit compiled apart from linking leaves its `.rlink`.
    pub fn rlink_path(&self) -> PathBuf {
        self.out_dir.join(format!("{}.rlink", self.stem))
    }

    fn relink_marker(&self) -> PathBuf {
        self.out_dir.join(format!("{}.qrust-relink", self.stem))
    }

    /// Where QuickRust's driver keeps the objects of this unit's compilation (see `record_kept_objects`).
    pub fn kept_objects(&self) -> PathBuf {
        self.out_dir.join(format!("{}.qrust-objects", self.stem))
    }

    /// Records what QuickRust's driver kept of this unit's compilation, which started at
    /// `start_wall_ns`: the `.rlink` it wrote and the objects it names, hard-linked aside before
    /// linking deleted them (`<stem>.qrust-objects/`); with what they were compiled from (the
    /// level-2 key of `compile_key1`) and each file's identity, so that `prepare_relink` uses
    /// them only as they were written.
    pub fn record_kept_objects(&self, start_wall_ns: u64) -> Result<(), String> {
        let key1 = self.compile_key1.as_ref().ok_or("not relinkable")?;
        let _ = fs::remove_file(self.relink_marker());
        let (names, inputs) = self.read_inputs(start_wall_ns)?;
        let key2 = level2(&self.root, key1, &names, &inputs, &[], &self.cwd).ok_or("an input is unreadable")?;
        let rlink = self.rlink_path();
        let kept = self.kept_objects();
        let mut objects: Vec<String> = fs::read_dir(&kept).map_err(|e| format!("the driver kept no objects ({}: {})", kept.display(), e))?.filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned())).collect();
        objects.sort();
        // Every object the `.rlink` names must be among them.
        if let Some(missing) = linked_objects(&rlink, &self.out_dir, &self.stem)?.into_iter().find(|o| objects.binary_search(o).is_err()) {
            return Err(format!("{} names {}, which was not kept", rlink.display(), missing));
        }
        let identity = |p: &Path| fs::metadata(p).map(|md| content_identity(&md, p)).map_err(|e| format!("{} is unreadable: {}", p.display(), e));
        let mut files = vec![json!([format!("{}.rlink", self.stem), identity(&rlink)?])];
        for o in &objects {
            files.push(json!([o, identity(&kept.join(o))?]));
        }
        fs::create_dir_all(self.root.join("m")).map_err(|e| e.to_string())?;
        util::write_json_fast(&self.root.join("m").join(format!("{}.json", key1)), &json!({ "env_deps": names, "inputs": inputs })).map_err(|e| e.to_string())?;
        util::write_json_fast(&self.relink_marker(), &json!({ "key2": key2, "out_dir": util::path_str(&self.out_dir), "files": files })).map_err(|e| e.to_string())
    }

    /// The `.rlink` to link this unit from, when the objects of its last compilation are what
    /// compiling it now would produce (compiled from the same sources against the same
    /// dependency interfaces, every file as it was written) and are where the `.rlink` names
    /// them (in this output directory, which a moved build directory is not), with the objects
    /// back there.
    pub fn prepare_relink(&self) -> Option<PathBuf> {
        let key1 = self.compile_key1.as_ref()?;
        let marker = util::read_json(&self.relink_marker())?;
        if marker["out_dir"].as_str() != Some(util::path_str(&self.out_dir).as_str()) {
            return None;
        }
        let m = util::read_json(&self.root.join("m").join(format!("{}.json", key1)))?;
        let list = |k: &str| -> Vec<String> { m[k].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect() };
        let key2 = level2(&self.root, key1, &list("env_deps"), &list("inputs"), &[], &self.cwd)?;
        if marker["key2"].as_str() != Some(key2.as_str()) {
            return None;
        }
        let files: Vec<(String, String)> = marker["files"].as_array()?.iter().map(|f| Some((f[0].as_str()?.to_string(), f[1].as_str()?.to_string()))).collect::<Option<_>>()?;
        let (rlink, objects) = files.split_first()?;
        let kept = self.kept_objects();
        for (name, recorded) in std::iter::once((self.out_dir.join(&rlink.0), &rlink.1)).chain(objects.iter().map(|(n, r)| (kept.join(n), r))) {
            if content_identity(&fs::metadata(&name).ok()?, &name) != *recorded {
                return None;
            }
        }
        for (name, _) in objects {
            let at = self.out_dir.join(name);
            let _ = fs::remove_file(&at);
            fs::hard_link(kept.join(name), &at).ok()?;
        }
        Some(self.rlink_path())
    }

    pub fn store(&self, stderr: &[u8], start_wall_ns: u64) -> Result<(), String> {
        let (names, inputs) = self.read_inputs(start_wall_ns)?;
        let span_deps = self.span_deps(start_wall_ns);
        let key2 = level2(&self.root, &self.key1, &names, &inputs, &span_deps, &self.cwd).ok_or("an input is unreadable")?;
        let dir = self.entry_dir(&key2);
        // The manifest always describes the latest compilation (its input list is what later
        // lookups hash), even when an identical entry was stored before.
        let manifest = json!({ "env_deps": names, "inputs": inputs, "span_deps": span_deps });
        if dir.join("entry.json").exists() {
            return util::write_json_fast(&self.manifest(), &manifest).map_err(|e| e.to_string());
        }
        // With the interface hash QuickRust's compiler driver recorded, which dependents key on.
        let candidates = [format!("lib{}.rlib", self.stem), format!("lib{}.rmeta", self.stem), format!("lib{}.qrust-svh", self.stem), format!("lib{}.so", self.stem), format!("lib{}.dylib", self.stem), format!("{}.dll", self.stem), self.stem.clone(), format!("{}.exe", self.stem), format!("{}.d", self.stem)];
        let tmp = self.root.join("tmp").join(format!("{}-{}", key2, std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        util::create_private_dir(&tmp).map_err(|e| e.to_string())?;
        let (mut files, mut executable, mut hashes) = (Vec::new(), Vec::new(), serde_json::Map::new());
        for name in candidates {
            let p = self.out_dir.join(&name);
            let Ok(md) = fs::metadata(&p) else { continue };
            // Only what this compilation wrote; older files of the same name are not its output.
            if !md.is_file() || util::mtime_ns(&md) + 1_000_000_000 < start_wall_ns {
                continue;
            }
            let dst = tmp.join(&name);
            // Not linked: what the next compilation of the unit writes over in place, which would
            // change the entry with it.
            let written_in_place = name.ends_with(".d") || name.ends_with(".qrust-svh");
            if written_in_place || fs::hard_link(&p, &dst).is_err() {
                fs::copy(&p, &dst).map_err(|e| e.to_string())?;
            }
            // What the entry holds, hashed from the entry itself. An output dependents link
            // against is hashed through the memo, and so is the target directory's file, for
            // their lookups; when the two are one linked file, the second is a memo hit.
            let hash = if is_linkable(&name) {
                let h = content_hash(&self.root, &dst).map_err(|e| e.to_string())?;
                content_hash(&self.root, &p).map_err(|e| e.to_string())?;
                h
            } else {
                util::blake3_file(&dst).map_err(|e| e.to_string())?
            };
            hashes.insert(name.clone(), json!(hash));
            if has_execute_permission(&md) {
                executable.push(name.clone());
            }
            files.push(name);
        }
        if !files.iter().any(|f| !f.ends_with(".d")) {
            let _ = fs::remove_dir_all(&tmp);
            return Err("the compilation left no output to cache".into());
        }
        fs::write(tmp.join("stderr"), stderr).map_err(|e| e.to_string())?;
        let entry = json!({ "files": files, "executable": executable, "hashes": hashes, "out_dir": util::path_str(&self.out_dir), "out_dir_env": self.out_dir_env, "env_deps": names, "inputs": inputs, "stored_at": util::iso8601(util::now_wall_ns()) });
        util::write_json_fast(&tmp.join("entry.json"), &entry).map_err(|e| e.to_string())?;
        fs::create_dir_all(self.root.join("e")).map_err(|e| e.to_string())?;
        // Another build may have stored the same entry meanwhile; either copy is the same.
        if fs::rename(&tmp, &dir).is_err() {
            let _ = fs::remove_dir_all(&tmp);
        }
        util::write_json_fast(&self.manifest(), &manifest).map_err(|e| e.to_string())
    }
}

/// Whether a file carries execute permission, which a restored copy must get back. Windows has
/// no such bit: executables are recognised by their extension there.
fn has_execute_permission(md: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        md.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = md;
        false
    }
}

/// Removes an entry. It is renamed away first, so a build looking it up concurrently finds it
/// whole or not at all, and a build that finds it gone compiles. An entry already gone is
/// removed.
pub fn discard(root: &Path, dir: &Path) -> std::io::Result<()> {
    let doomed = root.join("tmp").join(format!("discard-{}-{}", std::process::id(), dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    fs::create_dir_all(root.join("tmp"))?;
    match fs::rename(dir, &doomed) {
        Ok(()) => {
            let _ = fs::remove_dir_all(&doomed);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Whether the link-input record at `record` still describes its library as it is: one that does
/// not cannot be learned again without compiling the library anew, and goes (`space`).
pub fn link_record_live(root: &Path, record: &Path) -> bool {
    util::read_json(record).and_then(|r| r["rlib"].as_str().map(PathBuf::from)).and_then(|rlib| fs::metadata(&rlib).ok().map(|md| link_memo_path(root, &md, &rlib))).is_some_and(|expected| expected == record)
}

#[cfg(test)]
mod tests {
    use super::*;

    // TEST0016: The objects to relink are exactly those the rlink names
    #[test]
    fn test0016_the_objects_to_relink_are_exactly_those_the_rlink_names() {
        let dir = std::env::temp_dir().join(format!("qrust-rlink-{}", util::new_id()));
        fs::create_dir_all(&dir).unwrap();
        // rustc encodes a path as its length, its bytes and a sentinel byte that is not ASCII.
        let path = |name: &str| {
            let p = format!("{}/{}", util::path_str(&dir), name);
            let mut b = vec![p.len() as u8];
            b.extend_from_slice(p.as_bytes());
            b.push(0xc1);
            b
        };
        let mut rlink = b"RLINK\0".to_vec();
        for name in ["app-1a.cgu0.s1.rcgu.o", "app-1a.cgu1.s1.rcgu.o", "app-1a.cgu0.s1.rcgu.o"] {
            rlink.extend(path(name));
        }
        fs::write(dir.join("app-1a.rlink"), &rlink).unwrap();
        assert_eq!(linked_objects(&dir.join("app-1a.rlink"), &dir, "app-1a").unwrap(), vec!["app-1a.cgu0.s1.rcgu.o".to_string(), "app-1a.cgu1.s1.rcgu.o".to_string()]);
        // An object anywhere else could change unseen: such an rlink is not relinked.
        rlink.extend(b"\x20/elsewhere/other.cgu.rcgu.o\xc1");
        fs::write(dir.join("app-1a.rlink"), &rlink).unwrap();
        assert!(linked_objects(&dir.join("app-1a.rlink"), &dir, "app-1a").is_err());
        fs::write(dir.join("app-1a.rlink"), b"no objects").unwrap();
        assert!(linked_objects(&dir.join("app-1a.rlink"), &dir, "app-1a").is_err());
        fs::remove_dir_all(&dir).ok();
    }

    // TEST0017: Every way of asking for the mir inliner is seen
    #[test]
    fn test0017_every_way_of_asking_for_the_mir_inliner_is_seen() {
        let inlines = |codegen: &[&str], unstable: &[&str]| {
            let mut m = MirInlining::default();
            codegen.iter().for_each(|v| m.read_codegen(v));
            unstable.iter().for_each(|v| m.read_unstable(v));
            m.inlines(true)
        };
        assert!(!inlines(&["opt-level=0"], &[]));
        assert!(inlines(&[], &["inline-mir"]));
        assert!(inlines(&[], &["inline-mir=yes"]));
        assert!(inlines(&[], &["mir-enable-passes=-Foo,+Inline"]));
        assert!(!inlines(&[], &["mir-enable-passes=-Inline"]));
        assert!(!inlines(&["opt-level=3"], &[]), "incremental: rustc does not inline");
        let mut m = MirInlining::default();
        m.read_codegen("opt-level=3");
        assert!(m.inlines(false));
    }

    // TEST0018: Mir inlining is decided as rustc decides it
    #[test]
    fn test0018_mir_inlining_is_decided_as_rustc_decides_it() {
        let m = |opt: &str, mir: Option<&str>, inline: Option<&str>| MirInlining { opt_level: opt.into(), mir_opt_level: mir.map(Into::into), inline_mir: inline.map(Into::into) };
        // Debug builds (`opt-level` 0, the default) and size-optimised ones do not inline MIR.
        assert!(!m("", None, None).inlines(false));
        assert!(!m("0", None, None).inlines(false));
        assert!(!m("s", None, None).inlines(false));
        assert!(!m("1", None, None).inlines(false));
        // Optimised builds do, except incremental ones.
        assert!(m("3", None, None).inlines(false));
        assert!(m("2", None, None).inlines(false));
        assert!(!m("3", None, None).inlines(true));
        // Explicit settings win; one that cannot be read counts as inlining.
        assert!(m("0", None, Some("yes")).inlines(true));
        assert!(!m("3", None, Some("no")).inlines(false));
        assert!(m("0", Some("3"), None).inlines(true));
        assert!(!m("3", Some("1"), None).inlines(false));
        assert!(m("0", Some("high"), None).inlines(false));
    }

    // TEST0019: An interface hash counts only when the metadata carries it
    #[test]
    fn test0019_an_interface_hash_counts_only_when_the_metadata_carries_it() {
        let dir = std::env::temp_dir().join(format!("qrust-iface-{}", util::new_id()));
        fs::create_dir_all(&dir).unwrap();
        let svh: u128 = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210;
        // Metadata as rustc lays it out: header, the root's position, …, the root (target triple, crate hash).
        let mut rmeta = b"rust\0\0\0\x0a".to_vec();
        let root = 64u64;
        rmeta.extend_from_slice(&root.to_le_bytes());
        rmeta.resize(root as usize, 0xaa);
        rmeta.extend_from_slice(b"\x1ax86_64-unknown-linux-gnu");
        rmeta.extend_from_slice(&svh.to_le_bytes());
        let path = dir.join("libdep-0123.rmeta");
        fs::write(&path, &rmeta).unwrap();
        let record = dir.join("libdep-0123.qrust-svh");
        fs::write(&record, format!("{:032x}\n", svh)).unwrap();
        assert_eq!(interface_identity(&path), Some(format!("{:032x}", svh)));
        // A record left by an earlier compilation, or metadata another compiler wrote since.
        fs::write(&record, format!("{:032x}\n", svh ^ 1)).unwrap();
        assert_eq!(interface_identity(&path), None);
        fs::write(&record, format!("{:032x}\n", svh)).unwrap();
        let mut other = rmeta.clone();
        let at = other.len() - 1;
        other[at] ^= 0xff;
        fs::write(&path, &other).unwrap();
        assert_eq!(interface_identity(&path), None);
        // The hash only counts in the root, not anywhere in the file.
        let mut elsewhere = rmeta[..root as usize].to_vec();
        elsewhere[20..36].copy_from_slice(&svh.to_le_bytes());
        elsewhere.extend_from_slice(b"\x1ax86_64-unknown-linux-gnu");
        fs::write(&path, &elsewhere).unwrap();
        assert_eq!(interface_identity(&path), None);
        // Not metadata at all, or no record.
        fs::write(&path, b"not metadata").unwrap();
        assert_eq!(interface_identity(&path), None);
        fs::write(&path, &rmeta).unwrap();
        fs::remove_file(&record).unwrap();
        assert_eq!(interface_identity(&path), None);
        fs::remove_dir_all(&dir).ok();
    }

    // TEST0350: Metadata of rustc 1.100 and 1.101 carries the interface hash in its header
    #[test]
    fn test0350_metadata_of_rustc_1_100_and_1_101_carries_the_interface_hash_in_its_header() {
        let dir = std::env::temp_dir().join(format!("qrust-iface-{}", util::new_id()));
        fs::create_dir_all(&dir).unwrap();
        let svh: u128 = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210;
        // Metadata formats 11 and 12 as rustc 1.100 and 1.101 lay them out: header, the hashed and unhashed roots'
        // positions, the crate hash, the compiler's version, …, the root (target triple, no hash).
        let header = |format: u8, hash: u128| {
            let mut rmeta = b"rust\0\0\0".to_vec();
            rmeta.push(format);
            rmeta.extend_from_slice(&200u64.to_le_bytes());
            rmeta.extend_from_slice(&300u64.to_le_bytes());
            rmeta.extend_from_slice(&hash.to_le_bytes());
            rmeta.extend_from_slice(b"\x0crustc 1.100.0");
            rmeta.resize(200, 0xaa);
            rmeta.extend_from_slice(b"\x1ax86_64-unknown-linux-gnu");
            rmeta.resize(400, 0xbb);
            rmeta
        };
        let path = dir.join("libdep-0123.rmeta");
        let record = dir.join("libdep-0123.qrust-svh");
        fs::write(&record, format!("{:032x}\n", svh)).unwrap();
        for format in [11, 12] {
            fs::write(&path, header(format, svh)).unwrap();
            assert_eq!(interface_identity(&path), Some(format!("{:032x}", svh)), "format {}", format);
            assert_eq!(interface_identity(&dir.join("libdep-0123.rlib")), Some(format!("{:032x}", svh)), "format {}", format);
            // The metadata's own hash is another one (rustc hashed the metadata itself, or another compilation wrote it).
            fs::write(&path, header(format, svh ^ 1)).unwrap();
            assert_eq!(interface_identity(&path), None, "format {}", format);
        }
        // Metadata of a format QuickRust does not know: its crate hash is nowhere QuickRust knows to look.
        fs::write(&path, header(13, svh)).unwrap();
        assert_eq!(interface_identity(&path), None);
        assert_eq!(confirm_interface_hash(&path).unwrap_err(), "this Rust writes crate metadata in format 13, and this QuickRust knows formats up to 12");
        // One it knows, with the hash and with another.
        fs::write(&path, header(12, svh)).unwrap();
        assert_eq!(confirm_interface_hash(&path), Ok(()));
        fs::write(&path, header(12, svh ^ 1)).unwrap();
        assert!(confirm_interface_hash(&path).unwrap_err().contains("does not carry the interface hash"));
        // Cut short before the hash.
        fs::write(&path, &header(11, svh)[..30]).unwrap();
        assert_eq!(interface_identity(&path), None);
        fs::remove_dir_all(&dir).ok();
    }

    // TEST0020: What a unit links follows every rlib below it
    #[test]
    fn test0020_what_a_unit_links_follows_every_rlib_below_it() {
        let dir = std::env::temp_dir().join(format!("qrust-link-{}", util::new_id()));
        let (root, deps) = (dir.join("cache"), dir.join("deps"));
        fs::create_dir_all(&deps).unwrap();
        let unit = |name: &str, content: &str, externs: &[&str]| {
            fs::write(deps.join(format!("lib{}.rlib", name)), content).unwrap();
            fs::write(deps.join(format!("lib{}.rmeta", name)), content).unwrap();
            let mut args = vec!["--crate-name".to_string(), name.to_string(), "--out-dir".to_string(), util::path_str(&deps)];
            for e in externs {
                args.push("--extern".into());
                args.push(format!("{}={}", e, util::path_str(&deps.join(format!("lib{}.rmeta", e)))));
            }
            record_link_inputs(&root, &args).unwrap();
        };
        let linked = |name: &str| link_identity(&root, &deps.join(format!("lib{}.rmeta", name)), &mut std::collections::HashMap::new());
        unit("base", "base v1", &[]);
        unit("mid", "mid", &["base"]);
        let before = linked("mid").unwrap();
        assert_eq!(linked("mid").unwrap(), before);
        // `base` changes; `mid`'s own output does not (its interface did not change): what links
        // `mid` links the new `base`.
        std::thread::sleep(std::time::Duration::from_millis(5));
        unit("base", "base v2", &[]);
        assert_ne!(linked("mid").unwrap(), before);
        // An rlib whose inputs were never recorded: unknown, never guessed.
        std::thread::sleep(std::time::Duration::from_millis(5));
        fs::write(deps.join("libbase.rlib"), "base v3").unwrap();
        assert_eq!(linked("mid"), None);
        fs::remove_dir_all(&dir).ok();
    }

    // TEST0021: Remembered hashes follow the file content
    #[test]
    fn test0021_remembered_hashes_follow_the_file_content() {
        let root = std::env::temp_dir().join(format!("qrust-memo-{}", util::new_id()));
        fs::create_dir_all(&root).unwrap();
        let f = root.join("libdep.rlib");
        fs::write(&f, b"first").unwrap();
        assert_eq!(content_hash(&root, &f).unwrap(), blake3::hash(b"first").to_hex().as_str());
        // Remembered: a planted wrong value for this exact file identity is what comes back,
        // which shows the file is not read again.
        remember_hash(&root, &f, &"0".repeat(64)).unwrap();
        assert_eq!(content_hash(&root, &f).unwrap(), "0".repeat(64));
        // A rewrite changes the identity: the new content is hashed.
        std::thread::sleep(std::time::Duration::from_millis(5));
        fs::write(&f, b"second, longer").unwrap();
        assert_eq!(content_hash(&root, &f).unwrap(), blake3::hash(b"second, longer").to_hex().as_str());
        fs::remove_dir_all(&root).ok();
    }

    // TEST0022: Rewrite replaces the cached builds paths
    #[test]
    fn test0022_rewrite_replaces_the_cached_builds_paths() {
        let pairs = vec![("/a/target/debug/deps".to_string(), "/b/t/debug/deps".to_string()), (String::new(), "/ignored".to_string())];
        let out = rewrite(b"{\"artifact\":\"/a/target/debug/deps/libx.rmeta\"}\n", &pairs);
        assert_eq!(String::from_utf8(out).unwrap(), "{\"artifact\":\"/b/t/debug/deps/libx.rmeta\"}\n");
    }
}
