use kagari_source::source_database::normalize_source_name;
use lsp_types::Uri;
use std::{fmt::Write, path::PathBuf};

/// Validate a document URI and return its source-owned normalized key.
///
/// File URIs require an absolute local path without credentials, ports, queries or
/// fragments. Source normalization owns decoding, path folding and decoded-path
/// validation. Non-file identities retain all scheme-specific bytes unchanged.
pub(crate) fn source_name(uri: &Uri) -> Result<String, String> {
    // `Uri::is_absolute()` excludes fragments, which virtual document keys retain.
    let scheme = uri
        .scheme()
        .ok_or("document URI requires an absolute scheme")?
        .as_str();
    if scheme.len() == 1 {
        return Err("single-letter document URI schemes are reserved for Windows drives".into());
    }
    if scheme.eq_ignore_ascii_case("file") {
        if uri.query().is_some() || uri.fragment().is_some() {
            return Err("file document URIs cannot contain a query or fragment".into());
        }
        if let Some(authority) = uri.authority() {
            if authority.userinfo().is_some() || authority.port().is_some() {
                return Err("file document URIs cannot contain credentials or ports".into());
            }
            let host = authority.host().as_str();
            if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                return Err("nonlocal file document URI authorities are unsupported".into());
            }
        }
        let path = uri.path();
        if !path.is_absolute() {
            return Err("file document URI requires an absolute filesystem path".into());
        }
        if path.as_str().starts_with("//") {
            return Err("UNC document paths are unsupported".into());
        }
    }
    normalize_source_name(uri.as_str()).map_err(|error| error.to_string())
}

pub(crate) fn local_file_path(uri: &Uri) -> Option<PathBuf> {
    if !uri.scheme()?.as_str().eq_ignore_ascii_case("file") {
        return None;
    }
    let path = PathBuf::from(source_name(uri).ok()?);
    path.is_absolute().then_some(path)
}

/// Converts an authored origin into an LSP URI. Paths are encoded as UTF-8;
/// in particular `%` in the export filename is not itself a URI escape.
pub(crate) fn source_uri(name: &str) -> Option<Uri> {
    let normalized = normalize_source_name(name).ok()?;
    let absolute = normalized.starts_with('/');
    if !absolute && normalized.as_bytes().get(1..3) != Some(b":/") {
        let uri = normalized.parse::<Uri>().ok()?;
        source_name(&uri).ok()?;
        return Some(uri);
    }
    let mut uri = String::from(if absolute { "file://" } else { "file:///" });
    for byte in normalized.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b':' | b'-' | b'.' | b'_' | b'~') {
            uri.push(char::from(byte));
        } else {
            write!(uri, "%{byte:02X}").expect("writing to a String cannot fail");
        }
    }
    uri.parse().ok()
}
