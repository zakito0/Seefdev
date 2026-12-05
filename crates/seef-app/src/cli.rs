use std::ffi::OsString;
use std::path::{Path, PathBuf};

use seef_api::Position;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CliArgs {
    pub workspace_root: Option<PathBuf>,
    pub file_path: Option<PathBuf>,
    pub initial_position: Option<Position>,
    pub smoke_check: bool,
    pub show_help: bool,
}

fn is_windows_drive_prefix(s: &str) -> bool {
    s.len() == 1 && s.as_bytes()[0].is_ascii_alphabetic()
}

fn parse_one_based_usize(s: &str) -> Option<usize> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val = s.parse::<usize>().ok()?;
    if val == 0 { None } else { Some(val) }
}

pub fn parse_target_spec(raw: &str) -> (Option<PathBuf>, Option<PathBuf>, Option<Position>) {
    let as_path = Path::new(raw);
    if as_path.exists() {
        if as_path.is_dir() {
            return (Some(as_path.to_path_buf()), None, None);
        }
        return (None, Some(as_path.to_path_buf()), None);
    }

    if let Some((prefix1, suffix1)) = raw.rsplit_once(':')
        && let Some(n1) = parse_one_based_usize(suffix1)
        && !is_windows_drive_prefix(prefix1)
    {
        if !Path::new(prefix1).exists()
            && let Some((prefix2, suffix2)) = prefix1.rsplit_once(':')
            && let Some(n2) = parse_one_based_usize(suffix2)
            && !is_windows_drive_prefix(prefix2)
        {
            return (
                None,
                Some(PathBuf::from(prefix2)),
                Some(Position {
                    line: n2 - 1,
                    col: n1 - 1,
                }),
            );
        }

        return (
            None,
            Some(PathBuf::from(prefix1)),
            Some(Position {
                line: n1 - 1,
                col: 0,
            }),
        );
    }

    (None, Some(PathBuf::from(raw)), None)
}

pub fn parse_cli_args<I>(args: I) -> anyhow::Result<CliArgs>
where
    I: IntoIterator<Item = OsString>,
{
    let mut parsed = CliArgs::default();
    let mut iter = args.into_iter();
    // Skip executable name
    let _ = iter.next();
    let mut end_of_options = false;

    for arg in iter {
        let s = arg.to_string_lossy();
        if !end_of_options {
            match s.as_ref() {
                "--smoke-check" => {
                    parsed.smoke_check = true;
                    continue;
                }
                "--help" | "-h" => {
                    parsed.show_help = true;
                    continue;
                }
                "--" => {
                    end_of_options = true;
                    continue;
                }
                other if other.starts_with('-') && other != "-" => {
                    anyhow::bail!("unknown flag: {other}");
                }
                _ => {}
            }
        }

        let (dir, file, pos) = parse_target_spec(s.as_ref());
        if let Some(d) = dir {
            parsed.workspace_root = Some(d);
        }
        if let Some(f) = file {
            parsed.file_path = Some(f);
        }
        if let Some(p) = pos {
            parsed.initial_position = Some(p);
        }
    }

    Ok(parsed)
}
