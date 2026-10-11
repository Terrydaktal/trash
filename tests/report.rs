use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::{Value, json};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let mut random = [0_u8; 8];
        getrandom::fill(&mut random).unwrap();
        let path = std::env::temp_dir().join(format!(
            "trash-audit-test-{}-{:x}",
            std::process::id(),
            u64::from_ne_bytes(random)
        ));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("trash")).unwrap();
        Self(path)
    }

    fn root(&self) -> PathBuf {
        self.0.join("trash")
    }

    fn file(&self, name: &str, content: &[u8]) {
        let path = self.root().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn run(&self, name: &str, metadata: &[u8]) {
        fs::create_dir_all(self.root().join(name).join("payload")).unwrap();
        self.file(&format!("{name}/metadata.json"), metadata);
        self.file(&format!("{name}/items.jsonl"), b"");
    }

    fn output(&self) -> Output {
        audit_command()
            .args(["--json", "--"])
            .arg(self.root())
            .output()
            .unwrap()
    }

    fn report(&self) -> Value {
        let output = self.output();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn group<'a>(report: &'a Value, application: Option<&str>) -> &'a Value {
    report["applications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["application"] == json!(application))
        .unwrap()
}

fn audit_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_trash"));
    command.arg("--audit");
    command
}

#[test]
fn combines_exact_applications_and_counts_real_hidden_contents() {
    let fixture = Fixture::new();
    fixture.run("(bash)one", br#"{"invoked_by":"bash <- agy <- codex"}"#);
    fixture.file("(bash)one/payload/tree/.nested/file", b"hello");
    fixture.file("(bash)one/payload/tree/metadata.json", b"user data");
    fixture.file("(bash)one/payload/.hidden", b"hidden");
    fixture.run("(agy)two", b"");
    fixture.file("(agy)two/payload/second", b"second");
    fixture.run("(par)one", b"");
    fixture.file("(par)one/payload/file", b"par");
    fixture.run("(paru)one", b"");
    fixture.file("(paru)one/payload/file", b"paru");
    fixture.file(
        "ai-20260903-philbert-restart/restartable-checkpoints-v1/000001/manifest.json",
        br#"{"schema":"checkpoint","invoked_by":"codex"}"#,
    );
    fixture.file(
        "ai-20260903-philbert-restart/restartable-checkpoints-v1/000001/continuation.pt",
        b"checkpoint",
    );
    fixture.file(".loose-hidden", b"loose");
    fixture.file(".trash.lock", b"");
    fixture.file(".trash-root", b"marker");
    fs::write(fixture.0.join("outside"), b"not in trash").unwrap();
    symlink(
        fixture.0.join("outside"),
        fixture.root().join("(bash)one/payload/link"),
    )
    .unwrap();

    let report = fixture.report();
    assert_eq!(report["complete"], true);
    let agy = group(&report, Some("agy"));
    assert_eq!(agy["entries"], 2);
    assert_eq!(agy["files"], 4);
    assert_eq!(agy["folders"], 2);
    assert_eq!(agy["symlinks"], 1);
    assert_eq!(group(&report, Some("par"))["files"], 1);
    assert_eq!(group(&report, Some("paru"))["files"], 1);
    let unaffiliated = group(&report, None);
    assert_eq!(unaffiliated["entries"], 2);
    assert_eq!(unaffiliated["files"], 3);
    assert_eq!(unaffiliated["folders"], 3);
    assert_eq!(report["total"]["files"], 9);
    assert_eq!(report["total"]["entries"], 6);
    for field in [
        "files",
        "folders",
        "entries",
        "apparent_bytes",
        "disk_bytes",
    ] {
        let sum = report["applications"]
            .as_array()
            .unwrap()
            .iter()
            .map(|group| group[field].as_u64().unwrap())
            .sum::<u64>()
            + report["overhead"][field].as_u64().unwrap();
        assert_eq!(report["total"][field], sum, "{field}");
    }
}

#[test]
fn handles_blank_invalid_and_missing_attribution_without_guessing_from_contents() {
    let fixture = Fixture::new();
    fixture.run("(codex)blank", b"");
    fixture.file("(codex)blank/payload/file", b"x");
    fixture.run("unlabelled", b"not json");
    fixture.file("unlabelled/payload/file", b"x");
    fixture.file("loose/payload/metadata.json", b"ordinary file");
    fixture.run("metadata-only", br#"{"invoked_by":"bash <- codex"}"#);
    fixture.file("metadata-only/payload/file", b"x");
    fixture.run("(unknown)empty-chain", br#"{"invoked_by":""}"#);
    fixture.file("(unknown)empty-chain/payload/file", b"x");

    let report = fixture.report();
    assert_eq!(group(&report, Some("codex"))["entries"], 2);
    let unaffiliated = group(&report, None);
    assert_eq!(unaffiliated["entries"], 3);
    assert_eq!(unaffiliated["files"], 3);
    assert_eq!(unaffiliated["folders"], 2);
}

#[test]
fn rejects_symlinked_metadata_and_never_follows_payload_links() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("outside.json"), br#"{"invoked_by":"codex"}"#).unwrap();
    fs::create_dir(fixture.root().join("loose")).unwrap();
    symlink(
        fixture.0.join("outside.json"),
        fixture.root().join("loose/metadata.json"),
    )
    .unwrap();
    symlink(&fixture.0, fixture.root().join("loose/payload")).unwrap();
    symlink("missing", fixture.root().join("broken")).unwrap();
    let report = fixture.report();
    let unaffiliated = group(&report, None);
    assert_eq!(report["applications"].as_array().unwrap().len(), 1);
    assert_eq!(unaffiliated["files"], 0);
    assert_eq!(unaffiliated["folders"], 1);
    assert_eq!(unaffiliated["symlinks"], 3);
}

#[test]
fn deduplicates_hardlink_bytes_and_reports_sparse_allocation() {
    let fixture = Fixture::new();
    fixture.file("(alpha)loose/data", b"shared bytes");
    fs::create_dir(fixture.root().join("(beta)loose")).unwrap();
    fs::hard_link(
        fixture.root().join("(alpha)loose/data"),
        fixture.root().join("(beta)loose/also-data"),
    )
    .unwrap();
    let sparse = fs::File::create(fixture.root().join("sparse")).unwrap();
    sparse.set_len(64 * 1024 * 1024).unwrap();
    let name = OsString::from_vec(b"non-utf8-\xff".to_vec());
    fs::write(fixture.root().join(&name), b"non-utf8").unwrap();
    let mut paths = vec![fixture.root(), fixture.root().join(&name)];
    paths.extend(
        ["(alpha)loose", "(alpha)loose/data", "(beta)loose", "sparse"]
            .map(|name| fixture.root().join(name)),
    );
    let apparent: u64 = paths
        .iter()
        .map(|path| fs::symlink_metadata(path).unwrap().len())
        .sum();
    let allocated: u64 = paths
        .iter()
        .map(|path| fs::symlink_metadata(path).unwrap().blocks() * 512)
        .sum();
    let report = fixture.report();
    assert_eq!(report["total"]["files"], 4);
    assert_eq!(report["total"]["apparent_bytes"], apparent);
    assert_eq!(report["total"]["disk_bytes"], allocated);
    assert!(apparent > allocated);
}

#[test]
fn empty_readonly_roots_work_without_creating_a_lock() {
    let fixture = Fixture::new();
    fs::set_permissions(fixture.root(), fs::Permissions::from_mode(0o555)).unwrap();
    let report = fixture.report();
    assert_eq!(group(&report, None)["entries"], 0);
    assert!(!fixture.root().join(".trash.lock").exists());
    fs::set_permissions(fixture.root(), fs::Permissions::from_mode(0o755)).unwrap();
    fixture.file(".trash.lock", b"");
    fs::set_permissions(
        fixture.root().join(".trash.lock"),
        fs::Permissions::from_mode(0o444),
    )
    .unwrap();
    assert_eq!(fixture.report()["total"]["entries"], 0);
}

#[test]
fn symlinked_lock_is_rejected() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("outside"), b"keep").unwrap();
    symlink(
        fixture.0.join("outside"),
        fixture.root().join(".trash.lock"),
    )
    .unwrap();
    assert_eq!(fixture.output().status.code(), Some(1));
    assert_eq!(fs::read(fixture.0.join("outside")).unwrap(), b"keep");
}

#[test]
fn cli_is_readonly_even_with_process_exceptions_and_validates_arguments() {
    let fixture = Fixture::new();
    fixture.file("keep", b"preserved");
    let output = audit_command()
        .env("TRASH_EXCEPTIONS", "cargo bash sh report")
        .arg(fixture.root())
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("unaffiliated"));
    assert!(text.contains("TOTAL"));
    assert_eq!(fs::read(fixture.root().join("keep")).unwrap(), b"preserved");
    for arguments in [
        vec!["--clean"],
        vec!["--clean-app", "codex"],
        vec!["-rf"],
        vec!["/tmp", "/tmp"],
    ] {
        assert_eq!(
            audit_command()
                .args(arguments)
                .output()
                .unwrap()
                .status
                .code(),
            Some(2)
        );
    }
    assert_eq!(
        audit_command()
            .arg(fixture.0.join("missing"))
            .output()
            .unwrap()
            .status
            .code(),
        Some(1)
    );
    let help = audit_command().arg("--help").output().unwrap();
    assert!(help.status.success());
    for section in [
        "NAME",
        "SYNOPSIS",
        "DESCRIPTION",
        "OPTIONS",
        "OPERATION",
        "EXAMPLES",
        "FILES",
        "PATHS",
        "SECURITY NOTES",
        "EXIT STATUS",
        "AUTHORS",
    ] {
        assert!(
            String::from_utf8_lossy(&help.stdout)
                .lines()
                .any(|line| line == section)
        );
    }
}

#[test]
fn audits_precede_configured_and_hardcoded_exception_bypasses() {
    let fixture = Fixture::new();
    fixture.file("keep", b"preserved");
    for (parent, exceptions) in [("bash", "bash"), ("netmgr", "")] {
        let output = Command::new("/bin/bash")
            .env("TRASH_EXCEPTIONS", exceptions)
            .args(["-c", r#"exec -a "$1" /bin/bash -c '"$1" --audit --json "$2"; code=$?; exit "$code"' audit-test "$2" "$3""#, "audit-test", parent])
            .arg(env!("CARGO_BIN_EXE_trash"))
            .arg(fixture.root())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{parent}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["total"]["files"], 1);
        assert_eq!(fs::read(fixture.root().join("keep")).unwrap(), b"preserved");
    }
}

#[test]
fn audit_mode_works_after_other_arguments_and_rejects_conflicting_modes() {
    let fixture = Fixture::new();
    fixture.file("keep", b"preserved");
    let output = Command::new(env!("CARGO_BIN_EXE_trash"))
        .arg(fixture.root())
        .args(["--json", "--audit"])
        .output()
        .unwrap();
    assert!(output.status.success());
    for option in ["--clean", "--clean-app", "-rf"] {
        let output = Command::new(env!("CARGO_BIN_EXE_trash"))
            .args([option, "--audit"])
            .arg(fixture.root())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(fs::read(fixture.root().join("keep")).unwrap(), b"preserved");
    }
}

#[test]
fn an_audit_root_named_like_the_option_is_preserved_after_double_dash() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.0.join("--audit")).unwrap();
    let output = audit_command()
        .current_dir(&fixture.0)
        .args(["--json", "--", "--audit"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["total"]["entries"], 0);
    assert!(fixture.0.join("--audit").is_dir());
}

#[test]
fn special_metadata_files_are_not_read_or_blocked_on() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.root().join("loose")).unwrap();
    let path = fixture.root().join("loose/metadata.json");
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: path is NUL-terminated, and mkfifo is given ordinary permission bits.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let report = fixture.report();
    assert_eq!(group(&report, None)["other"], 1);
}

#[test]
fn oversized_metadata_is_unaffiliated() {
    let fixture = Fixture::new();
    fixture.run(
        "oversized",
        &serde_json::to_vec(&json!({"invoked_by":"codex", "padding": "x".repeat(1024 * 1024)}))
            .unwrap(),
    );
    fixture.file("oversized/payload/file", b"x");
    assert_eq!(group(&fixture.report(), None)["files"], 1);
}
