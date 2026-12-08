//! Compile a fixed app with independently supplied Native provider evidence.
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_core_source::include_foundation;
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
};
use kagari_sema::db::SemanticDb;
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    ty::Ty,
};

use crate::compact_fixture::stripped_product;

pub(crate) fn native_decl(
    id: DefinitionId,
    params: impl IntoIterator<Item = (&'static str, Ty)>,
    result: Ty,
) -> NativeDeclaration {
    NativeDeclaration {
        function: FnDecl {
            signature: FnSignatureCore {
                name: id.name().unwrap().into(),
                params: params
                    .into_iter()
                    .map(|(name, ty)| Param {
                        name: name.into(),
                        ty,
                        mutable: false,
                    })
                    .collect(),
                generic_params: vec![],
                bounds: vec![],
                return_type: result,
            },
            implementation: CallableImplementation::Native(id.clone()),
            host_policy: None,
            method_policy: Default::default(),
        },
        declaration: id,
        concrete_result: None,
        callable_requirements: vec![],
    }
}

pub(crate) fn function(owner: &DefinitionId, name: &str) -> DefinitionId {
    owner.child(DefinitionKind::Function, name, 0).unwrap()
}

pub(crate) fn compile(
    name: &str,
    text: &str,
    provider: &ExecutableModule,
    provider_text: &str,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let mut sources = SourceDatabase::default();
    let root = sources.set(name, text.into(), SourceLayer::Base).unwrap();
    let owner = &provider.identity;
    let mut provider_path = format!("providers/{}", owner.package().as_str());
    for segment in owner.segments() {
        provider_path.push('/');
        provider_path.push_str(segment);
    }
    provider_path.push_str(".kgr");
    sources.bind_module(&provider_path, owner.clone()).unwrap();
    sources
        .set(&provider_path, provider_text.into(), SourceLayer::Base)
        .unwrap();

    let snapshot = sources.snapshot();
    let client = snapshot
        .file(root)
        .unwrap()
        .module_identity()
        .package()
        .clone();
    let mut scope = PackageScope::default();
    scope
        .dependency_aliases
        .insert(owner.package().as_str().to_owned(), owner.package().clone());
    let packages = PackageEnvironment::new(
        [
            (client, scope),
            (owner.package().clone(), PackageScope::default()),
        ]
        .into(),
    )
    .unwrap();
    let source = include_foundation(snapshot.with_packages(packages), cancel).unwrap();
    let checked = SemanticDb::default()
        .snapshot(source, cancel)
        .unwrap()
        .check_program(root, cancel)
        .unwrap();
    let checked = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(owner, provider)],
        cancel,
    )
    .unwrap();
    let mir = lower_program_with_demands(&checked, &Default::default(), None).unwrap();
    let draft = compact_emit::emit(&mir, cancel).unwrap();
    stripped_product(draft, cancel)
}
