use super::{ALL, ErrorCategory, lookup};
use crate::diagnostic::DiagnosticKind;
use std::collections::HashSet;

#[test]
fn compiler_rules_have_unique_codes_and_exact_slugs() {
    let mut names = HashSet::new();
    for spec in ALL {
        let code = spec.code.as_str();
        let bytes = code.as_bytes();
        assert!(
            bytes.len() == 5
                && matches!(bytes[0], b'E' | b'W')
                && bytes[1..].iter().all(u8::is_ascii_digit),
            "{code}"
        );
        assert!(names.insert(code), "{code}");
        assert!(names.insert(spec.slug), "{}", spec.slug);
        assert!(
            spec.slug.split('-').all(|word| !word.is_empty()
                && word
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())),
            "{code}"
        );
        assert!(!spec.title.trim().is_empty(), "{code}");
        assert_eq!(lookup(&code.to_ascii_lowercase()).unwrap().slug, spec.slug);
        assert_eq!(lookup(spec.slug).unwrap().code, spec.code);
        assert!(lookup(&spec.slug.to_ascii_uppercase()).is_none());
        #[cfg(feature = "diagnostic-help")]
        assert!(!spec.explanation().trim().is_empty(), "{code}");
    }
    assert!(lookup("E02040").is_none());
    let spec = DiagnosticKind::CompoundAssignmentToHostField.spec();
    assert_eq!(spec.category, ErrorCategory::Interop);
    assert_eq!(spec.code.as_str(), "E0405");
    let storage = lookup("invalid-host-storage").unwrap();
    assert_eq!(storage.category, ErrorCategory::Interop);
    assert_eq!(storage.code.as_str(), "E0406");
    assert_eq!(
        lookup("argument-type-mismatch").unwrap().code.as_str(),
        "E0204"
    );
}
