use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use grep_matcher::Matcher;
use grep_regex::RegexMatcherBuilder;
use grep_searcher::sinks::UTF8;
use grep_searcher::{BinaryDetection, SearcherBuilder};
use ignore::{WalkBuilder, WalkState};
use rayon::prelude::*;
use seef_api::{FileEntry, SearchMatch};
use tokio_util::sync::CancellationToken;

pub type IndexedCorpus = Vec<(PathBuf, Vec<u8>)>;

pub fn build_search_corpus(root: &Path) -> IndexedCorpus {
    let corpus: Mutex<IndexedCorpus> = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .max(2);

    let walker = WalkBuilder::new(root)
        .threads(threads)
        .hidden(false)
        .require_git(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(false)
        .filter_entry(|e| !crate::tree::is_default_ignored_dir(e))
        .build_parallel();

    walker.run(|| {
        struct BatchFlusher<'a> {
            corpus: &'a Mutex<IndexedCorpus>,
            local: IndexedCorpus,
        }
        impl Drop for BatchFlusher<'_> {
            fn drop(&mut self) {
                if !self.local.is_empty() {
                    self.corpus
                        .lock()
                        .expect("corpus mutex poisoned")
                        .append(&mut self.local);
                }
            }
        }

        let mut flusher = BatchFlusher {
            corpus: &corpus,
            local: Vec::new(),
        };
        Box::new(move |entry| {
            let Ok(dent) = entry else {
                return WalkState::Continue;
            };
            if !dent.file_type().is_some_and(|ft| ft.is_file()) {
                return WalkState::Continue;
            }
            if let Ok(bytes) = std::fs::read(dent.path())
                && !bytes.contains(&0)
            {
                flusher.local.push((dent.path().to_path_buf(), bytes));
            }
            if flusher.local.len() >= 128 {
                flusher
                    .corpus
                    .lock()
                    .expect("corpus mutex poisoned")
                    .append(&mut flusher.local);
            }
            WalkState::Continue
        })
    });

    corpus.into_inner().expect("corpus mutex poisoned")
}

fn build_matcher(query: &str) -> anyhow::Result<grep_regex::RegexMatcher> {
    let has_regex_meta = query.chars().any(|c| ".+*?()|[]{}^$\\".contains(c));
    if !has_regex_meta {
        Ok(RegexMatcherBuilder::new().fixed_strings(true).build(query)?)
    } else {
        RegexMatcherBuilder::new()
            .build(query)
            .or_else(|_| RegexMatcherBuilder::new().fixed_strings(true).build(query))
            .map_err(Into::into)
    }
}

pub fn search_corpus(
    corpus: &[(PathBuf, Vec<u8>)],
    query: &str,
    max_results: usize,
) -> anyhow::Result<Vec<SearchMatch>> {
    if query.is_empty() || max_results == 0 {
        return Ok(Vec::new());
    }

    let matcher = build_matcher(query)?;

    let total_hits = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);

    let mut matches: Vec<SearchMatch> = corpus
        .par_iter()
        .flat_map_iter(|(path, bytes)| {
            if stop.load(Ordering::Relaxed) {
                return Vec::new();
            }
            // Fast pre-filter before constructing searcher state
            if matcher.find(bytes).ok().flatten().is_none() {
                return Vec::new();
            }

            let mut searcher = SearcherBuilder::new()
                .binary_detection(BinaryDetection::quit(b'\x00'))
                .line_number(true)
                .build();
            let mut file_hits = Vec::new();
            let _ = searcher.search_slice(
                &matcher,
                bytes,
                UTF8(|lnum, line| {
                    let col = matcher
                        .find(line.as_bytes())
                        .ok()
                        .flatten()
                        .map(|m| m.start())
                        .unwrap_or(0);
                    file_hits.push(SearchMatch {
                        path: path.clone(),
                        line: (lnum as usize).saturating_sub(1),
                        col,
                        line_text: line.trim_end_matches(&['\r', '\n'][..]).to_string(),
                    });
                    if total_hits.load(Ordering::Relaxed) + file_hits.len() >= max_results {
                        stop.store(true, Ordering::Relaxed);
                        Ok(false)
                    } else {
                        Ok(true)
                    }
                }),
            );
            if !file_hits.is_empty() {
                total_hits.fetch_add(file_hits.len(), Ordering::Relaxed);
            }
            file_hits
        })
        .collect();

    matches.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));
    matches.truncate(max_results);
    Ok(matches)
}

pub fn search_workspace(
    root: &Path,
    query: &str,
    max_results: usize,
) -> anyhow::Result<Vec<SearchMatch>> {
    if query.is_empty() || max_results == 0 {
        return Ok(Vec::new());
    }

    let matcher = build_matcher(query)?;

    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .max(2);

    let results: Mutex<Vec<SearchMatch>> = Mutex::new(Vec::new());
    let total_hits = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);

    let walker = WalkBuilder::new(root)
        .threads(threads)
        .hidden(false)
        .require_git(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(false)
        .filter_entry(|e| !crate::tree::is_default_ignored_dir(e))
        .build_parallel();

    walker.run(|| {
        let matcher = matcher.clone();
        let mut searcher = SearcherBuilder::new()
            .binary_detection(BinaryDetection::quit(b'\x00'))
            .line_number(true)
            .build();
        let results_ref = &results;
        let total_hits_ref = &total_hits;
        let stop_ref = &stop;

        Box::new(move |entry| {
            if stop_ref.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }
            let dent = match entry {
                Ok(d) => d,
                Err(_) => return WalkState::Continue,
            };
            if !dent.file_type().is_some_and(|ft| ft.is_file()) {
                return WalkState::Continue;
            }

            let path = dent.path();
            let mut file_hits = Vec::new();
            let _ = searcher.search_path(
                &matcher,
                path,
                UTF8(|lnum, line| {
                    let col = matcher
                        .find(line.as_bytes())
                        .ok()
                        .flatten()
                        .map(|m| m.start())
                        .unwrap_or(0);
                    file_hits.push(SearchMatch {
                        path: path.to_path_buf(),
                        line: (lnum as usize).saturating_sub(1),
                        col,
                        line_text: line.trim_end_matches(&['\r', '\n'][..]).to_string(),
                    });
                    if total_hits_ref.load(Ordering::Relaxed) + file_hits.len() >= max_results {
                        stop_ref.store(true, Ordering::Relaxed);
                        Ok(false)
                    } else {
                        Ok(true)
                    }
                }),
            );

            if !file_hits.is_empty() {
                total_hits_ref.fetch_add(file_hits.len(), Ordering::Relaxed);
                let mut guard = results_ref.lock().expect("search results mutex poisoned");
                guard.extend(file_hits);
            }

            if stop_ref.load(Ordering::Relaxed) {
                WalkState::Quit
            } else {
                WalkState::Continue
            }
        })
    });

    let mut matches = results.into_inner().expect("search results mutex poisoned");
    matches.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));
    matches.truncate(max_results);
    Ok(matches)
}

/// Streams fuzzy file-finder batches over a bounded `flume` channel,
/// respecting `max_depth`, `max_files`, symlink cycle guards, and cancellation.
pub fn stream_fuzzy_find_cancellable(
    root: PathBuf,
    query: String,
    limit: usize,
    max_depth: usize,
    max_files: usize,
) -> (flume::Receiver<Vec<FileEntry>>, Arc<AtomicBool>) {
    let (tx, rx) = flume::bounded(256);
    let cancel = Arc::new(AtomicBool::new(false));
    let token = CancellationToken::new();

    if limit == 0 || max_depth == 0 || max_files == 0 {
        return (rx, cancel);
    }

    let cancel_bg = Arc::clone(&cancel);
    std::thread::spawn(move || {
        let builder = crate::tree::build_bounded_walker(&root, max_depth);

        let mut scored: Vec<(i64, FileEntry)> = Vec::new();
        let mut visited_files = 0usize;

        for result in builder.build() {
            if cancel_bg.load(Ordering::Relaxed) {
                token.cancel();
            }
            if token.is_cancelled() || tx.is_disconnected() {
                cancel_bg.store(true, Ordering::Relaxed);
                token.cancel();
                return;
            }

            let dent = match result {
                Ok(d) => d,
                Err(_) => continue,
            };
            if dent.depth() == 0 || !dent.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            visited_files += 1;
            if visited_files > max_files {
                break;
            }

            let path = dent.path().to_path_buf();
            let relative_path = path.strip_prefix(&root).unwrap_or(&path).to_path_buf();
            let rel_str = relative_path.to_string_lossy();
            if let Some(score) = crate::fuzzy::fuzzy_match_score(&query, &rel_str) {
                scored.push((
                    score,
                    FileEntry {
                        path,
                        relative_path,
                        is_dir: false,
                        depth: dent.depth().saturating_sub(1),
                    },
                ));
            }
        }

        if cancel_bg.load(Ordering::Relaxed) {
            token.cancel();
        }
        if token.is_cancelled() || scored.is_empty() {
            return;
        }

        scored.sort_by(|(sa, ea), (sb, eb)| {
            sb.cmp(sa)
                .then_with(|| ea.relative_path.cmp(&eb.relative_path))
        });
        scored.truncate(limit);

        let entries: Vec<FileEntry> = scored.into_iter().map(|(_, e)| e).collect();
        for chunk in entries.chunks(32) {
            if cancel_bg.load(Ordering::Relaxed) {
                token.cancel();
            }
            if token.is_cancelled() || tx.send(chunk.to_vec()).is_err() {
                break;
            }
        }
    });

    (rx, cancel)
}
