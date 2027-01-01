//! Probe only the diagnostic stream. Redirecting stdout must not affect stderr.

pub(crate) mod shell;

use super::{Color, MessageFormat};
use crate::args::OutputOptions;
#[cfg(unix)]
use anstyle_query::term_supports_ansi_color;
#[cfg(windows)]
use anstyle_query::term_supports_color;
use anstyle_query::{is_ci, no_color};
use clap::ValueEnum;
use kagari_source::presentation::render::DEFAULT_WIDTH;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
use std::{
    env,
    ffi::OsStr,
    io::{self, IsTerminal},
};
#[cfg(any(unix, windows))]
use terminal_size::{Width, terminal_size_of};
#[cfg(windows)]
use windows_sys::Win32::System::Console::{
    ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum Progress {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Terminal {
    pub(crate) width: usize,
    pub(crate) color: bool,
    cursor: bool,
    progress: bool,
}

#[derive(Clone, Copy)]
struct Screen {
    width: Option<u16>,
    ansi: bool,
}

#[derive(Default, Clone, Copy)]
struct Environment {
    no_color: bool,
    force: bool,
    ci: bool,
}

pub(super) fn detect(stderr: &io::Stderr, options: OutputOptions) -> Terminal {
    let screen = stderr.is_terminal().then(|| probe(stderr));
    let environment = Environment {
        no_color: no_color(),
        force: force_color(env::var_os("CLICOLOR_FORCE").as_deref()),
        ci: is_ci(),
    };
    resolve(options, screen, environment)
}

fn force_color(value: Option<&OsStr>) -> bool {
    value.is_some_and(|value| !value.is_empty() && value != "0")
}

fn resolve(options: OutputOptions, screen: Option<Screen>, environment: Environment) -> Terminal {
    let measured = screen.and_then(|screen| screen.width);
    let width = measured
        .filter(|width| *width != 0)
        .map_or(DEFAULT_WIDTH, usize::from);
    let cursor = screen.is_some_and(|screen| screen.ansi);
    let color = options.message_format != MessageFormat::Json
        && match options.color {
            Color::Never => false,
            Color::Always => true,
            Color::Auto => {
                !environment.no_color && (environment.force || (!environment.ci && cursor))
            }
        };
    // The static excerpt fallback is never evidence of a usable screen.
    let progress = options.message_format == MessageFormat::Human
        && !options.quiet
        && cursor
        && measured.is_some_and(|width| width >= 40)
        && match options.progress {
            Progress::Auto => !environment.ci,
            Progress::Always => true,
            Progress::Never => false,
        };
    Terminal {
        width,
        color,
        cursor,
        progress,
    }
}

#[cfg(any(unix, windows))]
fn probe(stderr: &io::Stderr) -> Screen {
    let width = terminal_size_of(stderr).map(|(Width(width), _)| width);
    #[cfg(unix)]
    let ansi =
        term_supports_ansi_color() && env::var_os("TERM").is_some_and(|term| !term.is_empty());
    #[cfg(windows)]
    let ansi = term_supports_color() && console_ansi(stderr);
    Screen { width, ansi }
}

#[cfg(windows)]
fn console_ansi(stderr: &io::Stderr) -> bool {
    // Enabling VT through anstyle-query would change both output streams.
    // Ask only whether this console already processes escape sequences.
    let mut mode = 0;
    // SAFETY: stderr is live and mode is writable for this synchronous query.
    let success = unsafe { GetConsoleMode(stderr.as_raw_handle(), &mut mode) };
    let required = ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
    success != 0 && mode & required == required
}

#[cfg(not(any(unix, windows)))]
fn probe(_: &io::Stderr) -> Screen {
    Screen {
        width: None,
        ansi: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_precedence_keeps_machine_output_plain() {
        let resolve = |message_format, color, screen, environment| {
            resolve(
                OutputOptions {
                    message_format,
                    color,
                    ..Default::default()
                },
                screen,
                environment,
            )
        };
        let tty = Some(Screen {
            width: Some(80),
            ansi: true,
        });
        let defaults = Environment::default();
        let ci = Environment {
            ci: true,
            ..defaults
        };
        let forced = Environment { force: true, ..ci };
        let disabled = Environment {
            no_color: true,
            ..forced
        };
        assert!(resolve(MessageFormat::Human, Color::Auto, tty, defaults).color);
        assert!(!resolve(MessageFormat::Human, Color::Auto, tty, ci).color);
        assert!(!resolve(MessageFormat::Human, Color::Auto, None, defaults).color);
        assert!(resolve(MessageFormat::Short, Color::Auto, None, forced).color);
        assert!(!resolve(MessageFormat::Short, Color::Auto, tty, disabled).color);
        assert!(resolve(MessageFormat::Short, Color::Always, None, disabled).color);
        assert!(!resolve(MessageFormat::Human, Color::Never, tty, forced).color);
        assert!(!resolve(MessageFormat::Json, Color::Always, tty, forced).color);
        assert!(force_color(Some(OsStr::new("1"))));
        assert!(!force_color(Some(OsStr::new("0"))));
        assert!(!force_color(Some(OsStr::new(""))));
    }

    #[test]
    fn excerpt_width_is_independent_of_color_support() {
        let detect = |screen| resolve(OutputOptions::default(), screen, Environment::default());
        let narrow = detect(Some(Screen {
            width: Some(28),
            ansi: false,
        }));
        assert_eq!(narrow.width, 28);
        assert!(!narrow.color);
        assert_eq!(detect(None).width, 100);
        for width in [None, Some(0)] {
            let unknown = detect(Some(Screen { width, ansi: true }));
            assert_eq!(unknown.width, 100);
            assert!(unknown.color);
            assert!(!unknown.progress);
        }
    }

    #[test]
    fn progress_requires_a_capable_human_terminal_even_when_forced() {
        let tty = Some(Screen {
            width: Some(40),
            ansi: true,
        });
        let ci = Environment {
            ci: true,
            ..Default::default()
        };
        let plain = resolve(
            OutputOptions::default(),
            tty,
            Environment {
                no_color: true,
                ..Default::default()
            },
        );
        assert!(plain.progress);
        assert!(!plain.color);
        assert!(!resolve(OutputOptions::default(), tty, ci).progress);
        let forced = OutputOptions {
            progress: Progress::Always,
            color: Color::Always,
            ..Default::default()
        };
        assert!(resolve(forced, tty, ci).progress);
        for screen in [
            None,
            Some(Screen {
                width: None,
                ansi: true,
            }),
            Some(Screen {
                width: Some(39),
                ansi: true,
            }),
            Some(Screen {
                width: Some(80),
                ansi: false,
            }),
        ] {
            let terminal = resolve(forced, screen, ci);
            assert!(terminal.color);
            assert!(!terminal.progress);
        }
        for options in [
            OutputOptions {
                progress: Progress::Never,
                ..forced
            },
            OutputOptions {
                quiet: true,
                ..forced
            },
            OutputOptions {
                message_format: MessageFormat::Short,
                ..forced
            },
            OutputOptions {
                message_format: MessageFormat::Json,
                ..forced
            },
        ] {
            assert!(!resolve(options, tty, Environment::default()).progress);
        }
    }
}
