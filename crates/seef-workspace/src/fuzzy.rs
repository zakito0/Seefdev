use seef_api::FileEntry;

pub fn fuzzy_match_score(query: &str, candidate: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }

    let q_chars: Vec<char> = query.to_ascii_lowercase().chars().collect();
    let c_chars: Vec<char> = candidate.chars().collect();
    let c_lower: Vec<char> = candidate.to_ascii_lowercase().chars().collect();

    let mut qi = 0usize;
    let mut score = 0i64;
    let mut consecutive = 0i64;
    let mut prev_match_idx: Option<usize> = None;

    for (ci, &ch) in c_lower.iter().enumerate() {
        if qi < q_chars.len() && ch == q_chars[qi] {
            let mut bonus = 10i64;
            if ci == 0 {
                bonus += 20;
            } else {
                let prev = c_chars[ci - 1];
                if prev == '/' || prev == '\\' || prev == '_' || prev == '-' || prev == '.' {
                    bonus += 16;
                } else if c_chars[ci].is_ascii_uppercase() && prev.is_ascii_lowercase() {
                    bonus += 12;
                }
            }
            if prev_match_idx == Some(ci.saturating_sub(1)) && ci > 0 {
                consecutive += 1;
                bonus += consecutive * 8;
            } else {
                consecutive = 0;
            }
            score += bonus;
            prev_match_idx = Some(ci);
            qi += 1;
        }
    }

    if qi == q_chars.len() {
        // Prefer shorter candidate paths on ties
        score -= c_chars.len() as i64;
        Some(score)
    } else {
        None
    }
}

pub fn fuzzy_find_files(entries: &[FileEntry], query: &str, limit: usize) -> Vec<FileEntry> {
    if limit == 0 {
        return Vec::new();
    }

    let mut scored: Vec<(i64, &FileEntry)> = entries
        .iter()
        .filter(|e| !e.is_dir)
        .filter_map(|entry| {
            let rel = entry.relative_path.to_string_lossy();
            fuzzy_match_score(query, &rel).map(|score| (score, entry))
        })
        .collect();

    scored.sort_by(|(sa, ea), (sb, eb)| {
        sb.cmp(sa)
            .then_with(|| ea.relative_path.cmp(&eb.relative_path))
    });

    scored
        .into_iter()
        .take(limit)
        .map(|(_, e)| e.clone())
        .collect()
}
