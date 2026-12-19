use super::*;
use crate::source::manifest::{SourceDocumentAnchor, SourceManifest};
use kagari_base::identity::definition::DefinitionId;
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
#[test]
fn manifest_bounds_identity_authorities_and_cancellation() {
    let cancel = CancellationToken::default();
    let module = ModuleIdentity::single_file("anchors");
    let root = DefinitionId::root(module.clone()).unwrap();
    let declaration = root.child(DefinitionKind::Function, "f", 0).unwrap();
    let text = "// π\r\nfn f() {}";
    let manifest = SourceManifest {
        documents: vec![SourceDocumentAnchor {
            modules: vec![module],
            uri: "src/lib.kgr".into(),
            byte_length: text.len() as u32,
            fingerprint: text_fingerprint(text),
        }],
        declarations: vec![AuthoredDeclaration {
            declaration: declaration.clone(),
            kind: AuthoredKind::Function,
            document: 0,
            range: Span::new(text.find("fn").unwrap(), text.len()),
            fingerprint: text_fingerprint("fn f() {}"),
        }],
    };
    manifest.validate(&cancel).unwrap();
    let mut bad = manifest.clone();
    bad.documents.push(bad.documents[0].clone());
    assert!(bad.validate(&cancel).is_err());
    let mut bad = manifest.clone();
    bad.declarations.push(bad.declarations[0].clone());
    assert!(bad.validate(&cancel).is_err());
    for range in [
        Span::new(1, 1),
        Span::new(4, 3),
        Span::new(0, text.len() + 1),
    ] {
        let mut bad = manifest.clone();
        bad.declarations[0].range = range;
        assert!(bad.validate(&cancel).is_err());
    }
    let mut bad = manifest.clone();
    bad.declarations[0].document = u32::MAX;
    assert!(bad.validate(&cancel).is_err());
    let mut bad = manifest.clone();
    bad.documents[0]
        .modules
        .push(ModuleIdentity::single_file("unused"));
    assert_eq!(
        bad.validate(&cancel),
        Err(DefinitionReferenceError::InvalidContract)
    );
    // An origin can recur in a different package. Its module still selects
    // the proper physical document, even if ranges fit both copies.
    let mut pair = manifest.clone();
    let other = ModuleIdentity::single_file("independent");
    let mut document = pair.documents[0].clone();
    document.modules = vec![other.clone()];
    pair.documents.push(document);
    let mut record = pair.declarations[0].clone();
    record.declaration = DefinitionId::root(other)
        .unwrap()
        .child(DefinitionKind::Function, "f", 0)
        .unwrap();
    record.document = 1;
    pair.declarations.push(record);
    pair.validate(&cancel).unwrap();
    pair.declarations[1].document = 0;
    assert_eq!(
        pair.validate(&cancel),
        Err(DefinitionReferenceError::InvalidContract)
    );
    cancel.cancel();
    assert_eq!(
        manifest.validate(&cancel),
        Err(DefinitionReferenceError::Cancelled)
    );
}
