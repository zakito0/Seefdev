pub mod diff;
pub mod repo;

pub use diff::compute_gutter_diffs;
pub use repo::GitService;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use seef_api::{CoreEvent, EventBus, FlumeEventBus, GitProvider, GutterDiffKind};

    use super::*;

    #[test]
    fn gutter_diff_detects_added_modified_and_deleted_lines() {
        let base = "line 1\nline 2\nline 3\nline 4\n";
        let current = "line 1\nline 2 edited\nline 4\nline 5 added\n";
        let diffs = compute_gutter_diffs(base, current);

        assert!(
            diffs
                .iter()
                .any(|d| d.line == 1 && d.kind == GutterDiffKind::Modified),
            "expected modified line 1, got {diffs:?}"
        );
        assert!(
            diffs
                .iter()
                .any(|d| d.line == 2 && d.kind == GutterDiffKind::Deleted),
            "expected deleted marker at line 2, got {diffs:?}"
        );
        assert!(
            diffs
                .iter()
                .any(|d| d.line == 3 && d.kind == GutterDiffKind::Added),
            "expected added line 3, got {diffs:?}"
        );
    }

    #[test]
    fn git_service_reads_branch_status_head_diffs_and_emits_event() {
        let dir = temp_git_dir();
        let repo = gix::init(&dir).expect("init gix repo");

        // Configure committer/author in repo config for a pure-Rust commit
        let file_path = dir.join("hello.txt");
        std::fs::write(&file_path, "alpha\nbeta\ngamma\n").unwrap();

        let blob_id = repo
            .write_blob("alpha\nbeta\ngamma\n".as_bytes())
            .expect("write blob")
            .detach();

        let populated_tree_obj = gix::objs::Tree {
            entries: vec![gix::objs::tree::Entry {
                mode: gix::objs::tree::EntryKind::Blob.into(),
                filename: "hello.txt".into(),
                oid: blob_id,
            }],
        };
        let populated_tree = repo.write_object(&populated_tree_obj).unwrap().detach();

        let sig = gix::actor::Signature {
            name: "Seef Test".into(),
            email: "test@seef.dev".into(),
            time: gix::date::Time::now_utc(),
        };
        repo.commit_as(
            sig.to_ref(),
            sig.to_ref(),
            "HEAD",
            "initial commit",
            populated_tree,
            gix::commit::NO_PARENT_IDS,
        )
        .expect("initial commit");

        // Modify working file without committing
        let modified_text = "alpha\nbeta_modified\ngamma\ndelta_added\n";
        std::fs::write(&file_path, modified_text).unwrap();

        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let rx = bus.subscribe();
        let git = GitService::discover(&dir, Arc::clone(&bus)).expect("discover repo");

        let summary = git.status_summary().expect("status summary");
        assert!(summary.branch.is_some(), "expected branch name in summary");

        let diffs = git.gutter_diffs(&file_path, modified_text).unwrap();
        assert!(
            diffs
                .iter()
                .any(|d| d.line == 1 && d.kind == GutterDiffKind::Modified)
        );
        assert!(
            diffs
                .iter()
                .any(|d| d.line == 3 && d.kind == GutterDiffKind::Added)
        );

        git.stage_path(&file_path).unwrap();
        let ev = rx.try_recv().expect("expected GitStatusChanged event");
        assert!(matches!(ev, CoreEvent::GitStatusChanged { .. }));

        git.unstage_path(&file_path).unwrap();
        let ev2 = rx.try_recv().expect("expected GitStatusChanged on unstage");
        assert!(matches!(ev2, CoreEvent::GitStatusChanged { .. }));

        let parallel = git.compute_gutter_diffs_parallel(&[(file_path.clone(), modified_text.to_string())]);
        assert_eq!(parallel.len(), 1);
        assert!(!parallel[0].1.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn branch_status_clean_dirty_stage_unstage_and_commit() {
        let dir = temp_git_dir();
        let repo = gix::init(&dir).expect("init gix repo");
        let file = dir.join("a.txt");
        std::fs::write(&file, "clean\n").unwrap();
        let blob = repo.write_blob(b"clean\n").unwrap().detach();
        let tree = repo
            .write_object(&gix::objs::Tree {
                entries: vec![gix::objs::tree::Entry {
                    mode: gix::objs::tree::EntryKind::Blob.into(),
                    filename: "a.txt".into(),
                    oid: blob,
                }],
            })
            .unwrap()
            .detach();
        let sig = gix::actor::Signature {
            name: "Seef".into(),
            email: "seef@example.com".into(),
            time: gix::date::Time::now_utc(),
        };
        repo.commit_as(
            sig.to_ref(),
            sig.to_ref(),
            "HEAD",
            "commit 1",
            tree,
            gix::commit::NO_PARENT_IDS,
        )
        .unwrap();

        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let git = GitService::discover(&dir, bus).unwrap();
        assert!(git.gutter_diffs(&file, "clean\n").unwrap().is_empty());
        git.stage_path(&file).unwrap();
        git.unstage_path(&file).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_git_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "seef_git_test_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
