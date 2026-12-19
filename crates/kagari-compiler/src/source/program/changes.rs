//! Close the changed concrete roots, retaining symbolic installed references.

use super::{
    SourceProgramError, dependencies,
    executable::Requirements,
    exports,
    scheduler::{Scheduler, lowering_error},
    update_records,
    update_requests::RequestQueue,
};
use crate::source::{
    admission::CheckedCompilation,
    lower::{MirLoweringError, instances::MirLoweringOptions},
    provenance::{collect_body_sources, update::SourceEvidence},
    source_package::manifest,
};
use kagari_bytecode::patch::Directory;
use kagari_exec::updates::{CallRequirement, UpdateEvidence};
use kagari_mir::program::{MirChanges, records::MirProgram, updates::edges::summarize_demands};
use kagari_sema::program::{exports::TypeExport, update::SourceChanges};

pub(super) fn lower(
    program: &CheckedCompilation<'_>,
    options: &MirLoweringOptions,
    base: &Directory,
    changes: &SourceChanges,
) -> Result<MirChanges, SourceProgramError> {
    let root = program.root();
    let cancel = &options.cancel;
    let error = |cause| lowering_error(root, cause);
    let mut requirements = Requirements::for_changes(program);
    let mut sources = SourceEvidence::default();
    for id in changes.changed.iter().chain(&changes.new_exports) {
        cancel
            .check()
            .map_err(|_| error(MirLoweringError::Cancelled))?;
        requirements.activate(id.module());
    }
    for (owner, namespace) in &changes.export_paths {
        requirements.activate(owner);
        for supplier in namespace.modules.values() {
            cancel
                .check()
                .map_err(|_| error(MirLoweringError::Cancelled))?;
            requirements.activate(supplier);
        }
    }
    for module in program.modules() {
        cancel
            .check()
            .map_err(|_| error(MirLoweringError::Cancelled))?;
        let provenance = module.provenance();
        sources.bodies.extend(provenance.bodies.iter().cloned());
        sources
            .initializers
            .extend(provenance.initializers.iter().cloned());
    }
    let sources =
        update_records::lower(sources, Vec::new(), cancel).map_err(|e| error(e.into()))?;
    for record in &sources.sources {
        requirements
            .observe(record, cancel)
            .map_err(|e| error(e.into()))?;
    }
    let mut requests = RequestQueue::new(program);
    let aliases = changes
        .export_paths
        .values()
        .flat_map(|ns| ns.types.values())
        .filter_map(|export| match export {
            TypeExport::Closed(ty) => Some(ty),
            _ => None,
        });
    for ty in exports::requested_types(aliases, cancel).map_err(|e| error(e.into()))? {
        if !base.has_layout(&ty) {
            requests.layout(ty).map_err(error)?;
        }
    }
    let mut scheduler = Scheduler::new(program, root, options, requests, requirements)?;
    let exports = scheduler.close_changes(base, changes)?;
    let mut frozen = scheduler.finish()?;
    dependencies::attach(&mut frozen.modules, cancel)?;
    let anchors = collect_body_sources(
        program,
        frozen.source_bodies.iter().map(|(id, _)| id),
        cancel,
    )
    .map_err(|e| error(e.into()))?;
    let source_manifest = manifest(&anchors, cancel).map_err(|e| error(e.into()))?;
    let mut selections = Vec::new();
    for plan in &frozen.modules {
        let module = plan.as_mir();
        for function in &module.functions {
            let summary = summarize_demands(
                &module.identity,
                function,
                &module.functions,
                |i| module.functions[i].instance.named_declaration().is_some(),
                cancel,
            )
            .map_err(|e| error(MirLoweringError::Update(e)))?;
            selections.extend(summary.calls.into_iter().filter(|call| {
                matches!(
                    call,
                    CallRequirement::Layout(_)
                        | CallRequirement::Native(_)
                        | CallRequirement::Construction(_)
                )
            }));
        }
    }
    for proof in frozen.boxing_proofs {
        cancel
            .check()
            .map_err(|_| error(MirLoweringError::Cancelled))?;
        selections.extend(
            proof
                .witnesses
                .into_iter()
                .map(|witness| CallRequirement::Construction(Box::new(witness))),
        );
    }
    MirChanges::compile(
        MirProgram {
            overflow: options.overflow,
            root: root.clone(),
            modules: frozen.modules,
            interface_views: frozen.interface_views,
            exports,
            update_evidence: UpdateEvidence {
                reloadable: true,
                source_manifest: Some(source_manifest),
                sources: sources.sources,
                initializers: sources.initializers,
                selections,
                bodies: Vec::new(),
                targets: Vec::new(),
            },
        },
        &options.optimization,
        cancel,
    )
    .map_err(SourceProgramError::Verification)
}

#[cfg(test)]
mod tests {
    use crate::{
        source::{
            admission::CheckedCompilation,
            program::{lower_changes, lower_program_with_demands},
            work_metrics,
        },
        tests::common::{bare_compilation, source_free_compact},
    };
    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::patch::Directory;
    use kagari_mir::instruction::{CallTarget, Instruction};
    use kagari_sema::db::SemanticDb;
    use kagari_source::source_database::{SourceDatabase, SourceLayer};
    use kagari_types::{scalar::BuiltinType, ty::Ty};
    use std::fmt::Write;

    #[test]
    fn changed_template_retains_removed_application_and_discovers_only_new_products() {
        let cancel = CancellationToken::default();
        let mut db = SemanticDb::default();
        let mut files = SourceDatabase::default();
        let mut source = String::from(
            "pub fn next<T>(value: T) -> i32 { 1 }\npub mod facade { pub use crate::next as view; }\n",
        );
        for i in 0..96 {
            writeln!(source, "fn stable{i}() -> i32 {{ {i} }}").unwrap();
        }
        let initial = source.clone()
            + "fn retained<T>(x: T) -> i32 { 0 } pub fn run() -> i32 { retained(2i32) }";
        let root = files.set("edit.kgr", initial, SourceLayer::Base).unwrap();
        let old = db
            .snapshot(files.snapshot(), &cancel)
            .unwrap()
            .check_program(root, &cancel)
            .unwrap();
        let input = bare_compilation(&old);
        let baseline = input.baseline(&cancel).unwrap();
        let full = lower_program_with_demands(&input, &Default::default(), None).unwrap();
        let stripped = source_free_compact(&full, &cancel);
        let base = Directory::new(&stripped, &cancel).unwrap().unwrap();

        source
            .push_str("fn retained<T>(x: T) -> i32 { next(x) } pub fn run() -> i32 { stable7() }");
        let root = files.set("edit.kgr", source, SourceLayer::Base).unwrap();
        let (candidate, changes) = db
            .snapshot(files.snapshot(), &cancel)
            .unwrap()
            .check_update(root, &old, &cancel)
            .unwrap();
        let admitted =
            CheckedCompilation::for_changes(&candidate, &baseline, &changes, &cancel).unwrap();
        work_metrics::reset();
        let output = lower_changes(&admitted, &Default::default(), &base, &changes).unwrap();
        let metrics = work_metrics::snapshot();
        assert_eq!((metrics.bodies, metrics.scanned_bodies), (3, 3));
        let manifest = output.update_evidence().source_manifest.as_ref().unwrap();
        assert_eq!(manifest.documents.len(), 1);
        assert_eq!(manifest.declarations.len(), 3);
        assert!(
            manifest
                .declarations
                .iter()
                .all(|anchor| anchor.document == 0
                    && !anchor.declaration.name().unwrap().starts_with("stable"))
        );
        let alias = output
            .exports()
            .namespaces
            .iter()
            .find(|(_, namespace)| namespace.functions.contains_key("view"))
            .unwrap();
        assert_eq!(alias.1.functions["view"].name(), Some("next"));
        assert!(
            output
                .modules()
                .iter()
                .any(|m| &m.identity == alias.0 && m.functions.is_empty())
        );
        let bodies = &output
            .modules()
            .iter()
            .find(|m| &m.identity == output.root())
            .unwrap()
            .functions;
        for name in ["next", "retained"] {
            let body = bodies
                .iter()
                .find(|body| body.instance.declaration.name() == Some(name))
                .unwrap();
            assert_eq!(body.instance.arguments, [Ty::builtin(BuiltinType::I32)]);
        }
        let run = bodies
            .iter()
            .find(|body| body.instance.declaration.name() == Some("run"))
            .unwrap();
        let mut instructions = run.blocks.iter().flat_map(|block| &block.instructions);
        assert!(instructions.any(|ins| matches!(
            ins,
            Instruction::Call { callee: CallTarget::SourceFunction(target), .. }
                if target.declaration.name() == Some("stable7")
        )));
    }
}
