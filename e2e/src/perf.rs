use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineEndingMode {
    Lf,
    CrLf,
}

impl LineEndingMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LargeFileStats {
    pub bytes: usize,
    pub lines: usize,
    pub line_ending: LineEndingMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolyglotRepoStats {
    pub non_ignored_files: usize,
    pub ignored_files: usize,
    pub non_ignored_needle_files: usize,
    pub ignored_needle_files: usize,
    pub binary_files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PercentileStats {
    pub count: usize,
    pub min_us: u64,
    pub median_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
}

impl PercentileStats {
    pub fn from_micros(samples: &[u64]) -> Option<Self> {
        if samples.is_empty() {
            return None;
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let n = sorted.len();
        let percentile = |num: usize, den: usize| -> u64 {
            let idx = ((n - 1) * num) / den;
            sorted[idx]
        };
        Some(Self {
            count: n,
            min_us: sorted[0],
            median_us: percentile(50, 100),
            p95_us: percentile(95, 100),
            p99_us: percentile(99, 100),
            max_us: sorted[n - 1],
        })
    }

    pub fn from_durations(durations: &[Duration]) -> Option<Self> {
        let micros: Vec<u64> = durations.iter().map(|d| d.as_micros() as u64).collect();
        Self::from_micros(&micros)
    }

    pub fn min_ms(&self) -> f64 {
        self.min_us as f64 / 1000.0
    }

    pub fn median_ms(&self) -> f64 {
        self.median_us as f64 / 1000.0
    }

    pub fn p95_ms(&self) -> f64 {
        self.p95_us as f64 / 1000.0
    }

    pub fn p99_ms(&self) -> f64 {
        self.p99_us as f64 / 1000.0
    }

    pub fn max_ms(&self) -> f64 {
        self.max_us as f64 / 1000.0
    }
}

pub fn measure_samples<F>(iterations: usize, mut f: F) -> Result<PercentileStats>
where
    F: FnMut(),
{
    if iterations == 0 {
        bail!("iterations must be > 0");
    }
    let mut durations = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let start = Instant::now();
        f();
        durations.push(start.elapsed());
    }
    PercentileStats::from_durations(&durations)
        .ok_or_else(|| anyhow::anyhow!("no duration samples recorded"))
}

/// Generates a deterministic, valid Rust-like UTF-8 file of at least `min_bytes`
/// using strictly `LF` or `CRLF` line endings.
pub fn generate_large_rust_file(
    path: &Path,
    min_bytes: usize,
    line_ending: LineEndingMode,
) -> Result<LargeFileStats> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create parent directory {}", parent.display()))?;
    }
    let file = File::create(path)
        .with_context(|| format!("failed to create large Rust file {}", path.display()))?;
    let mut writer = BufWriter::with_capacity(256 * 1024, file);
    let eol = line_ending.as_str();

    let mut bytes_written = 0usize;
    let mut lines_written = 0usize;
    let mut fn_idx = 0usize;

    let header = format!("// Synthetic large Rust file for Seef E2E ({lines_mode}){eol}", lines_mode = match line_ending {
        LineEndingMode::Lf => "LF",
        LineEndingMode::CrLf => "CRLF",
    });
    writer.write_all(header.as_bytes())?;
    bytes_written += header.len();
    lines_written += 1;

    while bytes_written < min_bytes {
        let block = format!(
            "pub fn synth_compute_{i}(x: u64, label: &str) -> u64 {{{eol}\
             {sp}let tag = \"seef-αβγ-{i}\";{eol}\
             {sp}let acc = x.wrapping_mul({m}).wrapping_add(label.len() as u64 + tag.len() as u64);{eol}\
             {sp}acc ^ 0x5A5A_5A5A{eol}\
             }}{eol}",
            i = fn_idx,
            m = (fn_idx % 97) + 3,
            sp = "    ",
            eol = eol,
        );
        writer.write_all(block.as_bytes())?;
        bytes_written += block.len();
        lines_written += 5;
        fn_idx += 1;
    }

    writer.flush()?;
    Ok(LargeFileStats {
        bytes: bytes_written,
        lines: lines_written,
        line_ending,
    })
}

/// Generates a deterministic polyglot repository under `root` containing:
/// - `total_files` non-ignored `.rs`, `.ts`, `.py`, and `.c` files across 100 directories
/// - `min(50, total_files)` non-ignored files containing `needle`
/// - `.gitignore` excluding `ignored_dir/` and `*.bin`
/// - `ignored_dir/` containing decoy files with `ignored_needle_count` occurrences of `needle`
/// - binary files containing `\0` bytes
pub fn generate_polyglot_repo(
    root: &Path,
    total_files: usize,
    needle: &str,
    ignored_needle_count: usize,
) -> Result<PolyglotRepoStats> {
    fs::create_dir_all(root)
        .with_context(|| format!("failed to create polyglot repo root {}", root.display()))?;

    // Minimal .git metadata so `ignore` walkers respect .gitignore even with default settings.
    let git_dir = root.join(".git");
    fs::create_dir_all(git_dir.join("objects"))?;
    fs::create_dir_all(git_dir.join("refs").join("heads"))?;
    fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;

    fs::write(root.join(".gitignore"), "ignored_dir/\n*.bin\n")
        .context("failed to write .gitignore")?;

    let dir_count = total_files.clamp(1, 100);
    for d in 0..dir_count {
        fs::create_dir_all(root.join(format!("pkg_{d:02}")))?;
    }

    let needle_target = total_files.min(50);
    let stride = total_files
        .checked_div(needle_target)
        .map_or(usize::MAX, |q| q.max(1));
    let mut non_ignored_needle_files = 0usize;

    for idx in 0..total_files {
        let dir_idx = idx % dir_count;
        let ext = match idx % 4 {
            0 => "rs",
            1 => "ts",
            2 => "py",
            _ => "c",
        };
        let include_needle =
            non_ignored_needle_files < needle_target && (idx % stride == 0);
        if include_needle {
            non_ignored_needle_files += 1;
        }

        let file_path = root
            .join(format!("pkg_{dir_idx:02}"))
            .join(format!("mod_{idx:05}.{ext}"));
        let content = render_polyglot_file(ext, idx, if include_needle { Some(needle) } else { None });
        fs::write(&file_path, content)
            .with_context(|| format!("failed to write {}", file_path.display()))?;
    }

    let ignored_dir = root.join("ignored_dir");
    fs::create_dir_all(&ignored_dir)?;
    let ignored_files = ignored_needle_count.max(if total_files >= 100 { 100 } else { 10 });
    for i in 0..ignored_files {
        let ext = if i % 2 == 0 { "rs" } else { "ts" };
        let include_needle = i < ignored_needle_count;
        let content = render_polyglot_file(ext, i, if include_needle { Some(needle) } else { None });
        fs::write(ignored_dir.join(format!("decoy_{i:04}.{ext}")), content)?;
    }

    let assets_dir = root.join("assets");
    fs::create_dir_all(&assets_dir)?;
    let mut bin_payload = Vec::from(b"\x00\x01\x02SEEF_BINARY_FIXTURE\x00".as_slice());
    bin_payload.extend_from_slice(needle.as_bytes());
    bin_payload.extend_from_slice(b"\x00\xFF\xFE\x00");
    fs::write(assets_dir.join("ignored_blob.bin"), &bin_payload)?;
    fs::write(
        assets_dir.join("raw_fixture.dat"),
        b"\x00\x01\x02BINARY_NON_NEEDLE_DATA\x00\xFF\xFE\x00",
    )?;

    Ok(PolyglotRepoStats {
        non_ignored_files: total_files,
        ignored_files,
        non_ignored_needle_files,
        ignored_needle_files: ignored_needle_count,
        binary_files: 2,
    })
}

fn render_polyglot_file(ext: &str, idx: usize, needle: Option<&str>) -> String {
    let marker = needle.unwrap_or("NO_NEEDLE_PRESENT");
    match ext {
        "rs" => format!(
            "// Rust fixture {idx} ({marker})\npub fn item_{idx}() -> usize {{ {idx} }}\n"
        ),
        "ts" => format!(
            "// TypeScript fixture {idx} ({marker})\nexport function item_{idx}(): number {{ return {idx}; }}\n"
        ),
        "py" => format!(
            "# Python fixture {idx} ({marker})\ndef item_{idx}() -> int:\n    return {idx}\n"
        ),
        _ => format!(
            "/* C fixture {idx} ({marker}) */\nint item_{idx}(void) {{ return {idx}; }}\n"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_large_rust_file_lf_and_crlf_invariants() {
        let dir = tempfile::tempdir().expect("tempdir");
        let min_bytes = 10_500_000usize; // > 10.5 MB decimal and > 10 MiB

        let lf_path = dir.path().join("large_lf.rs");
        let lf_stats = generate_large_rust_file(&lf_path, min_bytes, LineEndingMode::Lf)
            .expect("generate LF file");
        assert!(lf_stats.bytes >= min_bytes);
        let lf_bytes = fs::read(&lf_path).expect("read LF file");
        assert_eq!(lf_bytes.len(), lf_stats.bytes);
        assert!(
            !lf_bytes.contains(&b'\r'),
            "LF file must contain zero CR bytes"
        );
        assert!(std::str::from_utf8(&lf_bytes).is_ok());

        let crlf_path = dir.path().join("large_crlf.rs");
        let crlf_stats = generate_large_rust_file(&crlf_path, min_bytes, LineEndingMode::CrLf)
            .expect("generate CRLF file");
        assert!(crlf_stats.bytes >= min_bytes);
        let crlf_bytes = fs::read(&crlf_path).expect("read CRLF file");
        assert_eq!(crlf_bytes.len(), crlf_stats.bytes);
        assert!(std::str::from_utf8(&crlf_bytes).is_ok());

        let lf_count = crlf_bytes.iter().filter(|&&b| b == b'\n').count();
        let crlf_count = crlf_bytes.windows(2).filter(|w| w == b"\r\n").count();
        assert_eq!(
            lf_count, crlf_count,
            "every LF in CRLF file must be preceded by CR"
        );
        assert!(lf_count > 100_000);
    }

    #[test]
    fn test_polyglot_repo_200_files_fast() {
        let dir = tempfile::tempdir().expect("tempdir");
        let needle = "SEEF_E2E_NEEDLE_2026";
        let stats = generate_polyglot_repo(dir.path(), 200, needle, 20).expect("generate repo");
        assert_eq!(stats.non_ignored_files, 200);
        assert_eq!(stats.non_ignored_needle_files, 50);
        assert_eq!(stats.ignored_needle_files, 20);
        assert_eq!(stats.binary_files, 2);
        assert!(dir.path().join(".gitignore").is_file());
        assert!(dir.path().join("assets/ignored_blob.bin").is_file());
        assert!(
            fs::read(dir.path().join("assets/raw_fixture.dat"))
                .expect("read bin")
                .contains(&0u8)
        );
    }

    #[test]
    fn test_polyglot_repo_10000_files_accuracy() {
        let dir = tempfile::tempdir().expect("tempdir");
        let needle = "SEEF_E2E_NEEDLE_10K";
        let stats = generate_polyglot_repo(dir.path(), 10_000, needle, 50).expect("generate 10k");
        assert_eq!(stats.non_ignored_files, 10_000);
        assert_eq!(stats.non_ignored_needle_files, 50);
        assert_eq!(stats.ignored_needle_files, 50);
        assert_eq!(stats.ignored_files, 100);

        // Verify actual file count on disk across pkg_* directories.
        let mut disk_source_count = 0usize;
        let mut disk_needle_count = 0usize;
        for d in 0..100 {
            let pkg = dir.path().join(format!("pkg_{d:02}"));
            for entry in fs::read_dir(pkg).expect("read pkg dir") {
                let entry = entry.expect("dir entry");
                disk_source_count += 1;
                let text = fs::read_to_string(entry.path()).expect("read source file");
                if text.contains(needle) {
                    disk_needle_count += 1;
                }
            }
        }
        assert_eq!(disk_source_count, 10_000);
        assert_eq!(disk_needle_count, 50);
    }

    #[test]
    fn test_percentile_stats_calculation() {
        assert!(PercentileStats::from_micros(&[]).is_none());
        let samples: Vec<u64> = (1..=100).rev().collect();
        let stats = PercentileStats::from_micros(&samples).expect("stats");
        assert_eq!(stats.count, 100);
        assert_eq!(stats.min_us, 1);
        assert_eq!(stats.max_us, 100);
        assert!(stats.median_us >= 49 && stats.median_us <= 51);
        assert!(stats.p95_us >= 94 && stats.p95_us <= 96);
        assert!(stats.p99_us >= 98 && stats.p99_us <= 100);
        assert!((stats.max_ms() - 0.1).abs() < 1e-9);
    }
}
