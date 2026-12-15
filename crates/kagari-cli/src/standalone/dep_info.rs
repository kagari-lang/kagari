//! One ordinary GNU Make rule for all products, with single expansion.

use crate::{CliError, embedding_error};
use kagari::error::EmbeddingError;
use kagari_base::cancellation::CancellationToken;
use std::path::{Path, PathBuf};

pub(super) fn render<'a>(
    targets: &[PathBuf],
    inputs: impl IntoIterator<Item = &'a PathBuf>,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, CliError> {
    if targets.is_empty() {
        return Err(CliError::message(1, "dep-info requires an output path"));
    }
    let mut rule = String::new();
    for target in targets {
        if !rule.is_empty() {
            rule.push(' ');
        }
        append(&mut rule, target, Side::Target, cancel)?;
    }
    rule.push(':');
    for input in inputs {
        rule.push(' ');
        append(&mut rule, input, Side::Prerequisite, cancel)?;
    }
    rule.push('\n');
    Ok(rule.into_bytes())
}

#[derive(Clone, Copy)]
enum Side {
    Target,
    Prerequisite,
}

fn append(
    rule: &mut String,
    path: &Path,
    side: Side,
    cancel: &CancellationToken,
) -> Result<(), CliError> {
    cancel
        .check()
        .map_err(|_| embedding_error(EmbeddingError::Cancelled))?;
    let unsupported = |reason: &str| {
        CliError::message(
            1,
            format!("cannot represent path {path:?} in GNU Make dep-info: {reason}"),
        )
    };
    let name = path.to_str().ok_or_else(|| unsupported("expected UTF-8"))?;
    #[cfg(windows)]
    let normalized = windows_name(name)
        .ok_or_else(|| unsupported("unsupported Windows namespace or verbatim path"))?
        .replace('\\', "/");
    #[cfg(windows)]
    let name = normalized.as_str();

    // Make trims trailing blanks and can combine successive names into an
    // archive member list ending in ')'. Both lose file identity.
    if name.is_empty() || name.ends_with([' ', ')']) {
        return Err(unsupported("empty path, trailing space or archive syntax"));
    }
    let mut bare = name;
    while let Some(rest) = bare.strip_prefix("./") {
        bare = rest.trim_start_matches('/');
    }
    if bare.starts_with('~')
        || matches!(side, Side::Prerequisite) && (bare == ".WAIT" || bare.starts_with("-l"))
    {
        return Err(unsupported("special Make filename"));
    }
    if matches!(side, Side::Target)
        && (bare.ends_with('&') || bare.starts_with('\u{feff}') || reserved_target(bare))
    {
        return Err(unsupported("special Make target or directive"));
    }

    for c in name.chars() {
        match (side, c) {
            (_, '$') => rule.push('$'),
            (_, ' ' | '#' | ':') | (Side::Target, '%') | (Side::Prerequisite, '|') => {
                rule.push('\\')
            }
            (_, '\\' | '=' | ';' | '*' | '?' | '[') => {
                return Err(unsupported(&format!("unsupported character {c:?}")));
            }
            _ if c.is_control() => return Err(unsupported("control character")),
            _ => {}
        }
        rule.push(c);
    }
    Ok(())
}

fn reserved_target(name: &str) -> bool {
    const DIRECTIVES: &[&str] = &[
        "include", "-include", "sinclude", "load", "-load", "ifdef", "ifndef", "ifeq", "ifneq",
        "else", "endif", "define", "endef", "undefine", "override", "export", "unexport", "vpath",
    ];
    name.strip_prefix('.')
        .is_some_and(|tail| tail.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'))
        || DIRECTIVES.contains(&name)
}

#[cfg(windows)]
fn windows_name(name: &str) -> Option<&str> {
    let Some(disk) = name.strip_prefix(r"\\?\") else {
        return (!name.starts_with(r"\\.\")).then_some(name);
    };
    // Ordinary drive syntax must name the same file after removing the
    // verbatim prefix. Win32 would normalize these separators and suffixes.
    let [drive, b':', b'\\', ..] = disk.as_bytes() else {
        return None;
    };
    (drive.is_ascii_alphabetic()
        && !disk[3..].contains(['/', ':'])
        && disk[3..].split('\\').all(ordinary_component))
    .then_some(disk)
}

#[cfg(windows)]
fn ordinary_component(part: &str) -> bool {
    if part.is_empty() || part.ends_with(['.', ' ']) {
        return false;
    }
    // Stripping the verbatim prefix can turn a filename into a DOS device.
    let stem = part
        .split('.')
        .next()
        .unwrap()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|number| {
            matches!(
                number,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    #[test]
    fn one_rule_preserves_literal_targets_and_prerequisites() {
        let targets = ["art/游戏 #$%.kbc", "art/游戏 #$%.d"].map(PathBuf::from);
        let inputs = ["C:/Program Files (x86)/#1$/100%.kgr", "lib/mod.kgr"].map(PathBuf::from);
        let rule = render(&targets, &inputs, &CancellationToken::default()).unwrap();
        assert_eq!(
            rule,
            "art/游戏\\ \\#$$\\%.kbc art/游戏\\ \\#$$\\%.d: C\\:/Program\\ Files\\ (x86)/\\#1$$/100%.kgr lib/mod.kgr\n".as_bytes()
        );
    }

    #[test]
    fn ambiguous_paths_never_become_make_instructions() {
        let cancel = CancellationToken::default();
        for (target, input, reason) in [
            ("out.d", "a\nother: x", "control character"),
            ("out.d", "f=wrong", "unsupported character '='"),
            ("out.d", "f; echo", "unsupported character ';'"),
            ("out.d", "lib/*.kgr", "unsupported character '*'"),
            ("out.d", ".WAIT", "special Make filename"),
            ("out.d", "file ", "trailing space"),
            ("include", "main.kgr", "special Make target"),
            (".PHONY", "main.kgr", "special Make target"),
        ] {
            let error = render(&[target.into()], &[input.into()], &cancel).unwrap_err();
            assert!(
                matches!(error, CliError::Message { code: 1, ref message } if message.contains(reason)),
                "{error}"
            );
        }
        cancel.cancel();
        let error = render(&["out.d".into()], &["main.kgr".into()], &cancel).unwrap_err();
        assert!(error.to_string().contains("KG_ANALYSIS_CANCELLED"));
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_drive_requires_an_equivalent_ordinary_path() {
        let targets = [PathBuf::from(r"\\?\D:\work tree\file.d")];
        let cancel = CancellationToken::default();
        let rule = render(&targets, &[r"src\main.kgr".into()], &cancel).unwrap();
        assert_eq!(rule, b"D\\:/work\\ tree/file.d: src/main.kgr\n");
        for invalid in [r"\\?\D:\path.\main.kgr", r"\\?\D:\NUL.txt", r"\\.\device"] {
            let error = render(&targets, &[invalid.into()], &cancel).unwrap_err();
            assert!(error.to_string().contains("unsupported Windows namespace"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_paths_keep_order_only_markers_literal_and_reject_lossy_names() {
        let targets = ["out.d".into()];
        let cancel = CancellationToken::default();
        let rule = render(&targets, &["a|b.kgr".into()], &cancel).unwrap();
        assert_eq!(rule, b"out.d: a\\|b.kgr\n");
        let path = OsString::from_vec(vec![0xff]).into();
        let error = render(&targets, &[path], &cancel).unwrap_err();
        assert!(error.to_string().contains("expected UTF-8"));
    }
}
