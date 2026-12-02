pub mod session;
pub mod shell;

pub use session::TerminalSession;
pub use shell::default_shell;

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use seef_api::TerminalProvider;

    use super::*;

    #[test]
    fn pty_executes_command_updates_grid_and_resizes() {
        let shell_name = default_shell();
        assert!(!shell_name.is_empty());

        #[cfg(windows)]
        let session = TerminalSession::spawn_shell(
            Some("cmd.exe"),
            &["/C", "echo SEEF_TERM_OK"],
            None,
            24,
            80,
            1000,
        )
        .expect("spawn windows pty");

        #[cfg(not(windows))]
        let session = TerminalSession::spawn_shell(
            Some("/bin/sh"),
            &["-c", "echo SEEF_TERM_OK"],
            None,
            24,
            80,
            1000,
        )
        .expect("spawn unix pty");

        let mut saw_output = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let lines = session.grid_text_lines();
            if lines.iter().any(|l| l.contains("SEEF_TERM_OK")) {
                saw_output = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(saw_output, "expected PTY grid to contain SEEF_TERM_OK");

        session.resize(30, 100).unwrap();
        let grid = session.snapshot_grid();
        assert_eq!(grid.rows, 30);
        assert_eq!(grid.cols, 100);
    }

    #[test]
    fn pty_spawn_shell_stdin_write_echo_and_exit_cleanup() {
        #[cfg(windows)]
        let session = TerminalSession::spawn_shell(Some("cmd.exe"), &[], None, 24, 80, 500)
            .expect("spawn interactive cmd");
        #[cfg(not(windows))]
        let session = TerminalSession::spawn_shell(Some("/bin/sh"), &[], None, 24, 80, 500)
            .expect("spawn interactive sh");

        session
            .write_input(b"echo SEEF_STDIN_ECHO\r\nexit\r\n")
            .expect("write stdin");

        let mut saw_echo = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if session
                .grid_text_lines()
                .iter()
                .any(|l| l.contains("SEEF_STDIN_ECHO"))
            {
                saw_echo = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(saw_echo, "expected echoed stdin output in PTY grid");
        drop(session);
    }
}
