use crate::lower::{LoweredModule, lower_module_controlled};
use kagari_source::source::SourceFile;
use kagari_syntax::parser::{ParseOptions, parse};
use std::sync::Arc;

pub fn lower_ok(text: &str) -> LoweredModule {
    let source = SourceFile::new("test.kg", text);
    let parsed = parse(&source, ParseOptions::default(), &Default::default())
        .expect("fresh cancellation token");
    assert!(
        parsed.diagnostics().is_empty(),
        "{:?}",
        parsed.diagnostics()
    );
    lower_module_controlled(
        Arc::new(source),
        &parsed.module(),
        false,
        &Default::default(),
    )
}
