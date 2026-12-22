//! Bind requests only after all Core contracts and nominal headers are available.

use super::{CatalogBuilder, CatalogView, ModuleBuilder, implementations::ImplementationSignature};
use crate::{
    DiagnosticBuffer,
    declarations::Declarations,
    resolver::resolved::ResolvedName,
    types::{NamedGenericParam, TyExt, TypeSubstitution},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, check_cancel},
    },
    span::Span,
};
use kagari_hir::{
    hir::item::Module,
    imports::{SourceItem, declared::DeriveRequest},
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::role::LangRole,
    ty::{NominalTy, Ty, TyKind},
};

mod predicates;

impl CatalogBuilder {
    pub(crate) fn add_derived(
        &mut self,
        source: &Declarations,
        signed: &mut Declarations,
        diagnostics: &mut DiagnosticBuffer,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        let Some(root) = source.root() else {
            return Ok(());
        };
        let mut requests = source.derived_impls().peekable();
        let mut members = Vec::new();
        while let Some(&(_, first)) = requests.peek() {
            check_cancel(cancel)?;
            let owner = first.owner;
            let mut complete = true;
            while let Some((id, request)) = requests.next_if(|(_, r)| r.owner == owner) {
                let role = LangRole::from_protocol(request.protocol).expect("built-in derive role");
                // The import graph already connects this module to supplied Core.
                let Some(interface) = self.language_items.get(&role) else {
                    diagnostics.push(
                        Diagnostic::error(DiagnosticKind::InvalidLanguageRole {
                            role: request.protocol.name().into(),
                            reason: "derive requires the corresponding checked Core trait".into(),
                        })
                        .with_span(request.site),
                    );
                    complete = false;
                    continue;
                };
                let contract = &self.modules[interface.module()].indexes.traits[interface];
                members.push((
                    id,
                    contract.id.clone(),
                    contract.methods.first().map(|method| method.id.clone()),
                ));
            }
            if !complete {
                members.clear();
                continue;
            }
            let module = self
                .modules
                .get_mut(root.module())
                .ok_or(DefinitionReferenceError::InvalidContract)?;
            let declaration = ResolvedName::from_source_item(owner)
                .and_then(|name| source.definition(name))
                .ok_or(DefinitionReferenceError::InvalidContract)?;
            for (id, interface, method) in members.drain(..) {
                if let Some(method) = method {
                    signed.register_implicit_method(id, &method)?;
                }
                module.add_derived_header(signed, id, owner, declaration, interface);
            }
        }
        Ok(())
    }
}

impl ModuleBuilder {
    fn add_derived_header(
        &mut self,
        declarations: &Declarations,
        id: &DefinitionId,
        owner: SourceItem,
        declaration: &DefinitionId,
        interface: DefinitionId,
    ) {
        let generic_params = declarations.parameters_of(id);
        let receiver = NominalTy {
            declaration: declaration.clone(),
            arguments: generic_params
                .iter()
                .map(NamedGenericParam::as_type)
                .collect(),
            associated_types: Default::default(),
        };
        // The receiver is always the declaring module's own nominal type.
        // This establishes the ordinary orphan rule even with no parameters.
        let (parameters, bounds, for_type) = match owner {
            SourceItem::Struct(_) => {
                let item = &self.indexes.structures[declaration];
                (
                    &item.generic_params,
                    &item.bounds,
                    Ty::script_struct(receiver, item.is_value),
                )
            }
            SourceItem::Enum(_) => {
                let item = &self.indexes.enumerations[declaration];
                (
                    &item.generic_params,
                    &item.bounds,
                    Ty::enumeration(receiver),
                )
            }
            _ => unreachable!("validated derive target"),
        };
        let rename: TypeSubstitution = parameters
            .iter()
            .map(NamedGenericParam::identity)
            .zip(generic_params.iter().map(NamedGenericParam::as_type))
            .collect();
        self.implementations.insert(
            id.clone(),
            ImplementationSignature {
                id: id.clone(),
                trait_type: NominalTy {
                    declaration: interface,
                    arguments: vec![],
                    associated_types: Default::default(),
                },
                for_type,
                generic_params,
                bounds: rename.apply_bounds(bounds),
                methods: declarations.implicit_methods(id).collect(),
                default_placements: Default::default(),
                associated_type_families: Default::default(),
            },
        );
    }
}

/// Walk the checked member order and its matching HIR type sites. The
/// nominal and implementation binders have identical positions.
pub(crate) fn visit_members(
    catalog: &CatalogView<'_>,
    module: &Module,
    request: &DeriveRequest,
    implementation: &ImplementationSignature,
    mut visit: impl FnMut(Ty, Span, &DefinitionId) -> Result<(), Cancelled>,
) -> Result<(), Cancelled> {
    let rename = |params: &[NamedGenericParam]| -> TypeSubstitution {
        params
            .iter()
            .map(NamedGenericParam::identity)
            .zip(
                implementation
                    .generic_params
                    .iter()
                    .map(NamedGenericParam::as_type),
            )
            .collect()
    };
    match (request.owner, implementation.for_type.kind()) {
        (SourceItem::Struct(id), TyKind::Struct(receiver) | TyKind::ValueStruct(receiver)) => {
            let item = catalog
                .structure(&receiver.declaration)
                .expect("derived struct");
            let subst = rename(&item.generic_params);
            let fields = &module.headers.structs[id.index()].fields;
            for (field, source) in item.fields.iter().zip(fields) {
                visit(
                    field.ty.substitute(&subst),
                    module.type_ref_span(source.ty),
                    &field.id,
                )?;
            }
        }
        (SourceItem::Enum(id), TyKind::Enum(receiver)) => {
            let item = catalog
                .enumeration(&receiver.declaration)
                .expect("derived enum");
            let subst = rename(&item.generic_params);
            let variants = &module.headers.enums[id.index()].variants;
            for (variant, source) in item.variants.iter().zip(variants) {
                for (ty, &reference) in variant.payload.iter().zip(&source.payload) {
                    visit(
                        ty.substitute(&subst),
                        module.type_ref_span(reference),
                        &variant.id,
                    )?;
                }
            }
        }
        _ => unreachable!("receiver from derive target"),
    }
    Ok(())
}
