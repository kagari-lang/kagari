//! Compare complete reified layout graphs while preserving lexical type scopes.
use crate::{
    error::RuntimeError,
    frame::types::{arguments::type_parameter, bindings::TypeBindings},
    host::HostRegistryId,
    module::{ExecutableModule, InstallationId, ModuleKey, dispatch::identity::PublicationMapping},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_types::ty::{GenericParam, NominalTy, Ty, TyKind, substitution::TypeSubstitution};
use std::{borrow::Cow, collections::HashSet, ptr};

#[derive(Clone, Copy)]
pub(crate) struct TypeView<'a> {
    pub(crate) ty: &'a Ty,
    pub(crate) owner: &'a ExecutableModule,
    pub(crate) environment: Option<&'a TypeBindings>,
    application: Option<&'a Application<'a>>,
    prepared: Option<&'a Ty>,
}

struct Application<'a> {
    declaration: DefinitionId,
    arguments: Vec<TypeView<'a>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct TypeIdentity {
    ty: Ty,
    owners: Vec<(HostRegistryId, InstallationId, ModuleKey)>,
}

impl TypeIdentity {
    /// Normalize a lookup key only; lexical value/layout scopes are not rewritten.
    pub(crate) fn transported(&self, mapping: &PublicationMapping) -> Result<Self, RuntimeError> {
        Ok(Self {
            ty: mapping.remap_applied(&self.ty, &Default::default())?,
            owners: self.owners.clone(),
        })
    }

    /// A checked publication bridge may compare frozen contracts across epochs,
    /// but never across runtime/installation boundaries (including script traits).
    pub(crate) fn same_contract(&self, other: &Self) -> bool {
        self.ty == other.ty
            && self.owners.len() == other.owners.len()
            && self
                .owners
                .iter()
                .zip(&other.owners)
                .all(|(a, b)| a.0 == b.0 && a.1 == b.1)
    }
}

impl<'a> TypeView<'a> {
    pub(crate) fn new(
        ty: &'a Ty,
        owner: &'a ExecutableModule,
        environment: Option<&'a TypeBindings>,
    ) -> Self {
        Self {
            ty,
            owner,
            environment,
            application: None,
            prepared: None,
        }
    }

    /// Carry the closed result already checked by a type argument or storage
    /// contract. Keep the source expression and its lexical provenance for layout
    /// comparison; a closed spelling alone does not identify a nominal generation.
    pub(crate) fn prepared(
        expression: &'a Ty,
        closed: &'a Ty,
        owner: &'a ExecutableModule,
        environment: Option<&'a TypeBindings>,
    ) -> Self {
        debug_assert!(closed.is_concrete());
        Self {
            prepared: Some(closed),
            ..Self::new(expression, owner, environment)
        }
    }

    pub(crate) fn parameter(self, index: usize) -> Option<Self> {
        Some(Self {
            ty: type_parameter(self.ty, index)?,
            prepared: self.prepared.and_then(|ty| type_parameter(ty, index)),
            ..self
        })
    }

    /// Select a resolved tree without discarding its lexical nominal provenance.
    pub(crate) fn resolved<'tree>(self, ty: &'tree Ty) -> TypeView<'tree>
    where
        'a: 'tree,
    {
        TypeView {
            ty,
            prepared: Some(ty),
            owner: self.owner,
            environment: self.environment,
            application: self.application,
        }
    }

    pub(crate) fn function_parameter(self, index: usize) -> Option<Self> {
        let view = self.normalized()?;
        let TyKind::Function { params, .. } = view.ty.kind() else {
            return None;
        };
        Some(Self {
            ty: params.get(index)?,
            prepared: view.prepared.and_then(|ty| match ty.kind() {
                TyKind::Function { params, .. } => params.get(index),
                _ => None,
            }),
            ..view
        })
    }

    pub(crate) fn function_result(self) -> Option<Self> {
        let view = self.normalized()?;
        let TyKind::Function { result, .. } = view.ty.kind() else {
            return None;
        };
        Some(Self {
            ty: result,
            prepared: view.prepared.and_then(|ty| match ty.kind() {
                TyKind::Function { result, .. } => Some(result.as_ref()),
                _ => None,
            }),
            ..view
        })
    }

    fn child(self, ty: &'a Ty) -> Self {
        // An arbitrary lexical child has no parallel closed operand. Inherit
        // evidence only when the source itself is the checked closed tree.
        let prepared = self
            .prepared
            .filter(|closed| ptr::eq(*closed, self.ty))
            .map(|_| ty);
        Self {
            ty,
            prepared,
            ..self
        }
    }

    pub(crate) fn normalized(mut self) -> Option<Self> {
        loop {
            match self.ty.kind() {
                TyKind::Parameter(GenericParam { owner, position }) => {
                    self = if let Some(application) = self.application
                        && owner.authored() == Some(&application.declaration)
                    {
                        *application.arguments.get(*position)?
                    } else {
                        self.environment?
                            .argument_for(self.owner, owner, *position)?
                            .view(self.owner)
                    };
                }
                TyKind::Projection {
                    receiver,
                    interface,
                    member,
                    arguments,
                } if arguments.is_empty() => {
                    let environment = self.environment?;
                    if !environment.belongs_to(self.owner) {
                        return None;
                    }
                    let receiver = environment.resolve(receiver).ok()?;
                    let TyKind::Trait(interface) = environment
                        .resolve(&Ty::interface(interface.as_ref().clone()))
                        .ok()?
                        .into_kind()
                    else {
                        return None;
                    };
                    self = environment.associated_output(&receiver, &interface, member)?;
                }
                _ => break,
            }
        }
        Some(self)
    }

    pub(crate) fn closed(self) -> Option<Cow<'a, Ty>> {
        if let Some(ty) = self.prepared {
            return Some(Cow::Borrowed(ty));
        }
        let view = self.normalized()?;
        if let Some(ty) = view.prepared {
            return Some(Cow::Borrowed(ty));
        }
        if view.ty.is_concrete() {
            return Some(Cow::Borrowed(view.ty));
        }
        if let Some(application) = view.application {
            let arguments = application
                .arguments
                .iter()
                .map(|ty| ty.closed().map(Cow::into_owned))
                .collect::<Option<Vec<_>>>()?;
            let ty = TypeSubstitution::for_owner(&application.declaration, &arguments)
                .apply(view.ty, &Default::default())
                .ok()?;
            return (ty.is_concrete() && ty.within_wire_limits()).then_some(Cow::Owned(ty));
        }
        let environment = view.environment?;
        if !environment.belongs_to(view.owner) {
            return None;
        }
        environment.resolve(view.ty).ok().map(Cow::Owned)
    }

    pub(crate) fn identity(self) -> Option<TypeIdentity> {
        let mut owners = vec![];
        self.collect_owners(&mut owners).then_some(())?;
        Some(TypeIdentity {
            ty: self.closed()?.into_owned(),
            owners,
        })
    }

    fn installation_nominal(self) -> bool {
        match self.ty.kind() {
            TyKind::Struct(_) | TyKind::Enum(_) => true,
            TyKind::Trait(nominal) => !self.owner.is_shared_native_trait(&nominal.declaration),
            _ => false,
        }
    }

    fn collect_owners(self, owners: &mut Vec<(HostRegistryId, InstallationId, ModuleKey)>) -> bool {
        let Some(view) = self.normalized() else {
            return false;
        };
        if view.installation_nominal() {
            let (registry, publication) = view.owner.program_identity();
            owners.push((registry, view.owner.installation_id(), publication));
        }
        children_match(view.ty, view.ty, |a, _| {
            view.child(a).collect_owners(owners)
        })
    }

    /// Only script nominal nodes carry installation authority; lexical parameters
    /// are followed before checking, including those nested in shared native types.
    pub(crate) fn belongs_to_installation(self, owner: &ExecutableModule) -> bool {
        let Some(view) = self.normalized() else {
            return false;
        };
        if view.installation_nominal()
            && (view.owner.program_identity().0 != owner.program_identity().0
                || view.owner.installation_id() != owner.installation_id())
        {
            return false;
        }
        children_match(view.ty, view.ty, |a, _| {
            view.child(a).belongs_to_installation(owner)
        })
    }

    pub(crate) fn compatible(self, other: Self) -> bool {
        self.compare(other, &mut HashSet::new())
    }

    fn compare(self, other: Self, visited: &mut HashSet<(TypeIdentity, TypeIdentity)>) -> bool {
        let (Some(left), Some(right)) = (self.normalized(), other.normalized()) else {
            return false;
        };
        let (Some(a), Some(b)) = (left.closed(), right.closed()) else {
            return false;
        };
        if a != b {
            return false;
        }
        if left.installation_nominal() != right.installation_nominal()
            || (left.installation_nominal()
                && (left.owner.program_identity().0 != right.owner.program_identity().0
                    || left.owner.installation_id() != right.owner.installation_id()))
        {
            return false;
        }
        if left.owner.program_identity() == right.owner.program_identity()
            && left.ty == right.ty
            && match (left.environment, right.environment) {
                (None, None) => true,
                (Some(a), Some(b)) => ptr::eq(a, b),
                _ => false,
            }
            && match (left.application, right.application) {
                (None, None) => true,
                (Some(a), Some(b)) => ptr::eq(a, b),
                _ => false,
            }
        {
            return true;
        }
        if matches!((a.as_ref()).kind(), TyKind::Struct(_) | TyKind::Enum(_)) {
            let (Some(a_key), Some(b_key)) = (left.identity(), right.identity()) else {
                return false;
            };
            if !visited.insert((a_key, b_key)) {
                return true;
            }
            if !left.compare_fields(right, &a, visited) {
                return false;
            }
        }
        children_match(left.ty, right.ty, |a, b| {
            left.child(a).compare(right.child(b), visited)
        })
    }

    fn application(self) -> Option<Application<'a>> {
        let nominal = nominal(self.ty)?;
        Some(Application {
            declaration: nominal.declaration.clone(),
            arguments: nominal.arguments.iter().map(|ty| self.child(ty)).collect(),
        })
    }

    fn compare_fields(
        self,
        other: Self,
        closed: &Ty,
        visited: &mut HashSet<(TypeIdentity, TypeIdentity)>,
    ) -> bool {
        let (Some(left), Some(right)) = (self.application(), other.application()) else {
            return false;
        };
        let mut compare =
            |a: &Ty, a_owner: &ExecutableModule, b: &Ty, b_owner: &ExecutableModule| {
                TypeView {
                    ty: a,
                    owner: a_owner,
                    environment: None,
                    application: Some(&left),
                    prepared: None,
                }
                .compare(
                    TypeView {
                        ty: b,
                        owner: b_owner,
                        environment: None,
                        application: Some(&right),
                        prepared: None,
                    },
                    visited,
                )
            };
        match closed.kind() {
            TyKind::Struct(ty) => {
                let (Some(a), Some(b)) = (
                    self.owner.find_struct_layout(ty),
                    other.owner.find_struct_layout(ty),
                ) else {
                    return false;
                };
                a.layout() == b.layout()
                    && a.template().fields.iter().zip(&b.template().fields).all(
                        |(a_field, b_field)| {
                            compare(&a_field.ty, a.module(), &b_field.ty, b.module())
                        },
                    )
            }
            TyKind::Enum(ty) => {
                let (Some(a), Some(b)) = (
                    self.owner.find_enum_definition(ty),
                    other.owner.find_enum_definition(ty),
                ) else {
                    return false;
                };
                let (a_owner, a_id) = a;
                let (b_owner, b_id) = b;
                let a = &a_owner.bytecode.enumerations[a_id.index()];
                let b = &b_owner.bytecode.enumerations[b_id.index()];
                a.apply(&ty.arguments, &Default::default())
                    .zip(b.apply(&ty.arguments, &Default::default()))
                    .is_some_and(|(a, b)| a == b)
                    && a.variants.iter().zip(&b.variants).all(|(a, b)| {
                        a.payload
                            .iter()
                            .zip(&b.payload)
                            .all(|(a, b)| compare(a, &a_owner, b, &b_owner))
                    })
            }
            _ => false,
        }
    }

    pub(crate) fn is_heap_type(self) -> bool {
        self.check_heap_type(&mut HashSet::new())
    }

    fn check_heap_type(self, visited: &mut HashSet<TypeIdentity>) -> bool {
        let Some(view) = self.normalized() else {
            return false;
        };
        let Some(closed) = view.closed() else {
            return false;
        };
        if matches!(
            (closed.as_ref()).kind(),
            TyKind::Host(_)
                | TyKind::Parameter(_)
                | TyKind::SelfType(_)
                | TyKind::Projection { .. }
        ) {
            return false;
        }
        if matches!(
            (closed.as_ref()).kind(),
            TyKind::Struct(_) | TyKind::Enum(_)
        ) {
            let Some(key) = view.identity() else {
                return false;
            };
            if !visited.insert(key) {
                return true;
            }
            let Some(application) = view.application() else {
                return false;
            };
            let mut check = |ty: &Ty, owner: &ExecutableModule| {
                TypeView {
                    ty,
                    owner,
                    environment: None,
                    application: Some(&application),
                    prepared: None,
                }
                .check_heap_type(visited)
            };
            match closed.as_ref().kind() {
                TyKind::Struct(ty) => {
                    let Some(layout) = view.owner.find_struct_layout(ty) else {
                        return false;
                    };
                    if !layout
                        .template()
                        .fields
                        .iter()
                        .all(|field| check(&field.ty, layout.module()))
                    {
                        return false;
                    }
                }
                TyKind::Enum(ty) => {
                    let Some((owner, id)) = view.owner.find_enum_definition(ty) else {
                        return false;
                    };
                    if !owner.bytecode.enumerations[id.index()]
                        .variants
                        .iter()
                        .flat_map(|variant| &variant.payload)
                        .all(|ty| check(ty, &owner))
                    {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        children_match(view.ty, view.ty, |a, _| {
            view.child(a).check_heap_type(visited)
        })
    }
}

fn nominal(ty: &Ty) -> Option<&NominalTy> {
    match ty.kind() {
        TyKind::Struct(ty) | TyKind::Enum(ty) => Some(ty),
        _ => None,
    }
}

fn children_match<'a>(
    left: &'a Ty,
    right: &'a Ty,
    mut test: impl FnMut(&'a Ty, &'a Ty) -> bool,
) -> bool {
    match (left.kind(), right.kind()) {
        (TyKind::Struct(a), TyKind::Struct(b))
        | (TyKind::Enum(a), TyKind::Enum(b))
        | (TyKind::Trait(a), TyKind::Trait(b))
        | (TyKind::NativeObject(a), TyKind::NativeObject(b)) => {
            a.arguments.len() == b.arguments.len()
                && a.associated_types.len() == b.associated_types.len()
                && a.arguments
                    .iter()
                    .zip(&b.arguments)
                    .all(|(a, b)| test(a, b))
                && a.associated_types
                    .iter()
                    .zip(&b.associated_types)
                    .all(|((a_id, a), (b_id, b))| a_id == b_id && test(a, b))
        }
        (TyKind::Tuple(a), TyKind::Tuple(b)) => a.iter().zip(b).all(|(a, b)| test(a, b)),
        (TyKind::Array(a), TyKind::Array(b)) | (TyKind::Range(a, _), TyKind::Range(b, _)) => {
            test(a, b)
        }

        (
            TyKind::Function {
                params: a,
                result: ar,
            },
            TyKind::Function {
                params: b,
                result: br,
            },
        ) => a.iter().zip(b).all(|(a, b)| test(a, b)) && test(ar, br),
        _ => true,
    }
}
