use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::{Config as TermConfig, Term};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use seef_api::{ColorToken, TerminalCell, TerminalGrid, TerminalProvider, TerminalRow};

use crate::shell::default_shell;

#[derive(Debug, Clone, Copy)]
struct PtyDimensions {
    columns: usize,
    screen_lines: usize,
}

impl Dimensions for PtyDimensions {
    fn total_lines(&self) -> usize {
        self.screen_lines
    }

    fn screen_lines(&self) -> usize {
        self.screen_lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

pub struct TerminalSession {
    term: Arc<Mutex<Term<VoidListener>>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    running: Arc<AtomicBool>,
    reader_thread: Option<JoinHandle<()>>,
}

impl TerminalSession {
    pub fn spawn_shell(
        shell: Option<&str>,
        args: &[&str],
        cwd: Option<&Path>,
        rows: u16,
        cols: u16,
        scrollback_lines: usize,
    ) -> anyhow::Result<Self> {
        let pty_system = native_pty_system();
        let pair = pty_system.openpty(PtySize {
            rows: rows.max(2),
            cols: cols.max(10),
            pixel_width: 0,
            pixel_height: 0,
        })?;

        let program = shell
            .map(str::to_string)
            .unwrap_or_else(default_shell);
        let mut cmd = CommandBuilder::new(program);
        for arg in args {
            cmd.arg(arg);
        }
        if let Some(dir) = cwd {
            cmd.cwd(dir);
        }

        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;

        let term_cfg = TermConfig {
            scrolling_history: scrollback_lines,
            ..TermConfig::default()
        };
        let dims = PtyDimensions {
            columns: cols.max(10) as usize,
            screen_lines: rows.max(2) as usize,
        };
        let term = Arc::new(Mutex::new(Term::new(term_cfg, &dims, VoidListener)));
        let running = Arc::new(AtomicBool::new(true));

        let term_clone = Arc::clone(&term);
        let running_clone = Arc::clone(&running);
        let reader_thread = std::thread::Builder::new()
            .name("seef-pty-reader".to_string())
            .spawn(move || {
                let mut processor: Processor = Processor::new();
                let mut buf = [0u8; 4096];
                while running_clone.load(Ordering::Relaxed) {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let mut guard = term_clone.lock().expect("term mutex poisoned");
                            for &byte in &buf[..n] {
                                processor.advance(&mut *guard, byte);
                            }
                        }
                        Err(_) => break,
                    }
                }
                running_clone.store(false, Ordering::SeqCst);
            })?;

        Ok(Self {
            term,
            master: Mutex::new(Some(pair.master)),
            writer: Mutex::new(Some(writer)),
            child: Mutex::new(child),
            running,
            reader_thread: Some(reader_thread),
        })
    }

    pub fn grid_text_lines(&self) -> Vec<String> {
        self.snapshot_grid()
            .lines
            .into_iter()
            .map(|r| {
                r.cells
                    .into_iter()
                    .map(|c| c.ch)
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }
}

impl TerminalProvider for TerminalSession {
    fn write_input(&self, bytes: &[u8]) -> anyhow::Result<()> {
        let mut guard = self.writer.lock().expect("pty writer lock poisoned");
        let writer = guard
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("PTY session already closed"))?;
        writer.write_all(bytes)?;
        writer.flush()?;
        Ok(())
    }

    fn resize(&self, rows: u16, cols: u16) -> anyhow::Result<()> {
        let rows = rows.max(2);
        let cols = cols.max(10);
        let mut guard = self.master.lock().expect("pty master lock poisoned");
        let master = guard
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("PTY session already closed"))?;
        master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let dims = PtyDimensions {
            columns: cols as usize,
            screen_lines: rows as usize,
        };
        self.term
            .lock()
            .expect("term mutex poisoned")
            .resize(dims);
        Ok(())
    }

    fn snapshot_grid(&self) -> TerminalGrid {
        let guard = self.term.lock().expect("term mutex poisoned");
        let grid = guard.grid();
        let rows = grid.screen_lines();
        let cols = grid.columns();
        let mut lines = Vec::with_capacity(rows);

        for row_idx in 0..rows {
            let line = Line(row_idx as i32);
            let mut cells = Vec::with_capacity(cols);
            for col_idx in 0..cols {
                let cell = &grid[line][Column(col_idx)];
                cells.push(TerminalCell {
                    ch: cell.c,
                    fg: map_ansi_color(cell.fg, true),
                    bg: map_ansi_color(cell.bg, false),
                });
            }
            lines.push(TerminalRow { cells });
        }

        TerminalGrid { rows, cols, lines }
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
        // Close writer and master ConPTY handle BEFORE joining reader_thread so reader sees EOF.
        if let Ok(mut w) = self.writer.lock() {
            let _ = w.take();
        }
        if let Ok(mut m) = self.master.lock() {
            let _ = m.take();
        }
        if let Some(handle) = self.reader_thread.take() {
            let _ = handle.join();
        }
    }
}

fn map_ansi_color(color: Color, is_fg: bool) -> ColorToken {
    match color {
        Color::Spec(rgb) => ColorToken::rgb(rgb.r, rgb.g, rgb.b),
        Color::Named(named) => match named {
            NamedColor::Black => ColorToken::rgb(0x18, 0x18, 0x25),
            NamedColor::Red => ColorToken::rgb(0xF3, 0x8B, 0xA8),
            NamedColor::Green => ColorToken::rgb(0xA6, 0xE3, 0xA1),
            NamedColor::Yellow => ColorToken::rgb(0xF9, 0xE2, 0xAF),
            NamedColor::Blue => ColorToken::rgb(0x89, 0xB4, 0xFA),
            NamedColor::Magenta => ColorToken::rgb(0xCB, 0xA6, 0xF7),
            NamedColor::Cyan => ColorToken::rgb(0x94, 0xE2, 0xD5),
            NamedColor::White | NamedColor::Foreground => ColorToken::rgb(0xCD, 0xD6, 0xF4),
            NamedColor::Background => ColorToken::rgb(0x1E, 0x1E, 0x2E),
            _ => default_color(is_fg),
        },
        Color::Indexed(_) => default_color(is_fg),
    }
}

const fn default_color(is_fg: bool) -> ColorToken {
    if is_fg {
        ColorToken::rgb(0xCD, 0xD6, 0xF4)
    } else {
        ColorToken::rgb(0x1E, 0x1E, 0x2E)
    }
}
