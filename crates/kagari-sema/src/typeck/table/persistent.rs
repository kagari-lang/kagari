//! Selected, complete body facts for the local compiler cache. The caller verifies
//! the exact semantic key and ordered reads. This is not a library import format.
//! One row per current expression preserves typed relative positions, including
//! the untyped name of a direct callee. No arena, slot, byte offset or span travels.

use super::{BodyCheckResult, CallTarget, StoredCall};
use crate::{
    callable::AppliedCallSignature,
    declarations::Declarations,
    resolver::resolved::{ResolvedName, ResolvedNames},
    semantic::body_slots::BodyNode,
    typeck::scalar::ScalarValue,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    decode_limits::bounded_vec,
    identity::{
        DefinitionKind,
        definition::DefinitionId,
        wire::{PortableDefinitionRef, PortableDefinitionTable},
    },
};
use kagari_hir::{
    hir::{
        expr::{ExprKind, ExprPath, ops::BinaryOp},
        ids::{BlockId, BodyOwner, ExprId},
        item::function::{Function, FunctionImplementation, FunctionKind},
        pattern::PatternKind,
        stmt::StmtKind,
    },
    lower::LoweredModule,
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};
use postcard::{experimental::serialized_size, take_from_bytes, to_slice};
use serde::{Deserialize, Deserializer, Serialize};

const MAX_BYTES: usize = 256 * 1024;
const MAX_ROWS: usize = 2048;
const MAX_ARGUMENTS: usize = 64;

/// Size before allocating. The entire reads + facts record shares one cap.
pub(crate) fn encode_part(value: &impl Serialize, used: usize) -> Option<Vec<u8>> {
    let n = serialized_size(value).ok()?;
    if used.checked_add(n)? > MAX_BYTES {
        return None;
    }
    let mut bytes = vec![0; n];
    (to_slice(value, &mut bytes).ok()?.len() == n).then_some(bytes)
}

pub(crate) fn encode(
    facts: &BodyCheckResult,
    lowered: &LoweredModule,
    owner: BodyOwner,
    cancel: &CancellationToken,
) -> Result<Option<Vec<u8>>, Cancelled> {
    cancel.check()?;
    let bytes = (|| {
        let body = Body::new(lowered, owner, cancel)?;
        let record = body.capture(facts)?;
        // Reject every unsupported side table, coercion or incomplete signature,
        // including facts introduced after this codec was written.
        if body.bind(&record)? != *facts {
            return None;
        }
        encode_part(&record, 0)
    })();
    cancel.check()?;
    Ok(bytes)
}

pub(crate) fn decode(
    bytes: &[u8],
    lowered: &LoweredModule,
    owner: BodyOwner,
    names: &ResolvedNames,
    declarations: &Declarations,
    cancel: &CancellationToken,
) -> Result<Option<BodyCheckResult>, Cancelled> {
    cancel.check()?;
    let facts = (|| {
        if bytes.len() > MAX_BYTES {
            return None;
        }
        let body = Body::new(lowered, owner, cancel)?;
        let (record, tail) = take_from_bytes(bytes).ok()?;
        if !tail.is_empty() {
            return None;
        }
        let facts = body.bind(&record)?;
        body.check_bindings(&facts, names, declarations)?;
        let canonical = encode_part(&body.capture(&facts)?, 0)?;
        (canonical == bytes).then_some(facts)
    })();
    cancel.check()?;
    Ok(facts)
}

#[derive(Serialize, Deserialize)]
struct Record {
    definitions: PortableDefinitionTable,
    owner: PortableDefinitionRef,
    #[serde(deserialize_with = "rows")]
    expressions: Vec<Row>,
}

#[derive(Serialize, Deserialize)]
enum Row {
    Literal(BuiltinType),
    Name(Leaf),
    Callee,
    Direct(Direct),
    Add { kind: BuiltinType, protocol: bool },
    Format(bool),
    Interpolation,
}

#[derive(Serialize, Deserialize)]
struct Direct {
    target: PortableDefinitionRef,
    #[serde(deserialize_with = "arguments")]
    arguments: Vec<Leaf>,
    result: Leaf,
}

impl Direct {
    fn bind(&self, body: &Body<'_>, id: DefinitionId, params: Vec<Ty>) -> Option<(Ty, StoredCall)> {
        if id.depth() != 1 || id.kind()? != DefinitionKind::Function || id.occurrence()? != 0 {
            return None;
        }
        let target = if id.module() == body.id.module() {
            CallTarget::Function(id)
        } else {
            CallTarget::SourceFunction(id)
        };
        let return_type = self.result.bind(body)?;
        let call = StoredCall {
            target,
            receiver: None,
            type_arguments: self
                .arguments
                .iter()
                .map(|leaf| leaf.bind(body))
                .collect::<Option<_>>()?,
            signature: Some(AppliedCallSignature {
                params,
                return_type: return_type.clone(),
            }),
        };
        Some((return_type, call))
    }
}

fn rows<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Row>, D::Error> {
    bounded_vec(d, MAX_ROWS, "body expressions")
}

fn arguments<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Leaf>, D::Error> {
    bounded_vec(d, MAX_ARGUMENTS, "call type arguments")
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Leaf {
    Builtin(BuiltinType),
    Parameter(u32),
}

impl Leaf {
    fn capture(ty: &Ty) -> Option<Self> {
        match ty.kind() {
            TyKind::Builtin(BuiltinType::Never) => None,
            TyKind::Builtin(kind) => Some(Self::Builtin(*kind)),
            TyKind::Parameter(param) => Some(Self::Parameter(param.position.try_into().ok()?)),
            _ => None,
        }
    }

    fn bind(self, body: &Body<'_>) -> Option<Ty> {
        match self {
            Self::Builtin(kind) => Some(Ty::builtin(kind)),
            Self::Parameter(position) => {
                let position = position as usize;
                body.function.generic_params.get(position)?;
                Some(Ty::parameter(GenericParam {
                    owner: (&body.id).into(),
                    position,
                }))
            }
        }
    }
}

struct Body<'a> {
    lowered: &'a LoweredModule,
    function: &'a Function,
    owner: BodyOwner,
    id: DefinitionId,
    cancel: &'a CancellationToken,
}

impl<'a> Body<'a> {
    fn new(
        lowered: &'a LoweredModule,
        owner: BodyOwner,
        cancel: &'a CancellationToken,
    ) -> Option<Self> {
        let BodyOwner::Function(slot) = owner else {
            return None;
        };
        let function = lowered.module.headers.functions.get(slot.index())?;
        if function.id != slot
            || function.kind != FunctionKind::User
            || function.is_async
            || function.implementation != FunctionImplementation::Script
        {
            return None;
        }
        let id = DefinitionId::root(lowered.source.module_identity().clone())
            .ok()?
            .child(DefinitionKind::Function, &function.name, 0)
            .ok()?;
        Some(Self {
            lowered,
            function,
            owner,
            id,
            cancel,
        })
    }

    fn capture(&self, facts: &BodyCheckResult) -> Option<Record> {
        if !facts.is_valid() || !facts.diagnostics().is_empty() || facts.calls.len() > MAX_ROWS {
            return None;
        }
        let mut ids = vec![&self.id];
        for call in facts.calls.values() {
            self.cancel.check().ok()?;
            match &call.target {
                CallTarget::Function(id) | CallTarget::SourceFunction(id) => ids.push(id),
                CallTarget::TraitMethod { .. } => {}
                _ => return None,
            }
        }
        let definitions = PortableDefinitionTable::encode(ids).ok()?;
        let mut expressions = Vec::new();
        let module = &self.lowered.module;
        for (expr, _) in module.nodes.body_expression_sites(self.owner) {
            self.cancel.check().ok()?;
            if expressions.len() == MAX_ROWS || expressions.len() != expr.index() {
                return None;
            }
            let ty = facts.exprs.get(expr.index());
            let builtin = || match Leaf::capture(ty?)? {
                Leaf::Builtin(kind) => Some(kind),
                Leaf::Parameter(_) => None,
            };
            expressions.push(match module.expr(expr).kind {
                ExprKind::Literal(_) => Row::Literal(builtin()?),
                ExprKind::Name { .. } => match ty {
                    Some(ty) => Row::Name(Leaf::capture(ty)?),
                    None => Row::Callee,
                },
                ExprKind::Call { .. } => {
                    let call = facts.calls.get(&expr.relative())?;
                    let (CallTarget::Function(target) | CallTarget::SourceFunction(target)) =
                        &call.target
                    else {
                        return None;
                    };
                    if call.type_arguments.len() > MAX_ARGUMENTS {
                        return None;
                    }
                    Row::Direct(Direct {
                        target: definitions.reference(target).ok()?,
                        arguments: call
                            .type_arguments
                            .iter()
                            .map(Leaf::capture)
                            .collect::<Option<_>>()?,
                        result: Leaf::capture(ty?)?,
                    })
                }
                ExprKind::Binary {
                    op: BinaryOp::Add, ..
                } => Row::Add {
                    kind: builtin()?,
                    protocol: facts.calls.contains_key(&expr.relative()),
                },
                ExprKind::FormatPart { debug, .. } => Row::Format(debug),
                ExprKind::InterpolatedString(_) => Row::Interpolation,
                _ => return None,
            });
        }
        Some(Record {
            owner: definitions.reference(&self.id).ok()?,
            definitions: definitions.table,
            expressions,
        })
    }

    fn check_bindings(
        &self,
        facts: &BodyCheckResult,
        names: &ResolvedNames,
        declarations: &Declarations,
    ) -> Option<()> {
        if declarations.definition(ResolvedName::Function(self.function.id))? != &self.id {
            return None;
        }
        let module = &self.lowered.module;
        for (expr, _) in module.nodes.body_expression_sites(self.owner) {
            self.cancel.check().ok()?;
            match module.expr(expr).kind {
                ExprKind::Call { callee, .. } => {
                    match (
                        &facts.calls.get(&expr.relative())?.target,
                        names.expr_resolution(callee)?,
                    ) {
                        (CallTarget::Function(id), ResolvedName::Function(slot))
                            if declarations.definition(ResolvedName::Function(slot))? == id => {}
                        (CallTarget::SourceFunction(id), ResolvedName::Definition(imported))
                            if *id == imported => {}
                        _ => return None,
                    }
                }
                ExprKind::Name { .. } if facts.exprs.get(expr.index()).is_some() => {
                    match names.expr_resolution(expr)? {
                        ResolvedName::Local(local)
                            if facts.locals.get(local.index())?
                                == facts.exprs.get(expr.index())? => {}
                        ResolvedName::Param(_)
                        | ResolvedName::Static(_)
                        | ResolvedName::Const(_) => {}
                        ResolvedName::Definition(id)
                            if matches!(
                                id.kind()?,
                                DefinitionKind::Static | DefinitionKind::Const
                            ) => {}
                        _ => return None,
                    }
                }
                _ => {}
            }
        }
        Some(())
    }

    fn bind(&self, record: &Record) -> Option<BodyCheckResult> {
        let size = serialized_size(&record.definitions).ok()?;
        if !record
            .definitions
            .within_expanded_name_limit(size, 4 * MAX_BYTES, self.cancel)
            .ok()?
        {
            return None;
        }
        let ids = record.definitions.decode().ok()?;
        if ids.resolve(record.owner).ok()? != self.id {
            return None;
        }
        let module = &self.lowered.module;
        let block = module.function_body(self.function.id)?;
        let body_span = module.block_span(block);
        let text = self.lowered.source.text();
        if text.get(body_span.start..body_span.end)?.len() > MAX_BYTES {
            return None;
        }
        let mut facts = BodyCheckResult {
            valid: true,
            ..BodyCheckResult::default()
        };
        let mut rows = record.expressions.iter();
        let mut pending_names = 0usize;
        for (expr, span) in module.nodes.body_expression_sites(self.owner) {
            self.cancel.check().ok()?;
            if span.start < body_span.start
                || span.end > body_span.end
                || text.get(span.start..span.end)?.is_empty()
            {
                return None;
            }
            let at = |id: ExprId| facts.exprs.get(id.index()).cloned();
            let ty = match (rows.next()?, module.expr(expr).kind) {
                (Row::Literal(kind), ExprKind::Literal(literal)) => {
                    let scalar = ScalarValue::parse_expected(literal, Some(*kind), false).ok()?;
                    let ty = scalar.ty();
                    if ty != Ty::builtin(*kind) {
                        return None;
                    }
                    facts.scalars.insert(expr.relative(), scalar);
                    ty
                }
                (
                    Row::Name(leaf),
                    ExprKind::Name {
                        path: ExprPath::Plain(_),
                    },
                ) => leaf.bind(self)?,
                (
                    Row::Callee,
                    ExprKind::Name {
                        path: ExprPath::Plain(_),
                    },
                ) => {
                    pending_names += 1;
                    continue;
                }
                (
                    Row::Direct(direct),
                    ExprKind::Call {
                        callee,
                        args,
                        type_args: None,
                    },
                ) => {
                    if !matches!(record.expressions.get(callee.index())?, Row::Callee)
                        || args.len() > MAX_ARGUMENTS
                    {
                        return None;
                    }
                    pending_names = pending_names.checked_sub(1)?;
                    let id = ids.resolve(direct.target).ok()?;
                    let params = args.iter().map(at).collect::<Option<_>>()?;
                    let (ty, call) = direct.bind(self, id, params)?;
                    facts.calls.insert(expr.relative(), call);
                    ty
                }
                (
                    Row::Add { kind, protocol },
                    ExprKind::Binary {
                        lhs,
                        op: BinaryOp::Add,
                        rhs,
                    },
                ) => {
                    let ty = Ty::builtin(*kind);
                    if kind.number_type().is_none() || at(lhs)? != ty || at(rhs)? != ty {
                        return None;
                    }
                    if *protocol {
                        let call = protocol_call(
                            Protocol::Add,
                            "add",
                            lhs,
                            ty.clone(),
                            Some(ty.clone()),
                            ty.clone(),
                        )?;
                        facts.calls.insert(expr.relative(), call);
                    }
                    ty
                }
                (Row::Format(mode), ExprKind::FormatPart { expr: input, debug })
                    if *mode == debug =>
                {
                    let ty = Ty::builtin(BuiltinType::String);
                    let (protocol, name) = if debug {
                        (Protocol::Debug, "debug")
                    } else {
                        (Protocol::Display, "display")
                    };
                    let call = protocol_call(protocol, name, input, at(input)?, None, ty.clone())?;
                    facts.calls.insert(expr.relative(), call);
                    ty
                }
                (Row::Interpolation, ExprKind::InterpolatedString(parts)) => {
                    let ty = Ty::builtin(BuiltinType::String);
                    for part in parts.iter() {
                        if at(part)? != ty {
                            return None;
                        }
                    }
                    ty
                }
                _ => return None,
            };
            facts.exprs.insert(expr.index(), ty);
        }
        if rows.next().is_some() || pending_names != 0 {
            return None;
        }
        self.bind_block(block, &mut facts)?;
        Some(facts)
    }

    fn bind_block(&self, block: BlockId, facts: &mut BodyCheckResult) -> Option<()> {
        let module = &self.lowered.module;
        let block = module.block(block);
        for statement in block.statements() {
            self.cancel.check().ok()?;
            match module.stmt(statement).kind {
                StmtKind::Binding {
                    pattern,
                    initializer,
                    ty: None,
                    else_block: None,
                    ..
                } => {
                    let PatternKind::Name { local } = module.pattern(pattern).kind else {
                        return None;
                    };
                    let ty = facts.exprs.get(initializer.index())?;
                    facts.locals.insert(local.index(), ty.clone());
                    facts.pattern_types.insert(pattern.index(), ty.clone());
                }
                StmtKind::Expr(expr) => {
                    facts.exprs.get(expr.index())?;
                }
                _ => return None,
            }
        }
        if let Some(tail) = block.tail_expr() {
            facts.exprs.get(tail.index())?;
        }
        Some(())
    }
}

// These rows stand for the exact checked, reserved protocol identities and
// uncoerced signatures. No lookup or overload selection occurs on replay.
fn protocol_call(
    protocol: Protocol,
    name: &str,
    receiver: ExprId,
    input: Ty,
    rhs: Option<Ty>,
    return_type: Ty,
) -> Option<StoredCall> {
    let declaration = protocol.definition();
    let method = declaration.child(DefinitionKind::Method, name, 0).ok()?;
    let mut interface = NominalTy {
        declaration,
        arguments: Vec::new(),
        associated_types: Default::default(),
    };
    let mut params = vec![input];
    if let Some(rhs) = rhs {
        let output = interface
            .declaration
            .child(DefinitionKind::AssociatedType, "Output", 0)
            .ok()?;
        interface.arguments.push(rhs.clone());
        interface
            .associated_types
            .insert(output, return_type.clone());
        params.push(rhs);
    }
    Some(StoredCall {
        target: CallTarget::TraitMethod { method, interface },
        receiver: Some(receiver.relative()),
        type_arguments: Vec::new(),
        signature: Some(AppliedCallSignature {
            params,
            return_type,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{analyze_with_foundation, analyze_with_standard};
    use kagari_source::source::SourceFile;

    const PRINT: &str = include_str!("../../../tests/fixtures/typeck/user-print.kgr");

    #[test]
    fn retains_installed_addition_and_formatting_protocols() {
        let source = PRINT.replace("print(4)", r#"val n = print(4) + 1; val text = "n={n}"; n"#);
        let module = analyze_with_standard(&SourceFile::new("unit.kgr", source))
            .unwrap()
            .into_checked()
            .unwrap();
        let owner = BodyOwner::Function(module.lowered.module.headers.functions[1].id);
        let facts = module.typed.body(owner).unwrap();
        assert_eq!(
            facts
                .calls
                .values()
                .filter(|call| matches!(call.target, CallTarget::TraitMethod { .. }))
                .count(),
            2
        );
        let cancel = CancellationToken::default();
        let bytes = encode(facts, &module.lowered, owner, &cancel)
            .unwrap()
            .unwrap();
        let rebound = decode(
            &bytes,
            &module.lowered,
            owner,
            &module.names,
            &module.declarations,
            &cancel,
        )
        .unwrap();
        assert_eq!(rebound.as_ref(), Some(facts));
    }

    #[test]
    fn rebinds_complete_facts_and_rejects_a_different_same_shape_target() {
        let source = PRINT
            .replace("print(value: i32) -> i32", "print<T>(value: T) -> T")
            .replace("print(4)", "val n = print(4); n + 1");
        let analyze = |text| {
            analyze_with_foundation(&SourceFile::new("unit.kgr", text))
                .unwrap()
                .into_checked()
                .unwrap()
        };
        let before = analyze(source.clone());
        // Shift both owners and their spans, retaining an equally applicable
        // target so a check for mere membership would pass.
        let mut shifted = source;
        shifted.insert_str(0, "fn other<T>(value: T) -> T { value }\n");
        let after = analyze(shifted);
        let cancel = CancellationToken::default();
        for (index, function) in before.lowered.module.headers.functions.iter().enumerate() {
            let owner = BodyOwner::Function(function.id);
            let facts = before.typed.body(owner).unwrap();
            let bytes = encode(facts, &before.lowered, owner, &cancel)
                .unwrap()
                .unwrap();
            let shifted = BodyOwner::Function(after.lowered.module.headers.functions[index + 1].id);
            let read = |bytes: &[u8]| {
                decode(
                    bytes,
                    &after.lowered,
                    shifted,
                    &after.names,
                    &after.declarations,
                    &cancel,
                )
            };
            assert_ne!(owner, shifted);
            assert_eq!(read(&bytes).unwrap().as_ref(), after.typed.body(shifted));
            assert!(read(&bytes[1..]).unwrap().is_none());
            if function.name == "main" {
                let mut incomplete = facts.clone();
                incomplete.scalars.clear();
                assert!(
                    encode(&incomplete, &before.lowered, owner, &cancel)
                        .unwrap()
                        .is_none()
                );
                let mut wrong = facts.clone();
                let other = after.lowered.module.headers.functions[0].id;
                let target = after
                    .declarations
                    .definition(ResolvedName::Function(other))
                    .unwrap();
                let selected = wrong
                    .calls
                    .values_mut()
                    .find(|call| matches!(call.target, CallTarget::Function(_)))
                    .unwrap();
                selected.target = CallTarget::Function(target.clone());
                let redirected = encode(&wrong, &before.lowered, owner, &cancel)
                    .unwrap()
                    .unwrap();
                assert!(read(&redirected).unwrap().is_none());
                cancel.cancel();
                assert!(matches!(read(&bytes), Err(Cancelled)));
            }
        }
    }
}
