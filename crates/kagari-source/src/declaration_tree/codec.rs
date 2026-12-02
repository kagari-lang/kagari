use kagari_common::identity::ModuleIdentity;
use std::{iter, path::PathBuf};

use super::DeclarationTreeError;

pub(super) const SUFFIX: &str = ".kgr";
pub(super) const MAX_COMPONENT_BYTES: usize = 255;
const HEX: &[u8; 16] = b"0123456789abcdef";

pub(super) fn relative_path(module: &ModuleIdentity) -> Result<PathBuf, DeclarationTreeError> {
    let invalid = |reason| DeclarationTreeError::InvalidModule {
        module: module.clone(),
        reason,
    };
    module
        .validate_source()
        .map_err(|source| DeclarationTreeError::InvalidOwner {
            module: module.clone(),
            source,
        })?;
    let mut components = iter::once(module.package().as_str())
        .chain(module.segments())
        .peekable();
    let mut path = PathBuf::new();
    while let Some(component) = components.next() {
        let mut name = encode(component);
        if components.peek().is_none() {
            name.push_str(SUFFIX);
        }
        if name.len() > MAX_COMPONENT_BYTES {
            return Err(invalid("encoded filename or directory name is too long"));
        }
        path.push(name);
    }
    Ok(path)
}

fn encode(component: &str) -> String {
    let reserved = device_name(component);
    let mut encoded = String::new();
    for (index, byte) in component.bytes().enumerate() {
        // Uppercase bytes are escaped too, so case folding cannot merge two owners.
        if (byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_'))
            && !(reserved && index == 0)
        {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    encoded
}

pub(super) fn decode(name: &str) -> Option<String> {
    if name.is_empty() || !name.is_ascii() {
        return None;
    }
    let mut bytes = name.bytes();
    let mut decoded = Vec::new();
    while let Some(byte) = bytes.next() {
        decoded.push(if byte == b'%' {
            (hex_digit(bytes.next()?)? << 4) | hex_digit(bytes.next()?)?
        } else {
            byte
        });
    }
    let decoded = String::from_utf8(decoded).ok()?;
    (encode(&decoded) == name).then_some(decoded)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

pub(super) fn device_name(stem: &str) -> bool {
    let stem = stem.to_ascii_lowercase();
    matches!(
        stem.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) || ["com", "lpt"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}
