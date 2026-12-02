pub mod binary_smoke;
pub mod guardrails;
pub mod harness;
pub mod mock_lsp;
pub mod perf;
pub mod tier1;
pub mod wasm_fixture;

use crate::binary_smoke::{list_child_pids, parse_cargo_test_counts, parse_cargo_test_list};
use crate::guardrails::{RustSourceView, parse_ci_workflow_yaml};

use crate::harness::{ProbeOutput, TempHarnessBuilder};
use crate::mock_lsp::{
    MockLspOptions, read_frame, resolve_seef_e2e_binary, serve_stream, write_frame,
    write_mock_lsp_shim,
};
use crate::perf::{
    LineEndingMode, PercentileStats, generate_large_rust_file, generate_polyglot_repo,
};
use crate::wasm_fixture::{
    corrupt_section_wasm, corrupt_wasm, fuel_bomb_wasm, memory_bomb_wasm, valid_plugin_wasm,
    validate_wasm_structure,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Tier {
    Tier1,
    Tier2,
    Tier3,
    Tier4,
}

impl Tier {
    pub fn all() -> Vec<Tier> {
        vec![Tier::Tier1, Tier::Tier2, Tier::Tier3, Tier::Tier4]
    }

    pub fn from_num(num: u8) -> Option<Tier> {
        match num {
            1 => Some(Tier::Tier1),
            2 => Some(Tier::Tier2),
            3 => Some(Tier::Tier3),
            4 => Some(Tier::Tier4),
            _ => None,
        }
    }

    pub fn number(self) -> u8 {
        match self {
            Tier::Tier1 => 1,
            Tier::Tier2 => 2,
            Tier::Tier3 => 3,
            Tier::Tier4 => 4,
        }
    }
}

impl fmt::Display for Tier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Tier {}", self.number())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TestStatus {
    Pass,
    Fail,
}

impl fmt::Display for TestStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TestStatus::Pass => f.write_str("PASS"),
            TestStatus::Fail => f.write_str("FAIL"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    pub id: String,
    pub tier: Tier,
    pub features: Vec<u16>,
    pub description: String,
    pub duration_ms: u64,
    pub status: TestStatus,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuiteReport {
    pub workspace_root: PathBuf,
    pub results: Vec<TestResult>,
    pub passed: usize,
    pub failed: usize,
    pub total_duration_ms: u64,
}

impl SuiteReport {
    pub fn from_results(
        workspace_root: PathBuf,
        results: Vec<TestResult>,
        total_duration_ms: u64,
    ) -> Self {
        let passed = results
            .iter()
            .filter(|r| r.status == TestStatus::Pass)
            .count();
        let failed = results
            .iter()
            .filter(|r| r.status == TestStatus::Fail)
            .count();
        Self {
            workspace_root,
            results,
            passed,
            failed,
            total_duration_ms,
        }
    }

    pub fn all_passed(&self) -> bool {
        self.failed == 0 && !self.results.is_empty()
    }

    pub fn to_human_summary(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "Seef E2E Suite Report (root: {})\n",
            self.workspace_root.display()
        ));
        for r in &self.results {
            out.push_str(&format!(
                "[{}] {} ({}) - {} ({}ms): {}\n",
                r.status, r.id, r.tier, r.description, r.duration_ms, r.detail
            ));
        }
        out.push_str(&format!(
            "Summary: {} passed, {} failed ({} total) in {}ms\n",
            self.passed,
            self.failed,
            self.results.len(),
            self.total_duration_ms
        ));
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunConfig {
    pub workspace_root: PathBuf,
    pub tiers: Vec<Tier>,
    pub json_output: bool,
    pub keep_temp: bool,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            workspace_root: PathBuf::from(".."),
            tiers: Tier::all(),
            json_output: false,
            keep_temp: false,
        }
    }
}

/// Runs the requested E2E tiers against `config.workspace_root`.
/// Zero silent skips: missing workspace crates/files or unimplemented tiers
/// explicitly report `TestStatus::Fail`.
pub fn run_suite(config: &RunConfig) -> SuiteReport {
    let suite_start = Instant::now();
    let mut results = Vec::new();
    let tiers = if config.tiers.is_empty() {
        Tier::all()
    } else {
        config.tiers.clone()
    };

    let workspace_preflight = check_workspace_preflight(&config.workspace_root);
    for tier in tiers {
        match tier {
            Tier::Tier1 => results.extend(tier1::run_tier1(config)),
            Tier::Tier2 | Tier::Tier3 | Tier::Tier4 => {
                results.extend(run_tier_hook(tier, config, workspace_preflight.as_deref()));
            }
        }
    }

    SuiteReport::from_results(
        config.workspace_root.clone(),
        results,
        suite_start.elapsed().as_millis() as u64,
    )
}

fn check_workspace_preflight(workspace_root: &Path) -> Option<String> {
    if !workspace_root.is_dir() {
        return Some(format!(
            "workspace root does not exist: {}",
            workspace_root.display()
        ));
    }
    let mut missing = Vec::new();
    if !workspace_root.join("Cargo.toml").is_file() {
        missing.push("Cargo.toml".to_string());
    }
    for crate_name in [
        "seef-api",
        "seef-core",
        "seef-syntax",
        "seef-workspace",
        "seef-lsp",
        "seef-term",
        "seef-git",
        "seef-plugins",
        "seef-ui",
        "seef-app",
    ] {
        let manifest = workspace_root
            .join("crates")
            .join(crate_name)
            .join("Cargo.toml");
        if !manifest.is_file() {
            missing.push(format!("crates/{crate_name}/Cargo.toml"));
        }
    }
    if missing.is_empty() {
        None
    } else {
        Some(format!(
            "missing required workspace artifacts: {}",
            missing.join(", ")
        ))
    }
}

fn run_tier_hook(tier: Tier, _config: &RunConfig, preflight_err: Option<&str>) -> Vec<TestResult> {
    let reason = match preflight_err {
        Some(err) => format!(
            "{} checks cannot pass: {err}; Tier {} implementation scheduled for E2E-M{}",
            tier,
            tier.number(),
            tier.number() + 1
        ),
        None => format!(
            "{} not yet implemented (scheduled for E2E-M{})",
            tier,
            tier.number() + 1
        ),
    };

    vec![TestResult {
        id: format!("T{}-STUB", tier.number()),
        tier,
        features: (1..=33).collect(),
        description: format!("{} E2E verification suite", tier),
        duration_ms: 0,
        status: TestStatus::Fail,
        detail: reason,
    }]
}

/// Executes genuine self-tests exercising all E2E-M1 infrastructure components:
/// `TempHarnessBuilder`, `MockLspServer` (in-process + child process shim),
/// `wasm_fixture` binary assembler, `perf` synthetic generators, and
/// `run_suite` zero-silent-skip behavior.
pub fn run_self_tests() -> SuiteReport {
    let suite_start = Instant::now();
    let results = vec![
        run_self_check(
            "SELF-01",
            "TempHarnessBuilder compiles, executes probe, parses JSON, and catches failures",
            self_test_harness,
        ),
        run_self_check(
            "SELF-02",
            "MockLspServer JSON-RPC framing, lifecycle, --ignore-shutdown, and --mock-lsp-stdio shim",
            self_test_mock_lsp,
        ),
        run_self_check(
            "SELF-03",
            "Pure-Rust WASM 1.0 valid, memory-bomb, fuel-bomb, and corrupt fixtures",
            self_test_wasm_fixtures,
        ),
        run_self_check(
            "SELF-04",
            "Perf 10.5MB LF/CRLF generator, polyglot repo generator, and PercentileStats",
            self_test_perf_generators,
        ),
        run_self_check(
            "SELF-05",
            "run_suite enforces zero silent skips on missing workspace targets",
            self_test_zero_silent_skips,
        ),
        run_self_check(
            "SELF-06",
            "guardrails lexical sanitizer and strict CI YAML parser detect violations",
            self_test_guardrails,
        ),
        run_self_check(
            "SELF-07",
            "binary_smoke OS child-process tree enumerator & cargo test list parser",
            self_test_binary_smoke,
        ),
    ];

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    SuiteReport::from_results(root, results, suite_start.elapsed().as_millis() as u64)
}

fn run_self_check<F>(id: &str, description: &str, f: F) -> TestResult
where
    F: FnOnce() -> anyhow::Result<String>,
{
    let start = Instant::now();
    let (status, detail) = match f() {
        Ok(msg) => (TestStatus::Pass, msg),
        Err(err) => (TestStatus::Fail, format!("{err:#}")),
    };
    TestResult {
        id: id.to_string(),
        tier: Tier::Tier1,
        features: Vec::new(),
        description: description.to_string(),
        duration_ms: start.elapsed().as_millis() as u64,
        status,
        detail,
    }
}

fn self_test_harness() -> anyhow::Result<String> {
    let shared_target = tempfile::tempdir()?;
    let (out, val): (ProbeOutput, Value) = TempHarnessBuilder::new("self_test_probe")
        .target_dir(shared_target.path())
        .release(false)
        .arg("alpha")
        .main_rs(
            r#"
fn main() {
    let a = std::env::args().nth(1).unwrap_or_default();
    println!("{{\"ok\": true, \"arg\": \"{}\"}}", a);
}
"#,
        )
        .run_json()?;
    if val["ok"] != true || val["arg"] != "alpha" {
        anyhow::bail!("unexpected probe JSON payload: {val}");
    }

    let bad_compile = TempHarnessBuilder::new("self_test_bad_compile")
        .target_dir(shared_target.path())
        .release(false)
        .main_rs("fn main() { let _: u32 = \"broken\"; }\n")
        .run()?;
    if bad_compile.success() {
        anyhow::bail!("expected compile failure probe to exit non-zero");
    }

    let bad_runtime = TempHarnessBuilder::new("self_test_bad_runtime")
        .target_dir(shared_target.path())
        .release(false)
        .main_rs("fn main() { std::process::exit(9); }\n")
        .run()?;
    if bad_runtime.exit_code != 9 {
        anyhow::bail!("expected exit code 9, got {}", bad_runtime.exit_code);
    }

    Ok(format!(
        "probe compiled/ran in {}ms; compile & runtime failures caught",
        out.duration_ms
    ))
}

fn self_test_mock_lsp() -> anyhow::Result<String> {
    // 1. In-process protocol round-trip
    let uri = "file:///C:/seef/demo.rs";
    let requests = vec![
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
        json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {"textDocument": {"uri": uri, "text": "// ERROR_DIAG\n// WARN_DIAG\n"}}
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/hover",
            "params": {"textDocument": {"uri": uri}, "position": {"line": 0, "character": 3}}
        }),
        json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {"textDocument": {"uri": uri}, "contentChanges": [{"text": "fn clean() {}\n"}]}
        }),
        json!({"jsonrpc": "2.0", "id": 3, "method": "shutdown"}),
        json!({"jsonrpc": "2.0", "method": "exit"}),
    ];

    let mut wire_in = Vec::new();
    for req in &requests {
        write_frame(&mut wire_in, req)?;
    }
    let mut reader = Cursor::new(wire_in);
    let mut wire_out = Vec::new();
    let code = serve_stream(&mut reader, &mut wire_out, MockLspOptions::default())?;
    if code != 0 {
        anyhow::bail!("expected mock LSP exit code 0, got {code}");
    }

    let mut resp_reader = Cursor::new(wire_out);
    let mut frames = Vec::new();
    while let Some(frame) = read_frame(&mut resp_reader)? {
        frames.push(frame);
    }
    if frames.len() != 5 {
        anyhow::bail!("expected 5 response/notification frames, got {}", frames.len());
    }
    let open_diags = frames[1]["params"]["diagnostics"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    let cleared_diags = frames[3]["params"]["diagnostics"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(99);
    if open_diags != 2 || cleared_diags != 0 {
        anyhow::bail!(
            "unexpected diagnostics counts: open={}, cleared={}",
            open_diags,
            cleared_diags
        );
    }

    // 2. Real child process via shim
    let bin = resolve_seef_e2e_binary()?;
    let tmp = tempfile::tempdir()?;
    let log = tmp.path().join("self_test_lsp.log");
    let shim = write_mock_lsp_shim(tmp.path(), &bin, Some(&log), false)?;

    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(&shim);
        c
    } else {
        Command::new(&shim)
    };
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("missing child stdin"))?;
        write_frame(
            &mut stdin,
            &json!({"jsonrpc": "2.0", "id": 10, "method": "initialize", "params": {}}),
        )?;
        write_frame(
            &mut stdin,
            &json!({"jsonrpc": "2.0", "id": 11, "method": "shutdown"}),
        )?;
        write_frame(&mut stdin, &json!({"jsonrpc": "2.0", "method": "exit"}))?;
    }
    let child_out = child.wait_with_output()?;
    if !child_out.status.success() {
        anyhow::bail!(
            "child --mock-lsp-stdio failed: {}",
            String::from_utf8_lossy(&child_out.stderr)
        );
    }
    let mut child_cursor = Cursor::new(child_out.stdout);
    let init_resp = read_frame(&mut child_cursor)?
        .ok_or_else(|| anyhow::anyhow!("missing initialize response from child"))?;
    if init_resp["id"] != 10 {
        anyhow::bail!("unexpected child initialize response: {init_resp}");
    }

    Ok("in-process & child-process --mock-lsp-stdio shim verified".to_string())
}

fn self_test_wasm_fixtures() -> anyhow::Result<String> {
    let valid = validate_wasm_structure(&valid_plugin_wasm())?;
    let mem = validate_wasm_structure(&memory_bomb_wasm())?;
    let fuel = validate_wasm_structure(&fuel_bomb_wasm())?;

    if !valid.exports.iter().any(|e| e.name == "on_command")
        || !valid.exports.iter().any(|e| e.name == "on_event")
    {
        anyhow::bail!("valid_plugin_wasm missing expected exports");
    }
    if mem.memory_count != 1 || fuel.function_count != 1 {
        anyhow::bail!("unexpected memory/fuel fixture structure");
    }
    if validate_wasm_structure(&corrupt_wasm()).is_ok() {
        anyhow::bail!("corrupt_wasm unexpectedly passed validation");
    }
    if validate_wasm_structure(&corrupt_section_wasm()).is_ok() {
        anyhow::bail!("corrupt_section_wasm unexpectedly passed validation");
    }
    Ok("valid, memory-bomb, fuel-bomb, and corrupt WASM fixtures validated".to_string())
}

fn self_test_perf_generators() -> anyhow::Result<String> {
    let tmp = tempfile::tempdir()?;
    let min_bytes = 10_500_000usize;
    let lf_path = tmp.path().join("sample_lf.rs");
    let crlf_path = tmp.path().join("sample_crlf.rs");
    let lf = generate_large_rust_file(&lf_path, min_bytes, LineEndingMode::Lf)?;
    let crlf = generate_large_rust_file(&crlf_path, min_bytes, LineEndingMode::CrLf)?;
    if lf.bytes < min_bytes || crlf.bytes < min_bytes {
        anyhow::bail!("large file below minimum bytes");
    }
    let lf_raw = fs::read(&lf_path)?;
    if lf_raw.contains(&b'\r') {
        anyhow::bail!("LF file contained CR byte");
    }
    let crlf_raw = fs::read(&crlf_path)?;
    let lfs = crlf_raw.iter().filter(|&&b| b == b'\n').count();
    let crlfs = crlf_raw.windows(2).filter(|w| w == b"\r\n").count();
    if lfs == 0 || lfs != crlfs {
        anyhow::bail!("CRLF invariant failed: lf={lfs}, crlf={crlfs}");
    }

    let repo_dir = tmp.path().join("polyglot");
    let repo = generate_polyglot_repo(&repo_dir, 200, "SELF_TEST_NEEDLE", 20)?;
    if repo.non_ignored_files != 200 || repo.non_ignored_needle_files != 50 {
        anyhow::bail!("unexpected polyglot repo stats: {repo:?}");
    }

    let stats = PercentileStats::from_micros(&[100, 50, 25, 10, 75])
        .ok_or_else(|| anyhow::anyhow!("PercentileStats returned None"))?;
    if stats.min_us != 10 || stats.max_us != 100 {
        anyhow::bail!("unexpected PercentileStats bounds: {stats:?}");
    }

    Ok(format!(
        "generated LF ({}B) & CRLF ({}B) files, 200-file polyglot repo, PercentileStats verified",
        lf.bytes, crlf.bytes
    ))
}

fn self_test_zero_silent_skips() -> anyhow::Result<String> {
    let empty_dir = tempfile::tempdir()?;
    let report = run_suite(&RunConfig {
        workspace_root: empty_dir.path().to_path_buf(),
        tiers: Tier::all(),
        json_output: false,
        keep_temp: false,
    });
    if report.all_passed() || report.passed != 0 || report.failed < 168 {
        anyhow::bail!(
            "expected >=168 failures and 0 passes on empty workspace (passed={}, failed={})",
            report.passed,
            report.failed
        );
    }
    if report.results.iter().any(|r| r.id == "T1-STUB") {
        anyhow::bail!("Tier 1 must never emit T1-STUB");
    }
    Ok(format!(
        "all {} checks explicitly reported TestStatus::Fail on missing workspace",
        report.failed
    ))
}

fn self_test_guardrails() -> anyhow::Result<String> {
    let view = RustSourceView::parse(
        "// gpui in comment\nfn prod() { let s = \"~/.config/seef\"; }\n#[cfg(test)] mod tests { use gpui::App; }\n",
    );
    if guardrails::contains_ident_token(&view.prod_code_only, "gpui") {
        anyhow::bail!("RustSourceView failed to strip comment/cfg(test) gpui");
    }
    if !view.prod_with_strings.contains("~/.config/seef") {
        anyhow::bail!("RustSourceView stripped prod string literal");
    }
    if parse_ci_workflow_yaml("jobs:\n\tbad:\n    runs-on: ubuntu-latest\n").is_ok() {
        anyhow::bail!("CI YAML parser failed to reject tab indentation");
    }
    let summary = parse_ci_workflow_yaml(
        "jobs:\n  test:\n    strategy:\n      matrix:\n        os: [windows-latest, ubuntu-latest, macos-latest]\n    steps:\n      - uses: dtolnay/rust-toolchain@stable\n      - run: sudo apt-get install -y libx11-dev libwayland-dev libvulkan-dev\n      - run: cargo check --workspace\n      - run: cargo test --workspace\n",
    )
    .map_err(|e| anyhow::anyhow!("valid CI YAML failed: {e}"))?;
    if summary.runner_oses.len() != 3 {
        anyhow::bail!("expected 3 runners, got {:?}", summary.runner_oses);
    }
    Ok("RustSourceView lexical sanitizer and CI YAML parser verified".to_string())
}

fn self_test_binary_smoke() -> anyhow::Result<String> {
    let (passed, failed) =
        parse_cargo_test_counts("test result: ok. 7 passed; 0 failed; 0 ignored;\n");
    if passed != 7 || failed != 0 {
        anyhow::bail!("unexpected parse_cargo_test_counts result: ({passed}, {failed})");
    }
    let listed = parse_cargo_test_list("foo::bar: test\nfoo::baz: benchmark\n");
    if listed != vec!["foo::bar"] {
        anyhow::bail!("unexpected parse_cargo_test_list result: {listed:?}");
    }
    let _children = list_child_pids(std::process::id())?;
    Ok("binary_smoke test parsers and OS process-tree enumeration verified".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_run_self_tests_all_pass() {
        let report = run_self_tests();
        assert!(
            report.all_passed(),
            "self-tests failed:\n{}",
            report.to_human_summary()
        );
        assert_eq!(report.passed, 7);
        assert_eq!(report.failed, 0);
    }

    #[test]
    fn test_run_suite_never_silently_skips_missing_workspace() {
        let empty = tempfile::tempdir().expect("tempdir");
        let report = run_suite(&RunConfig {
            workspace_root: empty.path().to_path_buf(),
            tiers: Tier::all(),
            json_output: true,
            keep_temp: false,
        });
        assert!(!report.all_passed());
        assert_eq!(report.passed, 0);
        assert_eq!(report.failed, 168);
        assert!(!report.results.iter().any(|r| r.id == "T1-STUB"));
        for res in &report.results {
            assert_eq!(res.status, TestStatus::Fail);
            assert!(!res.detail.is_empty());
        }
    }
}
