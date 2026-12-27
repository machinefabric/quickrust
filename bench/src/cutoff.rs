//! The early cut-off gate: restoring a crate's dependents instead of compiling them, after an
//! edit that leaves its interface hash unchanged, must give exactly what compiling them gives.
//!
//! For random edits inside the function bodies of a workload's own crates (a literal changed,
//! or a macro call added in front of a statement, on the same line): (A) the
//! workload is built, the edit applied and the workload built again with the same QuickRust state,
//! as in a developer's loop; (B) the edited source is built from nothing with empty QuickRust state,
//! at the same path, in a home at the same path. Every library, metadata file and executable must be byte-identical.
//!
//! An incremental loop runs alongside (its own target directory and QuickRust state, default settings):
//! after each edit it builds, then appends a line to every source file the workload compiles and
//! builds again (every workspace crate recompiles incrementally against the metadata of crates
//! early cut-off kept), then restores them and builds again. Every one of those builds must
//! succeed: rustc verifies, in an incremental session, what it reads from a crate whose hash
//! did not change.
//!
//! The gate stops with an error, and passes nothing, when it had nothing to compare: no source edited,
//! no library among the outputs, or no crate restored after any edit.
//!
//! Both byte-compared sides build without incremental compilation, without rustc's parallel
//! frontend and without the wild linker: neither of those two produces the same bytes twice (under several
//! threads rustc numbers nested statics in a varying order; wild sets one section's entry size
//! in a varying way), which would make byte comparison meaningless, and neither changes what
//! the cut-off restores.

use crate::workload::{self, Workload};
use crate::index::{fail, Ctx};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// One synthetic edit: on `line` of `file`, `from` becomes `to`.
#[derive(Debug, Clone)]
struct LiteralEdit {
    file: String,
    line: usize,
    from: String,
    to: String,
}

/// Deterministic choice of edits for a given seed (SplitMix64).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = (self.next() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
    }
}

/// Where Cargo 1.100 and later write the units under a profile's `build/`: the `out/` of each
/// `build/<package>/<unit hash>/`, without the runs of build scripts (`run/`), whose `out/` is what
/// the script generated. None with an older Cargo, whose units share `deps/` and whose `build/`
/// is of build scripts alone.
fn unit_dirs(build: &Path) -> Vec<PathBuf> {
    let below = |d: PathBuf| fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path());
    below(build.to_path_buf()).flat_map(below).filter(|u| u.join("fingerprint").is_dir() && !u.join("run").is_dir()).map(|u| u.join("out")).collect()
}

/// The workload's own sources that its build compiles: the inputs rustc's dep-info lists for
/// its units, inside the checkout (registry sources are outside it), without tests, benches,
/// examples and build scripts.
fn compiled_sources(co: &Path, target: &Path) -> Vec<String> {
    let mut files = std::collections::BTreeSet::new();
    let dirs = std::iter::once(target.join("debug/deps")).chain(unit_dirs(&target.join("debug/build")));
    for e in dirs.flat_map(|d| fs::read_dir(d).into_iter().flatten().flatten()) {
        if e.path().extension().map_or(true, |x| x != "d") {
            continue;
        }
        let text = fs::read_to_string(e.path()).unwrap_or_default();
        let Some(rule) = text.lines().find(|l| !l.starts_with('#') && l.contains(": ")) else { continue };
        let deps = rule.split_once(": ").map(|(_, d)| d).unwrap_or("");
        for f in deps.replace("\\ ", "\u{0}").split_whitespace().map(|f| f.replace('\u{0}', " ")) {
            let path = co.join(&f);
            let Ok(rel) = fs::canonicalize(&path).map_err(|_| ()).and_then(|p| p.strip_prefix(fs::canonicalize(co).map_err(|_| ())?).map(Path::to_path_buf).map_err(|_| ())) else { continue };
            let rel = rel.to_string_lossy().into_owned();
            let excluded = ["tests/", "benches/", "examples/"].iter().any(|d| rel.starts_with(d) || rel.contains(&format!("/{}", d)));
            if rel.ends_with(".rs") && !excluded && !rel.ends_with("build.rs") {
                files.insert(rel);
            }
        }
    }
    files.into_iter().collect()
}

/// Edits inside function bodies of `file`: a string literal made longer, an integer made one
/// larger, or `debug_assert!(true);` put in front of a statement, on lines indented as
/// statements are, outside test modules, constants and statics, attributes and comments. Edits
/// that turn out not to compile are skipped later.
fn literal_edits(co: &Path, file: &str) -> Vec<LiteralEdit> {
    let text = fs::read_to_string(co.join(file)).unwrap_or_default();
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let s = line.trim_start();
        if s.starts_with("#[cfg(test)]") {
            break;
        }
        let skipped = ["//", "#", "const ", "static ", "pub const ", "pub static ", "pub(crate) const ", "pub(crate) static "];
        if !line.starts_with("        ") || skipped.iter().any(|p| s.starts_with(p)) {
            continue;
        }
        // A macro call in front of a statement.
        if s.ends_with(';') && !s.starts_with('}') && !s.starts_with("let") && !s.starts_with("return") && !s.starts_with("fn ") && !s.starts_with("use ") && !s.starts_with("type ") {
            out.push(LiteralEdit { file: file.to_string(), line: i + 1, from: s.to_string(), to: format!("debug_assert!(true); {}", s) });
        }
        // String literals of words and spaces.
        let bytes = line.as_bytes();
        let mut j = 0;
        while let Some(start) = line[j..].find('"').map(|k| k + j) {
            let Some(end) = line[start + 1..].find('"').map(|k| k + start + 1) else { break };
            let inner = &line[start + 1..end];
            let words = inner.len() >= 3 && inner.len() <= 30 && inner.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && inner.chars().all(|c| c.is_ascii_alphabetic() || c == ' ');
            let escaped = start > 0 && bytes[start - 1] == b'\\';
            if words && !escaped {
                out.push(LiteralEdit { file: file.to_string(), line: i + 1, from: format!("\"{}\"", inner), to: format!("\"{} qrust\"", inner) });
            }
            j = end + 1;
        }
        // Integer literals, where they are values (not array lengths, patterns or ranges).
        if !line.contains('[') && !line.contains("=>") && !line.contains("..") && !line.contains("match") {
            for (k, tok) in tokens(line) {
                let isolated = |at: Option<char>| at.map_or(true, |c| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'));
                let (before, after) = (line[..k].chars().last(), line[k + tok.len()..].chars().next());
                if isolated(before) && isolated(after) && tok.len() <= 4 && !tok.starts_with('0') {
                    if let Ok(n) = tok.parse::<u32>() {
                        out.push(LiteralEdit { file: file.to_string(), line: i + 1, from: tok.to_string(), to: (n + 1).to_string() });
                    }
                }
            }
        }
    }
    out
}

/// Runs of ASCII digits in `line`, with their byte offsets.
fn tokens(line: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            out.push((start, &line[start..i]));
        } else {
            i += 1;
        }
    }
    out
}

impl LiteralEdit {
    /// The file's text with this edit applied, or `None` when the line no longer holds `from`.
    fn apply(&self, original: &str) -> Option<String> {
        let mut lines: Vec<&str> = original.split('\n').collect();
        let line = lines.get(self.line - 1)?;
        if !line.contains(&self.from) {
            return None;
        }
        let edited = line.replacen(&self.from, &self.to, 1);
        lines[self.line - 1] = &edited;
        Some(lines.join("\n"))
    }
}

/// The outputs to compare: libraries, metadata and executables, by path below the target
/// directory (what build scripts generated, incremental state and fingerprints aside).
fn outputs(target: &Path) -> BTreeMap<String, PathBuf> {
    let mut out = BTreeMap::new();
    let mut stack = vec![target.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(md) = fs::symlink_metadata(&p) else { continue };
            if md.is_dir() {
                match name.as_str() {
                    "build" => stack.extend(unit_dirs(&p)),
                    "incremental" | ".fingerprint" => {}
                    _ => stack.push(p),
                }
                continue;
            }
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                md.permissions().mode() & 0o111 != 0
            };
            if md.is_file() && (name.ends_with(".rlib") || name.ends_with(".rmeta") || executable) {
                out.insert(p.strip_prefix(target).unwrap_or(&p).to_string_lossy().into_owned(), p);
            }
        }
    }
    out
}

/// The outputs that differ between the loop's build (`a`) and the one from nothing (`b`). An error when
/// there is no library to compare: every workload has some, and agreeing about none says nothing.
fn differences(a: &BTreeMap<String, PathBuf>, b: &BTreeMap<String, PathBuf>) -> Result<Vec<String>, String> {
    if !b.keys().any(|rel| rel.ends_with(".rlib")) {
        return Err("no library among the outputs of the build from nothing: this Cargo writes them where the gate does not look".into());
    }
    let mut differ = Vec::new();
    for (rel, pb) in b {
        match a.get(rel) {
            Some(pa) if matches!((fs::read(pa), fs::read(pb)), (Ok(x), Ok(y)) if x == y) => {}
            Some(_) => differ.push(rel.clone()),
            None => differ.push(format!("{} (only built from nothing)", rel)),
        }
    }
    differ.extend(a.keys().filter(|rel| !b.contains_key(*rel)).map(|rel| format!("{} (only in the loop)", rel)));
    Ok(differ)
}

/// Whether every edit of the report agreed. An error when the report shows nothing about early cut-off:
/// a workload without an edit, or no crate restored after any edit of any workload.
fn verdict(report: &[Value]) -> Result<bool, String> {
    let edits = |w: &Value| w["edits"].as_array().cloned().unwrap_or_default();
    if report.is_empty() {
        return Err("no workload was built, so nothing was compared".into());
    }
    if let Some(w) = report.iter().find(|w| edits(w).is_empty()) {
        return Err(format!("[{}] no source was edited, so nothing was compared", w["workload"].as_str().unwrap_or("?")));
    }
    let all: Vec<Value> = report.iter().flat_map(edits).collect();
    let empty = |v: &Value| v.as_array().map_or(true, |a| a.is_empty());
    let agree = all.iter().all(|e| empty(&e["differ"]));
    if agree && all.iter().all(|e| empty(&e["restored"])) {
        return Err("no crate was restored after any edit, so nothing early cut-off does was compared: either it does not work with this toolchain, or the workloads are single crates".into());
    }
    Ok(agree)
}

/// What the latest build in a QuickRust home did per unit: (crate name, cache result, or `relinked`
/// for a unit linked again from its kept objects).
fn unit_results(home: &Path) -> Vec<(String, String)> {
    let runs: Vec<PathBuf> = fs::read_dir(home.join("workspaces")).into_iter().flatten().flatten().flat_map(|ws| fs::read_dir(ws.path().join("events")).into_iter().flatten().flatten().map(|e| e.path())).collect();
    let Some(latest) = runs.into_iter().max_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok()) else { return Vec::new() };
    let mut out: Vec<(String, String)> = fs::read_dir(latest)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| serde_json::from_slice::<Value>(&fs::read(e.path()).ok()?).ok())
        .filter(|ev| ev["kind"] == "compile")
        .map(|ev| {
            let args: Vec<&str> = ev["args"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let name = args.iter().position(|a| *a == "--crate-name").and_then(|i| args.get(i + 1)).unwrap_or(&"?").to_string();
            let result = if ev["link"] == "relinked" { "relinked" } else { ev["cache"]["result"].as_str().unwrap_or("") };
            (name, result.to_string())
        })
        .collect();
    out.sort();
    out
}

/// Runs the gate: `edits` edits per workload, chosen with `seed`. Returns the report and
/// whether every edit passed.
pub fn gate(ctx: &Ctx, workloads: &[Workload], edits: usize, seed: u64) -> (Value, bool) {
    let drivers = ctx.drivers.as_ref().unwrap_or_else(|e| fail(&format!("the cut-off gate needs QuickRust's compiler driver, which could not be built: {}", e)));
    let mut report = Vec::new();
    for w in workloads {
        let base = ctx.work.join("cutoff").join(&w.name);
        let _ = fs::remove_dir_all(&base);
        let (co, target, target_a) = (base.join("co"), base.join("target"), base.join("target-a"));
        workload::checkout(&ctx.work, w, &co).unwrap_or_else(|e| fail(&e));
        let fresh_home = |name: &str| -> PathBuf {
            let home = base.join(name);
            let _ = fs::remove_dir_all(&home);
            ctx.sealed.qrust_home(&home).unwrap_or_else(|e| fail(&e));
            crate::index::copy_tree(drivers, &home.join("cache/drivers")).unwrap_or_else(|e| fail(&format!("cannot copy QuickRust's compiler driver: {}", e)));
            if name != "home-incremental" {
                fs::write(home.join("config.toml"), "[fast]\nfrontend-threads = \"off\"\nlinker = \"off\"\n").unwrap_or_else(|e| fail(&e.to_string()));
            }
            home
        };
        let inc_target = base.join("target-incremental");
        // A build of the incremental loop: its stderr's error lines (and any panic) when it fails.
        let build_incremental = |home: &Path| -> Result<(), String> {
            let out = ctx.sealed.command(&ctx.qrust, &co, &inc_target, false).env("QRUST_HOME", home).arg("build").args(&w.args).output().map_err(|e| e.to_string())?;
            let err = String::from_utf8_lossy(&out.stderr);
            if out.status.success() && !err.contains("panicked") && !err.contains("driver failed") {
                Ok(())
            } else {
                Err(err.lines().filter(|l| l.starts_with("error") || l.contains("panicked") || l.contains("driver failed")).take(3).collect::<Vec<_>>().join(" | "))
            }
        };
        let build = |home: &Path| -> Result<(), String> {
            let out = ctx.sealed.command(&ctx.qrust, &co, &target, false).env("QRUST_HOME", home).env("CARGO_INCREMENTAL", "0").arg("build").args(&w.args).output().map_err(|e| e.to_string())?;
            if out.status.success() {
                Ok(())
            } else {
                Err(String::from_utf8_lossy(&out.stderr).lines().filter(|l| l.starts_with("error")).take(3).collect::<Vec<_>>().join(" | "))
            }
        };
        println!("\n{} @ {}", w.name, &w.rev[..w.rev.len().min(10)]);
        // Both sides build in a QuickRust home at the same path, as they do in the same checkout and
        // target directory: rustc writes where a registry crate's sources are into its metadata,
        // and that is under the home. A's is moved aside while B builds.
        let (home_a, home_aside) = (fresh_home("home"), base.join("home-a"));
        build(&home_a).unwrap_or_else(|e| fail(&format!("[{}] the workload does not build: {}", w.name, e)));
        let home_inc = fresh_home("home-incremental");
        build_incremental(&home_inc).unwrap_or_else(|e| fail(&format!("[{}] the workload does not build incrementally: {}", w.name, e)));
        let sources = compiled_sources(&co, &target);
        let mut candidates: Vec<LiteralEdit> = sources.iter().flat_map(|f| literal_edits(&co, f)).collect();
        if candidates.is_empty() {
            fail(&format!("[{}] no literal to edit in the workload's own sources", w.name));
        }
        Rng(seed ^ w.name.bytes().fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(b as u64))).shuffle(&mut candidates);
        let mut rows = Vec::new();
        let (mut done, mut skipped) = (0usize, 0usize);
        for edit in candidates {
            if done == edits {
                break;
            }
            let path = co.join(&edit.file);
            let original = fs::read_to_string(&path).unwrap_or_else(|e| fail(&format!("cannot read {}: {}", path.display(), e)));
            let Some(edited) = edit.apply(&original) else { continue };
            fs::write(&path, &edited).unwrap_or_else(|e| fail(&e.to_string()));
            let label = format!("{}:{} {} -> {}", edit.file, edit.line, edit.from, edit.to);
            // A: the developer's loop, with the state the previous builds left.
            if build(&home_a).is_err() {
                skipped += 1;
                fs::write(&path, &original).unwrap_or_else(|e| fail(&e.to_string()));
                continue;
            }
            // The incremental loop: the edit, then every compiled source touched and restored.
            let mut differ: Vec<String> = Vec::new();
            let touched = || -> Result<(), String> {
                build_incremental(&home_inc).map_err(|e| format!("incremental build after the edit: {}", e))?;
                let originals: Vec<(PathBuf, String)> = sources.iter().map(|f| co.join(f)).filter_map(|p| fs::read_to_string(&p).ok().map(|t| (p, t))).collect();
                for (p, t) in &originals {
                    fs::write(p, format!("{}\n// qrust-bench\n", t)).map_err(|e| e.to_string())?;
                }
                let touched = build_incremental(&home_inc).map_err(|e| format!("incremental build of every crate: {}", e));
                for (p, t) in &originals {
                    fs::write(p, t).map_err(|e| e.to_string())?;
                }
                touched?;
                build_incremental(&home_inc).map_err(|e| format!("incremental build after restoring them: {}", e))
            };
            if let Err(e) = touched() {
                differ.push(e);
            }
            let units = unit_results(&home_a);
            let restored: Vec<&str> = units.iter().filter(|(_, r)| r == "hit").map(|(n, _)| n.as_str()).collect();
            let relinked: Vec<&str> = units.iter().filter(|(_, r)| r == "relinked").map(|(n, _)| n.as_str()).collect();
            let compiled: Vec<&str> = units.iter().filter(|(_, r)| r != "hit" && r != "relinked").map(|(n, _)| n.as_str()).collect();
            // B: the same source from nothing, at the same path.
            fs::rename(&target, &target_a).unwrap_or_else(|e| fail(&e.to_string()));
            fs::rename(&home_a, &home_aside).unwrap_or_else(|e| fail(&e.to_string()));
            let home_b = fresh_home("home");
            let b = build(&home_b);
            let (a_out, b_out) = (outputs(&target_a), outputs(&target));
            match &b {
                Err(e) => differ.push(format!("the edited source does not build from nothing: {}", e)),
                Ok(()) => differ.extend(differences(&a_out, &b_out).unwrap_or_else(|e| fail(&format!("[{}] {} (in {})", w.name, e, target.display())))),
            }
            let _ = fs::remove_dir_all(&target);
            fs::remove_dir_all(&home_b).unwrap_or_else(|e| fail(&format!("cannot remove {}: {}", home_b.display(), e)));
            fs::rename(&home_aside, &home_a).unwrap_or_else(|e| fail(&e.to_string()));
            fs::rename(&target_a, &target).unwrap_or_else(|e| fail(&e.to_string()));
            fs::write(&path, &original).unwrap_or_else(|e| fail(&e.to_string()));
            let pass = differ.is_empty();
            done += 1;
            println!("  {} {}", if pass { "SAME" } else { "DIFFERENT" }, label);
            let listed = |v: &[&str]| if v.is_empty() { "none".to_string() } else { v.join(", ") };
            println!("      restored {}, relinked {}, compiled {}, {} outputs compared", listed(&restored), listed(&relinked), compiled.join(", "), b_out.len());
            for d in differ.iter().take(10) {
                println!("      differs: {}", d);
            }
            rows.push(json!({ "file": edit.file, "line": edit.line, "from": edit.from, "to": edit.to, "restored": restored, "relinked": relinked, "compiled": compiled, "outputs": b_out.len(), "differ": differ }));
        }
        if done < edits {
            fail(&format!("[{}] only {} of {} edits compiled ({} did not)", w.name, done, edits, skipped));
        }
        let cut = rows.iter().filter(|r| r["restored"].as_array().is_some_and(|a| !a.is_empty())).count();
        println!("  {} edits ({} cut off, {} that did not compile skipped)", done, cut, skipped);
        report.push(json!({ "workload": w.name, "rev": w.rev, "edits": rows, "skipped": skipped }));
        let _ = fs::remove_dir_all(&base);
    }
    let pass = verdict(&report).unwrap_or_else(|e| fail(&e));
    (json!(report), pass)
}

#[cfg(test)]
mod tests {
    use super::*;

    // TEST0001: Edits stay inside bodies and change one literal
    #[test]
    fn test0001_edits_stay_inside_bodies_and_change_one_literal() {
        let dir = std::env::temp_dir().join(format!("qrust-bench-cutoff-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = "const LIMIT: u32 = 10;\n\nfn f(x: u32) -> String {\n        let a = [0u8; 16];\n        let n = x + 42;\n        match n { 7 => {} _ => {} }\n        // \"not this\"\n        log(n);\n        format!(\"value is\", n)\n}\n\n#[cfg(test)]\nmod tests {\n        let t = \"in tests\";\n}\n";
        fs::write(dir.join("lib.rs"), src).unwrap();
        let edits = literal_edits(&dir, "lib.rs");
        let found: Vec<(usize, &str, &str)> = edits.iter().map(|e| (e.line, e.from.as_str(), e.to.as_str())).collect();
        assert_eq!(found, vec![(5, "42", "43"), (8, "log(n);", "debug_assert!(true); log(n);"), (9, "\"value is\"", "\"value is qrust\"")]);
        let applied = edits[0].apply(src).unwrap();
        assert_eq!(applied.lines().nth(4), Some("        let n = x + 43;"));
        assert_eq!(applied.lines().count(), src.lines().count());
        fs::remove_dir_all(&dir).ok();
    }

    // TEST0002: The same seed chooses the same edits
    #[test]
    fn test0002_the_same_seed_chooses_the_same_edits() {
        let mut a: Vec<u32> = (0..50).collect();
        let mut b = a.clone();
        Rng(7).shuffle(&mut a);
        Rng(7).shuffle(&mut b);
        assert_eq!(a, b);
        let mut c: Vec<u32> = (0..50).collect();
        Rng(8).shuffle(&mut c);
        assert_ne!(a, c);
    }

    // TEST0375: What the units built is found in either of Cargo's layouts, build scripts and what they generated aside
    #[test]
    fn test0375_what_the_units_built_is_found_in_either_layout_of_cargo() {
        let dir = std::env::temp_dir().join(format!("qrust-bench-layouts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let put = |rel: &str, text: &str| {
            let p = dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        };
        put("co/src/lib.rs", "");
        // Before Cargo 1.100: `deps/`, and `build/<package>-<hash>/` for build scripts alone.
        put("shared/debug/deps/liba-0123456789abcdef.rlib", "");
        put("shared/debug/deps/liba-0123456789abcdef.rmeta", "");
        put("shared/debug/deps/a-0123456789abcdef.d", "liba.rlib: src/lib.rs\n");
        put("shared/debug/build/a-1111111111111111/out/libgenerated.rlib", "");
        // From 1.100: a directory for each unit; a build script's run has `run/` beside its `out/`.
        put("unit/debug/build/a/0123456789abcdef/fingerprint/lib-a", "");
        put("unit/debug/build/a/0123456789abcdef/out/liba-0123456789abcdef.rlib", "");
        put("unit/debug/build/a/0123456789abcdef/out/liba-0123456789abcdef.rmeta", "");
        put("unit/debug/build/a/0123456789abcdef/out/a-0123456789abcdef.d", "liba.rlib: src/lib.rs\n");
        put("unit/debug/build/a/1111111111111111/fingerprint/run-build-script-build-script-build", "");
        put("unit/debug/build/a/1111111111111111/run/stdout", "");
        put("unit/debug/build/a/1111111111111111/out/libgenerated.rlib", "");
        let found = |target: &str| outputs(&dir.join(target)).into_keys().collect::<Vec<_>>();
        assert_eq!(found("shared"), ["debug/deps/liba-0123456789abcdef.rlib", "debug/deps/liba-0123456789abcdef.rmeta"]);
        assert_eq!(found("unit"), ["debug/build/a/0123456789abcdef/out/liba-0123456789abcdef.rlib", "debug/build/a/0123456789abcdef/out/liba-0123456789abcdef.rmeta"]);
        for target in ["shared", "unit"] {
            assert_eq!(compiled_sources(&dir.join("co"), &dir.join(target)), ["src/lib.rs"], "{}", target);
        }
        fs::remove_dir_all(&dir).ok();
    }

    // TEST0376: The gate refuses to agree when it compared nothing
    #[test]
    fn test0376_the_gate_refuses_to_agree_when_it_compared_nothing() {
        let dir = std::env::temp_dir().join(format!("qrust-bench-nothing-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, text: &str| {
            fs::write(dir.join(name), text).unwrap();
            dir.join(name)
        };
        let of = |files: &[(&str, &PathBuf)]| files.iter().map(|(rel, p)| (rel.to_string(), p.to_path_buf())).collect::<BTreeMap<_, _>>();
        let (one, same, other) = (file("one", "1"), file("same", "1"), file("other", "2"));
        // Two sides without a library agree about nothing, programs or not.
        assert!(differences(&of(&[]), &of(&[])).unwrap_err().contains("no library"));
        assert!(differences(&of(&[("debug/app", &one)]), &of(&[("debug/app", &same)])).unwrap_err().contains("no library"));
        assert_eq!(differences(&of(&[("liba.rlib", &one)]), &of(&[("liba.rlib", &same)])).unwrap(), Vec::<String>::new());
        assert_eq!(differences(&of(&[("liba.rlib", &one), ("x", &one)]), &of(&[("liba.rlib", &other), ("y", &one)])).unwrap(), ["liba.rlib", "y (only built from nothing)", "x (only in the loop)"]);
        // Two files that cannot be read are not the same file.
        let gone = dir.join("gone");
        assert_eq!(differences(&of(&[("liba.rlib", &gone)]), &of(&[("liba.rlib", &gone)])).unwrap(), ["liba.rlib"]);

        let edit = |restored: &[&str], differ: &[&str]| json!({ "restored": restored, "differ": differ });
        let workload = |edits: Vec<Value>| json!({ "workload": "w", "edits": edits });
        assert!(verdict(&[]).unwrap_err().contains("no workload"));
        assert!(verdict(&[workload(vec![edit(&["mid"], &[])]), workload(vec![])]).unwrap_err().contains("[w] no source was edited"));
        assert!(verdict(&[workload(vec![edit(&[], &[]), edit(&[], &[])])]).unwrap_err().contains("no crate was restored"));
        assert_eq!(verdict(&[workload(vec![edit(&[], &[])]), workload(vec![edit(&["mid"], &[])])]), Ok(true));
        assert_eq!(verdict(&[workload(vec![edit(&["mid"], &["liba.rlib"])])]), Ok(false));
        assert_eq!(verdict(&[workload(vec![edit(&[], &["liba.rlib"])])]), Ok(false));
        fs::remove_dir_all(&dir).ok();
    }
}
