//! Compare the applied storage closure, not a generation's specialization inventory.
//! Values (including empty variants) never substitute for declared schema evidence.
use crate::{frame::types::compatibility::TypeView, module::ExecutableModule};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    declarations::{FnDecl, TraitDef, TypeDef},
    exec_types::{trait_contract, type_contract},
};
use kagari_types::ty::{
    GenericBound, NominalTy, Ty, TyKind,
    substitution::{MAX_TYPE_NODES, TypeSubstitution, resolve_associated_outputs},
};
use std::collections::HashSet;

#[derive(PartialEq, Eq)]
struct Schema {
    external: Option<TypeDef>,
    public_type: Option<TypeDef>,
    interface: Option<TraitDef>,
}

fn schema(program: &ExecutableModule, id: &DefinitionId) -> Option<Schema> {
    let identity = id.module();
    let module = program
        .members()
        .find(|member| &member.bytecode.identity == identity);
    let mut external = None;
    for member in program.members() {
        for record in &member.bytecode.external_types {
            if &record.declaration == id {
                if external
                    .as_ref()
                    .is_some_and(|previous| previous != &record.definition)
                {
                    return None;
                }
                external = Some(record.definition.clone());
            }
        }
    }
    let public_type = module
        .as_ref()
        .and_then(|module| type_contract(identity, &module.bytecode.public_items, id).cloned());
    let interface = module.as_ref().and_then(|module| {
        trait_contract(
            identity,
            &module.bytecode.public_items,
            &module.bytecode.trait_contracts,
            id,
        )
        .cloned()
    });
    Some(Schema {
        external,
        public_type,
        interface,
    })
}

fn bound_types(bounds: &[GenericBound], types: &mut Vec<Ty>) {
    for bound in bounds {
        types.push(bound.ty.clone());
        types.extend(bound.constraints.iter().cloned().map(Ty::interface));
    }
}

fn function_types(function: &FnDecl, types: &mut Vec<Ty>) {
    types.extend(
        function
            .signature
            .params
            .iter()
            .map(|param| param.ty.clone()),
    );
    types.push(function.signature.return_type.clone());
    bound_types(&function.signature.bounds, types);
}

impl Schema {
    fn has_type(&self) -> bool {
        self.external.is_some() || self.public_type.is_some()
    }

    /// Declaration contracts remain exact, but follow their types with the current
    /// owner's arguments substituted. Method-owned binders stay symbolic; their
    /// aggregate templates are compared without inventing concrete applications.
    fn append_types(&self, nominal: &NominalTy, pending: &mut Vec<Ty>) -> Option<()> {
        let mut types = Vec::new();
        for definition in self.external.iter().chain(&self.public_type) {
            types.extend(definition.fields.iter().map(|field| field.ty.clone()));
            types.extend(
                definition
                    .variants
                    .iter()
                    .flat_map(|variant| variant.payload.clone()),
            );
            bound_types(&definition.bounds, &mut types);
        }
        if let Some(interface) = &self.interface {
            types.extend(interface.supertraits.iter().cloned().map(Ty::interface));
            bound_types(&interface.bounds, &mut types);
            for method in &interface.methods {
                function_types(method, &mut types);
            }
            types.extend(
                interface
                    .associated_consts
                    .iter()
                    .map(|item| item.ty.clone()),
            );
            for item in &interface.associated_types {
                bound_types(&item.parameter_bounds, &mut types);
                types.extend(item.bounds.iter().cloned().map(Ty::interface));
            }
        }
        let receiver = Ty::interface(nominal.clone());
        let mut substitution =
            TypeSubstitution::for_owner(&nominal.declaration, &nominal.arguments);
        if self.interface.is_some() {
            substitution.bind_receiver(&nominal.declaration, &receiver);
        }
        for ty in types {
            let applied = substitution.apply(&ty, &Default::default()).ok()?;
            pending.push(if self.interface.is_some() {
                resolve_associated_outputs(&applied, nominal, &receiver, &Default::default())
                    .ok()?
            } else {
                applied
            });
        }
        Some(())
    }
}

fn applied_aggregate(
    ty: &Ty,
    nominal: &NominalTy,
    old: &ExecutableModule,
    new: &ExecutableModule,
    schema: &Schema,
    pending: &mut Vec<Ty>,
) -> Option<()> {
    match ty.kind() {
        TyKind::Struct(_) => {
            // Use the same template-preferred lookup as runtime value admission.
            // Comparing a subset of old rows would miss a new selected template.
            match (
                old.find_struct_definition(nominal),
                new.find_struct_definition(nominal),
            ) {
                (Some((a, ai)), Some((b, bi))) => {
                    let a = a.applied_struct_layout(ai, &nominal.arguments)?;
                    let b = b.applied_struct_layout(bi, &nominal.arguments)?;
                    let a = a.layout();
                    if a != b.layout() {
                        return None;
                    }
                    pending.extend(a.fields.iter().map(|field| field.ty.clone()));
                }
                (None, None) if schema.has_type() => {}
                _ => return None,
            }
        }
        TyKind::Enum(_) => {
            match (
                old.find_enum_definition(nominal),
                new.find_enum_definition(nominal),
            ) {
                (Some((a, ai)), Some((b, bi))) => {
                    let a_template = &a.bytecode.enumerations[ai.index()];
                    let b_template = &b.bytecode.enumerations[bi.index()];
                    let a = a_template.apply(&nominal.arguments, &Default::default())?;
                    let b = b_template.apply(&nominal.arguments, &Default::default())?;
                    if a != b {
                        return None;
                    }
                    pending.extend(
                        a.variants
                            .iter()
                            .flat_map(|variant| variant.payload.clone()),
                    );
                }
                (None, None) if schema.has_type() => {}
                _ => return None,
            }
        }
        TyKind::NativeObject(_) if !schema.has_type() => return None,
        TyKind::Trait(_) if schema.interface.is_none() => return None,
        _ => {}
    }
    Some(())
}

pub(super) fn compatible(ty: &Ty, old: &ExecutableModule, new: &ExecutableModule) -> bool {
    if !TypeView::new(ty, old, None).compatible(TypeView::new(ty, new, None)) {
        return false;
    }
    applied_closure(ty, old, new).is_some()
}

fn applied_closure(ty: &Ty, old: &ExecutableModule, new: &ExecutableModule) -> Option<()> {
    let mut pending = vec![ty.clone()];
    let mut seen = HashSet::new();
    while let Some(ty) = pending.pop() {
        if !seen.insert(ty.clone()) {
            continue;
        }
        // Recursive generic expansion is bounded just like executable type transforms.
        if seen.len() > MAX_TYPE_NODES || !ty.within_wire_limits() {
            return None;
        }
        match ty.kind() {
            TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => return None,
            TyKind::Struct(nominal)
            | TyKind::Enum(nominal)
            | TyKind::NativeObject(nominal)
            | TyKind::Trait(nominal) => {
                let left = schema(old, &nominal.declaration)?;
                let right = schema(new, &nominal.declaration)?;
                if left != right {
                    return None;
                }
                applied_aggregate(&ty, nominal, old, new, &left, &mut pending)?;
                left.append_types(nominal, &mut pending)?;
                pending.extend(nominal.arguments.iter().cloned());
                pending.extend(nominal.associated_types.values().cloned());
            }
            TyKind::Host(id) => {
                let left = schema(old, id)?;
                if left != schema(new, id)? || !left.has_type() {
                    return None;
                }
                left.append_types(
                    &NominalTy {
                        declaration: id.clone(),
                        arguments: vec![],
                        associated_types: Default::default(),
                    },
                    &mut pending,
                )?;
            }
            TyKind::Tuple(items) => pending.extend(items.iter().cloned()),
            TyKind::Array(item) | TyKind::Range(item, _) => pending.push(item.as_ref().clone()),

            TyKind::Function { params, result } => {
                pending.extend(params.iter().cloned());
                pending.push(result.as_ref().clone());
            }
            TyKind::Projection {
                receiver,
                interface,
                arguments,
                ..
            } => {
                pending.push(receiver.as_ref().clone());
                pending.push(Ty::interface(interface.as_ref().clone()));
                pending.extend(arguments.iter().cloned());
            }
            TyKind::Builtin(_) | TyKind::Parameter(_) | TyKind::SelfType(_) => {}
        }
    }
    Some(())
}
