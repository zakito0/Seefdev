use seef_api::{GutterDiff, GutterDiffKind};
use similar::{ChangeTag, TextDiff};

pub fn compute_gutter_diffs(base_text: &str, current_text: &str) -> Vec<GutterDiff> {
    let diff = TextDiff::from_lines(base_text, current_text);
    let mut result = Vec::new();
    let mut pending_deletes = 0usize;

    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Equal => {
                if pending_deletes > 0 {
                    let line = change.new_index().unwrap_or(0);
                    result.push(GutterDiff {
                        line,
                        kind: GutterDiffKind::Deleted,
                    });
                    pending_deletes = 0;
                }
            }
            ChangeTag::Delete => {
                pending_deletes += 1;
            }
            ChangeTag::Insert => {
                let line = change.new_index().unwrap_or(0);
                let kind = if pending_deletes > 0 {
                    pending_deletes -= 1;
                    GutterDiffKind::Modified
                } else {
                    GutterDiffKind::Added
                };
                result.push(GutterDiff { line, kind });
            }
        }
    }

    if pending_deletes > 0 {
        let total_lines = current_text.lines().count();
        result.push(GutterDiff {
            line: total_lines.saturating_sub(1),
            kind: GutterDiffKind::Deleted,
        });
    }

    result
}
