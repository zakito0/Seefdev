use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;
use tempfile::TempDir;

#[derive(Debug, Clone)]
pub struct ProbeOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
    pub kept_dir: Option<PathBuf>,
}

impl ProbeOutput {
    pub fn success(&self) -> bool {
        self.exit_code == 0
    }

    pub fn require_success(&self) -> Result<()> {
        if self.exit_code != 0 {
            bail!(
                "probe exited with code {} ({}ms)\n--- stdout ---\n{}\n--- stderr ---\n{}",
                self.exit_code,
                self.duration_ms,
                self.stdout,
                self.stderr
            );
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct MaterializedProbe {
    temp_dir: Option<TempDir>,
    kept_path: Option<PathBuf>,
    manifest_path: PathBuf,
}

impl MaterializedProbe {
    pub fn manifest_path(&self) -> &Path {
        &self.manifest_path
    }

    pub fn root_path(&self) -> &Path {
        self.manifest_path
            .parent()
            .expect("manifest_path always has a parent directory")
    }

    pub fn into_kept_path(mut self) -> Option<PathBuf> {
        if let Some(dir) = self.temp_dir.take() {
            let path = dir.keep();
            self.kept_path = Some(path.clone());
            Some(path)
        } else {
            self.kept_path.clone()
        }
    }
}

#[derive(Debug, Clone)]
pub struct TempHarnessBuilder {
    probe_name: String,
    workspace_root: Option<PathBuf>,
    crate_deps: Vec<String>,
    path_deps: BTreeMap<String, PathBuf>,
    external_deps: BTreeMap<String, String>,
    target_dir: Option<PathBuf>,
    main_rs: String,
    extra_files: BTreeMap<PathBuf, String>,
    release: bool,
    keep_temp: bool,
    envs: BTreeMap<String, String>,
    args: Vec<String>,
}

impl TempHarnessBuilder {
    pub fn new(probe_name: impl Into<String>) -> Self {
        Self {
            probe_name: sanitize_package_name(&probe_name.into()),
            workspace_root: None,
            crate_deps: Vec::new(),
            path_deps: BTreeMap::new(),
            external_deps: BTreeMap::new(),
            target_dir: None,
            main_rs: "fn main() {\n    println!(\"ok\");\n}\n".to_string(),
            extra_files: BTreeMap::new(),
            release: true,
            keep_temp: false,
            envs: BTreeMap::new(),
            args: Vec::new(),
        }
    }

    pub fn workspace_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.workspace_root = Some(root.into());
        self
    }

    pub fn add_crate_dep(mut self, crate_name: impl Into<String>) -> Self {
        self.crate_deps.push(crate_name.into());
        self
    }

    pub fn add_path_dep(mut self, name: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        self.path_deps.insert(name.into(), path.into());
        self
    }

    pub fn add_dep(mut self, name: impl Into<String>, toml_spec: impl Into<String>) -> Self {
        self.external_deps.insert(name.into(), toml_spec.into());
        self
    }

    pub fn target_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.target_dir = Some(dir.into());
        self
    }

    pub fn main_rs(mut self, source: impl Into<String>) -> Self {
        self.main_rs = source.into();
        self
    }

    pub fn add_file(mut self, rel_path: impl Into<PathBuf>, content: impl Into<String>) -> Self {
        self.extra_files.insert(rel_path.into(), content.into());
        self
    }

    pub fn release(mut self, release: bool) -> Self {
        self.release = release;
        self
    }

    pub fn keep_temp(mut self, keep: bool) -> Self {
        self.keep_temp = keep;
        self
    }

    pub fn env(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.envs.insert(key.into(), val.into());
        self
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn materialize(&self) -> Result<MaterializedProbe> {
        let mut resolved_path_deps = self.path_deps.clone();
        for crate_name in &self.crate_deps {
            let root = self.workspace_root.as_ref().ok_or_else(|| {
                anyhow::anyhow!(
                    "workspace_root must be set before adding crate dep '{}'",
                    crate_name
                )
            })?;
            let crate_dir = root.join("crates").join(crate_name);
            let manifest = crate_dir.join("Cargo.toml");
            if !manifest.is_file() {
                bail!(
                    "missing target crate '{}' (expected manifest at {})",
                    crate_name,
                    manifest.display()
                );
            }
            resolved_path_deps.insert(crate_name.clone(), crate_dir);
        }

        for (dep_name, dep_path) in &resolved_path_deps {
            if !dep_path.join("Cargo.toml").is_file() {
                bail!(
                    "path dependency '{}' has no Cargo.toml at {}",
                    dep_name,
                    dep_path.display()
                );
            }
        }

        let temp_dir = tempfile::Builder::new()
            .prefix(&format!("seef-probe-{}-", self.probe_name))
            .tempdir()
            .context("failed to create temporary harness directory")?;

        let root_path = temp_dir.path().to_path_buf();
        let src_dir = root_path.join("src");
        fs::create_dir_all(&src_dir).context("failed to create probe src directory")?;

        let cargo_toml = self.render_cargo_toml(&resolved_path_deps)?;
        let manifest_path = root_path.join("Cargo.toml");
        fs::write(&manifest_path, cargo_toml).context("failed to write probe Cargo.toml")?;
        fs::write(src_dir.join("main.rs"), &self.main_rs)
            .context("failed to write probe src/main.rs")?;

        for (rel_path, content) in &self.extra_files {
            let target = root_path.join(rel_path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create parent dir for {}", target.display())
                })?;
            }
            fs::write(&target, content)
                .with_context(|| format!("failed to write extra file {}", target.display()))?;
        }

        if self.keep_temp {
            let kept = temp_dir.keep();
            Ok(MaterializedProbe {
                temp_dir: None,
                kept_path: Some(kept.clone()),
                manifest_path: kept.join("Cargo.toml"),
            })
        } else {
            Ok(MaterializedProbe {
                temp_dir: Some(temp_dir),
                kept_path: None,
                manifest_path,
            })
        }
    }

    pub fn run(&self) -> Result<ProbeOutput> {
        self.execute_cargo("run")
    }

    pub fn run_tests(&self) -> Result<ProbeOutput> {
        self.execute_cargo("test")
    }

    pub fn run_json<T: DeserializeOwned>(&self) -> Result<(ProbeOutput, T)> {
        let output = self.run()?;
        output.require_success()?;
        let parsed = parse_probe_json(&output.stdout).with_context(|| {
            format!(
                "failed to parse JSON from probe '{}' stdout:\n{}",
                self.probe_name, output.stdout
            )
        })?;
        Ok((output, parsed))
    }

    fn execute_cargo(&self, subcommand: &str) -> Result<ProbeOutput> {
        let probe = self.materialize()?;
        let cargo_bin = resolve_cargo_executable();
        let mut cmd = Command::new(&cargo_bin);
        cmd.arg(subcommand).arg("--manifest-path").arg(probe.manifest_path());
        if self.release {
            cmd.arg("--release");
        }
        if (subcommand == "run" || subcommand == "test") && !self.args.is_empty() {
            cmd.arg("--");
            cmd.args(&self.args);
        }

        if let Some(target_dir) = &self.target_dir {
            cmd.env("CARGO_TARGET_DIR", target_dir);
        }
        for (k, v) in &self.envs {
            cmd.env(k, v);
        }

        let start = Instant::now();
        let output = cmd.output().with_context(|| {
            format!(
                "failed to invoke '{}' {} for probe '{}'",
                cargo_bin.to_string_lossy(),
                subcommand,
                self.probe_name
            )
        })?;
        let duration_ms = start.elapsed().as_millis() as u64;

        let kept_dir = if self.keep_temp {
            probe.into_kept_path()
        } else {
            None
        };

        Ok(ProbeOutput {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            duration_ms,
            kept_dir,
        })
    }

    fn render_cargo_toml(&self, resolved_path_deps: &BTreeMap<String, PathBuf>) -> Result<String> {
        let mut out = String::new();
        out.push_str("[workspace]\n\n[package]\n");
        out.push_str(&format!(
            "name = {}\n",
            toml::Value::String(self.probe_name.clone())
        ));
        out.push_str("version = \"0.1.0\"\n");
        out.push_str("edition = \"2024\"\n\n");
        out.push_str("[dependencies]\n");

        for (name, path) in resolved_path_deps {
            let abs = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
            // Strip Windows UNC verbatim prefix `\\?\` when present so Cargo manifests stay portable.
            let clean = strip_windows_verbatim_prefix(&abs);
            out.push_str(&format!(
                "{} = {{ path = {} }}\n",
                name,
                toml::Value::String(clean)
            ));
        }

        for (name, spec) in &self.external_deps {
            out.push_str(&format!("{name} = {spec}\n"));
        }

        Ok(out)
    }
}

pub fn parse_probe_json<T: DeserializeOwned>(stdout: &str) -> Result<T> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        bail!("probe produced empty stdout");
    }
    if let Ok(val) = serde_json::from_str::<T>(trimmed) {
        return Ok(val);
    }
    for line in trimmed.lines().rev() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<T>(line) {
            return Ok(val);
        }
    }
    bail!("no valid JSON value found in stdout")
}

pub fn resolve_cargo_executable() -> OsString {
    if let Some(cargo) = std::env::var_os("CARGO")
        && !cargo.is_empty()
    {
        return cargo;
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let candidate = PathBuf::from(home)
            .join(".cargo")
            .join("bin")
            .join(if cfg!(windows) { "cargo.exe" } else { "cargo" });
        if candidate.is_file() {
            return candidate.into_os_string();
        }
    }
    OsString::from("cargo")
}

fn sanitize_package_name(raw: &str) -> String {
    let mut cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
        cleaned.insert_str(0, "probe_");
    }
    cleaned
}

fn strip_windows_verbatim_prefix(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, PartialEq)]
    struct ProbeEcho {
        ok: bool,
        sum: i64,
        arg0: Option<String>,
    }

    #[test]
    fn test_temp_harness_compiles_and_runs_standalone_probe() {
        let shared_target = tempfile::tempdir().expect("temp target dir");
        let (output, parsed): (ProbeOutput, ProbeEcho) = TempHarnessBuilder::new("standalone_ok")
            .target_dir(shared_target.path())
            .release(false)
            .arg("hello-probe")
            .main_rs(
                r#"
fn main() {
    let arg0 = std::env::args().nth(1);
    let sum: i64 = (1..=10).sum();
    let arg_json = match arg0 {
        Some(a) => format!("\"{}\"", a),
        None => "null".to_string(),
    };
    println!("{{\"ok\": true, \"sum\": {}, \"arg0\": {}}}", sum, arg_json);
}
"#,
            )
            .run_json()
            .expect("standalone probe should compile and execute");

        assert!(output.success());
        assert_eq!(
            parsed,
            ProbeEcho {
                ok: true,
                sum: 55,
                arg0: Some("hello-probe".to_string()),
            }
        );
    }

    #[test]
    fn test_temp_harness_runs_cargo_test_probe() {
        let shared_target = tempfile::tempdir().expect("temp target dir");
        let output = TempHarnessBuilder::new("cargo_test_ok")
            .target_dir(shared_target.path())
            .release(false)
            .main_rs(
                r#"
fn add(a: i32, b: i32) -> i32 { a + b }
fn main() {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verifies_add() {
        assert_eq!(add(20, 22), 42);
    }
}
"#,
            )
            .run_tests()
            .expect("cargo test probe should execute");

        output.require_success().expect("probe tests should pass");
        assert!(
            output.stdout.contains("verifies_add") || output.stderr.contains("verifies_add"),
            "test output should mention test name"
        );
    }

    #[test]
    fn test_temp_harness_catches_compile_failure() {
        let output = TempHarnessBuilder::new("compile_fail")
            .release(false)
            .main_rs("fn main() { let x: i32 = \"not an integer\"; }\n")
            .run()
            .expect("cargo invocation should return ProbeOutput on compile error");

        assert!(!output.success());
        assert_ne!(output.exit_code, 0);
        assert!(output.require_success().is_err());
        assert!(
            output.stderr.contains("error[E0308]") || output.stderr.contains("mismatched types"),
            "stderr should report type mismatch: {}",
            output.stderr
        );
    }

    #[test]
    fn test_temp_harness_catches_runtime_failure() {
        let output = TempHarnessBuilder::new("runtime_fail")
            .release(false)
            .main_rs("fn main() { eprintln!(\"intentional failure\"); std::process::exit(7); }\n")
            .run()
            .expect("cargo invocation should return ProbeOutput on runtime exit");

        assert!(!output.success());
        assert_eq!(output.exit_code, 7);
        assert!(output.require_success().is_err());
    }

    #[test]
    fn test_temp_harness_missing_crate_dep_errors() {
        let empty_root = tempfile::tempdir().expect("temp root");
        let err = TempHarnessBuilder::new("missing_dep")
            .workspace_root(empty_root.path())
            .add_crate_dep("seef-api")
            .materialize()
            .expect_err("missing crate dependency must error");

        let msg = err.to_string();
        assert!(
            msg.contains("seef-api") && msg.contains("missing target crate"),
            "unexpected error message: {msg}"
        );
    }

    #[test]
    fn test_sanitize_package_name_leading_hyphen() {
        assert_eq!(sanitize_package_name("-foo"), "probe_-foo");
        assert_eq!(sanitize_package_name("--bar"), "probe_--bar");
        assert_eq!(sanitize_package_name("123abc"), "probe_123abc");
        assert_eq!(sanitize_package_name(""), "probe_");
        assert_eq!(sanitize_package_name("Valid-Name_1"), "valid-name_1");
    }
}
