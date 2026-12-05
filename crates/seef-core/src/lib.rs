pub mod buffer;
pub mod coords;
pub mod error;
pub mod history;
pub mod interner;
pub mod selection;
pub mod snapshot;
pub mod stream_buffer;

pub use buffer::{BufferStore, TextBuffer};
pub use error::CoreError;
pub use history::{UndoNode, UndoNodeId, UndoStep, UndoTree};
pub use interner::{Interner, Symbol};
pub use seef_api::LineEnding;
pub use selection::{CursorMotion, Selection, SelectionSet};
pub use snapshot::BufferSnapshot;
pub use stream_buffer::StreamingFileView;

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use seef_api::{
        BufferId, BufferReader, CoreEvent, EventBus, FlumeEventBus, LargeFileTier, Position,
        Revision, TextEdit, TextSnapshot,
    };

    use super::*;

    #[test]
    fn load_save_preserves_lf_and_crlf_line_endings() {
        let dir = std::env::temp_dir().join(format!("seef_core_le_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let lf_path = dir.join("unix.txt");
        std::fs::write(&lf_path, b"alpha\nbeta\ngamma\n").unwrap();
        let mut lf_buf = TextBuffer::open_file(BufferId(1), &lf_path, LineEnding::CrLf).unwrap();
        assert_eq!(lf_buf.line_ending(), LineEnding::Lf);
        assert!(!lf_buf.is_dirty());
        lf_buf.move_cursors(CursorMotion::DocumentEnd, false);
        lf_buf.insert_text("delta").unwrap();
        assert!(lf_buf.is_dirty());
        lf_buf.save_to_path(&lf_path).unwrap();
        assert!(!lf_buf.is_dirty());
        assert_eq!(
            std::fs::read(&lf_path).unwrap(),
            b"alpha\nbeta\ngamma\ndelta"
        );

        let crlf_path = dir.join("win.txt");
        std::fs::write(&crlf_path, b"one\r\ntwo\r\nthree\r\n").unwrap();
        let mut crlf_buf = TextBuffer::open_file(BufferId(2), &crlf_path, LineEnding::Lf).unwrap();
        assert_eq!(crlf_buf.line_ending(), LineEnding::CrLf);
        crlf_buf.move_cursors(CursorMotion::LineEnd, false);
        crlf_buf.insert_text("!").unwrap();
        crlf_buf.save_to_path(&crlf_path).unwrap();
        assert_eq!(
            std::fs::read(&crlf_path).unwrap(),
            b"one!\r\ntwo\r\nthree\r\n"
        );

        // Single-line file uses provided default line ending
        let single = TextBuffer::from_str(BufferId(3), "no newline", LineEnding::CrLf);
        assert_eq!(single.line_ending(), LineEnding::CrLf);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn utf8_position_byte_conversion_and_boundary_validation() {
        // "a🦀中\nb"
        // bytes: 'a' (1), '🦀' (4), '中' (3), '\n' (1), 'b' (1)
        let mut buf = TextBuffer::from_str(BufferId(1), "a🦀中\nb", LineEnding::Lf);
        let snap = buf.snapshot();

        assert_eq!(
            snap.position_to_byte(Position { line: 0, col: 0 }).unwrap(),
            0
        );
        assert_eq!(
            snap.position_to_byte(Position { line: 0, col: 1 }).unwrap(),
            1
        );
        assert_eq!(
            snap.position_to_byte(Position { line: 0, col: 2 }).unwrap(),
            5
        );
        assert_eq!(
            snap.position_to_byte(Position { line: 0, col: 3 }).unwrap(),
            8
        );
        assert_eq!(
            snap.byte_to_position(5).unwrap(),
            Position { line: 0, col: 2 }
        );
        assert_eq!(
            snap.byte_to_position(9).unwrap(),
            Position { line: 1, col: 0 }
        );

        // Mid-UTF-8 byte offset inside '🦀' (bytes 1..5) must fail cleanly
        assert!(matches!(
            snap.byte_to_position(2),
            Err(CoreError::InvalidUtf8Boundary { byte_idx: 2 })
        ));
        let bad_edit = TextEdit {
            range: 2..5,
            new_text: "x".to_string(),
        };
        assert!(matches!(
            buf.apply_edits(vec![bad_edit]),
            Err(CoreError::InvalidUtf8Boundary { byte_idx: 2 })
        ));
    }

    #[test]
    fn snapshot_cow_isolation_across_edits_and_undo() {
        let mut buf = TextBuffer::from_str(BufferId(10), "initial text", LineEnding::Lf);
        let snap0 = buf.snapshot();
        assert_eq!(snap0.revision(), Revision(0));

        buf.move_cursors(CursorMotion::LineEnd, false);
        buf.insert_text(" modified").unwrap();
        let snap1 = buf.snapshot();
        assert_eq!(snap1.revision(), Revision(1));

        buf.undo().unwrap();
        let snap2 = buf.snapshot();

        assert_eq!(snap0.text(), "initial text");
        assert_eq!(snap1.text(), "initial text modified");
        assert_eq!(snap2.text(), "initial text");
        assert!(snap2.revision() > snap1.revision());
    }

    #[test]
    fn multi_cursor_edits_normalization_and_motions() {
        let mut buf = TextBuffer::from_str(
            BufferId(11),
            "hello world\nsecond line longer\nxy",
            LineEnding::Lf,
        );

        // Add two cursors at col 0 of line 0 and col 6 of line 0
        buf.set_cursor(Position { line: 0, col: 0 });
        buf.add_cursor(Position { line: 0, col: 6 });
        assert_eq!(buf.selections().len(), 2);

        buf.insert_text(">").unwrap();
        assert_eq!(
            buf.snapshot().line_without_ending(0).unwrap(),
            ">hello >world"
        );

        buf.backspace().unwrap();
        assert_eq!(
            buf.snapshot().line_without_ending(0).unwrap(),
            "hello world"
        );

        buf.delete_forward().unwrap();
        assert_eq!(buf.snapshot().line_without_ending(0).unwrap(), "ello orld");

        // Verify preferred_col across vertical motion over short line
        buf.set_cursor(Position { line: 1, col: 10 });
        buf.move_cursors(CursorMotion::Down, false);
        assert_eq!(buf.primary_position(), Position { line: 2, col: 2 });
        buf.move_cursors(CursorMotion::Up, false);
        assert_eq!(buf.primary_position(), Position { line: 1, col: 10 });
    }

    #[test]
    fn undo_tree_branching_and_dirty_state_tracking() {
        let mut buf = TextBuffer::from_str(BufferId(12), "base", LineEnding::Lf);
        let dir = std::env::temp_dir().join(format!("seef_core_undo_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("tree.txt");
        buf.save_to_path(&file_path).unwrap();
        assert!(!buf.is_dirty());

        buf.move_cursors(CursorMotion::LineEnd, false);
        buf.insert_text("_branchA").unwrap();
        assert_eq!(buf.snapshot().text(), "base_branchA");
        assert!(buf.is_dirty());

        // Undo back to root -> dirty state clears
        buf.undo().unwrap();
        assert_eq!(buf.snapshot().text(), "base");
        assert!(!buf.is_dirty());

        // Create second branch from root
        buf.insert_text("_branchB").unwrap();
        assert_eq!(buf.snapshot().text(), "base_branchB");

        // Undo back to root: both branch 0 and branch 1 are preserved
        buf.undo().unwrap();
        assert_eq!(buf.history().branch_count(), 2);

        buf.redo_branch(0).unwrap();
        assert_eq!(buf.snapshot().text(), "base_branchA");

        buf.undo().unwrap();
        buf.redo_branch(1).unwrap();
        assert_eq!(buf.snapshot().text(), "base_branchB");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_batches_transactions_and_overlap_rejection() {
        let mut buf = TextBuffer::from_str(BufferId(13), "abcd", LineEnding::Lf);

        // Reject overlapping edits without mutating buffer
        let overlapping = vec![
            TextEdit {
                range: 0..3,
                new_text: "X".to_string(),
            },
            TextEdit {
                range: 2..4,
                new_text: "Y".to_string(),
            },
        ];
        assert!(matches!(
            buf.apply_edits(overlapping),
            Err(CoreError::OverlappingEdits)
        ));
        assert_eq!(buf.snapshot().text(), "abcd");
        assert_eq!(buf.revision(), Revision(0));

        // Atomic multi-edit batch
        buf.apply_edits(vec![
            TextEdit {
                range: 0..1,
                new_text: "A".to_string(),
            },
            TextEdit {
                range: 3..4,
                new_text: "D".to_string(),
            },
        ])
        .unwrap();
        assert_eq!(buf.snapshot().text(), "AbcD");
        buf.undo().unwrap();
        assert_eq!(buf.snapshot().text(), "abcd");

        // Multi-step transaction commit and single-step undo
        buf.begin_transaction(Some("pair".to_string())).unwrap();
        buf.move_cursors(CursorMotion::DocumentEnd, false);
        buf.insert_text("1").unwrap();
        buf.insert_text("2").unwrap();
        buf.commit_transaction().unwrap();
        assert_eq!(buf.snapshot().text(), "abcd12");
        buf.undo().unwrap();
        assert_eq!(buf.snapshot().text(), "abcd");
        buf.redo().unwrap();
        assert_eq!(buf.snapshot().text(), "abcd12");

        // Rollback transaction
        buf.begin_transaction(Some("discard".to_string())).unwrap();
        buf.insert_text("34").unwrap();
        assert_eq!(buf.snapshot().text(), "abcd1234");
        buf.rollback_transaction().unwrap();
        assert_eq!(buf.snapshot().text(), "abcd12");
    }

    #[test]
    fn interner_multithreaded_intern_and_resolve() {
        let interner = Interner::new();
        let handles: Vec<_> = (0..4)
            .map(|t| {
                let interner = interner.clone();
                std::thread::spawn(move || {
                    let sym_shared = interner.intern("keyword.control");
                    let sym_thread = interner.intern(&format!("symbol_{t}"));
                    (sym_shared, sym_thread)
                })
            })
            .collect();

        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        for (sym_shared, _) in &results {
            assert_eq!(interner.resolve(*sym_shared), "keyword.control");
            assert_eq!(*sym_shared, results[0].0);
        }
        assert_eq!(interner.len(), 5);
    }

    #[test]
    fn buffer_store_implements_buffer_reader_phase2_hook() {
        let store = BufferStore::new();
        let buf = TextBuffer::from_str(BufferId(42), "fn main() {}", LineEnding::Lf);
        store.insert(buf);

        assert_eq!(store.open_buffers(), vec![(BufferId(42), None)]);
        let rev = store
            .apply_edits(
                BufferId(42),
                vec![TextEdit {
                    range: 10..12,
                    new_text: "{ println!(\"hi\"); }".to_string(),
                }],
            )
            .unwrap();
        assert_eq!(rev, Revision(1));
        let snap = store.snapshot(BufferId(42)).unwrap();
        assert_eq!(snap.text(), "fn main() { println!(\"hi\"); }");
    }

    #[test]
    fn synthetic_10mb_file_main_thread_edit_dispatch_within_2ms_budget() {
        let dir = std::env::temp_dir().join(format!("seef_core_10mb_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let input_path = dir.join("synthetic_10mb.txt");
        let output_path = dir.join("synthetic_10mb_saved.txt");

        // Build ~10.4 MB synthetic file (~160,000 lines)
        {
            let file = std::fs::File::create(&input_path).unwrap();
            let mut writer = std::io::BufWriter::new(file);
            let line = b"let value_item_idx = compute_fast_path(alpha, beta, gamma);\n";
            let target_bytes = 10 * 1024 * 1024;
            let mut written = 0usize;
            while written < target_bytes {
                writer.write_all(line).unwrap();
                written += line.len();
            }
            writer.flush().unwrap();
        }

        let mut buf = TextBuffer::open_file(BufferId(99), &input_path, LineEnding::Lf).unwrap();
        assert!(buf.len_bytes() >= 10 * 1024 * 1024);

        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let _rx = bus.subscribe();

        // Warm cursor near middle of 10MB file
        let mid_line = buf.len_lines() / 2;
        buf.set_cursor(Position {
            line: mid_line,
            col: 4,
        });

        let budget = Duration::from_millis(2);

        let t0 = Instant::now();
        let (rev1, edits1) = buf.insert_text("fast_").unwrap();
        let snap1 = buf.snapshot();
        bus.publish(CoreEvent::BufferEdited {
            id: buf.id(),
            revision: rev1,
            edits: edits1,
        });
        let insert_dt = t0.elapsed();

        let t1 = Instant::now();
        buf.move_cursors(CursorMotion::Down, false);
        buf.move_cursors(CursorMotion::LineEnd, false);
        let motion_dt = t1.elapsed();

        let t2 = Instant::now();
        let (rev2, edits2) = buf.backspace().unwrap();
        bus.publish(CoreEvent::BufferEdited {
            id: buf.id(),
            revision: rev2,
            edits: edits2,
        });
        let backspace_dt = t2.elapsed();

        let t3 = Instant::now();
        let _ = buf.undo().unwrap();
        let _ = buf.redo().unwrap();
        let undo_redo_dt = t3.elapsed();

        eprintln!(
            "10MB dispatch timings (bytes={}): insert+snapshot+publish={:?}, motion={:?}, backspace+publish={:?}, undo+redo={:?}",
            buf.len_bytes(),
            insert_dt,
            motion_dt,
            backspace_dt,
            undo_redo_dt
        );

        assert!(
            insert_dt <= budget,
            "10MB insert+snapshot+publish exceeded 2ms budget: {insert_dt:?}"
        );
        assert!(
            motion_dt <= budget,
            "10MB cursor motion exceeded 2ms budget: {motion_dt:?}"
        );
        assert!(
            backspace_dt <= budget,
            "10MB backspace+publish exceeded 2ms budget: {backspace_dt:?}"
        );
        assert!(
            undo_redo_dt <= budget,
            "10MB undo+redo exceeded 2ms budget: {undo_redo_dt:?}"
        );

        // Save via O(1) snapshot off-main-thread style and verify integrity
        let final_snap = buf.snapshot();
        final_snap.write_to_path(&output_path).unwrap();
        let saved_meta = std::fs::metadata(&output_path).unwrap();
        assert_eq!(saved_meta.len() as usize, final_snap.len_bytes());
        // Verify snap1 remained isolated at mid_line
        assert!(snap1.line_str(mid_line).unwrap().contains("fast_"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_cursor_backspace_and_delete_forward_retain_stationary_cursors() {
        let mut buf = TextBuffer::from_str(BufferId(20), "hello", LineEnding::Lf);
        buf.set_cursor(Position { line: 0, col: 0 });
        buf.add_cursor(Position { line: 0, col: 5 });
        assert_eq!(buf.selections().len(), 2);

        buf.backspace().unwrap();
        assert_eq!(buf.snapshot().text(), "hell");
        assert_eq!(
            buf.selections().all(),
            &[Selection::caret(0), Selection::caret(4)]
        );
        assert_eq!(buf.selections().primary_index(), 1);

        // Stationary-only backspace at offset 0 preserves single cursor and does not mutate
        let mut buf_zero = TextBuffer::from_str(BufferId(21), "abc", LineEnding::Lf);
        let (rev, edits) = buf_zero.backspace().unwrap();
        assert_eq!(rev, Revision(0));
        assert!(edits.is_empty());
        assert_eq!(buf_zero.selections().all(), &[Selection::caret(0)]);

        // delete_forward with cursor at 0 and cursor at EOF retains both
        let mut buf_del = TextBuffer::from_str(BufferId(22), "hello", LineEnding::Lf);
        buf_del.set_cursor(Position { line: 0, col: 0 });
        buf_del.add_cursor(Position { line: 0, col: 5 });
        buf_del.delete_forward().unwrap();
        assert_eq!(buf_del.snapshot().text(), "ello");
        assert_eq!(
            buf_del.selections().all(),
            &[Selection::caret(0), Selection::caret(4)]
        );
        assert_eq!(buf_del.selections().primary_index(), 1);
    }

    #[test]
    fn multi_cursor_edits_preserve_primary_index() {
        let mut buf = TextBuffer::from_str(BufferId(23), "alpha beta gamma", LineEnding::Lf);
        buf.set_cursor(Position { line: 0, col: 0 });
        buf.add_cursor(Position { line: 0, col: 6 });
        buf.add_cursor(Position { line: 0, col: 11 });
        assert_eq!(buf.selections().primary_index(), 2);

        buf.insert_text(">").unwrap();
        assert_eq!(buf.snapshot().text(), ">alpha >beta >gamma");
        assert_eq!(buf.selections().primary_index(), 2);
        assert_eq!(buf.primary_position(), Position { line: 0, col: 14 });

        buf.backspace().unwrap();
        assert_eq!(buf.snapshot().text(), "alpha beta gamma");
        assert_eq!(buf.selections().primary_index(), 2);
        assert_eq!(buf.primary_position(), Position { line: 0, col: 11 });

        // Stationary cursor at 0 during backspace while primary is at index 1
        let mut buf2 = TextBuffer::from_str(BufferId(24), "abc", LineEnding::Lf);
        buf2.set_cursor(Position { line: 0, col: 0 });
        buf2.add_cursor(Position { line: 0, col: 3 });
        buf2.backspace().unwrap();
        assert_eq!(buf2.selections().primary_index(), 1);
        assert_eq!(buf2.primary_position(), Position { line: 0, col: 2 });

        buf2.delete_forward().unwrap();
        assert_eq!(buf2.selections().primary_index(), 1);
    }

    #[test]
    fn lone_cr_and_unicode_line_breaks_do_not_leak() {
        for (sep, label) in [
            ("\r", "CR"),
            ("\u{000B}", "VT"),
            ("\u{000C}", "FF"),
            ("\u{0085}", "NEL"),
            ("\u{2028}", "LS"),
            ("\u{2029}", "PS"),
        ] {
            let text = format!("abc{sep}def");
            let mut buf = TextBuffer::from_str(BufferId(25), &text, LineEnding::Lf);
            let snap = buf.snapshot();
            assert_eq!(
                snap.line_without_ending(0).as_deref(),
                Some("abc"),
                "line break {label} leaked into line_without_ending(0)"
            );
            assert_eq!(snap.line_without_ending(1).as_deref(), Some("def"));

            buf.move_cursors(CursorMotion::LineEnd, false);
            assert_eq!(
                buf.primary_position(),
                Position { line: 0, col: 3 },
                "LineEnd moved past {label}"
            );
        }
    }

    #[test]
    fn insert_empty_string_at_caret_is_noop_and_keeps_clean_state() {
        let mut buf = TextBuffer::from_str(BufferId(26), "clean", LineEnding::Lf);
        let (rev, edits) = buf.insert_text("").unwrap();
        assert_eq!(rev, Revision(0));
        assert!(edits.is_empty());
        assert!(!buf.is_dirty());
        assert_eq!(buf.history().node_count(), 1);

        // Replacing a non-empty selection with "" is still a real deletion
        buf.select_all();
        let (rev2, edits2) = buf.insert_text("").unwrap();
        assert_eq!(rev2, Revision(1));
        assert_eq!(edits2.len(), 1);
        assert!(buf.is_dirty());
        assert_eq!(buf.snapshot().text(), "");
    }

    #[test]
    fn mark_saved_after_edit_and_undo_back_to_saved_node_clears_dirty() {
        let dir = std::env::temp_dir().join(format!("seef_core_save_race_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("race.txt");

        let mut buf = TextBuffer::from_str(BufferId(27), "start", LineEnding::Lf);
        buf.move_cursors(CursorMotion::LineEnd, false);
        buf.insert_text("_v1").unwrap(); // rev 1, node 1
        let snap_v1 = buf.snapshot();

        // While async save of v1 is in flight, user types v2 then undoes back to v1
        buf.insert_text("_v2").unwrap(); // rev 2, node 2
        buf.undo().unwrap(); // rev 3, node 1
        assert_eq!(buf.snapshot().text(), "start_v1");

        buf.mark_saved(Some(path.clone()), snap_v1.revision());
        assert!(
            !buf.is_dirty(),
            "buffer at saved UndoNodeId should not remain dirty"
        );

        // Safety check: if user edits v2 and does NOT undo, mark_saved(v1) keeps buffer dirty
        buf.insert_text("_v2b").unwrap(); // rev 4, node 3
        let snap_v2b = buf.snapshot();
        buf.insert_text("_v3").unwrap(); // rev 5, node 4
        buf.mark_saved(Some(path), snap_v2b.revision());
        assert!(
            buf.is_dirty(),
            "buffer with unsaved edits after snapshot must stay dirty"
        );
        buf.undo().unwrap();
        assert!(!buf.is_dirty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streaming_file_view_handles_utf8_across_chunk_boundaries_and_rejects_edits() {
        let dir = std::env::temp_dir().join(format!("seef_core_stream_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("big.log");

        // Craft content where 4-byte emoji crosses a 64-byte chunk boundary
        let mut content = String::new();
        for i in 0..40 {
            content.push_str(&format!("line-{i:02}-🦀-payload-0123456789abcdef-🚀\n"));
        }
        std::fs::write(&file, content.as_bytes()).unwrap();

        let view = StreamingFileView::open_with_chunk_size(BufferId(50), file.clone(), 64).unwrap();
        assert_eq!(view.len_lines(), 41); // 40 lines + trailing empty line
        assert!(view.line_str(0).unwrap().contains("line-00-🦀"));
        assert!(view.line_str(39).unwrap().contains("line-39-🦀"));

        // Open through tiered API with small test thresholds
        let mut buf =
            TextBuffer::open_file_with_thresholds(BufferId(51), &file, LineEnding::Lf, 100, 500)
                .unwrap();
        assert_eq!(buf.file_tier(), LargeFileTier::ReadOnlyStreaming);
        assert!(buf.is_read_only());
        assert!(matches!(
            buf.insert_text("x"),
            Err(CoreError::ReadOnlyBuffer)
        ));
        assert_eq!(buf.total_lines_tiered(), 41);
        assert!(
            buf.line_without_ending_tiered(15)
                .unwrap()
                .contains("line-15-🦀")
        );
        let snap = buf.text_snapshot();
        assert_eq!(snap.len_lines(), 41);
        assert!(snap.line_str(15).unwrap().contains("line-15-🦀"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tiered_file_opening_handles_full_large_editable_and_streaming_utf8_boundaries() {
        let dir = std::env::temp_dir().join(format!("seef_core_tiers_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Full tier (< large_threshold)
        let small_path = dir.join("small.txt");
        std::fs::write(&small_path, b"hello\nworld\n").unwrap();
        let small_buf = TextBuffer::open_file_with_thresholds(
            BufferId(60),
            &small_path,
            LineEnding::Lf,
            100,
            500,
        )
        .unwrap();
        assert_eq!(small_buf.file_tier(), LargeFileTier::Full);
        assert!(!small_buf.is_read_only());
        assert_eq!(small_buf.total_lines_tiered(), 3);
        assert_eq!(
            small_buf.line_without_ending_tiered(1).as_deref(),
            Some("world")
        );

        // 2. LargeEditable tier (large_threshold <= bytes < streaming_threshold)
        let medium_path = dir.join("medium.txt");
        let medium_content = "a".repeat(150);
        std::fs::write(&medium_path, medium_content.as_bytes()).unwrap();
        let mut med_buf = TextBuffer::open_file_with_thresholds(
            BufferId(61),
            &medium_path,
            LineEnding::Lf,
            100,
            500,
        )
        .unwrap();
        assert_eq!(med_buf.file_tier(), LargeFileTier::LargeEditable);
        assert!(!med_buf.is_read_only());
        med_buf.insert_text("!").unwrap();
        assert!(med_buf.is_dirty());

        // 3. Exact 64-byte UTF-8 boundary split & CRLF boundary split & sparse checkpoints (> 64 lines)
        // Line 0: 62 ASCII bytes + 4-byte emoji '🦀' (bytes 62..66, crossing byte 64!) + "end\r\n"
        // Ensure a CRLF also crosses a 64-byte chunk boundary and total lines > 64 for checkpoints
        let exact_path = dir.join("exact_boundary.log");
        let mut raw = String::new();
        let line0 = format!("{}🦀end", "A".repeat(62));
        assert_eq!(line0.len(), 62 + 4 + 3);
        raw.push_str(&line0);
        raw.push_str("\r\n"); // bytes 69..71
        // Pad line 1 so its \r\n lands right at bytes 127..129 (crossing 128!)
        let pad_len = 127 - raw.len();
        raw.push_str(&"B".repeat(pad_len));
        raw.push_str("\r\n"); // \r at 127, \n at 128!
        for i in 2..100 {
            raw.push_str(&format!("row-{i:03}-中🦀\r\n"));
        }
        std::fs::write(&exact_path, raw.as_bytes()).unwrap();

        let view =
            StreamingFileView::open_with_chunk_size(BufferId(62), exact_path.clone(), 64).unwrap();
        assert_eq!(view.line_ending(), LineEnding::CrLf);
        assert_eq!(view.len_bytes(), raw.len());
        assert_eq!(view.len_chars(), raw.chars().count());
        assert_eq!(view.len_lines(), 101); // 100 lines + trailing empty line
        assert_eq!(view.line_str(0).as_deref(), Some(line0.as_str()));
        assert_eq!(
            view.line_str(1).as_deref(),
            Some("B".repeat(pad_len).as_str())
        );
        assert_eq!(view.line_str(63).as_deref(), Some("row-063-中🦀"));
        assert_eq!(view.line_str(64).as_deref(), Some("row-064-中🦀"));
        assert_eq!(view.line_str(99).as_deref(), Some("row-099-中🦀"));
        assert_eq!(view.line_str(100).as_deref(), Some(""));
        assert_eq!(view.line_str(101), None);
        assert_eq!(view.byte_slice_string(62..66).as_deref(), Some("🦀"));

        // Verify all mutating APIs reject ReadOnlyStreaming buffer
        let mut ro_buf = TextBuffer::open_file_with_thresholds(
            BufferId(63),
            &exact_path,
            LineEnding::Lf,
            100,
            500,
        )
        .unwrap();
        assert_eq!(ro_buf.file_tier(), LargeFileTier::ReadOnlyStreaming);
        assert!(ro_buf.is_read_only());
        assert!(matches!(
            ro_buf.insert_text("a"),
            Err(CoreError::ReadOnlyBuffer)
        ));
        assert!(matches!(
            ro_buf.insert_newline(),
            Err(CoreError::ReadOnlyBuffer)
        ));
        assert!(matches!(ro_buf.backspace(), Err(CoreError::ReadOnlyBuffer)));
        assert!(matches!(
            ro_buf.delete_forward(),
            Err(CoreError::ReadOnlyBuffer)
        ));
        assert!(matches!(
            ro_buf.apply_edits(vec![]),
            Err(CoreError::ReadOnlyBuffer)
        ));
        assert!(matches!(ro_buf.undo(), Err(CoreError::ReadOnlyBuffer)));
        assert!(matches!(ro_buf.redo(), Err(CoreError::ReadOnlyBuffer)));
        assert!(matches!(
            ro_buf.begin_transaction(None),
            Err(CoreError::ReadOnlyBuffer)
        ));
        assert!(matches!(
            ro_buf.save_to_path(&exact_path),
            Err(CoreError::ReadOnlyBuffer)
        ));

        // BufferStore snapshot works for ReadOnlyStreaming without loading into Rope
        let store = BufferStore::new();
        store.insert(ro_buf);
        let snap = store.snapshot(BufferId(63)).unwrap();
        assert_eq!(snap.len_lines(), 101);
        assert_eq!(snap.line_str(0).as_deref(), Some(line0.as_str()));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
