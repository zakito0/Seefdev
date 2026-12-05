pub mod diff;
pub mod repo;

pub use diff::compute_gutter_diffs;
pub use repo::GitService;

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use seef_api::{
        CoreEvent, EventBus, FlumeEventBus, GitFileStatusKind, GitProvider, GutterDiffKind,
    };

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

    #[test]
    fn pure_rust_file_statuses_stage_unstage_and_commit_roundtrip() {
        let dir = temp_git_dir();
        let _repo = gix::init(&dir).expect("init gix repo");
        let f1 = dir.join("alpha.rs");
        std::fs::write(&f1, "fn a() {}\n").unwrap();

        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let git = GitService::discover(&dir, Arc::clone(&bus)).unwrap();

        assert!(git.commit_staged("   ").is_err(), "empty commit message must fail");
        assert!(git.commit_staged("nothing staged yet").is_err(), "empty index commit must fail");

        let st0 = git.file_statuses().unwrap();
        assert!(
            st0.iter()
                .any(|s| s.relative_path == Path::new("alpha.rs") && s.worktree == Some(GitFileStatusKind::Untracked)),
            "expected untracked alpha.rs, got {st0:?}"
        );

        git.stage_path(&f1).unwrap();
        let st1 = git.file_statuses().unwrap();
        assert!(
            st1.iter()
                .any(|s| s.relative_path == Path::new("alpha.rs") && s.staged == Some(GitFileStatusKind::Added)),
            "expected staged Added alpha.rs, got {st1:?}"
        );

        // Unstage newly added file -> reverts back to Untracked
        git.unstage_path(&f1).unwrap();
        let st_unstaged_new = git.file_statuses().unwrap();
        assert!(
            st_unstaged_new.iter().any(|s| {
                s.relative_path == Path::new("alpha.rs")
                    && s.staged.is_none()
                    && s.worktree == Some(GitFileStatusKind::Untracked)
            }),
            "expected alpha.rs back to untracked after unstage, got {st_unstaged_new:?}"
        );

        // Re-stage and also add a nested file
        let nested = dir.join("src/mod_a/file.rs");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::write(&nested, "pub fn nested() {}\n").unwrap();

        git.stage_path(&f1).unwrap();
        git.stage_path(&nested).unwrap();

        let summary_staged = git.status_summary().unwrap();
        assert_eq!(summary_staged.staged_files, 2, "expected 2 staged files: {summary_staged:?}");

        let oid = git.commit_staged("feat: add alpha and nested").unwrap();
        assert!(oid.len() >= 7, "expected short hex oid, got {oid}");
        assert_eq!(git.head_file_text(&f1).unwrap().as_deref(), Some("fn a() {}\n"));
        assert_eq!(
            git.head_file_text(&nested).unwrap().as_deref(),
            Some("pub fn nested() {}\n")
        );
        assert!(git.commit_staged("no changes").is_err(), "commit with clean tree must fail");

        // Modify alpha.rs in worktree, stage it, then unstage back to HEAD while keeping worktree edit
        std::fs::write(&f1, "fn a() { let x = 1; }\n").unwrap();
        let st2 = git.file_statuses().unwrap();
        assert!(
            st2.iter().any(|s| {
                s.relative_path == Path::new("alpha.rs")
                    && s.staged.is_none()
                    && s.worktree == Some(GitFileStatusKind::Modified)
            }),
            "expected worktree Modified alpha.rs, got {st2:?}"
        );

        git.stage_path(&f1).unwrap();
        let st_mod_staged = git.file_statuses().unwrap();
        assert!(
            st_mod_staged.iter().any(|s| {
                s.relative_path == Path::new("alpha.rs")
                    && s.staged == Some(GitFileStatusKind::Modified)
                    && s.worktree.is_none()
            }),
            "expected staged Modified alpha.rs, got {st_mod_staged:?}"
        );

        git.unstage_path(&f1).unwrap();
        let st_mod_unstaged = git.file_statuses().unwrap();
        assert!(
            st_mod_unstaged.iter().any(|s| {
                s.relative_path == Path::new("alpha.rs")
                    && s.staged.is_none()
                    && s.worktree == Some(GitFileStatusKind::Modified)
            }),
            "expected alpha.rs unstaged back to worktree Modified, got {st_mod_unstaged:?}"
        );

        // Delete tracked nested file -> worktree Deleted -> stage deletion -> staged Deleted -> commit
        std::fs::remove_file(&nested).unwrap();
        let st_del_wt = git.file_statuses().unwrap();
        assert!(
            st_del_wt.iter().any(|s| {
                s.relative_path == Path::new("src/mod_a/file.rs")
                    && s.worktree == Some(GitFileStatusKind::Deleted)
            }),
            "expected worktree Deleted nested file, got {st_del_wt:?}"
        );

        git.stage_path(&nested).unwrap();
        let st_del_staged = git.file_statuses().unwrap();
        assert!(
            st_del_staged.iter().any(|s| {
                s.relative_path == Path::new("src/mod_a/file.rs")
                    && s.staged == Some(GitFileStatusKind::Deleted)
            }),
            "expected staged Deleted nested file, got {st_del_staged:?}"
        );

        // Unstage deletion -> restores index from HEAD, worktree remains Deleted
        git.unstage_path(&nested).unwrap();
        let st_del_unstaged = git.file_statuses().unwrap();
        assert!(
            st_del_unstaged.iter().any(|s| {
                s.relative_path == Path::new("src/mod_a/file.rs")
                    && s.staged.is_none()
                    && s.worktree == Some(GitFileStatusKind::Deleted)
            }),
            "expected nested file back to worktree Deleted after unstage, got {st_del_unstaged:?}"
        );

        // Re-stage deletion and commit
        git.stage_path(&nested).unwrap();
        let oid2 = git.commit_staged("chore: remove nested file").unwrap();
        assert!(oid2.len() >= 7);
        assert_eq!(git.head_file_text(&nested).unwrap(), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commit_staged_handles_partial_and_blank_repo_identity_config() {
        // Case 1: repo-local .git/config sets only user.name = "OnlyName" without user.email
        let dir1 = temp_git_dir();
        let _repo1 = gix::init(&dir1).expect("init gix repo");
        let cfg1 = dir1.join(".git/config");
        let existing1 = std::fs::read_to_string(&cfg1).unwrap();
        std::fs::write(&cfg1, format!("{existing1}\n[user]\n\tname = OnlyName\n")).unwrap();

        let f1 = dir1.join("one.txt");
        std::fs::write(&f1, "hello\n").unwrap();
        let bus1: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let git1 = GitService::discover(&dir1, bus1).unwrap();
        git1.stage_path(&f1).unwrap();
        let oid1 = git1.commit_staged("feat: partial identity").unwrap();
        assert!(oid1.len() >= 7);
        let _ = std::fs::remove_dir_all(&dir1);

        // Case 2: repo-local .git/config sets whitespace-only user.name and user.email
        let dir2 = temp_git_dir();
        let _repo2 = gix::init(&dir2).expect("init gix repo");
        let cfg2 = dir2.join(".git/config");
        let existing2 = std::fs::read_to_string(&cfg2).unwrap();
        std::fs::write(
            &cfg2,
            format!("{existing2}\n[user]\n\tname = \"   \"\n\temail = \"   \"\n"),
        )
        .unwrap();

        let f2 = dir2.join("two.txt");
        std::fs::write(&f2, "world\n").unwrap();
        let bus2: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let git2 = GitService::discover(&dir2, bus2).unwrap();
        git2.stage_path(&f2).unwrap();
        let oid2 = git2.commit_staged("feat: blank identity fallback").unwrap();
        assert!(oid2.len() >= 7);
        let reopened2 = gix::open_opts(&dir2, gix::open::Options::isolated()).unwrap();
        let head_commit = reopened2.head_commit().unwrap();
        let author = head_commit.author().unwrap();
        assert_eq!(author.name, "Seef User");
        assert_eq!(author.email, "seef@local");
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn git_service_branch_name_reads_head_without_worktree_walk() {
        let dir = temp_git_dir();
        let repo = gix::init(&dir).expect("init gix repo");
        let f = dir.join("main.rs");
        std::fs::write(&f, "fn main() {}\n").unwrap();

        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let git = GitService::discover(&dir, bus).unwrap();

        // Even before first commit, head_name returns the configured default branch.
        let unborn_branch = git.branch_name().unwrap();
        assert!(unborn_branch.is_some(), "expected unborn branch name");

        git.stage_path(&f).unwrap();
        let _oid = git.commit_staged("init").unwrap();
        let branch = git.branch_name().unwrap();
        let summary = git.status_summary().unwrap();
        assert_eq!(branch, summary.branch);

        // Detached HEAD returns None from head_name()
        let head_id = repo.head_id().unwrap().detach();
        repo.reference(
            "HEAD",
            head_id,
            gix::refs::transaction::PreviousValue::Any,
            "detach HEAD",
        )
        .unwrap();
        assert_eq!(git.branch_name().unwrap(), None);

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
