use super::*;
use crate::{
    decode_limits::MAX_NESTED_RECORDS,
    source::manifest::{SourceDocumentAnchor, SourceManifest},
};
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
            byte_length: text.len() as u64,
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
    bad.documents[0].byte_length = MAX_SOURCE_BYTES as u64;
    assert_eq!(
        bad.validate_limits(&cancel),
        Err(DefinitionReferenceError::LimitExceeded)
    );
    let mut bad = manifest.clone();
    bad.documents[0].modules.resize(
        MAX_NESTED_RECORDS + 1,
        ModuleIdentity::single_file("anchors"),
    );
    assert_eq!(
        bad.validate_limits(&cancel),
        Err(DefinitionReferenceError::LimitExceeded)
    );
    cancel.cancel();
    assert_eq!(
        manifest.validate(&cancel),
        Err(DefinitionReferenceError::Cancelled)
    );
}
