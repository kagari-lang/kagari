use super::{Parameter, SignatureInfo, syntax::ActiveCall};
use crate::{file::FileQueries, snapshot::SnapshotQueries};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_hir::hir::expr::ExprKind;
use kagari_sema::{
    callable::{AppliedCallSignature, CallableSignature},
    declarations::{Declaration, DeclarationId},
    language::semantics::callable_signature,
    resolver::resolved::ResolvedName,
    typeck::table::CallTarget,
};
use kagari_types::ty::{Ty, TyKind};

pub(super) fn signature(
    queries: &SnapshotQueries<'_>,
    file: FileQueries<'_>,
    site: ActiveCall,
    cancel: &CancellationToken,
) -> Result<Option<SignatureInfo>, Cancelled> {
    with_contract(&file, site, cancel, |contract| {
        contract.render(queries, site.parameter)
    })
}

pub(super) fn with_contract<T>(
    file: &FileQueries<'_>,
    site: ActiveCall,
    cancel: &CancellationToken,
    use_contract: impl FnOnce(&Contract<'_>) -> T,
) -> Result<Option<T>, Cancelled> {
    let facts = file.facts();
    let module = &facts.lowered.module;
    for (id, expression) in module.nodes.expressions() {
        cancel.check()?;
        let ExprKind::Call { callee, .. } = &expression.kind else {
            continue;
        };
        // A cursor in trailing trivia can be outside the lowered span. Match
        // the chosen syntax node, not just the smallest HIR span at the cursor.
        if module.expr_span(id) != site.span {
            continue;
        }
        let Some(call) = facts.typed.type_table().call_resolution(id) else {
            return Ok(None);
        };
        let receiver = usize::from(call.receiver.is_some());
        let applied = call.signature.as_ref();
        let mut contract = match &call.target {
            CallTarget::Function(id) => facts
                .declarations
                .target(ResolvedName::Function(*id))
                .zip(facts.typed.signatures().function(*id))
                .map(|(declaration, signature)| Contract::named(declaration, signature)),
            CallTarget::SourceFunction(id) => file
                .source_function(id)
                .map(|function| Contract::named(function.site, function.signature)),
            CallTarget::TraitMethod { interface, .. } if call.receiver == Some(*callee) => {
                // `value(a, b)` through the Fn protocol is not `value.call((a, b))`.
                // Use the checker-owned unpacking rather than showing a tuple slot.
                let signature = callable_signature(interface);
                let contract = signature.as_ref().and_then(|ty| match ty.kind() {
                    TyKind::Function { params, result } => Some(Contract::value(params, result)),
                    _ => None,
                });
                return Ok(contract.as_ref().map(use_contract));
            }
            CallTarget::TraitMethod { method, .. } => {
                facts
                    .aggregates
                    .trait_method(method)
                    .map(|method| Contract {
                        declaration: Some(&method.declaration),
                        parameters: method
                            .params
                            .iter()
                            .map(|p| (p.name.as_str(), &p.ty))
                            .collect(),
                        result: &method.return_type,
                    })
            }
            CallTarget::Value => {
                let contract = applied.map(|signature| {
                    let mut contract = Contract::value(&signature.params, &signature.return_type);
                    contract.declaration = facts
                        .names
                        .expr_resolution(*callee)
                        .and_then(|name| facts.declarations.target(name));
                    contract
                });
                return Ok(contract.as_ref().map(use_contract));
            }
            CallTarget::TerminatingCallee => None,
        };
        return Ok(contract.as_mut().map(|contract| {
            contract.apply(applied, receiver);
            use_contract(contract)
        }));
    }
    Ok(None)
}

pub(super) struct Contract<'a> {
    declaration: Option<&'a Declaration>,
    parameters: Vec<(&'a str, &'a Ty)>,
    result: &'a Ty,
}

impl<'a> Contract<'a> {
    pub(super) fn parameter_type(&self, parameter: usize) -> Option<Ty> {
        self.parameters.get(parameter).map(|(_, ty)| (*ty).clone())
    }

    fn named(declaration: &'a Declaration, signature: &'a impl CallableSignature) -> Self {
        Self {
            declaration: Some(declaration),
            parameters: signature.parameters().collect(),
            result: signature.return_type(),
        }
    }

    fn value(params: &'a [Ty], result: &'a Ty) -> Self {
        Self {
            declaration: None,
            parameters: params.iter().map(|ty| ("", ty)).collect(),
            result,
        }
    }

    fn apply(&mut self, applied: Option<&'a AppliedCallSignature>, receiver: usize) {
        if let Some(applied) =
            applied.filter(|applied| applied.params.len() == self.parameters.len())
        {
            for ((_, ty), checked) in self.parameters.iter_mut().zip(&applied.params) {
                // A missing argument can leave a generic unresolved. Its authored
                // template is useful; do not replace other, checked substitutions.
                if !checked.is_unresolved() {
                    *ty = checked;
                }
            }
            if !applied.return_type.is_unresolved() {
                self.result = &applied.return_type;
            }
        }
        self.parameters.drain(..receiver.min(self.parameters.len()));
    }

    fn render(&self, queries: &SnapshotQueries<'_>, active_parameter: usize) -> SignatureInfo {
        let display = |ty: &Ty| {
            ty.display_with(&|parameter| {
                let owner = parameter.owner.authored()?.clone();
                let id = DeclarationId::GenericParameter {
                    owner,
                    position: parameter.position,
                };
                queries
                    .analysis
                    .declaration(&id)
                    .map(|declaration| declaration.name.as_str())
            })
        };
        let mut label = String::from("fn");
        if let Some(declaration) = self.declaration {
            label.push(' ');
            label.push_str(&declaration.name);
        }
        label.push('(');
        let parameters = self
            .parameters
            .iter()
            .map(|(name, ty)| {
                if !label.ends_with('(') {
                    label.push_str(", ");
                }
                let start = label.len();
                if !name.is_empty() {
                    label.push_str(name);
                    label.push_str(": ");
                }
                label.push_str(&display(ty));
                Parameter {
                    label: Span::new(start, label.len()),
                    ty: (*ty).clone(),
                }
            })
            .collect();
        label.push_str(") -> ");
        label.push_str(&display(self.result));
        let documentation = self.declaration.and_then(|declaration| {
            let documentation = queries.documentation(&declaration.id)?.documentation;
            (!documentation.is_empty()).then_some(documentation)
        });
        SignatureInfo {
            label,
            parameters,
            active_parameter,
            documentation,
            declaration: self.declaration.and_then(Declaration::source_location),
            result: self.result.clone(),
        }
    }
}
