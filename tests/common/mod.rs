//! Shared harness for the integration suites: isolated state, a shim directory with QuickRust as
//! `cargo`, and small fixture workspaces without registry dependencies.
//!
//! Every sandbox has a QuickRust home of its own, except for its toolchains: those come from one store
//! shared by every test run (`QRUSTTEST_TOOLCHAINS`, default `~/.cache/qrust-test-toolchains`),
//! which QuickRust fills itself the first time a test needs a toolchain (that needs the network).

#![allow(dead_code)]

pub mod registry;
pub mod release_line;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub struct Sandbox {
    pub dir: PathBuf,
    pub shim_dir: PathBuf,
    pub home: PathBuf,
    upstream_path: OsString,
}

/// Where the suites' toolchains are kept between runs.
pub fn toolchain_store() -> PathBuf {
    let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    match std::env::var_os("QRUSTTEST_TOOLCHAINS").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(std::env::var_os(home).unwrap_or_else(|| panic!("{} is set", home))).join(".cache").join("qrust-test-toolchains"),
    }
}

static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Environment that would make the wrapped and unwrapped runs differ for reasons
/// unrelated to QuickRust (it leaks in from the `cargo test` that runs this suite).
const SCRUB: &[&str] = &[
    "CARGO", "RUSTC", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_INCREMENTAL", "RUSTUP_TOOLCHAIN", "CARGO_MAKEFLAGS", "MAKEFLAGS", "CARGO_MANIFEST_DIR", "CARGO_PKG_NAME", "CARGO_PKG_VERSION", "CARGO_PRIMARY_PACKAGE", "CARGO_CRATE_NAME", "OUT_DIR", "CI", "GITHUB_ACTIONS",
    "RUST_RECURSION_COUNT", "CARGO_BUILD_TARGET", "CARGO_HOME", "RUSTDOC",
];

impl Sandbox {
    pub fn new(name: &str) -> Sandbox {
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("qrust-it-{}-{}-{}", name, std::process::id(), n));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // Canonical so that paths printed by Cargo and paths built here agree (/tmp vs /private/tmp),
        // in the form QuickRust gives them: on Windows the path as written, not the verbatim form
        // (`\\?\C:\...`), which cmd.exe does not take as its directory.
        let dir = quickrust::util::canonical(&dir).unwrap();
        let shim_dir = dir.join("shim");
        fs::create_dir_all(&shim_dir).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_qrust"), shim_dir.join("cargo")).unwrap();
        // Windows: QuickRust as `cargo.exe` is a copy, with its wrapper beside it, where it looks for it.
        #[cfg(windows)]
        for (from, to) in [(env!("CARGO_BIN_EXE_qrust"), "cargo.exe"), (env!("CARGO_BIN_EXE_qrust-rustc-wrapper"), "qrust-rustc-wrapper.exe")] {
            fs::copy(from, shim_dir.join(to)).unwrap_or_else(|e| panic!("cannot copy {} into {}: {}", from, shim_dir.display(), e));
        }
        let upstream_path = std::env::var_os("PATH").unwrap();
        let home = dir.join("qrust-home");
        fs::create_dir_all(&home).unwrap();
        let store = toolchain_store();
        fs::create_dir_all(&store).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&store, home.join("toolchains")).unwrap();
        // Windows: a junction, which needs no privilege a symbolic link would. mklink is given the
        // store as Windows writes it: a `/` in the path would read as one of its switches.
        #[cfg(windows)]
        {
            let link = home.join("toolchains");
            let store = quickrust::util::canonical(&store).unwrap();
            let out = Command::new("cmd").arg("/c").arg("mklink").arg("/J").arg(&link).arg(&store).output().unwrap();
            assert!(out.status.success(), "cannot make the junction {} to {}: {}{}", link.display(), store.display(), String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        }
        Sandbox { home, shim_dir, upstream_path, dir }
    }

    fn base(&self, program: &Path, cwd: &Path) -> Command {
        let mut c = Command::new(program);
        c.current_dir(cwd).stdin(Stdio::null());
        for (k, _) in std::env::vars_os() {
            let k = k.to_string_lossy().into_owned();
            if SCRUB.contains(&k.as_str()) || k.starts_with("QRUST_") || k.starts_with("CARGO_PKG_") || k.starts_with("CARGO_BIN_EXE_") {
                c.env_remove(&k);
            }
        }
        c.env("QRUST_HOME", &self.home).env("CARGO_TERM_COLOR", "never");
        // A build with early cut-off builds QuickRust's compiler driver first when it is missing: the
        // tests that need the driver turn it on.
        c.env("QRUST_EARLY_CUTOFF", "off");
        // The suites' toolchains change only when a test changes them.
        c.env("QRUST_TOOLCHAIN_AUTO_UPDATE", "off");
        // QuickRust's cache within its bounds whatever this machine's free space: it removes only
        // what nothing can use, unless a test asks for more.
        c.env("QRUST_CACHE_MIN_FREE", "1").env("QRUST_CACHE_MAX_SIZE", "1TiB");
        c
    }

    /// QuickRust's Cargo home in this sandbox (registry sources, credentials).
    pub fn cargo_home(&self) -> PathBuf {
        self.home.join("cargo")
    }

    /// The target directory of the workspace `cwd` is in: QuickRust's, in its cache (`qrust path`).
    pub fn target_dir(&self, cwd: &Path) -> PathBuf {
        let out = run(self.qrust(cwd).arg("path"));
        assert!(out.status.success(), "no target directory: {}", String::from_utf8_lossy(&out.stderr));
        PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
    }

    /// The toolchain QuickRust uses in `cwd` (installed into the shared store on first use).
    pub fn toolchain_dir(&self, cwd: &Path) -> PathBuf {
        let out = run(self.qrust(cwd).args(["toolchain", "which"]));
        assert!(out.status.success(), "no toolchain: {}", String::from_utf8_lossy(&out.stderr));
        PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
    }

    /// How the Cargo of the toolchain QuickRust uses in `cwd` lays out a build directory.
    pub fn layout(&self, cwd: &Path) -> Layout {
        let version = stdout(&ok(self.upstream(cwd).arg("-V")));
        let minor: u32 = version.split_whitespace().nth(1).and_then(|v| v.split('.').nth(1)).and_then(|m| m.parse().ok()).unwrap_or_else(|| panic!("`cargo -V` names no release: {}", version));
        if minor >= 100 {
            Layout::PerUnit
        } else {
            Layout::Shared
        }
    }

    /// The oracle's environment: the toolchain's own Cargo, as QuickRust runs it, without QuickRust.
    fn oracle_path(&self, cwd: &Path) -> (PathBuf, OsString) {
        let tc = self.toolchain_dir(cwd);
        let path = std::env::join_paths(std::iter::once(tc.join("bin")).chain(std::env::split_paths(&self.upstream_path))).unwrap();
        (tc, path)
    }

    pub fn path_with_shim(&self) -> OsString {
        let mut paths = vec![self.shim_dir.clone()];
        paths.extend(std::env::split_paths(&self.upstream_path));
        std::env::join_paths(paths).unwrap()
    }

    /// `cargo` resolved through the QuickRust shim, as a user with the shim first on PATH would run it.
    pub fn cargo(&self, cwd: &Path) -> Command {
        let mut c = self.base(&self.shim_dir.join("cargo"), cwd);
        c.env("PATH", self.path_with_shim());
        c
    }

    /// The toolchain's own Cargo with no QuickRust anywhere: the compatibility oracle. It gets the
    /// Cargo home, compiler, PATH and (in a workspace) target directory QuickRust gives the Cargo it
    /// runs.
    pub fn upstream(&self, cwd: &Path) -> Command {
        let (tc, path) = self.oracle_path(cwd);
        let mut c = self.base(&tc.join("bin/cargo"), cwd);
        Self::oracle_env(&mut c, &tc, &self.cargo_home());
        self.oracle_target(&mut c, cwd);
        c.env("PATH", path);
        c
    }

    /// QuickRust's target directory for `cwd`'s workspace, given to the oracle (none outside one).
    fn oracle_target(&self, c: &mut Command, cwd: &Path) {
        let out = run(self.qrust(cwd).arg("path"));
        if out.status.success() {
            let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
            c.env("CARGO_TARGET_DIR", &dir).env("CARGO_BUILD_BUILD_DIR", &dir);
        }
    }

    /// What QuickRust sets for the Cargo it runs, set for the oracle too.
    fn oracle_env(c: &mut Command, tc: &Path, cargo_home: &Path) {
        c.env("CARGO_HOME", cargo_home).env("RUSTC", tc.join("bin/rustc")).env("RUSTDOC", tc.join("bin/rustdoc"));
        c.env("RUSTUP_TOOLCHAIN", tc.file_name().unwrap()).env("CARGO_CACHE_AUTO_CLEAN_FREQUENCY", "never");
        c.env(if cfg!(target_os = "macos") { "DYLD_FALLBACK_LIBRARY_PATH" } else { "LD_LIBRARY_PATH" }, tc.join("lib"));
    }

    /// `cargo ARGS` through the shim, run inside a pseudo-terminal (util-linux `script`), as a
    /// developer at a terminal would. `None` where `script` is not available.
    pub fn cargo_in_terminal(&self, cwd: &Path, args: &str) -> Option<Command> {
        self.in_terminal(cwd, args, &self.path_with_shim())
    }

    /// The same with the toolchain's own Cargo and no QuickRust: the oracle for terminal behaviour.
    pub fn upstream_in_terminal(&self, cwd: &Path, args: &str) -> Option<Command> {
        let (tc, path) = self.oracle_path(cwd);
        let mut c = self.in_terminal(cwd, args, &path)?;
        Self::oracle_env(&mut c, &tc, &self.cargo_home());
        self.oracle_target(&mut c, cwd);
        Some(c)
    }

    fn in_terminal(&self, cwd: &Path, args: &str, path: &OsString) -> Option<Command> {
        if !cfg!(target_os = "linux") || Command::new("script").arg("--version").output().is_err() {
            return None;
        }
        let mut c = self.base(Path::new("script"), cwd);
        c.env("PATH", path).env("COLUMNS", "120").env("TERM", "xterm");
        c.args(["-qec", &format!("cargo {}", args), "/dev/null"]);
        Some(c)
    }

    /// Any program in the sandbox's environment, with the shim first on PATH (a build tool that
    /// runs `cargo`, for instance).
    pub fn with_shim(&self, program: &str, cwd: &Path) -> Command {
        let mut c = self.base(Path::new(program), cwd);
        c.env("PATH", self.path_with_shim());
        c
    }

    pub fn qrust(&self, cwd: &Path) -> Command {
        let mut c = self.base(Path::new(env!("CARGO_BIN_EXE_qrust")), cwd);
        c.env("PATH", self.path_with_shim());
        c
    }

    pub fn file(&self, rel: &str, content: &str) -> PathBuf {
        let p = self.dir.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, content).unwrap();
        p
    }

    /// A single library package with a binary.
    pub fn package(&self, rel: &str, name: &str) -> PathBuf {
        self.file(&format!("{}/Cargo.toml", rel), &format!("[package]\nname = \"{}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\na = []\nb = []\n", name));
        self.file(&format!("{}/src/lib.rs", rel), "pub fn add(x: u32, y: u32) -> u32 { x + y }\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {\n        assert_eq!(super::add(2, 2), 4);\n    }\n}\n");
        self.file(&format!("{}/src/main.rs", rel), &format!("fn main() {{\n    println!(\"{{}}\", {}::add(1, 2));\n}}\n", name.replace('-', "_")));
        self.dir.join(rel)
    }

    /// A virtual workspace: `util` (lib), `gen` (lib with a build script), `mac` (proc macro), `app` (binary using all).
    pub fn workspace(&self, rel: &str) -> PathBuf {
        self.file(&format!("{}/Cargo.toml", rel), "[workspace]\nmembers = [\"util\", \"gen\", \"mac\", \"app\"]\nresolver = \"2\"\n");
        self.file(&format!("{}/util/Cargo.toml", rel), "[package]\nname = \"util\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nextra = []\n");
        self.file(&format!("{}/util/src/lib.rs", rel), "pub fn double(x: u32) -> u32 { x * 2 }\n");
        self.file(&format!("{}/gen/Cargo.toml", rel), "[package]\nname = \"gen\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n");
        self.file(&format!("{}/gen/build.rs", rel), "fn main() {\n    let out = std::env::var(\"OUT_DIR\").unwrap();\n    std::fs::write(format!(\"{out}/gen.rs\"), \"pub const GENERATED: u32 = 7;\").unwrap();\n}\n");
        self.file(&format!("{}/gen/src/lib.rs", rel), "include!(concat!(env!(\"OUT_DIR\"), \"/gen.rs\"));\n");
        self.file(&format!("{}/mac/Cargo.toml", rel), "[package]\nname = \"mac\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\nproc-macro = true\n");
        self.file(&format!("{}/mac/src/lib.rs", rel), "use proc_macro::TokenStream;\n\n#[proc_macro]\npub fn answer(_input: TokenStream) -> TokenStream {\n    \"42u32\".parse().unwrap()\n}\n");
        self.file(&format!("{}/app/Cargo.toml", rel), "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nutil = { path = \"../util\" }\ngen = { path = \"../gen\" }\nmac = { path = \"../mac\" }\n");
        self.file(&format!("{}/app/src/main.rs", rel), "fn main() {\n    println!(\"{}\", util::double(gen::GENERATED) + mac::answer!());\n}\n");
        self.dir.join(rel)
    }

    /// Path of the single recorded workspace store.
    pub fn store_dirs(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = fs::read_dir(self.home.join("workspaces")).map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).collect()).unwrap_or_default();
        v.sort();
        v
    }

    /// Session records of every workspace, oldest first.
    pub fn sessions(&self) -> Vec<serde_json::Value> {
        let mut files: Vec<PathBuf> = Vec::new();
        for d in self.store_dirs() {
            if let Ok(rd) = fs::read_dir(d.join("sessions")) {
                files.extend(rd.filter_map(|e| e.ok()).map(|e| e.path()));
            }
        }
        files.sort_by_key(|p| p.file_name().map(|n| n.to_os_string()));
        files.iter().map(|p| serde_json::from_slice(&fs::read(p).unwrap()).unwrap()).collect()
    }

    /// The file of a session's record.
    #[allow(dead_code)]
    pub fn session_path(&self, id: &str) -> PathBuf {
        self.store_dirs().into_iter().map(|d| d.join("sessions").join(format!("{}.json", id))).find(|p| p.is_file()).unwrap_or_else(|| panic!("no record of session {}", id))
    }

    /// The report of the latest (or referenced) build run, as `qrust report --format json` exports it.
    pub fn report(&self, cwd: &Path, reference: &str) -> serde_json::Value {
        let out = run(self.qrust(cwd).args(["report", "--format", "json", "--run", reference]));
        assert!(out.status.success(), "qrust report failed: {}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).expect("report is JSON")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

/// What a terminal shows after `bytes`: a carriage return starts the line over, `ESC[2K` clears
/// it, colours and character-set choices are dropped. Lines end with `\n`; the line the cursor is on is the last.
pub fn screen(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut lines: Vec<String> = vec![String::new()];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => lines.push(String::new()),
            // A terminal's line end is `\r\n`: only a carriage return before other text redraws.
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' => lines.last_mut().unwrap().clear(),
            '\x1b' => {
                // A character set chosen (`ESC ( B`, which terminfo's colour reset sends).
                if matches!(chars.peek(), Some('(' | ')')) {
                    chars.next();
                    chars.next();
                    continue;
                }
                // A CSI sequence: ESC [ params final.
                if chars.peek() == Some(&'[') {
                    chars.next();
                    let mut seq = String::new();
                    while let Some(&n) = chars.peek() {
                        chars.next();
                        if n.is_ascii_alphabetic() {
                            seq.push(n);
                            break;
                        }
                        seq.push(n);
                    }
                    if seq == "2K" {
                        lines.last_mut().unwrap().clear();
                    }
                }
            }
            c => lines.last_mut().unwrap().push(c),
        }
    }
    lines.iter().map(|l| l.trim_end()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

pub fn run(cmd: &mut Command) -> Output {
    cmd.output().unwrap_or_else(|e| panic!("could not run {:?}: {}", cmd, e))
}

/// `run`, failing the test when the command has not ended within `limit` (it is killed): for a
/// command that, broken, would run forever.
pub fn run_within(cmd: &mut Command, limit: std::time::Duration) -> Output {
    use std::io::Read;
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap_or_else(|e| panic!("could not run {:?}: {}", cmd, e));
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out.read_to_end(&mut b);
        b
    });
    let err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err.read_to_end(&mut b);
        b
    });
    let deadline = std::time::Instant::now() + limit;
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{:?} still ran after {:?}", cmd, limit);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    Output { status, stdout: out.join().unwrap(), stderr: err.join().unwrap() }
}

pub fn ok(cmd: &mut Command) -> Output {
    let out = run(cmd);
    assert!(out.status.success(), "{:?} failed with {:?}\nstdout: {}\nstderr: {}", cmd, out.status, String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    out
}

pub fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

pub fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Every regular file below `root`, relative, sorted (links are not followed or listed).
pub fn tree(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().filter_map(|e| e.ok()) {
            let md = fs::symlink_metadata(e.path()).unwrap();
            if md.is_dir() {
                stack.push(e.path());
            } else if md.is_file() {
                out.push(e.path().strip_prefix(root).unwrap().to_string_lossy().into_owned());
            }
        }
    }
    out.sort();
    out
}

/// Recursively copies a directory (fixtures are small).
pub fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().filter_map(|e| e.ok()) {
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &target);
        } else {
            fs::copy(e.path(), &target).unwrap();
        }
    }
}

pub fn git(cwd: &Path, args: &[&str]) {
    let out = Command::new("git").current_dir(cwd).args(["-c", "user.name=qrust-test", "-c", "user.email=qrust@example.invalid", "-c", "commit.gpgsign=false"]).args(args).output().expect("git is required for this test");
    assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
}

/// How Cargo lays out a build directory (`<target>/<profile>/`): before 1.100 the outputs of every
/// unit it compiles share `deps/`, and a build script's run keeps `build/<package>-<hash>/`;
/// from 1.100 on every unit has a directory of its own, `build/<package>/<unit hash>/`, its
/// outputs in `out/` (a build script's run: what the script generated) and its records beside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Shared,
    PerUnit,
}

impl Layout {
    /// Every output of the units Cargo compiled under `profile_dir` (what `deps/` holds in the
    /// shared layout): not build scripts, nor what they generated.
    pub fn unit_outputs(self, profile_dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        match self {
            Layout::Shared => {
                assert!(!profile_dir.join("build").read_dir().into_iter().flatten().flatten().any(|e| e.path().join("fingerprint").is_dir()), "{} holds units of the per-unit layout", profile_dir.display());
                out.extend(fs::read_dir(profile_dir.join("deps")).unwrap_or_else(|e| panic!("{}: {}", profile_dir.join("deps").display(), e)).flatten().map(|e| e.path()));
            }
            Layout::PerUnit => {
                assert!(!profile_dir.join("deps").exists(), "{} holds the shared layout's deps/", profile_dir.display());
                for unit in self.units(profile_dir) {
                    if unit.join("run").is_dir() {
                        continue;
                    }
                    for e in fs::read_dir(unit.join("out")).into_iter().flatten().flatten() {
                        let name = e.file_name().to_string_lossy().into_owned();
                        if !name.starts_with("build_script_") && !name.starts_with("build-script-") {
                            out.push(e.path());
                        }
                    }
                }
            }
        }
        out.sort();
        out
    }

    /// The `OUT_DIR` of every build script run under `profile_dir`.
    pub fn script_out_dirs(self, profile_dir: &Path) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = match self {
            Layout::Shared => fs::read_dir(profile_dir.join("build")).into_iter().flatten().flatten().map(|e| e.path().join("out")).filter(|p| p.is_dir()).collect(),
            Layout::PerUnit => self.units(profile_dir).into_iter().filter(|u| u.join("run").is_dir()).map(|u| u.join("out")).collect(),
        };
        out.sort();
        out
    }

    /// Where Cargo would have put `file`, an output of the unit `package`-`hash`.
    pub fn unit_output(self, profile_dir: &Path, package: &str, hash: &str, file: &str) -> PathBuf {
        match self {
            Layout::Shared => profile_dir.join("deps").join(file),
            Layout::PerUnit => profile_dir.join("build").join(package).join(hash).join("out").join(file),
        }
    }

    /// The unit directories of the per-unit layout.
    fn units(self, profile_dir: &Path) -> Vec<PathBuf> {
        let mut units = Vec::new();
        for package in fs::read_dir(profile_dir.join("build")).unwrap_or_else(|e| panic!("{}: {}", profile_dir.join("build").display(), e)).flatten() {
            units.extend(fs::read_dir(package.path()).into_iter().flatten().flatten().map(|e| e.path()).filter(|u| u.join("fingerprint").is_dir()));
        }
        units
    }
}

/// Builds QuickRust's compiler driver for the toolchain `cwd` uses (adding its `rustc-dev` component
/// from the toolchain's own release); its path. Failing to is a failure of the test.
pub fn build_driver(sb: &Sandbox, cwd: &Path) -> PathBuf {
    let built = run(sb.qrust(cwd).args(["driver", "build"]));
    assert!(built.status.success(), "{}", stderr(&built));
    PathBuf::from(stdout(&built).trim())
}

#[cfg(unix)]
pub fn make_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
/// Wall time, peak resident memory, success and stdout of a command. The child is reaped with
/// `wait4`, which reports its resource usage; `Child::wait` would discard it. The peak counts the
/// child from its start: a child forked from a test process that holds much memory counts that
/// memory until it executes, so each measurement lives in a test binary of its own.
#[allow(clippy::zombie_processes)]
pub fn measure(cmd: &mut Command) -> (f64, u64, bool, Vec<u8>) {
    let started = std::time::Instant::now();
    let child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap();
    let pid = child.id() as libc::pid_t;
    let mut out = child.stdout.unwrap();
    let mut stdout = Vec::new();
    std::io::Read::read_to_end(&mut out, &mut stdout).unwrap();
    let mut status = 0;
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::wait4(pid, &mut status, 0, &mut usage) }, pid);
    (started.elapsed().as_secs_f64(), usage.ru_maxrss as u64 * 1024, libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0, stdout)
}

/// What `compiler` makes of the workspace `ws`, built by the toolchain's own Cargo from nothing: each
/// output of its units but the dep-info, by file name.
pub fn compiled_by(sb: &Sandbox, ws: &Path, compiler: &str) -> std::collections::BTreeMap<String, Vec<u8>> {
    let target = sb.target_dir(ws);
    let _ = fs::remove_dir_all(&target);
    ok(sb.upstream(ws).arg("build").env("RUSTC", compiler).env("CARGO_INCREMENTAL", "0"));
    let mut out = std::collections::BTreeMap::new();
    for f in sb.layout(ws).unit_outputs(&target.join("debug")) {
        let name = f.file_name().unwrap().to_string_lossy().into_owned();
        if !name.ends_with(".d") {
            assert!(out.insert(name, fs::read(&f).unwrap()).is_none(), "two units wrote {}", f.display());
        }
    }
    out
}

/// Every compile of the latest instrumented run with its cache result and the reason recorded
/// for it, for assertion messages.
pub fn cache_details(sb: &Sandbox) -> Vec<String> {
    let s = sb.sessions().into_iter().rev().find(|s| s["instrumented"] == true).unwrap();
    fs::read_dir(s["events_dir"].as_str().unwrap())
        .unwrap()
        .filter_map(|e| serde_json::from_slice::<serde_json::Value>(&fs::read(e.unwrap().path()).ok()?).ok())
        .filter(|ev| ev["kind"] == "compile")
        .map(|ev| format!("{}: {}", ev["args"].as_array().unwrap().iter().skip_while(|a| *a != "--crate-name").nth(1).and_then(serde_json::Value::as_str).unwrap_or("?"), ev["cache"]))
        .collect()
}

/// Events of the latest instrumented run: (crate name, cache result).
pub fn cache_results(sb: &Sandbox) -> Vec<(String, String)> {
    let s = sb.sessions().into_iter().rev().find(|s| s["instrumented"] == true).unwrap();
    let dir = PathBuf::from(s["events_dir"].as_str().unwrap());
    let mut out: Vec<(String, String)> = fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| serde_json::from_slice::<serde_json::Value>(&fs::read(e.unwrap().path()).ok()?).ok())
        .filter(|ev| ev["kind"] == "compile")
        .map(|ev| {
            let args: Vec<String> = ev["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect();
            let name = args.iter().position(|a| a == "--crate-name").map(|i| args[i + 1].clone()).unwrap_or_default();
            (name, ev["cache"]["result"].as_str().unwrap_or("").to_string())
        })
        .collect();
    out.sort();
    out
}

/// A workspace early cut-off applies to: `app` calls `mid`, which calls `base`. Its directory, and
/// `base`'s source.
pub fn cutoff_workspace(sb: &Sandbox) -> (PathBuf, PathBuf) {
    sb.file("w/Cargo.toml", "[workspace]\nmembers = [\"base\", \"mid\", \"app\"]\nresolver = \"2\"\n");
    sb.file("w/base/Cargo.toml", "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    let base = sb.file("w/base/src/lib.rs", "pub fn greeting() -> String {\n    format!(\"{}-{}\", \"hello\", 1)\n}\n\npub fn wrap<T: std::fmt::Display>(t: T) -> String {\n    format!(\"<{}>\", t)\n}\n");
    sb.file("w/mid/Cargo.toml", "[package]\nname = \"mid\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbase = { path = \"../base\" }\n");
    sb.file("w/mid/src/lib.rs", "pub fn message() -> String {\n    format!(\"{} {}\", base::greeting(), base::wrap(2))\n}\n");
    // The binary names only `mid`; `base` reaches it through `mid`.
    sb.file("w/app/Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nmid = { path = \"../mid\" }\n");
    sb.file("w/app/src/main.rs", "fn main() {\n    println!(\"{}\", mid::message());\n}\n");
    (sb.dir.join("w"), base)
}
