//! Contract tests for `scripts/package-macos-app.sh` and the desktop-app docs:
//! the packaging script must refuse an unbuilt SPA (issue #1854) and must be
//! idempotent (issue #1855), and the manual macOS recipe in the docs must
//! name the real packaging path rather than a hand-rolled bundle that omits
//! `Info.plist` (issue #1853).
//!
//! The script test builds a synthetic repo in a temp dir and shims
//! `codesign`/`hdiutil` on `PATH`, so it runs on any Unix host with bash + zip.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[cfg(unix)]
fn write_executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap_or_else(|err| panic!("write {}: {err}", path.display()));
    let mut perms = fs::metadata(path)
        .unwrap_or_else(|err| panic!("stat {}: {err}", path.display()))
        .permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms)
        .unwrap_or_else(|err| panic!("chmod {}: {err}", path.display()));
}

#[cfg(unix)]
fn command_exists(name: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {name} >/dev/null 2>&1")])
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(unix)]
struct SyntheticRepo {
    root: PathBuf,
    bin: PathBuf,
    log: PathBuf,
}

#[cfg(unix)]
impl SyntheticRepo {
    fn new(root: PathBuf) -> Self {
        let bin = root.join("shim-bin");
        let log = root.join("shim.log");
        fs::create_dir_all(&bin).expect("create shim bin");
        fs::create_dir_all(root.join("scripts")).expect("create scripts dir");
        fs::create_dir_all(root.join("crates/oxo-flow-desktop/target/release"))
            .expect("create desktop target dir");
        fs::create_dir_all(root.join("assets")).expect("create assets dir");
        fs::create_dir_all(root.join("crates/oxo-flow-web/static/assets"))
            .expect("create static dir");
        write_executable(
            &bin.join("codesign"),
            &format!(
                "#!/bin/sh\necho \"codesign $*\" >> \"{}\"\nexit 0\n",
                log.display()
            ),
        );
        write_executable(
            &bin.join("hdiutil"),
            &format!(
                "#!/bin/sh\necho \"hdiutil $*\" >> \"{}\"\nexit 0\n",
                log.display()
            ),
        );
        let script_src = repo_root().join("scripts/package-macos-app.sh");
        fs::copy(&script_src, root.join("scripts/package-macos-app.sh"))
            .unwrap_or_else(|err| panic!("copy packaging script: {err}"));
        write_executable(
            &root.join("crates/oxo-flow-desktop/target/release/oxo-flow-desktop"),
            "#!/bin/sh\nexit 0\n",
        );
        fs::write(root.join("assets/oxo-flow.icns"), b"fake icns").expect("write icns");
        fs::write(root.join("crates/oxo-flow-web/static/favicon.svg"), "svg").expect("svg");
        fs::write(root.join("crates/oxo-flow-web/static/logo.svg"), "svg").expect("svg");
        fs::write(root.join("crates/oxo-flow-web/static/icons.svg"), "svg").expect("svg");
        fs::write(
            root.join("crates/oxo-flow-web/static/index.html"),
            r#"<!doctype html>
<html><head>
<link rel="icon" href="./favicon.svg" />
<script type="module" src="./assets/index-abc.js"></script>
<link rel="stylesheet" href="./assets/index-abc.css?v=1">
</head><body><a href="https://example.com/docs">docs</a></body></html>
"#,
        )
        .expect("index");
        Self { root, bin, log }
    }

    fn build_assets(&self) {
        fs::write(
            self.root
                .join("crates/oxo-flow-web/static/assets/index-abc.js"),
            "console.log('app')",
        )
        .expect("write js");
        fs::write(
            self.root
                .join("crates/oxo-flow-web/static/assets/index-abc.css"),
            "body{}",
        )
        .expect("write css");
    }

    fn run_script(&self, args: &[&str]) -> Output {
        let path = format!(
            "{}:{}",
            self.bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        Command::new("bash")
            .arg(self.root.join("scripts/package-macos-app.sh"))
            .args(args)
            .current_dir(&self.root)
            .env("PATH", path)
            .output()
            .expect("run packaging script")
    }
}

#[cfg(unix)]
fn stdout_stderr(output: &Output) -> String {
    format!(
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[cfg(unix)]
#[test]
fn packaging_script_fails_closed_when_spa_assets_are_missing() {
    if !command_exists("bash") || !command_exists("zip") {
        eprintln!("skipping: bash/zip unavailable");
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = SyntheticRepo::new(tmp.path().to_path_buf());

    // Repo-shaped static: index.html + svgs only, no assets/ build output.
    let output = repo.run_script(&["", "v9.9.9", "dist"]);
    let text = stdout_stderr(&output);
    assert!(
        !output.status.success(),
        "unbuilt SPA must fail the packaging script\n{text}"
    );
    assert_eq!(output.status.code(), Some(1), "expected exit 1\n{text}");
    assert!(
        text.contains("npm run build") || text.contains("npm install"),
        "failure message must tell the user to build the frontend\n{text}"
    );
    assert!(
        text.contains("missing SPA build output"),
        "failure message must name the missing SPA build output\n{text}"
    );
    assert!(
        !repo.root.join("oxo-flow.app").exists(),
        "no bundle may be produced from an unbuilt SPA"
    );

    // Assets dir exists with some file, but a referenced entry is missing →
    // still fail closed and name the missing reference.
    fs::write(
        repo.root.join("crates/oxo-flow-web/static/assets/other.js"),
        "x",
    )
    .expect("write unrelated asset");
    let output = repo.run_script(&["", "v9.9.9", "dist"]);
    let text = stdout_stderr(&output);
    assert!(
        !output.status.success(),
        "a missing referenced asset must fail the packaging script\n{text}"
    );
    assert!(
        text.contains("./assets/index-abc.js"),
        "failure must list the missing reference\n{text}"
    );
}

#[cfg(unix)]
#[test]
fn packaging_script_is_idempotent_and_writes_a_real_bundle() {
    if !command_exists("bash") || !command_exists("zip") {
        eprintln!("skipping: bash/zip unavailable");
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = SyntheticRepo::new(tmp.path().to_path_buf());
    repo.build_assets();

    for run in 1..=2 {
        let output = repo.run_script(&["", "v9.9.9", "dist"]);
        assert!(
            output.status.success(),
            "run {run} failed\n{}",
            stdout_stderr(&output)
        );
    }

    let app = repo.root.join("oxo-flow.app");
    let plist = fs::read_to_string(app.join("Contents/Info.plist")).expect("Info.plist exists");
    for needle in [
        "CFBundleIdentifier</key><string>org.oxoflow.oxoflow",
        "CFBundleExecutable</key><string>oxo-flow",
        "CFBundleIconFile</key><string>oxo-flow",
        "CFBundleShortVersionString</key><string>9.9.9",
    ] {
        assert!(plist.contains(needle), "Info.plist must contain {needle}");
    }
    assert!(app.join("Contents/MacOS/oxo-flow").is_file());
    assert!(app.join("Contents/Resources/oxo-flow.icns").is_file());
    assert!(
        app.join("Contents/Resources/static/assets/index-abc.js")
            .is_file()
    );
    assert!(
        !app.join("Contents/Resources/static/static").exists(),
        "second run must not nest Resources/static/static"
    );

    let zip = repo.root.join("dist/oxo-flow-v9.9.9-desktop-host-app.zip");
    assert!(zip.is_file(), "zip artifact written");
    if command_exists("unzip") {
        let listing = Command::new("unzip")
            .args(["-Z1", zip.to_str().expect("utf8 path")])
            .output()
            .expect("unzip -Z1");
        assert!(listing.status.success(), "zip listing failed");
        let listing = String::from_utf8_lossy(&listing.stdout);
        assert!(
            !listing.contains("static/static"),
            "zip must not contain a nested static/static tree:\n{listing}"
        );
        assert!(
            listing.contains("oxo-flow.app/Contents/Info.plist"),
            "zip must include the Info.plist:\n{listing}"
        );
    }

    let shim_log = fs::read_to_string(&repo.log).expect("shim log");
    assert_eq!(
        shim_log
            .matches("codesign --force --deep --sign - oxo-flow.app")
            .count(),
        2,
        "each run ad-hoc signs the rebuilt bundle once:\n{shim_log}"
    );
    assert_eq!(
        shim_log.matches("hdiutil create").count(),
        2,
        "each run recreates the DMG:\n{shim_log}"
    );
}

#[test]
fn desktop_docs_use_the_packaging_script_not_a_hand_rolled_bundle() {
    for (page, lang) in [
        ("docs/guide/src/how-to/desktop-app.md", "EN"),
        ("docs/guide/src-zh/how-to/desktop-app.md", "ZH"),
    ] {
        let text = fs::read_to_string(repo_root().join(page))
            .unwrap_or_else(|err| panic!("read {page}: {err}"));
        assert!(
            text.contains("scripts/package-macos-app.sh"),
            "{lang} {page} must point at scripts/package-macos-app.sh"
        );
        assert!(
            text.contains("Info.plist"),
            "{lang} {page} must describe the Info.plist the script writes"
        );
        assert!(
            text.contains("CFBundleIdentifier"),
            "{lang} {page} must name the bundle identifier key"
        );
        assert!(
            !text.contains("cp -r crates/oxo-flow-web/static \"$APP/Contents/Resources/static\""),
            "{lang} {page} must not keep the hand-rolled recipe that omits Info.plist"
        );
        assert!(
            !text.contains("mkdir -p \"$APP/Contents/MacOS\""),
            "{lang} {page} must not keep the hand-rolled mkdir recipe"
        );
    }
}
