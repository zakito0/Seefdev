use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::binary_smoke::SmokeContext;
use crate::guardrails::{
    self, GuardrailContext, check_ci_cargo_commands, check_ci_linux_deps, check_ci_runners,
    check_ci_rust_toolchain, check_ci_workflow_file,
};
use crate::harness::TempHarnessBuilder;
use crate::{RunConfig, TestResult, TestStatus, Tier};

#[derive(Debug, Clone)]
struct CheckOutcome {
    ok: bool,
    detail: String,
    duration_ms: u64,
}

impl CheckOutcome {
    fn from_res(res: Result<String, String>, duration_ms: u64) -> Self {
        match res {
            Ok(detail) => Self {
                ok: true,
                detail,
                duration_ms,
            },
            Err(detail) => Self {
                ok: false,
                detail,
                duration_ms,
            },
        }
    }
}

type ProbeMap = BTreeMap<String, CheckOutcome>;

fn make_result(
    id: &str,
    feat: u16,
    description: &str,
    outcome: CheckOutcome,
) -> TestResult {
    TestResult {
        id: id.to_string(),
        tier: Tier::Tier1,
        features: vec![feat],
        description: description.to_string(),
        duration_ms: outcome.duration_ms,
        status: if outcome.ok {
            TestStatus::Pass
        } else {
            TestStatus::Fail
        },
        detail: outcome.detail,
    }
}

fn timed<F>(f: F) -> CheckOutcome
where
    F: FnOnce() -> Result<String, String>,
{
    let start = Instant::now();
    let res = f();
    CheckOutcome::from_res(res, start.elapsed().as_millis() as u64)
}

fn run_probe_and_parse(
    builder: TempHarnessBuilder,
    expected_keys: &[&str],
) -> ProbeMap {
    let start = Instant::now();
    let mut map = ProbeMap::new();
    match builder.run_json::<BTreeMap<String, Value>>() {
        Ok((out, parsed)) => {
            let elapsed = out.duration_ms;
            for &key in expected_keys {
                let outcome = match parsed.get(key) {
                    Some(v) => {
                        let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(false);
                        let detail = v
                            .get("detail")
                            .and_then(Value::as_str)
                            .unwrap_or("missing detail")
                            .to_string();
                        CheckOutcome {
                            ok,
                            detail,
                            duration_ms: elapsed,
                        }
                    }
                    None => CheckOutcome {
                        ok: false,
                        detail: format!("probe omitted check key '{key}'"),
                        duration_ms: elapsed,
                    },
                };
                map.insert(key.to_string(), outcome);
            }
        }
        Err(err) => {
            let elapsed = start.elapsed().as_millis() as u64;
            let msg = format!("{err:#}");
            for &key in expected_keys {
                map.insert(
                    key.to_string(),
                    CheckOutcome {
                        ok: false,
                        detail: msg.clone(),
                        duration_ms: elapsed,
                    },
                );
            }
        }
    }
    map
}

fn probe_outcome(map: &ProbeMap, key: &str) -> Result<String, String> {
    match map.get(key) {
        Some(c) if c.ok => Ok(c.detail.clone()),
        Some(c) => Err(c.detail.clone()),
        None => Err(format!("missing probe output for '{key}'")),
    }
}

fn combine_checks(checks: Vec<Result<String, String>>) -> Result<String, String> {
    let mut notes = Vec::new();
    for c in checks {
        notes.push(c?);
    }
    Ok(notes.join(" | "))
}

fn require_crate_deps(
    ctx: &GuardrailContext,
    crate_name: &str,
    required: &[&str],
) -> Result<String, String> {
    let manifest = ctx
        .workspace_root
        .join("crates")
        .join(crate_name)
        .join("Cargo.toml");
    if !manifest.is_file() {
        return Err(format!("missing crates/{crate_name}/Cargo.toml"));
    }
    let meta = ctx.metadata()?;
    let packages = meta
        .get("packages")
        .and_then(Value::as_array)
        .ok_or_else(|| "cargo metadata missing packages".to_string())?;
    let pkg = packages
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some(crate_name))
        .ok_or_else(|| format!("crate '{crate_name}' missing from cargo metadata"))?;
    let deps: Vec<&str> = pkg
        .get("dependencies")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|d| d.get("name").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();

    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|r| !deps.contains(r))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "{crate_name} missing required dependencies: {}",
            missing.join(", ")
        ));
    }
    Ok(format!("{crate_name} declares deps {:?}", required))
}

fn resolve_probe_target_dir(workspace_root: &Path) -> (PathBuf, Option<tempfile::TempDir>) {
    if workspace_root.join("Cargo.toml").is_file() {
        (workspace_root.join("target").join("e2e-probes"), None)
    } else {
        let tmp = tempfile::tempdir().expect("temp target dir");
        (tmp.path().to_path_buf(), Some(tmp))
    }
}

fn run_probe_seef_api(workspace_root: &Path, target_dir: &Path, keep_temp: bool) -> ProbeMap {
    let keys = [
        "T1-F02-01",
        "T1-F02-05",
        "T1-F03-01",
        "T1-F03-02",
        "T1-F03-03",
        "T1-F03-04",
        "T1-F03-05",
        "T1-F04-01",
        "T1-F04-02",
        "T1-F04-03",
        "T1-F04-04",
        "T1-F04-05",
        "T1-F11-05-api",
        "T1-F12-04-api",
        "T1-F15-03-api",
        "T1-F15-04-api",
        "T1-F18-04-api",
        "T1-F19-05-api",
        "T1-F20-01-api",
        "T1-F21-04-api",
        "T1-F21-05-api",
        "T1-F22-05-api",
        "T1-F23-01-api",
        "T1-F24-05-api",
        "T1-F25-05-api",
        "T1-F27-05-api",
        "T1-F28-01-api",
        "T1-F28-03",
        "T1-F29-02-api",
        "T1-F29-03",
        "T1-F30-02-api",
        "T1-F32-03",
        "T1-F32-04",
    ];

    let builder = TempHarnessBuilder::new("probe_seef_api")
        .workspace_root(workspace_root)
        .target_dir(target_dir)
        .release(false)
        .keep_temp(keep_temp)
        .add_crate_dep("seef-api")
        .add_dep("anyhow", "\"1\"")
        .add_dep("serde", "{ version = \"1\", features = [\"derive\"] }")
        .add_dep("serde_json", "\"1\"")
        .main_rs(PROBE_SEEF_API_MAIN);

    run_probe_and_parse(builder, &keys)
}

fn run_probe_seef_core(workspace_root: &Path, target_dir: &Path, keep_temp: bool) -> ProbeMap {
    let keys = [
        "T1-F02-02",
        "T1-F02-03",
        "T1-F02-04",
        "T1-F05-01",
        "T1-F05-02",
        "T1-F05-03",
        "T1-F05-04",
        "T1-F05-05",
        "T1-F06-01",
        "T1-F06-02",
        "T1-F06-03",
        "T1-F06-04",
        "T1-F06-05",
        "T1-F07-01",
        "T1-F07-02",
        "T1-F07-03",
        "T1-F07-04",
        "T1-F07-05",
        "T1-F08-01",
        "T1-F08-02",
        "T1-F08-03",
        "T1-F08-04",
        "T1-F08-05",
        "T1-F09-01",
        "T1-F09-02",
        "T1-F09-03",
        "T1-F09-04",
        "T1-F09-05",
        "T1-F10-01",
        "T1-F10-02",
        "T1-F10-03",
        "T1-F10-04",
        "T1-F12-01-core",
        "T1-F12-02-core",
        "T1-F12-03-core",
        "T1-F32-01",
        "T1-F32-02",
    ];

    let builder = TempHarnessBuilder::new("probe_seef_core")
        .workspace_root(workspace_root)
        .target_dir(target_dir)
        .release(true)
        .keep_temp(keep_temp)
        .add_crate_dep("seef-api")
        .add_crate_dep("seef-core")
        .add_dep("serde", "{ version = \"1\", features = [\"derive\"] }")
        .add_dep("serde_json", "\"1\"")
        .add_dep(
            "tokio",
            "{ version = \"1\", features = [\"rt-multi-thread\", \"fs\"] }",
        )
        .add_dep("rayon", "\"1.10\"")
        .main_rs(PROBE_SEEF_CORE_MAIN);

    run_probe_and_parse(builder, &keys)
}

fn run_probe_seef_app(workspace_root: &Path, target_dir: &Path, keep_temp: bool) -> ProbeMap {
    let keys = ["T1-F12-05", "T1-F13-01", "T1-F13-02", "T1-F13-05"];
    let app_dir = workspace_root.join("crates/seef-app");
    if !app_dir.join("Cargo.toml").is_file() {
        let mut map = ProbeMap::new();
        let detail = format!("missing target crate 'seef-app' at {}", app_dir.display());
        for k in keys {
            map.insert(
                k.to_string(),
                CheckOutcome {
                    ok: false,
                    detail: detail.clone(),
                    duration_ms: 0,
                },
            );
        }
        return map;
    }

    let canonical = std::fs::canonicalize(&app_dir).unwrap_or(app_dir);
    let raw_s = canonical.to_string_lossy();
    let clean_path = raw_s.strip_prefix(r"\\?\").unwrap_or(&raw_s).to_string();
    let app_spec = format!(
        "{{ path = {}, default-features = false }}",
        toml::Value::String(clean_path)
    );

    let builder = TempHarnessBuilder::new("probe_seef_app")
        .workspace_root(workspace_root)
        .target_dir(target_dir)
        .release(false)
        .keep_temp(keep_temp)
        .add_crate_dep("seef-api")
        .add_crate_dep("seef-core")
        .add_dep("seef-app", app_spec)
        .add_dep("serde", "{ version = \"1\", features = [\"derive\"] }")
        .add_dep("serde_json", "\"1\"")
        .main_rs(PROBE_SEEF_APP_MAIN);

    run_probe_and_parse(builder, &keys)
}

fn check_crate_domain(
    smoke: &SmokeContext,
    ctx: &GuardrailContext,
    crate_name: &str,
    required_deps: &[&str],
    keyword_groups: &[&[&str]],
) -> Result<String, String> {
    let dep_msg = require_crate_deps(ctx, crate_name, required_deps)?;
    let report = smoke.run_crate_tests_with_list(crate_name);
    let test_msg = report.require_domain_test(keyword_groups)?;
    Ok(format!("{dep_msg}; {test_msg}"))
}

fn check_either_crate_domain(
    smoke: &SmokeContext,
    primary: &str,
    secondary: &str,
    keyword_groups: &[&[&str]],
) -> Result<String, String> {
    let r1 = smoke.run_crate_tests_with_list(primary);
    let r2 = smoke.run_crate_tests_with_list(secondary);
    let ok1 = r1.require_domain_test(keyword_groups);
    if let Ok(msg) = ok1 {
        return Ok(msg);
    }
    let ok2 = r2.require_domain_test(keyword_groups);
    if let Ok(msg) = ok2 {
        return Ok(msg);
    }
    Err(format!(
        "neither {primary} nor {secondary} satisfied domain test: {} | {}",
        ok1.err().unwrap_or_default(),
        ok2.err().unwrap_or_default()
    ))
}

/// Executes all 165 Tier 1 feature-coverage checks (`T1-F01-01` .. `T1-F33-05`).
pub fn run_tier1(config: &RunConfig) -> Vec<TestResult> {
    let root = &config.workspace_root;
    let ctx = GuardrailContext::load(root);
    let smoke = SmokeContext::new(root);
    let (probe_target, _probe_tmp_guard) = resolve_probe_target_dir(root);

    let api_map = run_probe_seef_api(root, &probe_target, config.keep_temp);
    let core_map = run_probe_seef_core(root, &probe_target, config.keep_temp);
    let app_map = run_probe_seef_app(root, &probe_target, config.keep_temp);

    let mut out = Vec::with_capacity(165);

    // Feature #1: Cargo workspace & base crates init
    out.push(make_result(
        "T1-F01-01",
        1,
        "Workspace root & cargo metadata declare all 10 crates",
        timed(|| guardrails::check_workspace_members_10(root, &ctx)),
    ));
    out.push(make_result(
        "T1-F01-02",
        1,
        "Workspace metadata: resolver=2, edition=2024, Apache-2.0, release profile",
        timed(|| guardrails::check_workspace_package_and_profile(root)),
    ));
    out.push(make_result(
        "T1-F01-03",
        1,
        "cargo check --workspace and cargo test --workspace pass",
        timed(|| {
            combine_checks(vec![
                smoke.run_cargo_check_workspace(),
                smoke.run_cargo_test_workspace(),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F01-04",
        1,
        "cargo clippy --workspace --all-targets passes",
        timed(|| smoke.run_cargo_clippy_workspace()),
    ));
    out.push(make_result(
        "T1-F01-05",
        1,
        "Base dependency topology: seef-api 0 seef-* deps, seef-core only seef-api",
        timed(|| guardrails::check_base_dependency_topology(&ctx)),
    ));

    // Feature #2: Core IDs & text primitives
    for (id, desc, map) in [
        ("T1-F02-01", "BufferId Copy/Eq/Hash & Revision ordering", &api_map),
        ("T1-F02-02", "Position char-index semantics on UTF-8 'a🦀b'", &core_map),
        ("T1-F02-03", "TextEdit byte-range insertion", &core_map),
        ("T1-F02-04", "TextEdit byte-range replacement & deletion", &core_map),
        ("T1-F02-05", "Public field accessibility on IDs, Position, TextEdit", &api_map),
    ] {
        out.push(make_result(id, 2, desc, timed(|| probe_outcome(map, id))));
    }

    // Feature #3: CoreEvent & EventBus
    for (id, desc) in [
        ("T1-F03-01", "All 9 CoreEvent variants round-trip via EventBus"),
        ("T1-F03-02", "Multi-subscriber fan-out preserves order"),
        ("T1-F03-03", "Multi-threaded 8x100 EventBus stress"),
        ("T1-F03-04", "Dropped subscriber resilience"),
        ("T1-F03-05", "Dynamic late subscriber receives subsequent events"),
    ] {
        out.push(make_result(id, 3, desc, timed(|| probe_outcome(&api_map, id))));
    }

    // Feature #4: CommandHandler & CommandRegistry
    for (id, desc) in [
        ("T1-F04-01", "Register & dispatch CommandHandler with JSON args"),
        ("T1-F04-02", "CommandRegistry::dispatch emits CoreEvent::CommandDispatched"),
        ("T1-F04-03", "CommandRegistry::list_commands enumerates handlers"),
        ("T1-F04-04", "Unknown command ID returns Err without panic"),
        ("T1-F04-05", "Failing CommandHandler propagates Err cleanly"),
    ] {
        out.push(make_result(id, 4, desc, timed(|| probe_outcome(&api_map, id))));
    }

    // Feature #5: TextBuffer & file load/save
    for (id, desc) in [
        ("T1-F05-01", "TextBuffer::open_file loads UTF-8 file verbatim"),
        ("T1-F05-02", "Edit TextBuffer and save_to_path byte-for-byte"),
        ("T1-F05-03", "Async off-main-thread load/save via tokio"),
        ("T1-F05-04", "Save-as to new path leaves original untouched"),
        ("T1-F05-05", "Open missing file returns structured Err"),
    ] {
        out.push(make_result(id, 5, desc, timed(|| probe_outcome(&core_map, id))));
    }

    // Feature #6: LineEnding auto-detect & preservation
    for (id, desc) in [
        ("T1-F06-01", "Auto-detect LineEnding::Lf"),
        ("T1-F06-02", "Auto-detect LineEnding::CrLf"),
        ("T1-F06-03", "Preserve CRLF on edit + save"),
        ("T1-F06-04", "Preserve LF on edit + save (even on Windows)"),
        ("T1-F06-05", "Explicit Lf <-> CrLf conversion reflected on save"),
    ] {
        out.push(make_result(
            id,
            6,
            desc,
            timed(|| {
                combine_checks(vec![
                    guardrails::check_line_ending_contract(root),
                    probe_outcome(&core_map, id),
                ])
            }),
        ));
    }

    // Feature #7: O(1) BufferSnapshot (CoW)
    for (id, desc) in [
        ("T1-F07-01", "Snapshot immutability across subsequent edits"),
        ("T1-F07-02", "O(1) CoW 1,000 BufferSnapshot::clone on 10MB <5ms"),
        ("T1-F07-03", "Concurrent 8-thread snapshot reads during 500 edits"),
        ("T1-F07-04", "Snapshot line/slice and byte<->char consistency"),
        ("T1-F07-05", "Snapshot preserves parent line_ending()"),
    ] {
        out.push(make_result(id, 7, desc, timed(|| probe_outcome(&core_map, id))));
    }

    // Feature #8: Multi-cursor & selection engine
    for (id, desc) in [
        ("T1-F08-01", "Single cursor insert, backspace, CursorMotion"),
        ("T1-F08-02", "Multi-cursor simultaneous insert across 4 lines"),
        ("T1-F08-03", "Forward & backward Selection replacement"),
        ("T1-F08-04", "Multi-cursor backspace and delete_forward"),
        ("T1-F08-05", "Overlapping selection normalization/merge"),
    ] {
        out.push(make_result(id, 8, desc, timed(|| probe_outcome(&core_map, id))));
    }

    // Feature #9: Tree-based undo/redo & atomic transactions
    for (id, desc) in [
        ("T1-F09-01", "Linear undo & redo cycle"),
        ("T1-F09-02", "Tree-based undo branching retains both branches"),
        ("T1-F09-03", "Atomic 5-edit apply_edits reverted in 1 undo"),
        ("T1-F09-04", "Multi-cursor edit undone in 1 step restoring selections"),
        ("T1-F09-05", "Atomic apply_edits rollback on invalid edit in batch"),
    ] {
        out.push(make_result(id, 9, desc, timed(|| probe_outcome(&core_map, id))));
    }

    // Feature #10: String interning (lasso)
    for (id, desc) in [
        ("T1-F10-01", "Interner deduplication & resolve"),
        ("T1-F10-02", "Concurrent 8-thread interning of 10k shared symbols"),
        ("T1-F10-03", "50k duplicate interns deduplicated in memory"),
        ("T1-F10-04", "Unicode & Windows/Unix path interning round-trip"),
    ] {
        out.push(make_result(id, 10, desc, timed(|| probe_outcome(&core_map, id))));
    }
    out.push(make_result(
        "T1-F10-05",
        10,
        "Workspace uses lasso (multi-threaded) for string interning",
        timed(|| guardrails::check_lasso_and_no_ai_coupling(root, &ctx)),
    ));

    // Feature #11: Native gpui window & damage-driven canvas
    out.push(make_result(
        "T1-F11-01",
        11,
        "Strict UI isolation: zero gpui outside seef-ui and seef-app",
        timed(|| guardrails::check_gpui_isolation(root, &ctx)),
    ));
    out.push(make_result(
        "T1-F11-02",
        11,
        "seef-ui viewport virtualization / overscan test coverage",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-ui", &["gpui", "seef-api", "seef-core"], &[&["virtual"], &["overscan"], &["viewport"]])),
    ));
    out.push(make_result(
        "T1-F11-03",
        11,
        "seef-ui line number gutter test coverage",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-ui", &["gpui", "seef-api", "seef-core"], &[&["line_number"], &["gutter"]])),
    ));
    out.push(make_result(
        "T1-F11-04",
        11,
        "seef-ui event-driven EventBus redraw notification test coverage",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-ui", &["gpui", "seef-api", "seef-core"], &[&["event_bus"], &["redraw"], &["notify"]])),
    ));
    out.push(make_result(
        "T1-F11-05",
        11,
        "seef-ui tests pass & Renderer trait contract verified",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F11-05-api"),
                smoke.run_crate_tests_with_list("seef-ui").passed_non_empty().map(|()| "seef-ui tests passed".to_string()),
            ])
        }),
    ));

    // Feature #12: Basic keyboard input, navigation & save
    out.push(make_result(
        "T1-F12-01",
        12,
        "Character typing input updates buffer & covered in seef-ui",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&core_map, "T1-F12-01-core"),
                smoke.run_crate_tests_with_list("seef-ui").require_domain_test(&[&["typing"], &["insert"], &["key"]]),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F12-02",
        12,
        "Arrow key navigation updates cursor across lines & covered in seef-ui",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&core_map, "T1-F12-02-core"),
                smoke.run_crate_tests_with_list("seef-ui").require_domain_test(&[&["navigation"], &["arrow"], &["motion"], &["cursor"]]),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F12-03",
        12,
        "Backspace deletes char across newline boundary & covered in seef-ui",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&core_map, "T1-F12-03-core"),
                smoke.run_crate_tests_with_list("seef-ui").require_domain_test(&[&["backspace"], &["typing"], &["delete"]]),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F12-04",
        12,
        "Logical Modifiers::PRIMARY platform resolution & UI usage",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F12-04-api"),
                guardrails::check_primary_modifier_abstraction(root),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F12-05",
        12,
        "PRIMARY+S / editor.save command wiring & UI save test coverage",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&app_map, "T1-F12-05"),
                smoke.run_crate_tests_with_list("seef-ui").require_domain_test(&[&["save"]]),
            ])
        }),
    ));

    // Feature #13: CLI entry point & dependency injection
    out.push(make_result(
        "T1-F13-01",
        13,
        "CLI workspace open `seef .` resolves workspace root",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&app_map, "T1-F13-01"),
                smoke.run_cli_smoke_workspace(),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F13-02",
        13,
        "CLI `seef file.rs:42` parses file path & line target",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&app_map, "T1-F13-02"),
                smoke.run_cli_smoke_target_line(),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F13-03",
        13,
        "CLI `seef --help` and `README.md` smoke run cleanly",
        timed(|| {
            combine_checks(vec![
                smoke.run_cli_help(),
                smoke.run_cli_smoke_target_line(),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F13-04",
        13,
        "Zero child processes & 0 eager LSP spawns at cold startup",
        timed(|| smoke.run_cli_zero_child_processes_and_sentinel()),
    ));
    out.push(make_result(
        "T1-F13-05",
        13,
        "seef-app DI wiring connects EventBus, CommandRegistry, BufferStore",
        timed(|| probe_outcome(&app_map, "T1-F13-05")),
    ));

    // Feature #14: Dynamic tree-sitter language registry
    let syntax_deps = [
        "tree-sitter",
        "tree-sitter-rust",
        "tree-sitter-typescript",
        "tree-sitter-python",
        "tree-sitter-c",
        "rayon",
        "seef-api",
    ];
    for (id, desc, kw) in [
        ("T1-F14-01", "Lazy tree-sitter registry loads 0 grammars at init", &[&["lazy"][..], &["zero"], &["init"], &["empty"]][..]),
        ("T1-F14-02", "Load Rust grammar on demand (.rs)", &[&["rust"]]),
        ("T1-F14-03", "Load TypeScript grammar on demand (.ts/.tsx)", &[&["typescript"], &["ts"]]),
        ("T1-F14-04", "Load Python & C grammars on demand (.py/.c)", &[&["python"], &["lang"]]),
        ("T1-F14-05", "Idle grammar unload after timeout", &[&["unload"], &["idle"], &["evict"], &["hibernate"]]),
    ] {
        out.push(make_result(
            id,
            14,
            desc,
            timed(|| check_crate_domain(&smoke, &ctx, "seef-syntax", &syntax_deps, kw)),
        ));
    }

    // Feature #15: Incremental parsing & highlight spans
    out.push(make_result(
        "T1-F15-01",
        15,
        "Highlight spans generated across Rust, TypeScript, Python, C",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-syntax", &syntax_deps, &[&["highlight"], &["span"]])),
    ));
    out.push(make_result(
        "T1-F15-02",
        15,
        "Incremental re-parse on BufferEdited via BufferSnapshot",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-syntax", &syntax_deps, &[&["incremental"], &["reparse"], &["edit"]])),
    ));
    out.push(make_result(
        "T1-F15-03",
        15,
        "CoreEvent::SyntaxUpdated published after background parse",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F15-03-api"),
                check_crate_domain(&smoke, &ctx, "seef-syntax", &syntax_deps, &[&["syntax_updated"], &["event"], &["publish"]]),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F15-04",
        15,
        "Theme token mapping maps syntax captures to Theme colors",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F15-04-api"),
                check_crate_domain(&smoke, &ctx, "seef-syntax", &syntax_deps, &[&["theme"], &["token"], &["capture"]]),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F15-05",
        15,
        "Main-thread non-blocking parse dispatch on rayon",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-syntax", &syntax_deps, &[&["rayon"], &["async"], &["non_blocking"], &["background"], &["budget"]])),
    ));

    // Feature #16: Code folding ranges
    for (id, desc, kw) in [
        ("T1-F16-01", "Rust code folding ranges", &[&["fold", "rust"][..], &["fold", "lang"]][..]),
        ("T1-F16-02", "TypeScript code folding ranges", &[&["fold", "typescript"], &["fold", "ts"], &["fold", "lang"]]),
        ("T1-F16-03", "Python indentation code folding ranges", &[&["fold", "python"], &["fold", "py"], &["fold", "lang"]]),
        ("T1-F16-04", "C code folding ranges", &[&["fold", "c"], &["fold", "lang"]]),
        ("T1-F16-05", "Incremental edit updates fold ranges", &[&["fold", "incremental"], &["fold", "edit"], &["fold", "update"]]),
    ] {
        out.push(make_result(
            id,
            16,
            desc,
            timed(|| check_crate_domain(&smoke, &ctx, "seef-syntax", &syntax_deps, kw)),
        ));
    }

    // Feature #17: Virtualized project file tree
    let ws_deps = [
        "ignore",
        "grep-searcher",
        "notify",
        "tokio",
        "rayon",
        "toml",
        "seef-api",
    ];
    out.push(make_result(
        "T1-F17-01",
        17,
        "File tree enumerates workspace directories and files",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["tree"], &["file_tree"]])),
    ));
    out.push(make_result(
        "T1-F17-02",
        17,
        "File tree respects .gitignore rules (ignore crate)",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["gitignore"], &["ignore"]])),
    ));
    out.push(make_result(
        "T1-F17-03",
        17,
        "Expand/collapse directory toggles visible child node count",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["expand"], &["collapse"], &["toggle"]])),
    ));
    out.push(make_result(
        "T1-F17-04",
        17,
        "Virtualized row slice on large file tree",
        timed(|| {
            combine_checks(vec![
                require_crate_deps(&ctx, "seef-workspace", &ws_deps),
                check_either_crate_domain(&smoke, "seef-workspace", "seef-ui", &[&["tree", "virtual"], &["virtual", "row"], &["virtualized"]]),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F17-05",
        17,
        "File tree refreshes on create/delete notifications",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["refresh"], &["sync"], &["tree", "update"]])),
    ));

    // Feature #18: Fuzzy file finder (PRIMARY+P)
    out.push(make_result(
        "T1-F18-01",
        18,
        "Exact filename fuzzy match ranks highest",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["fuzzy", "rank"], &["fuzzy", "exact"], &["fuzzy"]])),
    ));
    out.push(make_result(
        "T1-F18-02",
        18,
        "Subsequence fuzzy matching with match positions",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["fuzzy", "subseq"], &["fuzzy", "match"], &["fuzzy"]])),
    ));
    out.push(make_result(
        "T1-F18-03",
        18,
        "Fuzzy finder respects .gitignore exclusions",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["fuzzy", "ignore"], &["gitignore"]])),
    ));
    out.push(make_result(
        "T1-F18-04",
        18,
        "Keybinding Modifiers::PRIMARY + P triggers fuzzy finder",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F18-04-api"),
                check_either_crate_domain(&smoke, "seef-ui", "seef-workspace", &[&["fuzzy"], &["quick_open"], &["primary_p"]]),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F18-05",
        18,
        "Virtualized result cap on 10,000-file fuzzy index",
        timed(|| check_either_crate_domain(&smoke, "seef-workspace", "seef-ui", &[&["fuzzy", "cap"], &["fuzzy", "virtual"], &["fuzzy", "limit"], &["fuzzy"]])),
    ));

    // Feature #19: ripgrep-powered project search (PRIMARY+Shift+F)
    out.push(make_result(
        "T1-F19-01",
        19,
        "Literal project search returns file, line, match text",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["search", "literal"], &["search", "text"], &["search"]])),
    ));
    out.push(make_result(
        "T1-F19-02",
        19,
        "Regex project search matches pattern across codebase",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["search", "regex"], &["regex"]])),
    ));
    out.push(make_result(
        "T1-F19-03",
        19,
        "10,000-file synthetic repo search latency (<50ms)",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["10k"], &["10000"], &["10_000"], &["50ms"], &["bench"]])),
    ));
    out.push(make_result(
        "T1-F19-04",
        19,
        "Project search respects .gitignore and skips binary files",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["binary"], &["gitignore"], &["skip"]])),
    ));
    out.push(make_result(
        "T1-F19-05",
        19,
        "Keybinding Modifiers::PRIMARY + Shift + F triggers project search",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F19-05-api"),
                check_either_crate_domain(&smoke, "seef-ui", "seef-workspace", &[&["search"], &["find_in_files"]]),
            ])
        }),
    ));

    // Feature #20: OS file watcher
    out.push(make_result(
        "T1-F20-01",
        20,
        "External file creation emits CoreEvent::WorkspaceFileChanged",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F20-01-api"),
                check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["watch", "create"], &["watcher"]]),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F20-02",
        20,
        "External file modification emits WorkspaceFileChanged",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["watch", "modify"], &["watch", "change"], &["watcher"]])),
    ));
    out.push(make_result(
        "T1-F20-03",
        20,
        "External file deletion emits WorkspaceFileChanged",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["watch", "delete"], &["watch", "remove"], &["watcher"]])),
    ));
    out.push(make_result(
        "T1-F20-04",
        20,
        "Recursive nested subdirectory watch detection",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["watch", "nested"], &["watch", "recursive"], &["watcher"]])),
    ));
    out.push(make_result(
        "T1-F20-05",
        20,
        "Watcher runs on async pool without blocking UI thread",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["watch", "async"], &["watch", "tokio"], &["watcher"]])),
    ));

    // Feature #21: Sidebar, tab bar, split panes & Command Palette
    out.push(make_result(
        "T1-F21-01",
        21,
        "Sidebar toggle & layout geometry in seef-ui",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-ui", &["gpui", "seef-api", "seef-core"], &[&["sidebar"]])),
    ));
    out.push(make_result(
        "T1-F21-02",
        21,
        "Tab bar lifecycle (open, switch, close) in seef-ui",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-ui", &["gpui", "seef-api", "seef-core"], &[&["tab"]])),
    ));
    out.push(make_result(
        "T1-F21-03",
        21,
        "Split panes (horizontal/vertical) & focus switch in seef-ui",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-ui", &["gpui", "seef-api", "seef-core"], &[&["split"], &["pane"]])),
    ));
    out.push(make_result(
        "T1-F21-04",
        21,
        "Command Palette filters CommandRegistry::list_commands()",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F21-04-api"),
                check_crate_domain(&smoke, &ctx, "seef-ui", &["gpui", "seef-api", "seef-core"], &[&["palette"]]),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F21-05",
        21,
        "Command Palette dispatch triggers CommandRegistry::dispatch",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F21-05-api"),
                check_crate_domain(&smoke, &ctx, "seef-ui", &["gpui", "seef-api", "seef-core"], &[&["palette", "dispatch"], &["palette", "exec"], &["palette"]]),
            ])
        }),
    ));

    // Feature #22: Lazy async JSON-RPC 2.0 LSP client & router
    let lsp_deps = ["lsp-types", "tokio", "serde_json", "seef-api"];
    out.push(make_result(
        "T1-F22-01",
        22,
        "Lazy LSP spawning: zero servers until matching file opens",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["lazy"], &["spawn"]])),
    ));
    out.push(make_result(
        "T1-F22-02",
        22,
        "JSON-RPC 2.0 initialize/initialized handshake over async stdio",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["initialize"], &["handshake"], &["jsonrpc"]])),
    ));
    out.push(make_result(
        "T1-F22-03",
        22,
        "Multi-server language routing (.rs vs .ts)",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["route"], &["multi"], &["language"]])),
    ));
    out.push(make_result(
        "T1-F22-04",
        22,
        "Document sync notifications (didOpen, didChange, didSave, didClose)",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["did_open"], &["didopen"], &["sync"], &["lifecycle"]])),
    ));
    out.push(make_result(
        "T1-F22-05",
        22,
        "Async LspProvider non-blocking contract",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F22-05-api"),
                check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["async"], &["lsp_provider"], &["non_blocking"]]),
            ])
        }),
    ));

    // Feature #23: Diagnostics, hover, go-to-definition, autocomplete
    out.push(make_result(
        "T1-F23-01",
        23,
        "publishDiagnostics updates store & emits DiagnosticsUpdated",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F23-01-api"),
                check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["diagnostic"]]),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F23-02",
        23,
        "textDocument/hover returns formatted HoverInfo",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["hover"]])),
    ));
    out.push(make_result(
        "T1-F23-03",
        23,
        "textDocument/definition returns target Location",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["definition"], &["goto"]])),
    ));
    out.push(make_result(
        "T1-F23-04",
        23,
        "textDocument/completion returns CompletionItems",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["completion"], &["autocomplete"]])),
    ));
    out.push(make_result(
        "T1-F23-05",
        23,
        "LspProvider diagnostic query & empty clear",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["diagnostic", "clear"], &["diagnostic", "query"], &["diagnostics"]])),
    ));

    // Feature #24: LSP Hibernation Manager
    out.push(make_result(
        "T1-F24-01",
        24,
        "Idle hibernation shuts down LSP server after timeout",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["hibernat", "idle"], &["hibernat", "shutdown"], &["hibernat"]])),
    ));
    out.push(make_result(
        "T1-F24-02",
        24,
        "Activity resets hibernation timer",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["hibernat", "reset"], &["hibernat", "active"], &["hibernat", "timer"], &["hibernat"]])),
    ));
    out.push(make_result(
        "T1-F24-03",
        24,
        "Transparent re-wake on demand after hibernation",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["rewake"], &["re_wake"], &["wake"], &["hibernat"]])),
    ));
    out.push(make_result(
        "T1-F24-04",
        24,
        "Per-language independent hibernation",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["hibernat", "lang"], &["hibernat", "multi"], &["hibernat"]])),
    ));
    out.push(make_result(
        "T1-F24-05",
        24,
        "Configurable hibernation timeout via Config",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F24-05-api"),
                check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["timeout"], &["config"], &["hibernat"]]),
            ])
        }),
    ));

    // Feature #25: Cross-platform URI norm & Windows silent spawn
    out.push(make_result(
        "T1-F25-01",
        25,
        "Windows drive-letter PathBuf <-> lsp_types::Uri round-trip & no file:// concat",
        timed(|| {
            combine_checks(vec![
                guardrails::check_lsp_windows_and_uri_rules(root),
                check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["uri", "win"], &["uri", "drive"], &["uri"]]),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F25-02",
        25,
        "Unix PathBuf <-> lsp_types::Uri round-trip",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["uri", "unix"], &["uri", "posix"], &["uri"]])),
    ));
    out.push(make_result(
        "T1-F25-03",
        25,
        "Percent-encoded spaces & Unicode URI normalization",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["uri", "space"], &["uri", "unicode"], &["uri", "encode"], &["uri"]])),
    ));
    out.push(make_result(
        "T1-F25-04",
        25,
        "Windows CREATE_NO_WINDOW (0x08000000) silent LSP spawn",
        timed(|| {
            combine_checks(vec![
                guardrails::check_lsp_windows_and_uri_rules(root),
                check_crate_domain(&smoke, &ctx, "seef-lsp", &lsp_deps, &[&["create_no_window"], &["silent"], &["spawn"]]),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F25-05",
        25,
        "Executable shim resolution across .exe, .cmd, .bat",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F25-05-api"),
                guardrails::check_lsp_windows_and_uri_rules(root),
            ])
        }),
    ));

    // Feature #26: Cross-platform PTY & VT100/ANSI terminal grid
    let term_deps = ["portable-pty", "alacritty_terminal", "seef-api"];
    for (id, desc, kw) in [
        ("T1-F26-01", "Spawn cross-platform PTY shell/command", &[&["pty", "spawn"][..], &["spawn"], &["shell"]][..]),
        ("T1-F26-02", "alacritty_terminal grid captures command output", &[&["grid"], &["cell"], &["vt100"], &["ansi"]]),
        ("T1-F26-03", "Interactive stdin write + echo read loop", &[&["stdin"], &["write"], &["echo"], &["input"]]),
        ("T1-F26-04", "PTY resize (cols, rows) reflows grid dimensions", &[&["resize"]]),
        ("T1-F26-05", "PTY process termination & cleanup", &[&["exit"], &["close"], &["cleanup"], &["terminate"]]),
    ] {
        out.push(make_result(
            id,
            26,
            desc,
            timed(|| check_crate_domain(&smoke, &ctx, "seef-term", &term_deps, kw)),
        ));
    }

    // Feature #27: Pure-Rust Git status, gutter diffs & staging
    let git_deps = ["gix", "rayon", "seef-api"];
    out.push(make_result(
        "T1-F27-01",
        27,
        "Pure-Rust gix dependency check (zero git2/libgit2/openssl/curl/libssh2)",
        timed(|| guardrails::check_git_pure_rust(root, &ctx)),
    ));
    out.push(make_result(
        "T1-F27-02",
        27,
        "Branch status detection (branch name + clean/dirty)",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-git", &git_deps, &[&["branch"], &["status"]])),
    ));
    out.push(make_result(
        "T1-F27-03",
        27,
        "Line-by-line gutter diff calculation against HEAD",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-git", &git_deps, &[&["diff"], &["gutter"]])),
    ));
    out.push(make_result(
        "T1-F27-04",
        27,
        "Stage, unstage, and commit operations via seef-git",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-git", &git_deps, &[&["stage"], &["commit"]])),
    ));
    out.push(make_result(
        "T1-F27-05",
        27,
        "CoreEvent::GitStatusChanged emitted on status refresh",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F27-05-api"),
                check_crate_domain(&smoke, &ctx, "seef-git", &git_deps, &[&["event"], &["status_changed"], &["git_status"]]),
            ])
        }),
    ));

    // Feature #28: TOML/JSON settings & ProjectDirs config path
    out.push(make_result(
        "T1-F28-01",
        28,
        "Platform config path uses ProjectDirs::from(\"dev\", \"seef\", \"seef\")",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F28-01-api"),
                guardrails::check_no_hardcoded_config_paths(root),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F28-02",
        28,
        "Zero hardcoded ~/.config/seef paths in workspace source",
        timed(|| guardrails::check_no_hardcoded_config_paths(root)),
    ));
    out.push(make_result(
        "T1-F28-03",
        28,
        "Default Config serialization/deserialization round-trip",
        timed(|| probe_outcome(&api_map, "T1-F28-03")),
    ));
    out.push(make_result(
        "T1-F28-04",
        28,
        "Custom config.toml overrides loaded in seef-workspace",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["config", "toml"], &["config", "override"], &["config"]])),
    ));
    out.push(make_result(
        "T1-F28-05",
        28,
        "Missing config.toml falls back to Config::default()",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-workspace", &ws_deps, &[&["config", "default"], &["config", "missing"], &["config", "fallback"], &["config"]])),
    ));

    // Feature #29: Custom keymaps & theme hot-reload
    out.push(make_result(
        "T1-F29-01",
        29,
        "Custom keymap binding overrides default command shortcut",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-ui", &["gpui", "seef-api", "seef-core"], &[&["keymap", "custom"], &["keymap", "override"], &["keymap"]])),
    ));
    out.push(make_result(
        "T1-F29-02",
        29,
        "Keymap uses Modifiers::PRIMARY cross-platform abstraction",
        timed(|| {
            combine_checks(vec![
                guardrails::check_primary_modifier_abstraction(root),
                probe_outcome(&api_map, "T1-F29-02-api"),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F29-03",
        29,
        "Theme color token lookup for UI & syntax scopes",
        timed(|| probe_outcome(&api_map, "T1-F29-03")),
    ));
    out.push(make_result(
        "T1-F29-04",
        29,
        "Live Theme hot-reload updates active theme on file change",
        timed(|| check_either_crate_domain(&smoke, "seef-ui", "seef-workspace", &[&["theme", "reload"], &["theme", "hot"]])),
    ));
    out.push(make_result(
        "T1-F29-05",
        29,
        "Live keymap reload reflects updated shortcut immediately",
        timed(|| check_either_crate_domain(&smoke, "seef-ui", "seef-workspace", &[&["keymap", "reload"], &["keymap", "hot"]])),
    ));

    // Feature #30: Sandboxed wasmtime plugin host & guest SDK
    let plugin_deps = ["wasmtime", "seef-api"];
    out.push(make_result(
        "T1-F30-01",
        30,
        "wasmtime plugin host loads guest .wasm lazily on demand",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-plugins", &plugin_deps, &[&["load"], &["lazy"]])),
    ));
    out.push(make_result(
        "T1-F30-02",
        30,
        "Guest plugin registers command & executes via CommandRegistry",
        timed(|| {
            combine_checks(vec![
                probe_outcome(&api_map, "T1-F30-02-api"),
                check_crate_domain(&smoke, &ctx, "seef-plugins", &plugin_deps, &[&["command"], &["register"]]),
            ])
        }),
    ));
    out.push(make_result(
        "T1-F30-03",
        30,
        "Guest plugin receives CoreEvent notifications",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-plugins", &plugin_deps, &[&["event"], &["core_event"]])),
    ));
    out.push(make_result(
        "T1-F30-04",
        30,
        "Per-plugin 64MB linear memory cap enforced",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-plugins", &plugin_deps, &[&["memory"], &["64"], &["cap"], &["limit"]])),
    ));
    out.push(make_result(
        "T1-F30-05",
        30,
        "Per-plugin CPU fuel cap & idle plugin unload",
        timed(|| check_crate_domain(&smoke, &ctx, "seef-plugins", &plugin_deps, &[&["fuel"], &["unload"], &["idle"], &["trap"]])),
    ));

    // Feature #31: minimal ultra-light build & forkability
    out.push(make_result(
        "T1-F31-01",
        31,
        "minimal feature build compiles cleanly via cargo check",
        timed(|| smoke.check_minimal_cargo_check()),
    ));
    out.push(make_result(
        "T1-F31-02",
        31,
        "minimal release binary size strictly <50MB",
        timed(|| smoke.check_minimal_release_size()),
    ));
    out.push(make_result(
        "T1-F31-03",
        31,
        "Single-feature-disable cargo check matrix passes for all 7 flags",
        timed(|| smoke.check_single_feature_disable_matrix()),
    ));
    out.push(make_result(
        "T1-F31-04",
        31,
        "Hexagonal dependency rule across all 7 peer feature crates",
        timed(|| guardrails::check_hexagonal_isolation(root, &ctx)),
    ));
    out.push(make_result(
        "T1-F31-05",
        31,
        "Forkability subsets compile cleanly with --no-default-features",
        timed(|| smoke.check_forkability_subsets()),
    ));

    // Feature #32: Phase 2 AI readiness hooks
    out.push(make_result(
        "T1-F32-01",
        32,
        "Phase 2 AI hook: BufferReader concurrent TextSnapshot reads",
        timed(|| probe_outcome(&core_map, "T1-F32-01")),
    ));
    out.push(make_result(
        "T1-F32-02",
        32,
        "Phase 2 AI hook: atomic multi-edit transaction + single undo",
        timed(|| probe_outcome(&core_map, "T1-F32-02")),
    ));
    out.push(make_result(
        "T1-F32-03",
        32,
        "Phase 2 AI hook: Arc<dyn LspProvider> diagnostic inspection",
        timed(|| probe_outcome(&api_map, "T1-F32-03")),
    ));
    out.push(make_result(
        "T1-F32-04",
        32,
        "Phase 2 AI hook: CommandRegistry programmatic execution & event",
        timed(|| probe_outcome(&api_map, "T1-F32-04")),
    ));
    out.push(make_result(
        "T1-F32-05",
        32,
        "Zero seef-ai coupling in seef-core and seef-ui",
        timed(|| guardrails::check_lasso_and_no_ai_coupling(root, &ctx)),
    ));

    // Feature #33: GitHub Actions cross-platform CI
    out.push(make_result(
        "T1-F33-01",
        33,
        ".github/workflows/ci.yml exists and is valid YAML",
        timed(|| check_ci_workflow_file(root).map(|s| format!("ci.yml parsed ({} jobs)", s.jobs_found.len()))),
    ));
    out.push(make_result(
        "T1-F33-02",
        33,
        "CI matrix covers windows-latest, ubuntu-latest, macos-latest",
        timed(|| check_ci_workflow_file(root).and_then(|s| check_ci_runners(&s))),
    ));
    out.push(make_result(
        "T1-F33-03",
        33,
        "CI workflow runs cargo check --workspace and cargo test --workspace",
        timed(|| check_ci_workflow_file(root).and_then(|s| check_ci_cargo_commands(&s))),
    ));
    out.push(make_result(
        "T1-F33-04",
        33,
        "CI workflow installs libx11-dev, libwayland-dev, libvulkan-dev on Linux",
        timed(|| check_ci_workflow_file(root).and_then(|s| check_ci_linux_deps(&s))),
    ));
    out.push(make_result(
        "T1-F33-05",
        33,
        "CI workflow configures Rust toolchain >=1.85 / stable",
        timed(|| check_ci_workflow_file(root).and_then(|s| check_ci_rust_toolchain(&s))),
    ));

    out
}

const PROBE_SEEF_API_MAIN: &str = r##"
use seef_api::*;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[derive(serde::Serialize)]
struct Check {
    ok: bool,
    detail: String,
}

fn pass(msg: impl Into<String>) -> Check {
    Check { ok: true, detail: msg.into() }
}
fn fail(msg: impl Into<String>) -> Check {
    Check { ok: false, detail: msg.into() }
}

struct OkCmd {
    id: &'static str,
    seen: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
}
impl CommandHandler for OkCmd {
    fn id(&self) -> &'static str { self.id }
    fn execute(&self, args: serde_json::Value) -> anyhow::Result<()> {
        self.seen.lock().unwrap().push(args);
        Ok(())
    }
}

struct FailCmd;
impl CommandHandler for FailCmd {
    fn id(&self) -> &'static str { "test.boom" }
    fn execute(&self, _args: serde_json::Value) -> anyhow::Result<()> {
        anyhow::bail!("boom")
    }
}

struct DummyRenderer {
    redraws: AtomicUsize,
}
impl Renderer for DummyRenderer {
    fn request_redraw(&self, _buffer_id: Option<BufferId>) {
        self.redraws.fetch_add(1, Ordering::SeqCst);
    }
    fn set_theme(&self, _theme: Theme) {}
}

struct DummyLsp {
    diags: Vec<Diagnostic>,
}
impl LspProvider for DummyLsp {
    fn diagnostics(&self, _id: BufferId) -> Vec<Diagnostic> { self.diags.clone() }
    fn all_diagnostics(&self) -> Vec<(BufferId, Vec<Diagnostic>)> { vec![(BufferId(1), self.diags.clone())] }
    fn notify_buffer_opened(&self, _id: BufferId, _path: PathBuf, _text: String) {}
    fn notify_buffer_changed(&self, _id: BufferId, _revision: Revision, _text: String) {}
    fn notify_buffer_saved(&self, _id: BufferId, _path: PathBuf) {}
    fn notify_buffer_closed(&self, _id: BufferId) {}
    fn hover(&self, _id: BufferId, _pos: Position) -> anyhow::Result<Option<HoverInfo>> {
        Ok(Some(HoverInfo { contents: "fn foo()".into(), range: None }))
    }
    fn goto_definition(&self, _id: BufferId, _pos: Position) -> anyhow::Result<Vec<Location>> {
        Ok(vec![Location { path: PathBuf::from("a.rs"), range: Position { line: 0, col: 0 }..Position { line: 0, col: 3 } }])
    }
    fn completions(&self, _id: BufferId, _pos: Position) -> anyhow::Result<Vec<CompletionItem>> {
        Ok(vec![CompletionItem { label: "println!".into(), detail: None, insert_text: None }])
    }
    fn active_servers(&self) -> Vec<String> { vec!["mock".into()] }
}

struct DummyPluginHost;
impl PluginHost for DummyPluginHost {
    fn load_plugin(&self, _wasm_path: PathBuf) -> anyhow::Result<String> { Ok("p1".into()) }
    fn unload_plugin(&self, _plugin_id: &str) -> anyhow::Result<()> { Ok(()) }
    fn loaded_plugins(&self) -> Vec<String> { vec![] }
    fn registered_commands(&self) -> Vec<String> { vec![] }
}

fn main() {
    let mut r: BTreeMap<&'static str, Check> = BTreeMap::new();

    // T1-F02-01
    {
        let mut map = HashMap::new();
        let b1 = BufferId(1);
        let b2 = BufferId(2);
        let b1_copy = b1;
        map.insert(b1, "one");
        map.insert(b2, "two");
        let ok = map.get(&b1_copy) == Some(&"one") && b1 != b2 && Revision(1) < Revision(2);
        r.insert("T1-F02-01", if ok { pass("BufferId Copy/Eq/Hash and Revision Ord verified") } else { fail("BufferId/Revision semantics mismatch") });
    }

    // T1-F02-05
    {
        let id = BufferId(42);
        let rev = Revision(7);
        let pos = Position { line: 3, col: 5 };
        let edit = TextEdit { range: 1..4, new_text: "abc".into() };
        let ok = id.0 == 42 && rev.0 == 7 && pos.line == 3 && pos.col == 5 && edit.range == (1..4) && edit.new_text == "abc";
        r.insert("T1-F02-05", if ok { pass("all documented pub fields accessible") } else { fail("pub field mismatch") });
    }

    // T1-F03-01
    {
        let bus = FlumeEventBus::new();
        let rx = bus.subscribe();
        let all = vec![
            CoreEvent::BufferOpened { id: BufferId(1), path: Some(PathBuf::from("a.rs")) },
            CoreEvent::BufferEdited { id: BufferId(1), revision: Revision(1), edits: vec![TextEdit { range: 0..0, new_text: "x".into() }] },
            CoreEvent::BufferSaved { id: BufferId(1), path: PathBuf::from("a.rs") },
            CoreEvent::BufferClosed { id: BufferId(1) },
            CoreEvent::SyntaxUpdated { id: BufferId(1), revision: Revision(1) },
            CoreEvent::DiagnosticsUpdated { id: BufferId(1) },
            CoreEvent::GitStatusChanged { root: PathBuf::from(".") },
            CoreEvent::WorkspaceFileChanged { path: PathBuf::from("b.rs") },
            CoreEvent::CommandDispatched { name: "editor.save".into(), args: json!({"a": 1}) },
        ];
        for ev in all {
            bus.publish(ev);
        }
        let mut got = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            got.push(ev);
        }
        let ok = got.len() == 9
            && matches!(got[0], CoreEvent::BufferOpened { .. })
            && matches!(got[1], CoreEvent::BufferEdited { .. })
            && matches!(got[2], CoreEvent::BufferSaved { .. })
            && matches!(got[3], CoreEvent::BufferClosed { .. })
            && matches!(got[4], CoreEvent::SyntaxUpdated { .. })
            && matches!(got[5], CoreEvent::DiagnosticsUpdated { .. })
            && matches!(got[6], CoreEvent::GitStatusChanged { .. })
            && matches!(got[7], CoreEvent::WorkspaceFileChanged { .. })
            && matches!(got[8], CoreEvent::CommandDispatched { .. });
        r.insert("T1-F03-01", if ok { pass("all 9 CoreEvent variants round-tripped") } else { fail(format!("expected 9 CoreEvent variants, got {}", got.len())) });
    }

    // T1-F03-02
    {
        let bus = FlumeEventBus::new();
        let rxs: Vec<_> = (0..3).map(|_| bus.subscribe()).collect();
        for i in 0..10u64 {
            bus.publish(CoreEvent::BufferClosed { id: BufferId(i) });
        }
        let ok = rxs.iter().all(|rx| {
            (0..10u64).all(|i| matches!(rx.try_recv(), Ok(CoreEvent::BufferClosed { id }) if id.0 == i))
        });
        r.insert("T1-F03-02", if ok { pass("3 subscribers received 10 events in order") } else { fail("fan-out order mismatch") });
    }

    // T1-F03-03
    {
        let bus = Arc::new(FlumeEventBus::new());
        let rx = bus.subscribe();
        let mut handles = Vec::new();
        for t in 0..8u64 {
            let b = Arc::clone(&bus);
            handles.push(std::thread::spawn(move || {
                for j in 0..100u64 {
                    b.publish(CoreEvent::BufferClosed { id: BufferId(t * 100 + j) });
                }
            }));
        }
        for h in handles { let _ = h.join(); }
        let mut count = 0usize;
        while rx.try_recv().is_ok() { count += 1; }
        r.insert("T1-F03-03", if count == 800 { pass("8x100 concurrent events delivered (800)") } else { fail(format!("expected 800 events, got {count}")) });
    }

    // T1-F03-04
    {
        let bus = FlumeEventBus::new();
        let rx1 = bus.subscribe();
        let rx2 = bus.subscribe();
        drop(rx2);
        bus.publish(CoreEvent::BufferClosed { id: BufferId(99) });
        let ok = matches!(rx1.try_recv(), Ok(CoreEvent::BufferClosed { id: BufferId(99) })) && bus.subscriber_count() == 1;
        r.insert("T1-F03-04", if ok { pass("dropped subscriber pruned without panic") } else { fail("dropped subscriber check failed") });
    }

    // T1-F03-05
    {
        let bus = FlumeEventBus::new();
        bus.publish(CoreEvent::BufferClosed { id: BufferId(1) });
        let late = bus.subscribe();
        bus.publish(CoreEvent::BufferClosed { id: BufferId(2) });
        let ok = matches!(late.try_recv(), Ok(CoreEvent::BufferClosed { id: BufferId(2) })) && late.try_recv().is_err();
        r.insert("T1-F03-05", if ok { pass("late subscriber receives subsequent events only") } else { fail("late subscriber mismatch") });
    }

    // T1-F04-01..05
    {
        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let rx = bus.subscribe();
        let reg = CommandRegistry::new(Arc::clone(&bus));
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        reg.register(Arc::new(OkCmd { id: "editor.save", seen: Arc::clone(&seen) }));
        reg.register(Arc::new(OkCmd { id: "test.cmd", seen: Arc::clone(&seen) }));
        reg.register(Arc::new(FailCmd));

        let payload = json!({"force": true});
        let d_ok = reg.dispatch("editor.save", payload.clone()).is_ok()
            && seen.lock().unwrap().as_slice() == [payload.clone()];
        r.insert("T1-F04-01", if d_ok { pass("CommandHandler executed with exact JSON args") } else { fail("dispatch execution failed") });

        let ev_ok = matches!(
            rx.try_recv(),
            Ok(CoreEvent::CommandDispatched { ref name, ref args }) if name == "editor.save" && *args == payload
        );
        r.insert("T1-F04-02", if ev_ok { pass("CommandDispatched event published") } else { fail("missing CommandDispatched") });

        let list = reg.list_commands();
        let list_ok = list.contains(&"editor.save") && list.contains(&"test.cmd");
        r.insert("T1-F04-03", if list_ok { pass(format!("list_commands returned {:?}", list)) } else { fail("list_commands missing entries") });

        let unk_err = reg.dispatch("nonexistent.cmd", json!({})).is_err();
        r.insert("T1-F04-04", if unk_err { pass("unknown command returned Err") } else { fail("unknown command unexpectedly succeeded") });

        let fail_res = reg.dispatch("test.boom", json!({}));
        let after_ok = reg.dispatch("test.cmd", json!({"ok": 1})).is_ok();
        let fail_ok = fail_res.as_ref().is_err_and(|e| e.to_string().contains("boom")) && after_ok;
        r.insert("T1-F04-05", if fail_ok { pass("failing handler propagated boom & registry healthy") } else { fail("failing handler propagation failed") });
    }

    // T1-F11-05-api
    {
        let ren: Arc<dyn Renderer> = Arc::new(DummyRenderer { redraws: AtomicUsize::new(0) });
        ren.request_redraw(Some(BufferId(1)));
        ren.set_theme(Theme::default());
        r.insert("T1-F11-05-api", pass("Renderer trait object-safe"));
    }

    // T1-F12-04-api
    {
        let ks = KeyShortcut::parse("primary+s");
        let plat_ok = if cfg!(target_os = "macos") {
            Modifiers::PRIMARY.meta && !Modifiers::PRIMARY.ctrl
        } else {
            Modifiers::PRIMARY.ctrl && !Modifiers::PRIMARY.meta
        };
        let ok = plat_ok && ks.is_ok_and(|k| k.key == "s" && k.modifiers.matches_primary());
        r.insert("T1-F12-04-api", if ok { pass("Modifiers::PRIMARY + primary+s verified") } else { fail("Modifiers::PRIMARY mismatch") });
    }

    // T1-F15-03-api, T1-F15-04-api
    {
        let bus = FlumeEventBus::new();
        let rx = bus.subscribe();
        bus.publish(CoreEvent::SyntaxUpdated { id: BufferId(3), revision: Revision(9) });
        let ok = matches!(rx.try_recv(), Ok(CoreEvent::SyntaxUpdated { id: BufferId(3), revision: Revision(9) }));
        r.insert("T1-F15-03-api", if ok { pass("SyntaxUpdated round-trip") } else { fail("SyntaxUpdated failed") });

        let theme = Theme::default();
        let kw = theme.token_color("keyword");
        let fb = theme.token_color("nonexistent.capture.xyz");
        let tok_ok = kw != theme.colors.foreground && fb == theme.colors.foreground;
        r.insert("T1-F15-04-api", if tok_ok { pass("Theme::token_color & fallback verified") } else { fail("Theme::token_color mismatch") });
    }

    // T1-F18-04-api, T1-F19-05-api
    {
        let p = KeyShortcut::parse("primary+p").is_ok_and(|k| k.key == "p" && k.modifiers.matches_primary());
        r.insert("T1-F18-04-api", if p { pass("primary+p parsed") } else { fail("primary+p parse failed") });
        let f = KeyShortcut::parse("primary+shift+f").is_ok_and(|k| k.key == "f" && k.modifiers.matches_primary() && k.modifiers.shift);
        r.insert("T1-F19-05-api", if f { pass("primary+shift+f parsed") } else { fail("primary+shift+f parse failed") });
    }

    // T1-F20-01-api
    {
        let bus = FlumeEventBus::new();
        let rx = bus.subscribe();
        bus.publish(CoreEvent::WorkspaceFileChanged { path: PathBuf::from("src/lib.rs") });
        let ok = matches!(rx.try_recv(), Ok(CoreEvent::WorkspaceFileChanged { .. }));
        r.insert("T1-F20-01-api", if ok { pass("WorkspaceFileChanged published") } else { fail("WorkspaceFileChanged failed") });
    }

    // T1-F21-04-api, T1-F21-05-api
    {
        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let rx = bus.subscribe();
        let reg = CommandRegistry::new(bus);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        reg.register(Arc::new(OkCmd { id: "editor.save", seen }));
        let filtered: Vec<_> = reg.list_commands().into_iter().filter(|c| c.contains("save")).collect();
        r.insert("T1-F21-04-api", if filtered == vec!["editor.save"] { pass("CommandRegistry list_commands filter ok") } else { fail("filter mismatch") });
        let ok_disp = reg.dispatch_default("editor.save").is_ok() && matches!(rx.try_recv(), Ok(CoreEvent::CommandDispatched { .. }));
        r.insert("T1-F21-05-api", if ok_disp { pass("CommandRegistry dispatch_default emitted CommandDispatched") } else { fail("dispatch_default failed") });
    }

    // T1-F22-05-api, T1-F23-01-api, T1-F24-05-api, T1-F32-03
    {
        let diag = Diagnostic {
            range: Position { line: 0, col: 0 }..Position { line: 0, col: 5 },
            severity: DiagnosticSeverity::Error,
            message: "err".into(),
            source: Some("rustc".into()),
        };
        let lsp: Arc<dyn LspProvider> = Arc::new(DummyLsp { diags: vec![diag] });
        let ok_lsp = lsp.diagnostics(BufferId(1)).len() == 1
            && lsp.hover(BufferId(1), Position::default()).is_ok_and(|h| h.is_some())
            && lsp.goto_definition(BufferId(1), Position::default()).is_ok_and(|l| l.len() == 1)
            && lsp.completions(BufferId(1), Position::default()).is_ok_and(|c| c.len() == 1);
        r.insert("T1-F22-05-api", if ok_lsp { pass("LspProvider trait object-safe") } else { fail("LspProvider failed") });
        r.insert("T1-F32-03", if ok_lsp { pass("Arc<dyn LspProvider> Phase 2 AI inspection verified") } else { fail("LspProvider AI hook failed") });

        let bus = FlumeEventBus::new();
        let rx = bus.subscribe();
        bus.publish(CoreEvent::DiagnosticsUpdated { id: BufferId(1) });
        let ev_ok = matches!(rx.try_recv(), Ok(CoreEvent::DiagnosticsUpdated { id: BufferId(1) }));
        r.insert("T1-F23-01-api", if ev_ok { pass("DiagnosticsUpdated published") } else { fail("DiagnosticsUpdated failed") });

        let cfg = LspConfig::default();
        r.insert("T1-F24-05-api", if cfg.idle_timeout_secs > 0 { pass(format!("LspConfig idle_timeout_secs={}", cfg.idle_timeout_secs)) } else { fail("idle_timeout_secs must be > 0") });
    }

    // T1-F25-05-api
    {
        let tmp_dir = std::env::temp_dir().join(format!("seef_api_shim_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let _ = std::fs::create_dir_all(&tmp_dir);
        let mut all_ok = true;
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let name = format!("shim_{ext}");
                let file = tmp_dir.join(format!("{name}.{ext}"));
                let _ = std::fs::write(&file, "@echo off\n");
                let pv = std::env::join_paths([&tmp_dir]).unwrap();
                if platform::find_executable_in_paths(&name, Some(pv.as_os_str())).as_deref() != Some(file.as_path()) {
                    all_ok = false;
                }
            }
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = tmp_dir.join("shim_bin");
            let _ = std::fs::write(&file, "#!/bin/sh\n");
            let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755));
            let pv = std::env::join_paths([&tmp_dir]).unwrap();
            if platform::find_executable_in_paths("shim_bin", Some(pv.as_os_str())).as_deref() != Some(file.as_path()) {
                all_ok = false;
            }
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
        r.insert("T1-F25-05-api", if all_ok { pass("find_executable_in_paths resolved shims") } else { fail("shim resolution failed") });
    }

    // T1-F27-05-api
    {
        let bus = FlumeEventBus::new();
        let rx = bus.subscribe();
        bus.publish(CoreEvent::GitStatusChanged { root: PathBuf::from(".") });
        let ok = matches!(rx.try_recv(), Ok(CoreEvent::GitStatusChanged { .. }));
        r.insert("T1-F27-05-api", if ok { pass("GitStatusChanged published") } else { fail("GitStatusChanged failed") });
    }

    // T1-F28-01-api, T1-F28-03
    {
        let dirs_ok = platform::project_dirs().is_some()
            && platform::config_dir().is_some_and(|p| p.to_string_lossy().to_ascii_lowercase().contains("seef"));
        r.insert("T1-F28-01-api", if dirs_ok { pass("ProjectDirs/config_dir resolved for seef") } else { fail("ProjectDirs resolution failed") });

        let def = Config::default();
        let round = serde_json::to_string(&def)
            .ok()
            .and_then(|s| serde_json::from_str::<Config>(&s).ok())
            .is_some_and(|c| c == def);
        let partial = serde_json::from_str::<Config>(r#"{"editor":{"tab_size":2}}"#)
            .is_ok_and(|c| c.editor.tab_size == 2 && c.theme == "seef-dark");
        r.insert("T1-F28-03", if round && partial { pass("Config round-trip & partial override verified") } else { fail("Config serde failed") });
    }

    // T1-F29-02-api, T1-F29-03
    {
        let k_ok = KeyShortcut::parse("primary+k").is_ok_and(|k| k.key == "k" && k.modifiers.matches_primary());
        r.insert("T1-F29-02-api", if k_ok { pass("primary+k parsed") } else { fail("primary+k failed") });

        let dark = Theme::default();
        let light = Theme::seef_light();
        let hex = ColorToken::from_hex("#1e1e2e");
        let ok = dark.name == "seef-dark"
            && light.name == "seef-light"
            && dark.colors.background != light.colors.background
            && hex.is_ok_and(|c| c == ColorToken::rgb(0x1E, 0x1E, 0x2E));
        r.insert("T1-F29-03", if ok { pass("Theme dark/light & ColorToken::from_hex verified") } else { fail("Theme check failed") });
    }

    // T1-F30-02-api
    {
        let host: Arc<dyn PluginHost> = Arc::new(DummyPluginHost);
        let pcfg = PluginConfig::default();
        let ok = host.loaded_plugins().is_empty()
            && pcfg.max_memory_bytes == 64 * 1024 * 1024
            && pcfg.fuel_budget > 0;
        r.insert("T1-F30-02-api", if ok { pass("PluginHost trait & 64MB/fuel config verified") } else { fail("PluginHost/PluginConfig mismatch") });
    }

    // T1-F32-04
    {
        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let rx = bus.subscribe();
        let reg = CommandRegistry::new(bus);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        reg.register(Arc::new(OkCmd { id: "ai.apply_patch", seen }));
        let ok = reg.dispatch("ai.apply_patch", json!({"hunks": 2})).is_ok()
            && matches!(rx.try_recv(), Ok(CoreEvent::CommandDispatched { ref name, .. }) if name == "ai.apply_patch");
        r.insert("T1-F32-04", if ok { pass("ai.apply_patch dispatched & emitted CommandDispatched") } else { fail("ai.apply_patch failed") });
    }

    println!("{}", serde_json::to_string(&r).unwrap());
}
"##;

const PROBE_SEEF_CORE_MAIN: &str = r##"
use seef_api::*;
use seef_core::*;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(serde::Serialize)]
struct Check {
    ok: bool,
    detail: String,
}

fn pass(msg: impl Into<String>) -> Check {
    Check { ok: true, detail: msg.into() }
}
fn fail(msg: impl Into<String>) -> Check {
    Check { ok: false, detail: msg.into() }
}

fn main() {
    let mut r: BTreeMap<&'static str, Check> = BTreeMap::new();
    let work_dir = std::env::temp_dir().join(format!("seef_core_probe_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work_dir);
    std::fs::create_dir_all(&work_dir).unwrap();

    // T1-F02-02
    {
        let buf = TextBuffer::from_str(BufferId(1), "a🦀b", LineEnding::Lf);
        let snap = buf.snapshot();
        let b = snap.position_to_byte(Position { line: 0, col: 3 }).unwrap_or(999);
        let ok = b == 6 && snap.byte_to_position(b).ok() == Some(Position { line: 0, col: 3 });
        r.insert("T1-F02-02", if ok { pass("Position {0,3} -> byte 6 on a🦀b") } else { fail(format!("got byte {b}")) });
    }

    // T1-F02-03 & T1-F02-04
    {
        let mut buf = TextBuffer::from_str(BufferId(2), "hello", LineEnding::Lf);
        let ins_ok = buf.apply_edits(vec![TextEdit { range: 5..5, new_text: " world".into() }]).is_ok()
            && buf.snapshot().text() == "hello world";
        r.insert("T1-F02-03", if ins_ok { pass("TextEdit byte-range insert -> 'hello world'") } else { fail(format!("got {:?}", buf.snapshot().text())) });

        let rep_ok = buf.apply_edits(vec![TextEdit { range: 0..5, new_text: "hi".into() }]).is_ok()
            && buf.snapshot().text() == "hi world";
        let del_ok = buf.apply_edits(vec![TextEdit { range: 2..8, new_text: String::new() }]).is_ok()
            && buf.snapshot().text() == "hi";
        r.insert("T1-F02-04", if rep_ok && del_ok { pass("TextEdit replace & delete verified") } else { fail(format!("got {:?}", buf.snapshot().text())) });
    }

    // T1-F05-01..05
    {
        let f1 = work_dir.join("f1.txt");
        let f2 = work_dir.join("f1_saveas.txt");
        std::fs::write(&f1, b"alpha\nbeta\n").unwrap();
        let open_res = TextBuffer::open_file(BufferId(10), &f1, LineEnding::Lf);
        let mut buf = open_res.unwrap();
        let ok1 = buf.snapshot().text() == "alpha\nbeta\n" && buf.revision() == Revision(0);
        r.insert("T1-F05-01", if ok1 { pass("TextBuffer::open_file loaded verbatim at rev 0") } else { fail("open_file mismatch") });

        buf.move_cursors(CursorMotion::DocumentEnd, false);
        let _ = buf.insert_text("gamma");
        let rev_after = buf.revision();
        let save_ok = buf.save_to_path(&f1).is_ok() && std::fs::read(&f1).unwrap() == b"alpha\nbeta\ngamma" && rev_after > Revision(0);
        r.insert("T1-F05-02", if save_ok { pass("edit + save_to_path exact bytes & revision bumped") } else { fail("save_to_path mismatch") });

        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let f1_clone = f1.clone();
        let async_ok = rt.block_on(async move {
            let loaded = tokio::task::spawn_blocking(move || TextBuffer::open_file(BufferId(11), &f1_clone, LineEnding::Lf)).await.unwrap().unwrap();
            let snap = loaded.snapshot();
            let out_p = f1.with_file_name("async_out.txt");
            let out_p2 = out_p.clone();
            tokio::task::spawn_blocking(move || snap.write_to_path(&out_p2)).await.unwrap().unwrap();
            std::fs::read(&out_p).unwrap() == b"alpha\nbeta\ngamma"
        });
        r.insert("T1-F05-03", if async_ok { pass("tokio async spawn_blocking load/save ok") } else { fail("tokio async load/save failed") });

        let _ = buf.insert_text("_v2");
        let saveas_ok = buf.save_to_path(&f2).is_ok()
            && std::fs::read(&f2).unwrap() == b"alpha\nbeta\ngamma_v2"
            && std::fs::read(work_dir.join("f1.txt")).unwrap() == b"alpha\nbeta\ngamma";
        r.insert("T1-F05-04", if saveas_ok { pass("save-as preserved original file") } else { fail("save-as failed") });

        let miss_ok = TextBuffer::open_file(BufferId(12), work_dir.join("does_not_exist.rs"), LineEnding::Lf).is_err();
        r.insert("T1-F05-05", if miss_ok { pass("missing file returned Err") } else { fail("missing file unexpectedly succeeded") });
    }

    // T1-F06-01..05
    {
        let lf_p = work_dir.join("le_lf.txt");
        let crlf_p = work_dir.join("le_crlf.txt");
        std::fs::write(&lf_p, b"one\ntwo\n").unwrap();
        std::fs::write(&crlf_p, b"one\r\ntwo\r\n").unwrap();

        let mut lf_buf = TextBuffer::open_file(BufferId(20), &lf_p, LineEnding::CrLf).unwrap();
        let mut crlf_buf = TextBuffer::open_file(BufferId(21), &crlf_p, LineEnding::Lf).unwrap();
        r.insert("T1-F06-01", if lf_buf.line_ending() == LineEnding::Lf { pass("detected Lf") } else { fail("failed to detect Lf") });
        r.insert("T1-F06-02", if crlf_buf.line_ending() == LineEnding::CrLf { pass("detected CrLf") } else { fail("failed to detect CrLf") });

        crlf_buf.move_cursors(CursorMotion::LineEnd, false);
        let _ = crlf_buf.insert_newline();
        let _ = crlf_buf.insert_text("mid");
        crlf_buf.save_to_path(&crlf_p).unwrap();
        let crlf_bytes = std::fs::read(&crlf_p).unwrap();
        let lfs = crlf_bytes.iter().filter(|&&b| b == b'\n').count();
        let crlfs = crlf_bytes.windows(2).filter(|w| w == b"\r\n").count();
        r.insert("T1-F06-03", if lfs == 3 && lfs == crlfs { pass("CRLF preserved on edit+save") } else { fail("CRLF leaked LF") });

        lf_buf.move_cursors(CursorMotion::LineEnd, false);
        let _ = lf_buf.insert_newline();
        let _ = lf_buf.insert_text("mid");
        lf_buf.save_to_path(&lf_p).unwrap();
        let lf_bytes = std::fs::read(&lf_p).unwrap();
        r.insert("T1-F06-04", if !lf_bytes.contains(&b'\r') && lf_bytes.iter().filter(|&&b| b == b'\n').count() == 3 { pass("LF preserved on edit+save") } else { fail("LF leaked CR") });

        lf_buf.set_line_ending(LineEnding::CrLf);
        lf_buf.save_to_path(&lf_p).unwrap();
        let conv = std::fs::read(&lf_p).unwrap();
        let conv_ok = conv.windows(2).filter(|w| w == b"\r\n").count() == 3;
        r.insert("T1-F06-05", if conv_ok { pass("Lf -> CrLf conversion saved") } else { fail("line ending conversion failed") });
    }

    // T1-F07-01..05
    {
        let mut buf = TextBuffer::from_str(BufferId(30), "hello\nworld\n", LineEnding::CrLf);
        let s1 = buf.snapshot();
        let r1 = s1.revision();
        let _ = buf.insert_text("X");
        let s2 = buf.snapshot();
        r.insert("T1-F07-01", if s1.text() == "hello\nworld\n" && s1.revision() == r1 && s2.text() != s1.text() { pass("snapshot immutable across edits") } else { fail("snapshot mutated") });
        let crlf_snap = TextBuffer::from_str(BufferId(33), "hello\r\nworld\r\n", LineEnding::Lf).snapshot();
        r.insert("T1-F07-05", if s1.line_ending() == LineEnding::Lf && crlf_snap.line_ending() == LineEnding::CrLf { pass("snapshot preserved Lf and CrLf line_ending") } else { fail("snapshot line_ending mismatch") });

        let line_ok = s1.line_without_ending(0).as_deref() == Some("hello")
            && s1.slice_bytes(0..5).ok().as_deref() == Some("hello")
            && s1.position_to_byte(Position { line: 1, col: 0 }).ok() == Some(6)
            && s1.byte_to_position(6).ok() == Some(Position { line: 1, col: 0 });
        r.insert("T1-F07-04", if line_ok { pass("snapshot slice/coord consistency ok") } else { fail("snapshot coord mismatch") });

        // 10MB clone benchmark (<5ms for 1,000 clones)
        let chunk = "let val = compute_fast(alpha, beta);\n";
        let mut big = String::with_capacity(10_500_000);
        while big.len() < 10_200_000 { big.push_str(chunk); }
        let big_buf = TextBuffer::from_str(BufferId(31), &big, LineEnding::Lf);
        let big_snap = big_buf.snapshot();
        let t0 = Instant::now();
        let mut sink = 0usize;
        for _ in 0..1000 {
            let c = big_snap.clone();
            sink = sink.wrapping_add(c.len_bytes());
        }
        let clone_dt = t0.elapsed();
        let clone_ok = clone_dt < Duration::from_millis(5) && sink > 0;
        r.insert("T1-F07-02", if clone_ok { pass(format!("1,000 10MB clones in {:?}", clone_dt)) } else { fail(format!("1,000 clones took {:?} (>=5ms)", clone_dt)) });

        // 8 threads concurrent reads + 500 live edits
        let mut live = TextBuffer::from_str(BufferId(32), "0123456789\n", LineEnding::Lf);
        let shared = Arc::new(std::sync::RwLock::new(live.snapshot()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ok_reads = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut readers = Vec::new();
        for _ in 0..8 {
            let sh = Arc::clone(&shared);
            let st = Arc::clone(&stop);
            let okf = Arc::clone(&ok_reads);
            readers.push(std::thread::spawn(move || {
                while !st.load(std::sync::atomic::Ordering::Relaxed) {
                    let s = sh.read().unwrap().clone();
                    if s.len_lines() == 0 {
                        okf.store(false, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            }));
        }
        for i in 0..500 {
            let _ = live.insert_text("a");
            if i % 10 == 0 {
                *shared.write().unwrap() = live.snapshot();
            }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for h in readers { let _ = h.join(); }
        r.insert("T1-F07-03", if ok_reads.load(std::sync::atomic::Ordering::Relaxed) && live.revision() == Revision(500) { pass("8 reader threads + 500 edits clean") } else { fail("concurrent snapshot read failed") });
    }

    // T1-F08-01..05
    {
        let mut b1 = TextBuffer::from_str(BufferId(40), "ab\ncd", LineEnding::Lf);
        let _ = b1.insert_text("X");
        b1.move_cursors(CursorMotion::Down, false);
        b1.move_cursors(CursorMotion::LineEnd, false);
        let _ = b1.backspace();
        r.insert("T1-F08-01", if b1.snapshot().text() == "Xab\nc" { pass("single cursor insert/motion/backspace") } else { fail(format!("got {:?}", b1.snapshot().text())) });

        let mut b2 = TextBuffer::from_str(BufferId(41), "l0\nl1\nl2\nl3", LineEnding::Lf);
        b2.set_cursor(Position { line: 0, col: 0 });
        b2.add_cursor(Position { line: 1, col: 0 });
        b2.add_cursor(Position { line: 2, col: 0 });
        b2.add_cursor(Position { line: 3, col: 0 });
        let _ = b2.insert_text(">");
        r.insert("T1-F08-02", if b2.snapshot().text() == ">l0\n>l1\n>l2\n>l3" { pass("4-line multi-cursor insert") } else { fail(format!("got {:?}", b2.snapshot().text())) });

        let mut b3 = TextBuffer::from_str(BufferId(42), "hello world", LineEnding::Lf);
        // Forward (0..5) and backward (11..6)
        b3.set_cursor(Position { line: 0, col: 0 });
        // Use SelectionSet via move_cursors or direct selections? Test Selection replacement via insert_text on backward/forward
        let mut b3_fwd = TextBuffer::from_str(BufferId(43), "hello world", LineEnding::Lf);
        b3_fwd.move_cursors(CursorMotion::WordRight, true); // selects "hello "
        let _ = b3_fwd.insert_text("hi ");
        let mut b3_bwd = TextBuffer::from_str(BufferId(44), "hello", LineEnding::Lf);
        b3_bwd.move_cursors(CursorMotion::LineEnd, false);
        b3_bwd.move_cursors(CursorMotion::LineStart, true); // anchor=5, head=0
        let _ = b3_bwd.insert_text("Z");
        r.insert("T1-F08-03", if b3_fwd.snapshot().text() == "hi world" && b3_bwd.snapshot().text() == "Z" { pass("forward & backward selection replacement") } else { fail("selection replacement mismatch") });

        let mut b4 = TextBuffer::from_str(BufferId(45), "ab cd", LineEnding::Lf);
        b4.set_cursor(Position { line: 0, col: 1 });
        b4.add_cursor(Position { line: 0, col: 4 });
        let _ = b4.backspace();
        let _ = b4.delete_forward();
        r.insert("T1-F08-04", if b4.snapshot().text() == " " { pass("multi-cursor backspace + delete_forward") } else { fail(format!("got {:?}", b4.snapshot().text())) });

        let sels = SelectionSet::from_selections(vec![Selection::new(0, 4), Selection::new(2, 6)], 10);
        r.insert("T1-F08-05", if sels.len() == 1 && sels.primary().range() == (0..6) { pass("overlapping selections merged to 0..6") } else { fail(format!("overlap merge failed: {:?}", sels.all())) });
    }

    // T1-F09-01..05
    {
        let mut b1 = TextBuffer::from_str(BufferId(50), "a", LineEnding::Lf);
        b1.move_cursors(CursorMotion::LineEnd, false);
        let _ = b1.insert_text("b");
        let _ = b1.insert_text("c");
        let _ = b1.undo();
        let u1 = b1.snapshot().text();
        let _ = b1.undo();
        let u2 = b1.snapshot().text();
        let _ = b1.redo();
        let r1 = b1.snapshot().text();
        r.insert("T1-F09-01", if u1 == "ab" && u2 == "a" && r1 == "ab" { pass("linear undo/redo ok") } else { fail("linear undo/redo mismatch") });

        let mut b2 = TextBuffer::from_str(BufferId(51), "base", LineEnding::Lf);
        b2.move_cursors(CursorMotion::LineEnd, false);
        let _ = b2.insert_text("_A");
        let _ = b2.undo();
        let _ = b2.insert_text("_B");
        let _ = b2.undo();
        let branches = b2.history().branch_count();
        let _ = b2.redo_branch(0);
        let ba = b2.snapshot().text();
        let _ = b2.undo();
        let _ = b2.redo_branch(1);
        let bb = b2.snapshot().text();
        r.insert("T1-F09-02", if branches == 2 && ba == "base_A" && bb == "base_B" { pass("undo tree 2 branches preserved") } else { fail("undo tree branching failed") });

        let mut b3 = TextBuffer::from_str(BufferId(52), "0123456789", LineEnding::Lf);
        let edits: Vec<TextEdit> = (0..5).map(|i| TextEdit { range: (i * 2)..(i * 2 + 1), new_text: "X".into() }).collect();
        let _ = b3.apply_edits(edits);
        let mid = b3.snapshot().text();
        let _ = b3.undo();
        r.insert("T1-F09-03", if mid == "X1X3X5X7X9" && b3.snapshot().text() == "0123456789" { pass("5-edit batch undone in 1 step") } else { fail("batch undo failed") });

        let mut b4 = TextBuffer::from_str(BufferId(53), "aa bb", LineEnding::Lf);
        b4.set_cursor(Position { line: 0, col: 0 });
        b4.add_cursor(Position { line: 0, col: 3 });
        let _ = b4.insert_text("!");
        let _ = b4.undo();
        r.insert("T1-F09-04", if b4.snapshot().text() == "aa bb" && b4.selections().len() == 2 { pass("multi-cursor undo restored text & 2 cursors") } else { fail("multi-cursor undo mismatch") });

        let mut b5 = TextBuffer::from_str(BufferId(54), "abcd", LineEnding::Lf);
        let rev0 = b5.revision();
        let err = b5.apply_edits(vec![
            TextEdit { range: 0..1, new_text: "A".into() },
            TextEdit { range: 1..2, new_text: "B".into() },
            TextEdit { range: 99..100, new_text: "Z".into() },
        ]);
        r.insert("T1-F09-05", if err.is_err() && b5.snapshot().text() == "abcd" && b5.revision() == rev0 { pass("invalid batch rolled back with 0 mutation") } else { fail("invalid batch mutated buffer") });
    }

    // T1-F10-01..04
    {
        let interner = Interner::new();
        let k1 = interner.intern("function.rust");
        let k2 = interner.intern("function.rust");
        r.insert("T1-F10-01", if k1 == k2 && interner.resolve(k1) == "function.rust" { pass("Interner deduplicated identical keys") } else { fail("Interner dedup failed") });

        let handles: Vec<_> = (0..8).map(|t| {
            let int = interner.clone();
            std::thread::spawn(move || {
                let _ = t;
                let mut first = None;
                for i in 0..10_000 {
                    let s = int.intern(&format!("sym_{}", i % 50));
                    if i == 0 { first = Some(s); }
                }
                first.unwrap()
            })
        }).collect();
        let syms: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let conc_ok = syms.windows(2).all(|w| w[0] == w[1]);
        r.insert("T1-F10-02", if conc_ok { pass("8x10,000 concurrent interning consistent") } else { fail("concurrent interning mismatch") });

        let int3 = Interner::new();
        for i in 0..50_000 {
            let _ = int3.intern(&format!("tok_{}", i % 25));
        }
        r.insert("T1-F10-03", if int3.len() == 25 { pass("50,000 duplicates yielded len == 25") } else { fail(format!("expected len 25, got {}", int3.len())) });

        let p1 = std::path::Path::new(r"C:\src\🦀.rs");
        let p2 = std::path::Path::new("/home/user/日本語.ts");
        let s1 = interner.intern_path(p1);
        let s2 = interner.intern_path(p2);
        let path_ok = interner.resolve(s1) == r"C:\src\🦀.rs" && interner.resolve(s2) == "/home/user/日本語.ts";
        r.insert("T1-F10-04", if path_ok { pass("Unicode & path separator interning round-trip") } else { fail("path interning failed") });
    }

    // T1-F12-01..03-core
    {
        let mut b = TextBuffer::from_str(BufferId(60), "ab\ncd", LineEnding::Lf);
        let _ = b.insert_text("12");
        r.insert("T1-F12-01-core", if b.snapshot().text() == "12ab\ncd" { pass("typing insert_text ok") } else { fail("insert_text failed") });

        b.move_cursors(CursorMotion::Down, false);
        b.move_cursors(CursorMotion::Left, false);
        let pos_ok = b.primary_position() == Position { line: 1, col: 1 };
        r.insert("T1-F12-02-core", if pos_ok { pass("arrow CursorMotion ok") } else { fail("CursorMotion mismatch") });

        b.move_cursors(CursorMotion::LineStart, false);
        let _ = b.backspace();
        r.insert("T1-F12-03-core", if b.snapshot().text() == "12abcd" { pass("backspace across newline joined lines") } else { fail(format!("got {:?}", b.snapshot().text())) });
    }

    // T1-F32-01 & T1-F32-02
    {
        let store = Arc::new(BufferStore::new());
        store.insert(TextBuffer::from_str(BufferId(70), "fn ai() {}", LineEnding::Lf));
        let reader: Arc<dyn BufferReader> = store;
        let snap = reader.snapshot(BufferId(70)).unwrap();
        let rev = reader.apply_edits(BufferId(70), vec![TextEdit { range: 8..10, new_text: "{ 42 }".into() }]).unwrap();
        let ok1 = snap.text() == "fn ai() {}" && reader.snapshot(BufferId(70)).unwrap().text() == "fn ai() { 42 }" && rev == Revision(1);
        r.insert("T1-F32-01", if ok1 { pass("BufferReader concurrent snapshot isolation ok") } else { fail("BufferReader snapshot mismatch") });

        let mut tx_buf = TextBuffer::from_str(BufferId(71), "let a = 1;\nlet b = 2;", LineEnding::Lf);
        let _ = tx_buf.apply_edits(vec![
            TextEdit { range: 8..9, new_text: "10".into() },
            TextEdit { range: 19..20, new_text: "20".into() },
        ]).unwrap();
        let edited = tx_buf.snapshot().text();
        let _ = tx_buf.undo().unwrap();
        let ok2 = edited == "let a = 10;\nlet b = 20;" && tx_buf.snapshot().text() == "let a = 1;\nlet b = 2;";
        r.insert("T1-F32-02", if ok2 { pass("AI multi-edit atomic transaction & 1-undo ok") } else { fail("AI multi-edit undo failed") });
    }

    let _ = std::fs::remove_dir_all(&work_dir);
    println!("{}", serde_json::to_string(&r).unwrap());
}
"##;

const PROBE_SEEF_APP_MAIN: &str = r##"
use seef_api::{BufferReader, CoreEvent, EventBus, Position};
use seef_app::{build_app_context, parse_cli_args, parse_target_spec};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

#[derive(serde::Serialize)]
struct Check {
    ok: bool,
    detail: String,
}

fn pass(msg: impl Into<String>) -> Check {
    Check { ok: true, detail: msg.into() }
}
fn fail(msg: impl Into<String>) -> Check {
    Check { ok: false, detail: msg.into() }
}

fn main() {
    let mut r: BTreeMap<&'static str, Check> = BTreeMap::new();

    // T1-F13-01
    {
        let dot = parse_cli_args([OsString::from("seef"), OsString::from(".")]);
        let ok = dot.is_ok_and(|a| a.workspace_root == Some(PathBuf::from(".")));
        r.insert("T1-F13-01", if ok { pass("parse_cli_args('.') resolved workspace_root") } else { fail("parse_cli_args('.') failed") });
    }

    // T1-F13-02
    {
        let u = parse_cli_args([OsString::from("seef"), OsString::from("file.rs:42")]);
        let (_, win_file, win_pos) = parse_target_spec(r"C:\proj\main.rs:42");
        let ok = u.is_ok_and(|a| a.file_path == Some(PathBuf::from("file.rs")) && a.initial_position == Some(Position { line: 41, col: 0 }))
            && win_file == Some(PathBuf::from(r"C:\proj\main.rs"))
            && win_pos == Some(Position { line: 41, col: 0 });
        r.insert("T1-F13-02", if ok { pass("CLI file:line & Windows drive letter parsed to line 41 (0-based)") } else { fail("file:line parsing failed") });
    }

    // T1-F13-05 & T1-F12-05
    {
        let args = parse_cli_args([OsString::from("seef"), OsString::from("--smoke-check"), OsString::from(".")]).unwrap();
        match build_app_context(args) {
            Ok(bundle) => {
                let di_ok = bundle.commands.has_command("editor.save")
                    && !bundle.buffer_store.open_buffers().is_empty()
                    && bundle.theme.name == "seef-dark"
                    && bundle.config.editor.tab_size > 0;
                r.insert("T1-F13-05", if di_ok { pass("build_app_context wired EventBus, CommandRegistry, BufferStore, Config, Theme") } else { fail("AppContextBundle missing expected components") });

                let rx = bundle.event_bus.subscribe();
                let save_ok = bundle.commands.dispatch_default("editor.save").is_ok()
                    && matches!(rx.try_recv(), Ok(CoreEvent::CommandDispatched { ref name, .. }) if name == "editor.save");
                r.insert("T1-F12-05", if save_ok { pass("editor.save dispatched via CommandRegistry -> CommandDispatched") } else { fail("editor.save wiring failed") });
            }
            Err(e) => {
                r.insert("T1-F13-05", fail(format!("build_app_context failed: {e:#}")));
                r.insert("T1-F12-05", fail(format!("build_app_context failed: {e:#}")));
            }
        }
    }

    println!("{}", serde_json::to_string(&r).unwrap());
}
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_run_tier1_emits_exact_165_unique_checks_on_empty_workspace() {
        let empty = tempfile::tempdir().expect("tempdir");
        let cfg = RunConfig {
            workspace_root: empty.path().to_path_buf(),
            tiers: vec![Tier::Tier1],
            json_output: false,
            keep_temp: false,
        };
        let results = run_tier1(&cfg);
        assert_eq!(results.len(), 165, "Tier 1 must emit exactly 165 checks");

        let mut ids = std::collections::BTreeSet::new();
        for res in &results {
            assert_eq!(res.tier, Tier::Tier1);
            assert_eq!(res.status, TestStatus::Fail, "empty workspace must fail {}", res.id);
            assert!(!res.id.contains("STUB"), "must have zero stubs: {}", res.id);
            assert!(ids.insert(res.id.clone()), "duplicate check ID: {}", res.id);
        }

        for feat in 1..=33u16 {
            for idx in 1..=5u8 {
                let expected = format!("T1-F{feat:02}-{idx:02}");
                assert!(ids.contains(&expected), "missing check ID {expected}");
            }
        }
    }
}
