use anyhow::Result;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::guardrails::OPTIONAL_APP_FEATURES;
use crate::harness::resolve_cargo_executable;
use crate::mock_lsp::{resolve_seef_e2e_binary, write_mock_lsp_shim};

pub const MINIMAL_BINARY_MAX_BYTES: u64 = 52_428_800; // 50 MiB

#[derive(Debug, Clone)]
pub struct CommandOutcome {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
}

impl CommandOutcome {
    pub fn success(&self) -> bool {
        self.exit_code == 0
    }

    pub fn combined_output(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }

    pub fn contains_panic_marker(&self) -> bool {
        let combined = self.combined_output();
        combined.contains("panicked at") || combined.contains("RUST_BACKTRACE")
    }
}

#[derive(Debug, Clone)]
pub struct CrateTestReport {
    pub crate_name: String,
    pub manifest_exists: bool,
    pub test_run: Option<CommandOutcome>,
    pub passed_count: usize,
    pub failed_count: usize,
    pub listed_tests: Vec<String>,
    pub error: Option<String>,
}

impl CrateTestReport {
    pub fn passed_non_empty(&self) -> Result<(), String> {
        if let Some(err) = &self.error {
            return Err(err.clone());
        }
        if !self.manifest_exists {
            return Err(format!(
                "missing crate manifest crates/{}/Cargo.toml",
                self.crate_name
            ));
        }
        let run = self
            .test_run
            .as_ref()
            .ok_or_else(|| format!("no test run recorded for {}", self.crate_name))?;
        if !run.success() {
            return Err(format!(
                "cargo test -p {} failed (exit {}): {}",
                self.crate_name,
                run.exit_code,
                truncate_diag(&run.combined_output(), 600)
            ));
        }
        if self.failed_count > 0 {
            return Err(format!(
                "cargo test -p {} had {} failing tests",
                self.crate_name, self.failed_count
            ));
        }
        if self.passed_count == 0 {
            return Err(format!(
                "cargo test -p {} executed 0 tests (zero tests is not valid coverage)",
                self.crate_name
            ));
        }
        Ok(())
    }

    pub fn require_domain_test(&self, keyword_groups: &[&[&str]]) -> Result<String, String> {
        self.passed_non_empty()?;
        if keyword_groups.is_empty() {
            return Ok(format!(
                "{}: {} tests passed",
                self.crate_name, self.passed_count
            ));
        }

        for test_name in &self.listed_tests {
            let lower = test_name.to_ascii_lowercase();
            for group in keyword_groups {
                if group
                    .iter()
                    .all(|kw| lower.contains(&kw.to_ascii_lowercase()))
                {
                    return Ok(format!(
                        "{}: matched test '{}' ({} total passed)",
                        self.crate_name, test_name, self.passed_count
                    ));
                }
            }
        }

        let patterns: Vec<String> = keyword_groups
            .iter()
            .map(|g| format!("[{}]", g.join(" + ")))
            .collect();
        Err(format!(
            "cargo test -p {} -- --list ({} tests) has no test matching {}; listed: {:?}",
            self.crate_name,
            self.listed_tests.len(),
            patterns.join(" OR "),
            self.listed_tests.iter().take(12).collect::<Vec<_>>()
        ))
    }
}

pub struct SmokeContext {
    pub workspace_root: PathBuf,
    cargo_check_workspace: Mutex<Option<Result<String, String>>>,
    cargo_test_workspace: Mutex<Option<Result<String, String>>>,
    cargo_clippy_workspace: Mutex<Option<Result<String, String>>>,
    crate_reports: Mutex<BTreeMap<String, CrateTestReport>>,
    single_feature_matrix: Mutex<Option<Result<String, String>>>,
    minimal_check: Mutex<Option<Result<String, String>>>,
    forkability_subsets: Mutex<Option<Result<String, String>>>,
    minimal_release: Mutex<Option<Result<(PathBuf, u64), String>>>,
    debug_binary: Mutex<Option<Result<PathBuf, String>>>,
}

impl SmokeContext {
    pub fn new(workspace_root: &Path) -> Self {
        Self {
            workspace_root: workspace_root.to_path_buf(),
            cargo_check_workspace: Mutex::new(None),
            cargo_test_workspace: Mutex::new(None),
            cargo_clippy_workspace: Mutex::new(None),
            crate_reports: Mutex::new(BTreeMap::new()),
            single_feature_matrix: Mutex::new(None),
            minimal_check: Mutex::new(None),
            forkability_subsets: Mutex::new(None),
            minimal_release: Mutex::new(None),
            debug_binary: Mutex::new(None),
        }
    }

    fn root_manifest(&self) -> Result<PathBuf, String> {
        let m = self.workspace_root.join("Cargo.toml");
        if !m.is_file() {
            return Err(format!("missing workspace Cargo.toml at {}", m.display()));
        }
        Ok(m)
    }

    pub fn run_cargo_check_workspace(&self) -> Result<String, String> {
        let mut guard = self.cargo_check_workspace.lock().expect("mutex poisoned");
        if let Some(cached) = guard.as_ref() {
            return cached.clone();
        }
        let res = (|| {
            let manifest = self.root_manifest()?;
            let out = run_cargo(&["check", "--manifest-path"], &manifest, &["--workspace"])?;
            if out.success() {
                Ok(format!("cargo check --workspace exited 0 in {}ms", out.duration_ms))
            } else {
                Err(format!(
                    "cargo check --workspace failed (exit {}): {}",
                    out.exit_code,
                    truncate_diag(&out.combined_output(), 600)
                ))
            }
        })();
        *guard = Some(res.clone());
        res
    }

    pub fn run_cargo_test_workspace(&self) -> Result<String, String> {
        let mut guard = self.cargo_test_workspace.lock().expect("mutex poisoned");
        if let Some(cached) = guard.as_ref() {
            return cached.clone();
        }
        let res = (|| {
            let manifest = self.root_manifest()?;
            let out = run_cargo(&["test", "--manifest-path"], &manifest, &["--workspace"])?;
            if out.success() {
                let (passed, failed) = parse_cargo_test_counts(&out.stdout);
                if failed > 0 || passed == 0 {
                    return Err(format!(
                        "cargo test --workspace reported passed={passed}, failed={failed}"
                    ));
                }
                Ok(format!(
                    "cargo test --workspace passed ({passed} tests in {}ms)",
                    out.duration_ms
                ))
            } else {
                Err(format!(
                    "cargo test --workspace failed (exit {}): {}",
                    out.exit_code,
                    truncate_diag(&out.combined_output(), 600)
                ))
            }
        })();
        *guard = Some(res.clone());
        res
    }

    pub fn run_cargo_clippy_workspace(&self) -> Result<String, String> {
        let mut guard = self.cargo_clippy_workspace.lock().expect("mutex poisoned");
        if let Some(cached) = guard.as_ref() {
            return cached.clone();
        }
        let res = (|| {
            let manifest = self.root_manifest()?;
            let out = run_cargo(
                &["clippy", "--manifest-path"],
                &manifest,
                &["--workspace", "--all-targets"],
            )?;
            if out.success() {
                Ok(format!(
                    "cargo clippy --workspace --all-targets exited 0 in {}ms",
                    out.duration_ms
                ))
            } else {
                Err(format!(
                    "cargo clippy --workspace --all-targets failed (exit {}): {}",
                    out.exit_code,
                    truncate_diag(&out.combined_output(), 600)
                ))
            }
        })();
        *guard = Some(res.clone());
        res
    }

    pub fn run_crate_tests_with_list(&self, crate_name: &str) -> CrateTestReport {
        {
            let guard = self.crate_reports.lock().expect("mutex poisoned");
            if let Some(cached) = guard.get(crate_name) {
                return cached.clone();
            }
        }

        let report = self.execute_crate_tests_with_list(crate_name);
        let mut guard = self.crate_reports.lock().expect("mutex poisoned");
        guard.insert(crate_name.to_string(), report.clone());
        report
    }

    fn execute_crate_tests_with_list(&self, crate_name: &str) -> CrateTestReport {
        let root_manifest = match self.root_manifest() {
            Ok(m) => m,
            Err(err) => {
                return CrateTestReport {
                    crate_name: crate_name.to_string(),
                    manifest_exists: false,
                    test_run: None,
                    passed_count: 0,
                    failed_count: 0,
                    listed_tests: Vec::new(),
                    error: Some(err),
                };
            }
        };

        let crate_manifest = self
            .workspace_root
            .join("crates")
            .join(crate_name)
            .join("Cargo.toml");
        if !crate_manifest.is_file() {
            return CrateTestReport {
                crate_name: crate_name.to_string(),
                manifest_exists: false,
                test_run: None,
                passed_count: 0,
                failed_count: 0,
                listed_tests: Vec::new(),
                error: Some(format!(
                    "missing crate manifest crates/{crate_name}/Cargo.toml"
                )),
            };
        }

        let test_out = match run_cargo(&["test", "--manifest-path"], &root_manifest, &["-p", crate_name])
        {
            Ok(o) => o,
            Err(err) => {
                return CrateTestReport {
                    crate_name: crate_name.to_string(),
                    manifest_exists: true,
                    test_run: None,
                    passed_count: 0,
                    failed_count: 0,
                    listed_tests: Vec::new(),
                    error: Some(err),
                };
            }
        };

        let (passed_count, failed_count) = parse_cargo_test_counts(&test_out.stdout);
        let mut listed_tests = Vec::new();
        let mut error = None;

        if test_out.success() {
            match run_cargo(
                &["test", "--manifest-path"],
                &root_manifest,
                &["-p", crate_name, "--", "--list"],
            ) {
                Ok(list_out) if list_out.success() => {
                    listed_tests = parse_cargo_test_list(&list_out.stdout);
                }
                Ok(list_out) => {
                    error = Some(format!(
                        "cargo test -p {crate_name} -- --list failed: {}",
                        truncate_diag(&list_out.combined_output(), 400)
                    ));
                }
                Err(e) => error = Some(e),
            }
        }

        CrateTestReport {
            crate_name: crate_name.to_string(),
            manifest_exists: true,
            test_run: Some(test_out),
            passed_count,
            failed_count,
            listed_tests,
            error,
        }
    }

    fn read_app_features(&self) -> Result<(PathBuf, BTreeMap<String, Vec<String>>), String> {
        let root_manifest = self.root_manifest()?;
        let app_manifest = self.workspace_root.join("crates/seef-app/Cargo.toml");
        if !app_manifest.is_file() {
            return Err(format!("missing {}", app_manifest.display()));
        }
        let raw = fs::read_to_string(&app_manifest)
            .map_err(|e| format!("failed to read {}: {e}", app_manifest.display()))?;
        let parsed: toml::Value =
            toml::from_str(&raw).map_err(|e| format!("invalid TOML in seef-app: {e}"))?;
        let table = parsed
            .get("features")
            .and_then(toml::Value::as_table)
            .ok_or_else(|| "crates/seef-app/Cargo.toml missing [features]".to_string())?;

        let mut map = BTreeMap::new();
        for (k, v) in table {
            let vals = v
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(toml::Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            map.insert(k.clone(), vals);
        }

        for req in ["default", "minimal"]
            .into_iter()
            .chain(OPTIONAL_APP_FEATURES.iter().copied())
        {
            if !map.contains_key(req) {
                return Err(format!(
                    "crates/seef-app/Cargo.toml missing required feature flag '{req}'"
                ));
            }
        }

        Ok((root_manifest, map))
    }

    pub fn check_minimal_cargo_check(&self) -> Result<String, String> {
        let mut guard = self.minimal_check.lock().expect("mutex poisoned");
        if let Some(cached) = guard.as_ref() {
            return cached.clone();
        }
        let res = (|| {
            let (root_manifest, features) = self.read_app_features()?;
            let minimal: BTreeSet<&str> = features
                .get("minimal")
                .map(|v| v.iter().map(String::as_str).collect())
                .unwrap_or_default();
            for req in ["gui-gpui", "syntax", "workspace"] {
                if !minimal.contains(req) {
                    return Err(format!(
                        "seef-app [features].minimal must include '{req}'"
                    ));
                }
            }
            for excl in ["lsp", "terminal", "git", "plugins"] {
                if minimal.contains(excl) {
                    return Err(format!(
                        "seef-app [features].minimal must NOT include '{excl}'"
                    ));
                }
            }

            let out = run_cargo(
                &["check", "--manifest-path"],
                &root_manifest,
                &["-p", "seef-app", "--no-default-features", "--features", "minimal"],
            )?;
            if out.success() {
                Ok(format!(
                    "minimal feature cargo check exited 0 in {}ms",
                    out.duration_ms
                ))
            } else {
                Err(format!(
                    "minimal cargo check failed: {}",
                    truncate_diag(&out.combined_output(), 600)
                ))
            }
        })();
        *guard = Some(res.clone());
        res
    }

    pub fn check_single_feature_disable_matrix(&self) -> Result<String, String> {
        let mut guard = self.single_feature_matrix.lock().expect("mutex poisoned");
        if let Some(cached) = guard.as_ref() {
            return cached.clone();
        }
        let res = (|| {
            let (root_manifest, _) = self.read_app_features()?;
            for disabled in OPTIONAL_APP_FEATURES {
                let enabled: Vec<&str> = OPTIONAL_APP_FEATURES
                    .iter()
                    .copied()
                    .filter(|&f| f != disabled)
                    .collect();
                let csv = enabled.join(",");
                let out = run_cargo(
                    &["check", "--manifest-path"],
                    &root_manifest,
                    &["-p", "seef-app", "--no-default-features", "--features", &csv],
                )?;
                if !out.success() {
                    return Err(format!(
                        "disabling '{disabled}' failed cargo check: {}",
                        truncate_diag(&out.combined_output(), 500)
                    ));
                }
            }
            Ok(format!(
                "all {} single-feature-disable builds passed cargo check",
                OPTIONAL_APP_FEATURES.len()
            ))
        })();
        *guard = Some(res.clone());
        res
    }

    pub fn check_forkability_subsets(&self) -> Result<String, String> {
        let mut guard = self.forkability_subsets.lock().expect("mutex poisoned");
        if let Some(cached) = guard.as_ref() {
            return cached.clone();
        }
        let res = (|| {
            let (root_manifest, _) = self.read_app_features()?;
            for subset in ["gui-gpui", "syntax,workspace", ""] {
                let args: Vec<&str> = if subset.is_empty() {
                    vec!["-p", "seef-app", "--no-default-features"]
                } else {
                    vec![
                        "-p",
                        "seef-app",
                        "--no-default-features",
                        "--features",
                        subset,
                    ]
                };
                let out = run_cargo(&["check", "--manifest-path"], &root_manifest, &args)?;
                if !out.success() {
                    return Err(format!(
                        "forkability subset '{subset}' failed cargo check: {}",
                        truncate_diag(&out.combined_output(), 500)
                    ));
                }
            }
            Ok("forkability subsets (gui-gpui, syntax+workspace, headless) passed".to_string())
        })();
        *guard = Some(res.clone());
        res
    }

    pub fn check_minimal_release_size(&self) -> Result<String, String> {
        let mut guard = self.minimal_release.lock().expect("mutex poisoned");
        if let Some((path, bytes)) = guard.as_ref().and_then(|r| r.as_ref().ok()) {
            return Ok(format!(
                "minimal release binary {} is {} bytes ({:.2} MiB < 50 MiB)",
                path.display(),
                bytes,
                (*bytes as f64) / (1024.0 * 1024.0)
            ));
        }
        if let Some(Err(e)) = guard.as_ref() {
            return Err(e.clone());
        }

        let res = (|| {
            let (root_manifest, features) = self.read_app_features()?;
            let minimal: BTreeSet<&str> = features
                .get("minimal")
                .map(|v| v.iter().map(String::as_str).collect())
                .unwrap_or_default();
            for req in ["gui-gpui", "syntax", "workspace"] {
                if !minimal.contains(req) {
                    return Err(format!(
                        "seef-app [features].minimal must include '{req}' for release size check"
                    ));
                }
            }

            let out = run_cargo(
                &["build", "--manifest-path"],
                &root_manifest,
                &[
                    "--release",
                    "-p",
                    "seef-app",
                    "--no-default-features",
                    "--features",
                    "minimal",
                ],
            )?;
            if !out.success() {
                return Err(format!(
                    "minimal release build failed: {}",
                    truncate_diag(&out.combined_output(), 600)
                ));
            }

            let target_dir = resolve_target_dir(&self.workspace_root, &root_manifest);
            let bin = resolve_seef_binary(&target_dir, "release")?;
            let bytes = fs::metadata(&bin)
                .map_err(|e| format!("failed to stat {}: {e}", bin.display()))?
                .len();
            if bytes >= MINIMAL_BINARY_MAX_BYTES {
                return Err(format!(
                    "minimal release binary {} is {} bytes ({:.2} MiB >= 50 MiB limit)",
                    bin.display(),
                    bytes,
                    (bytes as f64) / (1024.0 * 1024.0)
                ));
            }
            Ok((bin, bytes))
        })();

        *guard = Some(res.clone());
        match res {
            Ok((path, bytes)) => Ok(format!(
                "minimal release binary {} is {} bytes ({:.2} MiB < 50 MiB)",
                path.display(),
                bytes,
                (bytes as f64) / (1024.0 * 1024.0)
            )),
            Err(e) => Err(e),
        }
    }

    pub fn ensure_debug_seef_binary(&self) -> Result<PathBuf, String> {
        let mut guard = self.debug_binary.lock().expect("mutex poisoned");
        if let Some(cached) = guard.as_ref() {
            return cached.clone();
        }
        let res = (|| {
            let root_manifest = self.root_manifest()?;
            let out = run_cargo(
                &["build", "--manifest-path"],
                &root_manifest,
                &["-p", "seef-app"],
            )?;
            if !out.success() {
                return Err(format!(
                    "cargo build -p seef-app failed: {}",
                    truncate_diag(&out.combined_output(), 600)
                ));
            }
            let target_dir = resolve_target_dir(&self.workspace_root, &root_manifest);
            resolve_seef_binary(&target_dir, "debug")
        })();
        *guard = Some(res.clone());
        res
    }

    pub fn run_cli_help(&self) -> Result<String, String> {
        let bin = self.ensure_debug_seef_binary()?;
        let out = run_binary(&bin, &["--help"], &[])?;
        if !out.success() {
            return Err(format!("seef --help exited {}", out.exit_code));
        }
        if out.stdout.trim().is_empty() {
            return Err("seef --help produced empty stdout".to_string());
        }
        if out.contains_panic_marker() {
            return Err(format!("seef --help panicked: {}", out.combined_output()));
        }
        Ok("seef --help exited 0 cleanly".to_string())
    }

    pub fn run_cli_smoke_workspace(&self) -> Result<String, String> {
        let bin = self.ensure_debug_seef_binary()?;
        let ws = create_smoke_temp_workspace()
            .map_err(|e| format!("failed to create smoke workspace: {e}"))?;
        let ws_str = ws.path().to_string_lossy().into_owned();
        let out = run_binary(&bin, &["--smoke-check", &ws_str], &[])?;
        if !out.success() || out.contains_panic_marker() {
            return Err(format!(
                "seef --smoke-check <ws> failed (exit {}): {}",
                out.exit_code,
                truncate_diag(&out.combined_output(), 500)
            ));
        }
        Ok("seef --smoke-check <workspace> exited 0 with zero panics".to_string())
    }

    pub fn run_cli_smoke_target_line(&self) -> Result<String, String> {
        let bin = self.ensure_debug_seef_binary()?;
        let ws = create_smoke_temp_workspace()
            .map_err(|e| format!("failed to create smoke workspace: {e}"))?;
        let target_line = format!("{}:42", ws.path().join("main.rs").display());
        let out1 = run_binary(&bin, &["--smoke-check", &target_line], &[])?;
        if !out1.success() || out1.contains_panic_marker() {
            return Err(format!(
                "seef --smoke-check main.rs:42 failed (exit {}): {}",
                out1.exit_code,
                truncate_diag(&out1.combined_output(), 500)
            ));
        }
        let readme = ws.path().join("README.md").to_string_lossy().into_owned();
        let out2 = run_binary(&bin, &["--smoke-check", &readme], &[])?;
        if !out2.success() || out2.contains_panic_marker() {
            return Err(format!(
                "seef --smoke-check README.md failed (exit {}): {}",
                out2.exit_code,
                truncate_diag(&out2.combined_output(), 500)
            ));
        }
        Ok("seef --smoke-check main.rs:42 and README.md exited 0 cleanly".to_string())
    }

    pub fn run_cli_zero_child_processes_and_sentinel(&self) -> Result<String, String> {
        let bin = self.ensure_debug_seef_binary()?;
        let ws = create_smoke_temp_workspace()
            .map_err(|e| format!("failed to create smoke workspace: {e}"))?;
        let sentinel_dir = tempfile::tempdir()
            .map_err(|e| format!("failed to create sentinel dir: {e}"))?;
        let sentinel_log = sentinel_dir.path().join("eager_lsp_spawn.log");

        let e2e_bin = resolve_seef_e2e_binary()
            .map_err(|e| format!("failed to locate seef-e2e for sentinel shim: {e}"))?;
        write_named_mock_lsp_shims(sentinel_dir.path(), &e2e_bin, &sentinel_log)
            .map_err(|e| format!("failed to write sentinel shims: {e}"))?;

        let new_path = prepend_path_dir(sentinel_dir.path())
            .map_err(|e| format!("failed to build sentinel PATH: {e}"))?;

        let ws_str = ws.path().to_string_lossy().into_owned();
        let out = run_binary(
            &bin,
            &["--smoke-check", &ws_str],
            &[(OsString::from("PATH"), new_path.clone())],
        )?;
        if !out.success() || out.contains_panic_marker() {
            return Err(format!(
                "seef --smoke-check failed under sentinel PATH: {}",
                truncate_diag(&out.combined_output(), 400)
            ));
        }
        if sentinel_log.exists() {
            return Err(format!(
                "eager LSP server spawned at startup! sentinel log created at {}",
                sentinel_log.display()
            ));
        }

        // Spawn `seef --smoke-check <ws>` and check OS process tree has 0 child processes.
        let child = Command::new(&bin)
            .arg("--smoke-check")
            .arg(&ws_str)
            .env("PATH", &new_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to spawn {}: {e}", bin.display()))?;

        let child_pid = child.id();
        let immediate = list_child_pids(child_pid).unwrap_or_default();
        std::thread::sleep(Duration::from_millis(50));
        let later = list_child_pids(child_pid).unwrap_or_default();
        let output = child
            .wait_with_output()
            .map_err(|e| format!("failed waiting for seef child: {e}"))?;

        if !immediate.is_empty() || !later.is_empty() {
            return Err(format!(
                "seef spawned unexpected child PIDs at startup (immediate={immediate:?}, later={later:?})"
            ));
        }
        if !output.status.success() {
            return Err(format!(
                "seef startup exited {} under sentinel PATH",
                output.status.code().unwrap_or(-1)
            ));
        }
        if sentinel_log.exists() {
            return Err("eager LSP shim triggered during startup".to_string());
        }

        Ok("0 child processes & 0 eager LSP spawns verified via OS process tree + sentinel PATH".to_string())
    }
}

fn create_smoke_temp_workspace() -> Result<tempfile::TempDir> {
    let ws = tempfile::tempdir()?;
    fs::write(ws.path().join("README.md"), "# Seef Smoke\n")?;
    let mut main_rs = String::new();
    for i in 1..=50 {
        main_rs.push_str(&format!("fn line_{i}() {{}}\n"));
    }
    fs::write(ws.path().join("main.rs"), main_rs)?;
    fs::write(ws.path().join("app.ts"), "export const x: number = 1;\n")?;
    fs::write(ws.path().join("script.py"), "def hello():\n    return 1\n")?;
    fs::write(ws.path().join("util.c"), "int main(void) { return 0; }\n")?;
    Ok(ws)
}

fn write_named_mock_lsp_shims(dir: &Path, seef_e2e_bin: &Path, log_path: &Path) -> Result<()> {
    let base_shim = write_mock_lsp_shim(dir, seef_e2e_bin, Some(log_path), false)?;
    let content = fs::read(&base_shim)?;
    let names = if cfg!(windows) {
        vec![
            "rust-analyzer.cmd",
            "typescript-language-server.cmd",
            "pyright-langserver.cmd",
            "clangd.cmd",
        ]
    } else {
        vec![
            "rust-analyzer",
            "typescript-language-server",
            "pyright-langserver",
            "clangd",
        ]
    };
    for name in names {
        let target = dir.join(name);
        fs::write(&target, &content)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&target)?.permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&target, perms)?;
        }
    }
    Ok(())
}

fn prepend_path_dir(dir: &Path) -> Result<OsString> {
    let mut paths = vec![dir.to_path_buf()];
    if let Some(existing) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&existing));
    }
    Ok(std::env::join_paths(paths)?)
}

fn run_cargo(
    prefix: &[&str],
    manifest_path: &Path,
    suffix: &[&str],
) -> Result<CommandOutcome, String> {
    let cargo = resolve_cargo_executable();
    let mut cmd = Command::new(&cargo);
    cmd.args(prefix).arg(manifest_path).args(suffix);
    let start = Instant::now();
    let out = cmd
        .output()
        .map_err(|e| format!("failed to run cargo: {e}"))?;
    Ok(CommandOutcome {
        exit_code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        duration_ms: start.elapsed().as_millis() as u64,
    })
}

fn run_binary(
    bin: &Path,
    args: &[&str],
    envs: &[(OsString, OsString)],
) -> Result<CommandOutcome, String> {
    let mut cmd = Command::new(bin);
    cmd.args(args).stdin(Stdio::null());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let start = Instant::now();
    let out = cmd
        .output()
        .map_err(|e| format!("failed to execute {}: {e}", bin.display()))?;
    Ok(CommandOutcome {
        exit_code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        duration_ms: start.elapsed().as_millis() as u64,
    })
}

fn resolve_target_dir(workspace_root: &Path, root_manifest: &Path) -> PathBuf {
    if let Some(dir) = std::env::var_os("CARGO_TARGET_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    let cargo = resolve_cargo_executable();
    if let Ok(out) = Command::new(&cargo)
        .args(["metadata", "--no-deps", "--format-version", "1", "--manifest-path"])
        .arg(root_manifest)
        .output()
        && out.status.success()
        && let Ok(val) = serde_json::from_slice::<Value>(&out.stdout)
        && let Some(td) = val.get("target_directory").and_then(Value::as_str)
    {
        return PathBuf::from(td);
    }
    workspace_root.join("target")
}

fn resolve_seef_binary(target_dir: &Path, profile: &str) -> Result<PathBuf, String> {
    let dir = target_dir.join(profile);
    let candidates = if cfg!(windows) {
        ["seef.exe", "seef-app.exe"]
    } else {
        ["seef", "seef-app"]
    };
    for name in candidates {
        let p = dir.join(name);
        if p.is_file() {
            return Ok(p);
        }
    }
    Err(format!(
        "built binary not found in {} (checked {:?})",
        dir.display(),
        candidates
    ))
}

pub fn parse_cargo_test_counts(stdout: &str) -> (usize, usize) {
    let mut passed_total = 0usize;
    let mut failed_total = 0usize;
    for line in stdout.lines() {
        let t = line.trim();
        if !t.starts_with("test result:") {
            continue;
        }
        for part in t.split(';') {
            let tokens: Vec<&str> = part.split_whitespace().collect();
            for win in tokens.windows(2) {
                if let Ok(n) = win[0].parse::<usize>() {
                    if win[1] == "passed" {
                        passed_total += n;
                    } else if win[1] == "failed" {
                        failed_total += n;
                    }
                }
            }
        }
    }
    (passed_total, failed_total)
}

pub fn parse_cargo_test_list(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|line| line.trim().strip_suffix(": test").map(str::to_string))
        .collect()
}

fn truncate_diag(s: &str, max_len: usize) -> String {
    let clean = s.trim();
    if clean.len() <= max_len {
        clean.to_string()
    } else {
        let mut end = max_len;
        while !clean.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &clean[..end])
    }
}

/// Enumerates direct OS child PIDs of `parent_pid`.
pub fn list_child_pids(parent_pid: u32) -> Result<Vec<u32>> {
    #[cfg(windows)]
    {
        windows_proc::list_child_pids(parent_pid)
    }
    #[cfg(target_os = "linux")]
    {
        linux_proc::list_child_pids(parent_pid)
    }
    #[cfg(target_os = "macos")]
    {
        macos_proc::list_child_pids(parent_pid)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = parent_pid;
        bail!("unsupported OS for process enumeration")
    }
}

#[cfg(windows)]
mod windows_proc {
    use anyhow::{Result, bail};
    use std::ffi::c_void;

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
        fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    struct HandleGuard(*mut c_void);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    pub fn list_child_pids(parent_pid: u32) -> Result<Vec<u32>> {
        // SAFETY: Validated handle against INVALID_HANDLE_VALUE and zero-initialized struct with exact dw_size.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE || snap.is_null() {
                bail!("CreateToolhelp32Snapshot failed");
            }
            let _guard = HandleGuard(snap);

            let mut entry: ProcessEntry32W = std::mem::zeroed();
            entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;

            let mut children = Vec::new();
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    if entry.th32_parent_process_id == parent_pid
                        && entry.th32_process_id != parent_pid
                    {
                        children.push(entry.th32_process_id);
                    }
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            Ok(children)
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_proc {
    use anyhow::Result;
    use std::fs;

    pub fn list_child_pids(parent_pid: u32) -> Result<Vec<u32>> {
        let mut children = Vec::new();
        for entry in fs::read_dir("/proc")? {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => continue,
            };
            let name = entry.file_name();
            let Ok(pid) = name.to_string_lossy().parse::<u32>() else {
                continue;
            };
            let stat_path = entry.path().join("stat");
            let Ok(stat) = fs::read_to_string(stat_path) else {
                continue;
            };
            if let Some(rparen) = stat.rfind(')') {
                let rest = &stat[rparen + 1..];
                let mut parts = rest.split_whitespace();
                let _state = parts.next();
                if let Some(ppid_str) = parts.next()
                    && let Ok(ppid) = ppid_str.parse::<u32>()
                    && ppid == parent_pid
                {
                    children.push(pid);
                }
            }
        }
        Ok(children)
    }
}

#[cfg(target_os = "macos")]
mod macos_proc {
    use anyhow::{Result, bail};
    use std::process::Command;

    pub fn list_child_pids(parent_pid: u32) -> Result<Vec<u32>> {
        let out = Command::new("ps").args(["-eo", "pid=,ppid="]).output()?;
        if !out.status.success() {
            bail!("ps failed");
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut children = Vec::new();
        for line in stdout.lines() {
            let mut parts = line.split_whitespace();
            if let (Some(pid_s), Some(ppid_s)) = (parts.next(), parts.next())
                && let (Ok(pid), Ok(ppid)) = (pid_s.parse::<u32>(), ppid_s.parse::<u32>())
                && ppid == parent_pid
            {
                children.push(pid);
            }
        }
        Ok(children)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_cargo_test_counts_and_list() {
        let out = "\
running 3 tests
test a::one ... ok
test b::two ... ok
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
test result: ok. 4 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
";
        assert_eq!(parse_cargo_test_counts(out), (6, 1));

        let list = "alpha::t1: test\nbeta::t2: test\nignored_bench: benchmark\n";
        assert_eq!(parse_cargo_test_list(list), vec!["alpha::t1", "beta::t2"]);
    }

    #[test]
    fn test_list_child_pids_detects_and_cleans_child() {
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", "6", "127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("5");
            c
        };
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn dummy child");
        let child_pid = child.id();
        let my_pid = std::process::id();

        let children = list_child_pids(my_pid).expect("list_child_pids");
        assert!(
            children.contains(&child_pid),
            "expected child pid {child_pid} in {children:?}"
        );

        let _ = child.kill();
        let _ = child.wait();

        let after = list_child_pids(my_pid).expect("list_child_pids after kill");
        assert!(
            !after.contains(&child_pid),
            "child pid {child_pid} still present after kill/wait: {after:?}"
        );
    }

    #[test]
    fn test_single_feature_disable_fails_cleanly_on_missing_flags() {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::write(tmp.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::create_dir_all(tmp.path().join("crates/seef-app")).unwrap();
        fs::write(
            tmp.path().join("crates/seef-app/Cargo.toml"),
            "[package]\nname = \"seef-app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\ndefault = [\"gui-gpui\"]\nminimal = [\"gui-gpui\"]\ngui-gpui = []\n",
        )
        .unwrap();

        let smoke = SmokeContext::new(tmp.path());
        let err = smoke
            .check_single_feature_disable_matrix()
            .expect_err("must fail when optional flags missing");
        assert!(err.contains("missing required feature flag"));
    }
}
