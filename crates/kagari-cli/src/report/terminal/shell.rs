//! Serialize one request's progress line and diagnostic batches on stderr.

use super::{Terminal, detect};
use crate::{args::OutputOptions, report::MessageFormat};
use kagari_source::presentation::render::escape;
use std::{
    fmt::Display,
    io::{self, IsTerminal, Write},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const INTERVAL: Duration = Duration::from_millis(50);
const ERASE: &[u8] = b"\r\x1b[2K";

pub(crate) struct TerminalShell {
    stderr: io::Stderr,
    options: OutputOptions,
    enabled: bool,
    line: Mutex<Line>,
}

impl TerminalShell {
    pub(crate) fn new(options: OutputOptions) -> Self {
        let stderr = io::stderr();
        Self {
            enabled: detect(&stderr, options).progress,
            stderr,
            options,
            line: Mutex::default(),
        }
    }

    /// Keep observer selection and diagnostic ordering stable across resizes.
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn interactive(&self) -> bool {
        self.stderr.is_terminal() && self.options.message_format == MessageFormat::Human
    }

    /// A persistent human status line, serialized with the live progress display.
    pub(crate) fn action(&self, verb: &str, detail: impl Display) -> io::Result<()> {
        if self.options.quiet || self.options.message_format != MessageFormat::Human {
            return Ok(());
        }
        self.batch(false, |out, terminal| {
            if terminal.color && !verb.is_empty() {
                write!(out, "\x1b[1;32m{verb:>12}\x1b[0m ")?;
            } else {
                write!(out, "{verb:>12} ")?;
            }
            writeln!(out, "{}", escape(&detail.to_string()))
        })
    }

    pub(crate) fn status(&self, text: &str) -> io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        self.output(|line, out, terminal| line.status(out, terminal, Instant::now(), text))
    }

    /// The callback writes one complete, newline-terminated batch.
    pub(crate) fn batch(
        &self,
        more: bool,
        write: impl FnOnce(&mut dyn Write, Terminal) -> io::Result<()>,
    ) -> io::Result<()> {
        self.output(|line, out, terminal| line.batch(out, terminal, more, write, Instant::now))
    }

    pub(crate) fn clear(&self) -> io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        self.output(|line, out, terminal| line.clear(out, terminal))
    }

    fn output(
        &self,
        action: impl FnOnce(&mut Line, &mut dyn Write, Terminal) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut line = self.line.lock().unwrap_or_else(PoisonError::into_inner);
        let mut stderr = self.stderr.lock();
        action(&mut line, &mut stderr, detect(&self.stderr, self.options))
    }
}

impl Drop for TerminalShell {
    fn drop(&mut self) {
        // Explicit completion propagates errors. This also covers unwinding.
        let _ = self.clear();
    }
}

#[derive(Default)]
struct Line {
    latest: String,
    visible: bool,
    last_draw: Option<Instant>,
}

impl Line {
    fn status(
        &mut self,
        out: &mut dyn Write,
        terminal: Terminal,
        now: Instant,
        text: &str,
    ) -> io::Result<()> {
        text.clone_into(&mut self.latest);
        if !terminal.progress || text.is_empty() {
            if self.visible {
                self.erase(out, terminal)?;
                out.flush()?;
            }
            return Ok(());
        }
        if self
            .last_draw
            .is_some_and(|last| now.duration_since(last) < INTERVAL)
        {
            return Ok(());
        }
        self.erase(out, terminal)?;
        self.draw(out, terminal.width, now)?;
        out.flush()
    }

    fn batch(
        &mut self,
        out: &mut dyn Write,
        terminal: Terminal,
        more: bool,
        write: impl FnOnce(&mut dyn Write, Terminal) -> io::Result<()>,
        now: impl FnOnce() -> Instant,
    ) -> io::Result<()> {
        self.erase(out, terminal)?;
        if !more {
            self.latest.clear();
        }
        write(out, terminal)?;
        if more && terminal.progress && !self.latest.is_empty() {
            self.draw(out, terminal.width, now())?;
        }
        out.flush()
    }

    fn clear(&mut self, out: &mut dyn Write, terminal: Terminal) -> io::Result<()> {
        self.latest.clear();
        if self.visible {
            self.erase(out, terminal)?;
            out.flush()?;
        }
        Ok(())
    }

    fn erase(&mut self, out: &mut dyn Write, terminal: Terminal) -> io::Result<()> {
        if self.visible && terminal.cursor {
            out.write_all(ERASE)?;
        }
        self.visible = false;
        Ok(())
    }

    fn draw(&mut self, out: &mut dyn Write, width: usize, now: Instant) -> io::Result<()> {
        // A short write can leave part of the line visible. Let clear retry.
        self.visible = true;
        out.write_all(status_text(&self.latest, width).as_bytes())?;
        self.last_draw = Some(now);
        Ok(())
    }
}

fn status_text(text: &str, width: usize) -> String {
    // Leave the last column unused to avoid automatic wrapping.
    let mut text = escape(text);
    let mut cells = 0;
    let mut end = 0;
    for (offset, cluster) in text.grapheme_indices(true) {
        cells += cluster.width();
        if cells >= width {
            text.truncate(end);
            text.push('…');
            break;
        }
        if cells + 1 < width {
            end = offset + cluster.len();
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::{
        Color,
        terminal::{Environment, Screen, resolve},
    };

    fn tty(width: u16) -> Terminal {
        resolve(
            OutputOptions {
                color: Color::Never,
                ..Default::default()
            },
            Some(Screen {
                width: Some(width),
                ansi: true,
            }),
            Environment::default(),
        )
    }

    #[derive(Default)]
    struct Buffer {
        bytes: Vec<u8>,
        flushes: usize,
        fail_flush: bool,
    }

    impl Write for Buffer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.bytes.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            if self.fail_flush {
                Err(io::ErrorKind::BrokenPipe.into())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn batches_bypass_throttling_and_redraw_the_latest_status() {
        fn assert_thread_safe<T: Send + Sync>() {}
        assert_thread_safe::<TerminalShell>();
        let mut out = Buffer::default();
        let mut line = Line::default();
        let screen = tty(80);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        line.status(&mut out, screen, at(0), "start").unwrap();
        line.status(&mut out, screen, at(49), "ready").unwrap();
        assert_eq!(out.flushes, 1);
        line.batch(
            &mut out,
            screen,
            true,
            |out, terminal| {
                assert!(!terminal.color);
                writeln!(out, "warning")?;
                writeln!(out, "note")
            },
            || at(49),
        )
        .unwrap();
        line.status(&mut out, screen, at(98), "skip").unwrap();
        line.status(&mut out, screen, at(99), "done").unwrap();
        line.batch(
            &mut out,
            screen,
            false,
            |out, _| writeln!(out, "summary"),
            || at(100),
        )
        .unwrap();
        line.clear(&mut out, screen).unwrap();
        assert_eq!(out.flushes, 4);
        assert_eq!(
            out.bytes,
            b"start\r\x1b[2Kwarning\nnote\nready\r\x1b[2Kdone\r\x1b[2Ksummary\n"
        );
    }

    #[test]
    fn resize_hides_progress_and_preserves_escaped_graphemes_on_redraw() {
        let mut line = Line::default();
        let mut out = Vec::new();
        let start = Instant::now();
        line.status(&mut out, tty(80), start, "\n\x1b[2K\t\u{202e}")
            .unwrap();
        let prefix = format!("{}e\u{301}", "界".repeat(18));
        let text = format!("{prefix}👩‍💻");
        assert_eq!(status_text(&text, 40), text);
        line.status(&mut out, tty(39), start, &format!("{text}x"))
            .unwrap();
        line.batch(
            &mut out,
            tty(39),
            true,
            |out, terminal| writeln!(out, "width {}", terminal.width),
            || start,
        )
        .unwrap();
        line.batch(
            &mut out,
            tty(40),
            true,
            |out, _| writeln!(out, "wide"),
            || start,
        )
        .unwrap();
        line.clear(&mut out, tty(40)).unwrap();
        line.clear(&mut out, tty(40)).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("\\n\\x1b[2K\\t\\u{{202e}}\r\x1b[2Kwidth 39\nwide\n{prefix}…\r\x1b[2K")
        );
    }

    #[test]
    fn partial_writes_allow_cleanup_and_failed_batches_never_redraw() {
        let mut line = Line::default();
        let screen = tty(80);
        let start = Instant::now();
        let mut partial = [0_u8; 1];
        let error = line
            .status(&mut partial.as_mut_slice(), screen, start, "start")
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        assert_eq!(partial, [b's']);

        let mut out = Buffer::default();
        line.clear(&mut out, screen).unwrap();
        assert_eq!(out.bytes, ERASE);
        line.status(&mut out, screen, start, "next").unwrap();
        let error = line
            .batch(
                &mut out,
                screen,
                true,
                |out, _| {
                    writeln!(out, "failure")?;
                    Err(io::ErrorKind::BrokenPipe.into())
                },
                || start,
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        line.clear(&mut out, screen).unwrap();
        assert_eq!(out.bytes, b"\r\x1b[2Knext\r\x1b[2Kfailure\n");

        out.fail_flush = true;
        let error = line
            .status(&mut out, screen, start + INTERVAL, "final")
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        out.fail_flush = false;
        line.clear(&mut out, screen).unwrap();
        assert!(out.bytes.ends_with(b"final\r\x1b[2K"));
    }
}
