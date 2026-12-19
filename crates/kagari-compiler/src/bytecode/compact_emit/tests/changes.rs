use crate::{
    bytecode::compact_emit::emit_patch,
    source::{
        admission::CheckedCompilation,
        lower::instances::MirLoweringOptions,
        program::{lower_changes, lower_program_with_demands},
    },
    tests::common::{bare_compilation, source_free_compact},
};
use kagari_base::identity::ModuleIdentity;
use kagari_bytecode::{
    patch::{Authority, Directory, Function, Patch},
    program::contract::{BodyRole, ExportTarget, Row},
    word::{Opcode, Operands, decode_at},
};
use kagari_exec::ids::FunctionRef;
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::sync::Arc;

struct Script(ModuleIdentity);

impl Authority for Script {
    fn writable(&self, module: &ModuleIdentity) -> bool {
        module == &self.0
    }

    fn relationship(&self, _: &Patch, _: Row) -> bool {
        false
    }

    fn lexical(&self, _: &Patch, _: Row, _: &[FunctionRef]) -> bool {
        false
    }
}

#[test]
fn patch_relocates_mixed_cells_and_shares_one_ordinary_reference() {
    let options = MirLoweringOptions::default();
    let level = options.optimization.level;
    let cancel = &options.cancel;
    let mut db = SemanticDb::default();
    let mut snapshot = |text: &str| {
        let file = Arc::new(SourceFile::new("patch.kgr", text));
        let id = file.id();
        (
            id,
            db.snapshot(SourceSnapshot::single_file(file), cancel)
                .unwrap(),
        )
    };
    let (root, first) = snapshot(include_str!(
        "../../../../tests/fixtures/compact-patch-before.kgr"
    ));
    let before = first.check_program(root, cancel).unwrap();
    let input = bare_compilation(&before);
    let mir = lower_program_with_demands(&input, &options, None).unwrap();
    let verified = source_free_compact(&mir, cancel);
    let directory = Directory::new(&verified, cancel).unwrap().unwrap();
    let baseline = input.baseline(cancel).unwrap();

    let (root, second) = snapshot(include_str!(
        "../../../../tests/fixtures/compact-patch-after.kgr"
    ));
    let (after, changes) = second.check_update(root, &before, cancel).unwrap();
    let next = CheckedCompilation::for_changes(&after, &baseline, &changes, cancel).unwrap();
    let sparse = lower_changes(&next, &options, &directory, &changes).unwrap();
    let patch = emit_patch(&sparse, &directory, level, cancel).unwrap();
    let part = patch
        .modules
        .iter()
        .find(|part| &part.module.identity == next.root())
        .unwrap();
    assert_eq!(part.cell_refs.len(), 1);
    assert_eq!(part.cell_refs[0].symbol, "SAVED");
    assert_eq!(part.module.statics.len(), 1);
    assert_eq!(part.module.statics[0].contract.name, "ADDED");
    assert_eq!(patch.recipes.len(), 1);
    let added = patch.recipes[0].cell;
    assert_eq!(added.index, 1);
    assert_eq!(part.module.exports.len(), 5);
    let target = |name: &str| {
        &part
            .module
            .exports
            .iter()
            .find(|item| item.name == name)
            .unwrap()
            .target
    };
    assert_eq!(target("ADDED"), &ExportTarget::Static(added));
    assert_eq!(
        target("PREVIOUS"),
        &ExportTarget::Static(Row::new(added.owner, 0))
    );
    assert_eq!(part.public_constants, ["FIRST"]);
    assert_eq!(
        target("START"),
        &ExportTarget::Constant(Row::new(added.owner, part.module.constants.len()))
    );
    assert_eq!(
        target("forward"),
        &ExportTarget::Function(FunctionRef::new(2))
    );
    assert!(part.module.layouts.is_empty());
    let ExportTarget::Type { ty, inputs } = target("Boxed") else {
        panic!("expected installed type")
    };
    assert!(directory.has_layout(ty));
    assert_eq!(inputs, &[Ty::builtin(BuiltinType::I32)]);
    let [
        Function::Add(init),
        Function::Replace(work),
        Function::Reference(keep),
    ] = patch.functions.as_slice()
    else {
        panic!("expected new initializer, replacement and installed target")
    };
    assert_eq!(init.role, BodyRole::Initializer);
    assert_eq!(work.identity.declaration.name(), Some("work"));
    assert_eq!(keep.declaration.name(), Some("keep"));
    let mut uses = Vec::new();
    for body in [init, work] {
        let mut pc = 0;
        while pc < body.words.len() {
            let op = decode_at(&body.words, pc).unwrap();
            match op.operands {
                Operands::CallDirect { target, .. } | Operands::MakeClosure { target, .. } => {
                    uses.push((op.opcode, target))
                }
                Operands::Index { index, .. } if op.opcode == Opcode::LoadStaticScalar => {
                    uses.push((op.opcode, index))
                }
                _ => {}
            }
            pc = op.next_pc;
        }
    }
    assert_eq!(
        uses,
        [
            (Opcode::CallDirect, 2),
            (Opcode::MakeClosure, 2),
            (Opcode::LoadStaticScalar, 0),
            (Opcode::LoadStaticScalar, 1),
            (Opcode::CallDirect, 2)
        ]
    );
    let bytes = patch.encode(directory.predecessor(), cancel).unwrap();
    let admitted = directory
        .verify_bytes(&bytes, &Script(next.root().clone()), false, cancel)
        .unwrap();
    assert_eq!(admitted.slots[2], directory.slot(keep));
}
