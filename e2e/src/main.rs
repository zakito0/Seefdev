use seef_e2e::mock_lsp::{MockLspOptions, serve_stdio};
use seef_e2e::{RunConfig, SuiteReport, Tier, run_self_tests, run_suite};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug)]
enum CliMode {
    RunSuite(RunConfig),
    SelfTest { json_output: bool },
    MockLspStdio(MockLspOptions),
    Help,
}

fn default_workspace_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.file_name().and_then(|n| n.to_str()) == Some("e2e") {
        cwd.parent().map(PathBuf::from).unwrap_or(cwd)
    } else {
        cwd
    }
}

fn print_help() {
    println!(
        "seef-e2e - Opaque-box E2E test harness & fixtures for Seef IDE\n\n\
         USAGE:\n\
         \tseef-e2e [OPTIONS]\n\n\
         OPTIONS:\n\
         \t--root <path>         Workspace root to test (defaults to current workspace or ..)\n\
         \t--tier <1|2|3|4|all>  Select tier(s) to run (repeatable or comma-separated; default: all)\n\
         \t--self-test           Run E2E infrastructure self-tests\n\
         \t--mock-lsp-stdio      Run built-in JSON-RPC 2.0 mock LSP server on stdio\n\
         \t--log <path>          Write mock LSP traffic log to <path> (with --mock-lsp-stdio)\n\
         \t--ignore-shutdown     Ignore LSP shutdown/exit (for hibernation timeout tests)\n\
         \t--json                Output SuiteReport as machine-readable JSON\n\
         \t--keep-temp           Preserve temporary probe directories\n\
         \t-h, --help            Print this help message"
    );
}

fn parse_tiers(spec: &str, target: &mut Vec<Tier>) -> Result<(), String> {
    for part in spec.split(',') {
        let trimmed = part.trim();
        if trimmed.eq_ignore_ascii_case("all") {
            for t in Tier::all() {
                if !target.contains(&t) {
                    target.push(t);
                }
            }
        } else {
            let num: u8 = trimmed
                .parse()
                .map_err(|_| format!("invalid --tier value: '{trimmed}' (expected 1|2|3|4|all)"))?;
            let tier = Tier::from_num(num).ok_or_else(|| {
                format!("invalid --tier value: '{trimmed}' (expected 1|2|3|4|all)")
            })?;
            if !target.contains(&tier) {
                target.push(tier);
            }
        }
    }
    Ok(())
}

fn parse_args<I, S>(args: I) -> Result<CliMode, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let raw: Vec<String> = args.into_iter().map(Into::into).collect();
    let mut workspace_root: Option<PathBuf> = None;
    let mut tiers: Vec<Tier> = Vec::new();
    let mut self_test = false;
    let mut mock_lsp = false;
    let mut log_path: Option<PathBuf> = None;
    let mut ignore_shutdown = false;
    let mut json_output = false;
    let mut keep_temp = false;

    let mut i = 1usize;
    while i < raw.len() {
        let arg = raw[i].as_str();
        match arg {
            "-h" | "--help" => return Ok(CliMode::Help),
            "--self-test" => self_test = true,
            "--mock-lsp-stdio" => mock_lsp = true,
            "--ignore-shutdown" => ignore_shutdown = true,
            "--json" => json_output = true,
            "--keep-temp" => keep_temp = true,
            "--root" => {
                i += 1;
                let val = raw
                    .get(i)
                    .ok_or_else(|| "--root requires a <path> argument".to_string())?;
                workspace_root = Some(PathBuf::from(val));
            }
            _ if arg.starts_with("--root=") => {
                workspace_root = Some(PathBuf::from(&arg["--root=".len()..]));
            }
            "--tier" => {
                i += 1;
                let val = raw
                    .get(i)
                    .ok_or_else(|| "--tier requires a <1|2|3|4|all> argument".to_string())?;
                parse_tiers(val, &mut tiers)?;
            }
            _ if arg.starts_with("--tier=") => {
                parse_tiers(&arg["--tier=".len()..], &mut tiers)?;
            }
            "--log" => {
                i += 1;
                let val = raw
                    .get(i)
                    .ok_or_else(|| "--log requires a <path> argument".to_string())?;
                log_path = Some(PathBuf::from(val));
            }
            _ if arg.starts_with("--log=") => {
                log_path = Some(PathBuf::from(&arg["--log=".len()..]));
            }
            other => {
                return Err(format!("unknown argument: '{other}' (use --help for usage)"));
            }
        }
        i += 1;
    }

    if self_test && mock_lsp {
        return Err("--self-test and --mock-lsp-stdio cannot be combined".to_string());
    }
    if mock_lsp {
        return Ok(CliMode::MockLspStdio(MockLspOptions {
            ignore_shutdown,
            log_path,
        }));
    }
    if self_test {
        return Ok(CliMode::SelfTest { json_output });
    }

    Ok(CliMode::RunSuite(RunConfig {
        workspace_root: workspace_root.unwrap_or_else(default_workspace_root),
        tiers: if tiers.is_empty() { Tier::all() } else { tiers },
        json_output,
        keep_temp,
    }))
}

fn emit_report(report: &SuiteReport, json_output: bool) -> ExitCode {
    if json_output {
        match serde_json::to_string_pretty(report) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("failed to serialize SuiteReport as JSON: {e}");
                return ExitCode::from(2);
            }
        }
    } else {
        print!("{}", report.to_human_summary());
    }

    if report.all_passed() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn main() -> ExitCode {
    let mode = match parse_args(std::env::args()) {
        Ok(m) => m,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(2);
        }
    };

    match mode {
        CliMode::Help => {
            print_help();
            ExitCode::SUCCESS
        }
        CliMode::SelfTest { json_output } => {
            let report = run_self_tests();
            emit_report(&report, json_output)
        }
        CliMode::MockLspStdio(options) => match serve_stdio(options) {
            Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
            Err(err) => {
                eprintln!("mock-lsp-stdio error: {err:#}");
                ExitCode::from(1)
            }
        },
        CliMode::RunSuite(config) => {
            let report = run_suite(&config);
            emit_report(&report, config.json_output)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cli_parse_self_test_and_json() {
        let mode = parse_args(["seef-e2e", "--self-test", "--json"]).expect("parse");
        assert!(matches!(mode, CliMode::SelfTest { json_output: true }));
    }

    #[test]
    fn test_cli_parse_mock_lsp_stdio_with_flags() {
        let mode = parse_args([
            "seef-e2e",
            "--mock-lsp-stdio",
            "--log",
            "trace.log",
            "--ignore-shutdown",
        ])
        .expect("parse");
        match mode {
            CliMode::MockLspStdio(opts) => {
                assert!(opts.ignore_shutdown);
                assert_eq!(opts.log_path, Some(PathBuf::from("trace.log")));
            }
            other => panic!("unexpected mode: {other:?}"),
        }
    }

    #[test]
    fn test_cli_parse_tiers_and_root() {
        let mode = parse_args(["seef-e2e", "--root", "..", "--tier", "1,3"]).expect("parse");
        match mode {
            CliMode::RunSuite(cfg) => {
                assert_eq!(cfg.workspace_root, PathBuf::from(".."));
                assert_eq!(cfg.tiers, vec![Tier::Tier1, Tier::Tier3]);
            }
            other => panic!("unexpected mode: {other:?}"),
        }
    }

    #[test]
    fn test_cli_rejects_unknown_flag() {
        let err = parse_args(["seef-e2e", "--bogus"]).expect_err("must reject unknown flag");
        assert!(err.contains("unknown argument"));
    }
}
