//! Add private-suite exports after name resolution and before MIR verification.
//! Only Sema's inventory from this exact compilation can select a callee.

use super::{MirLoweringError, debug::capture_origin, instances::limit_diagnostic};
use crate::source::admission::CheckedCompilation;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::ValueType,
    declarations::{FnDecl, callable::CallableImplementation},
    exec_types::{
        ConcreteFunctionIdentity, PublicItem,
        named::{NamedContract, NamedDeclaration},
    },
    slots::SemanticSlots,
    source::manifest::SourceManifest,
    updates::{BodyClassification, SourceRecord, UpdateError},
};
use kagari_mir::{
    debug::{MirFunctionDebugMetadata, MirLexicalScope},
    function::{BasicBlock, MirFunction, MirModule},
    ids::{BlockId, InstanceId},
    instruction::{CallTarget, Instruction, OperationResult, Terminator},
    program::{records::MirProgram, updates::EvidenceInputs},
};
use kagari_sema::program::testing::TestInventory;
use kagari_source::source::SourceFile;
use kagari_types::{
    declaration::FnSignatureCore, scalar::BuiltinType, ty::Ty, visibility::Visibility,
};
use std::collections::{HashMap, HashSet};

fn capacity() -> MirLoweringError {
    MirLoweringError::Update(UpdateError::LimitExceeded)
}

const PREFIX: &str = "__kg_test_";

// Allocate a single monotonic sequence across the root package. Neither
// spelling a generated name in Script nor exporting an alias can capture it.
fn names(
    input: &MirProgram<EvidenceInputs>,
    occupied: &HashSet<&str>,
    count: usize,
    cancel: &CancellationToken,
) -> Result<Vec<String>, MirLoweringError> {
    let root = input.exports.namespaces.get(&input.root);
    let mut names = Vec::new();
    names.try_reserve_exact(count).map_err(|_| capacity())?;
    let mut next = 0_usize;
    while names.len() < count {
        cancel.check()?;
        let name = format!("{PREFIX}{next}");
        next = next.checked_add(1).ok_or_else(capacity)?;
        if !occupied.contains(name.as_str())
            && !root.is_some_and(|ns| {
                ns.functions.contains_key(&name)
                    || ns.data.contains_key(&name)
                    || ns.modules.contains_key(&name)
                    || ns.types.contains_key(&name)
            })
        {
            names.push(name);
        }
    }
    Ok(names)
}

pub(in crate::source) fn attach(
    input: &mut MirProgram<EvidenceInputs>,
    manifest: &mut SourceManifest,
    compilation: &CheckedCompilation<'_>,
    inventory: &TestInventory,
    cancel: &CancellationToken,
) -> Result<Vec<String>, MirLoweringError> {
    let cases = inventory.cases();
    if cases.is_empty() {
        return Ok(Vec::new());
    }
    let mut occupied = HashSet::new();
    let mut pending = HashMap::new();
    pending.try_reserve(cases.len()).map_err(|_| capacity())?;
    for (index, case) in cases.iter().enumerate() {
        cancel.check()?;
        pending.insert(case.declaration(), (index, None));
    }
    manifest
        .declarations
        .try_reserve(cases.len())
        .map_err(|_| capacity())?;
    for (index, anchor) in manifest.declarations.iter().enumerate() {
        cancel.check()?;
        if anchor.declaration.module().package() != input.root.package() {
            continue;
        }
        if let Some(name) = anchor.declaration.name()
            && name.starts_with(PREFIX)
        {
            occupied.try_reserve(1).map_err(|_| capacity())?;
            occupied.insert(name);
        }
        if let Some((_, origin)) = pending.get_mut(&anchor.declaration) {
            *origin = Some(index);
        }
    }
    let names = names(input, &occupied, cases.len(), cancel)?;
    let exports = input
        .exports
        .namespaces
        .entry(input.root.clone())
        .or_default();
    let evidence = &mut input.update_evidence;
    evidence
        .classifications
        .try_reserve(cases.len())
        .map_err(|_| capacity())?;
    evidence
        .sources
        .try_reserve(cases.len())
        .map_err(|_| capacity())?;
    for module in &mut input.modules {
        cancel.check()?;
        if module.identity.package() != input.root.package() {
            continue;
        }
        // The original order and IDs are fixed. Newly appended bodies never
        // participate in target discovery and use local calls in their owner.
        for index in 0..module.functions.len() {
            cancel.check()?;
            let target = &module.functions[index];
            if target.instance.generated.is_some() || !target.instance.arguments.is_empty() {
                continue;
            }
            let Some((case, origin)) = pending.remove(&target.instance.declaration) else {
                continue;
            };
            let source = compilation
                .module(&module.identity)
                .ok_or(MirLoweringError::MissingBinding("test module"))?
                .source();
            let name = &names[case];
            let callee = target.id;
            let id = append(module, callee, name, cases[case].span(), source, cancel)?;
            exports
                .functions
                .insert(name.clone(), id.declaration.clone());
            let declaration = id.declaration.clone();
            // The adapter is generated from the entire marked declaration.
            // Both entries point to those same bytes in the defining module.
            let origin = origin.ok_or(MirLoweringError::MissingBinding("test origin"))?;
            let mut anchor = manifest.declarations[origin].clone();
            anchor.declaration = declaration.clone();
            manifest.declarations.push(anchor);
            evidence
                .classifications
                .insert(id, BodyClassification::Named(declaration.clone()));
            // Ordinary named bodies are associated by the existing evidence
            // builder, which also records the call before any optimization.
            evidence.sources.push(SourceRecord {
                declaration,
                tokens: Vec::new(),
                inputs: Vec::new(),
                calls: Vec::new(),
                bodies: Vec::new(),
            });
        }
    }
    if !pending.is_empty() {
        return Err(MirLoweringError::MissingBinding("test implementation"));
    }
    Ok(names)
}

fn append(
    module: &mut MirModule,
    target: InstanceId,
    name: &str,
    span: Span,
    source: &SourceFile,
    cancel: &CancellationToken,
) -> Result<ConcreteFunctionIdentity, MirLoweringError> {
    if module.functions.len() >= u32::MAX as usize {
        return Err(MirLoweringError::diagnostic(limit_diagnostic(
            "function instances",
            u32::MAX as usize,
            span,
        )));
    }
    module.functions.try_reserve(1).map_err(|_| capacity())?;
    module
        .abi
        .named_declarations
        .try_reserve(1)
        .map_err(|_| capacity())?;
    module
        .abi
        .public_items
        .try_reserve(1)
        .map_err(|_| capacity())?;
    let declaration =
        DefinitionId::root(module.identity.clone())?.child(DefinitionKind::Function, name, 0)?;
    let instance = ConcreteFunctionIdentity {
        declaration: declaration.clone(),
        arguments: Vec::new(),
        generated: None,
    };
    let unit = Ty::builtin(BuiltinType::Unit);
    let contract = FnDecl {
        implementation: CallableImplementation::Script,
        host_policy: None,
        method_policy: Default::default(),
        signature: FnSignatureCore {
            name: name.to_owned(),
            generic_params: Vec::new(),
            bounds: Vec::new(),
            params: Vec::new(),
            return_type: unit.clone(),
        },
    };
    let call = Instruction::Call {
        dst: OperationResult::DiscardUnit,
        callee: CallTarget::Function(target),
        args: Default::default(),
    };
    let ret = Terminator::Return(None);
    let mut function = MirFunction {
        semantic: SemanticSlots {
            result: Some(unit),
            ..Default::default()
        },
        carriers: Default::default(),
        id: InstanceId::new(module.functions.len()),
        instance: instance.clone(),
        name: name.to_owned(),
        params: Vec::new(),
        return_type: ValueType::Unit,
        locals: Vec::new(),
        temps: Vec::new(),
        effects: ret.effects().union(call.effects()),
        blocks: vec![BasicBlock {
            parameters: Vec::new(),
            edge_arguments: Default::default(),
            instructions: vec![call],
            instruction_spans: vec![span],
            instruction_scopes: vec![0],
            terminator: Some(ret),
            terminator_span: Some(span),
            terminator_scope: Some(0),
        }],
        entry: BlockId::new(0),
        debug: MirFunctionDebugMetadata {
            source_module: Some(module.identity.clone()),
            source_span: span,
            lexical_scopes: vec![MirLexicalScope {
                parent: None,
                local: None,
            }],
            ..Default::default()
        },
    };
    function.debug.source = capture_origin(&function, Some(source), cancel)?;
    module.abi.named_declarations.push(NamedDeclaration {
        declaration,
        visibility: Visibility::Public,
        contract: NamedContract::Function(contract.clone()),
    });
    module.abi.public_items.push(PublicItem::Function(contract));
    module.functions.push(function);
    Ok(instance)
}
