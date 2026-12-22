//! Check concrete public type exports against accessible definitions and layouts.

use crate::{
    call_contracts::interface::dynamic_interface_valid,
    declarations::{
        TraitDef, TypeDeclaration, TypeDef, TypeDefKind, applications::ApplicationValidator,
    },
    decode_limits::MAX_NESTED_RECORDS,
    exec_types::{PublicItem, TraitContract},
    exports::TypeExport,
    layout::{
        StructLayout,
        definition::{FieldProof, struct_matches},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::ty::{
    GenericBound, GenericParam, NominalTy, Ty, TyKind,
    substitution::TypeTransformError,
    validation::{bounds_valid, concrete_type_valid, parameters},
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

/// Borrowed facts from an independently checked executable module.
/// Private declarations must not be added to `public_items` to satisfy an export.
pub struct TypeExportModule<'a> {
    pub identity: &'a ModuleIdentity,
    pub public_items: &'a [PublicItem],
    /// Admitted private nominal contracts grant dependency proofs, never export authority.
    pub trait_contracts: &'a [TraitContract],
    pub private_types: &'a [TypeDeclaration],
    pub structures: &'a [StructLayout],
}

/// Export lookup uses the same visibility and type identities as the linked graph.
/// No function-local generic assumptions or source declarations grant authority.
/// Indexes and successful-proof caches belong only to this immutable verification
/// graph. Repeated aliases reuse evidence; changing any input requires a new validator.
pub struct TypeExportValidator<'a> {
    public_nominals: HashMap<DefinitionId, &'a TypeDef>,
    dependency_nominals: HashMap<DefinitionId, &'a TypeDef>,
    traits: HashMap<DefinitionId, &'a TraitDef>,
    public_traits: HashMap<DefinitionId, &'a TraitDef>,
    layouts: HashMap<DefinitionId, Vec<&'a StructLayout>>,
    exact_layouts: HashSet<(DefinitionId, &'a [Ty])>,
    declarations_checked: RefCell<HashSet<DefinitionId>>,
    layouts_checked: RefCell<HashSet<DefinitionId>>,
    binders_checked: RefCell<HashSet<DefinitionId>>,
    public_types_checked: RefCell<HashSet<Ty>>,
    dependency_types_checked: RefCell<HashSet<Ty>>,
    cancel: &'a CancellationToken,
}

impl<'a> TypeExportValidator<'a> {
    /// Index checked declaration/layout facts once, with cancellation.
    pub fn new(
        modules: impl IntoIterator<Item = TypeExportModule<'a>>,
        cancel: &'a CancellationToken,
    ) -> Result<Self, TypeTransformError> {
        let mut validator = Self {
            public_nominals: HashMap::new(),
            dependency_nominals: HashMap::new(),
            public_traits: HashMap::new(),
            layouts: HashMap::new(),
            exact_layouts: HashSet::new(),
            declarations_checked: RefCell::default(),
            layouts_checked: RefCell::default(),
            binders_checked: RefCell::default(),
            public_types_checked: RefCell::default(),
            dependency_types_checked: RefCell::default(),
            traits: HashMap::new(),
            cancel,
        };
        for module in modules {
            validator.check_cancel()?;
            let root = DefinitionId::root((module.identity).clone()).ok();
            for item in module.public_items {
                validator.check_cancel()?;
                let (kind, name) = match item {
                    PublicItem::Type(record) => (record.kind.definition_kind(), &record.name),
                    PublicItem::Trait(record) => (DefinitionKind::Trait, &record.name),
                    _ => continue,
                };
                let id = root
                    .as_ref()
                    .and_then(|root| (root).child(kind, name, 0).ok())
                    .ok_or(TypeTransformError::InvalidContract)?;
                match item {
                    PublicItem::Type(record) => {
                        require(
                            validator
                                .dependency_nominals
                                .insert(id.clone(), record)
                                .is_none(),
                        )?;
                        validator.public_nominals.insert(id, record);
                    }
                    PublicItem::Trait(record) => {
                        validator.traits.insert(id.clone(), record);
                        validator.public_traits.insert(id, record);
                    }
                    _ => unreachable!(),
                }
            }
            for contract in module.trait_contracts {
                validator.check_cancel()?;
                require(
                    validator
                        .traits
                        .insert(contract.declaration.clone(), &contract.abi)
                        .is_none(),
                )?;
            }
            for declaration in module.private_types {
                validator.check_cancel()?;
                require(
                    validator
                        .dependency_nominals
                        .insert(declaration.declaration.clone(), &declaration.definition)
                        .is_none(),
                )?;
            }
            for layout in module.structures {
                validator.check_cancel()?;
                validator
                    .exact_layouts
                    .insert((layout.declaration.clone(), &layout.arguments));
                validator
                    .layouts
                    .entry(layout.declaration.clone())
                    .or_default()
                    .push(layout);
            }
        }
        Ok(validator)
    }

    /// Looks up an indexed data definition. Callers apply their own visibility scope.
    pub fn definition(&self, id: &DefinitionId) -> Option<&'a TypeDef> {
        self.dependency_nominals.get(id).copied()
    }

    /// Looks up a definition carried in the public ABI.
    pub fn public_definition(&self, id: &DefinitionId) -> Option<&'a TypeDef> {
        self.public_nominals.get(id).copied()
    }

    /// Looks up an indexed trait contract. Callers apply their own visibility scope.
    pub fn trait_definition(&self, id: &DefinitionId) -> Option<&'a TraitDef> {
        self.traits.get(id).copied()
    }

    /// Prove a leaf against public authority, exact binders and executable layouts.
    /// Invalid authority or applications and cancellation fail closed.
    pub fn validate(&self, export: &TypeExport) -> Result<(), TypeTransformError> {
        self.check_cancel()?;
        match export {
            TypeExport::OpenAlias { arity } => {
                require(*arity > 0 && (*arity as usize) <= MAX_NESTED_RECORDS)
            }
            TypeExport::Closed(ty) => self.concrete(ty, true),
            TypeExport::Declaration(id) => {
                if self.declarations_checked.borrow().contains(id) {
                    return Ok(());
                }
                if let Some(record) = self.public_nominals.get(id).copied() {
                    self.binders(id.clone(), &record.generic_params, &record.bounds)?;
                    self.layout_candidates(id.clone(), record)?;
                    if record.kind == TypeDefKind::Struct && record.generic_params.is_empty() {
                        self.concrete(
                            &Ty::structure(NominalTy {
                                declaration: id.clone(),
                                arguments: vec![],
                                associated_types: Default::default(),
                            }),
                            true,
                        )?;
                    }
                } else if let Some(record) = self.public_traits.get(id) {
                    require(parameters(&record.generic_params, id, &Default::default()).is_some())?;
                } else {
                    return Err(TypeTransformError::InvalidContract);
                }
                self.declarations_checked.borrow_mut().insert(id.clone());
                Ok(())
            }
        }
    }

    fn check_cancel(&self) -> Result<(), TypeTransformError> {
        self.cancel
            .check()
            .map_err(|_| TypeTransformError::Cancelled)
    }

    fn binders(
        &self,
        id: DefinitionId,
        declared: &[GenericParam],
        bounds: &[GenericBound],
    ) -> Result<(), TypeTransformError> {
        if self.binders_checked.borrow().contains(&id) {
            return Ok(());
        }
        self.check_cancel()?;
        let scope = parameters(declared, &id, &Default::default())
            .ok_or(TypeTransformError::InvalidContract)?;
        require(bounds_valid(bounds, &scope, self.cancel))?;
        self.binders_checked.borrow_mut().insert(id);
        Ok(())
    }

    fn concrete(&self, ty: &Ty, public: bool) -> Result<(), TypeTransformError> {
        self.check_cancel()?;
        // Bound trees before hashing or cloning a cache key. Caches distinguish
        // public target authority from dependency-only application evidence.
        require(ty.within_wire_limits())?;
        let checked = if public {
            &self.public_types_checked
        } else {
            &self.dependency_types_checked
        };
        if checked.borrow().contains(ty) {
            return Ok(());
        }
        require(concrete_type_valid(ty, self.cancel) && ty.is_concrete())?;
        let applications = ApplicationValidator::new(
            self.cancel,
            |id| self.traits.get(id).copied(),
            |id| {
                self.dependency_nominals
                    .get(id)
                    .map(|record| (record.kind, record.generic_params.len()))
            },
        );
        applications.validate_type(ty)?;
        let mut pending = vec![ty];
        while let Some(ty) = pending.pop() {
            self.check_cancel()?;
            match ty.kind() {
                TyKind::Struct(applied)
                | TyKind::ValueStruct(applied)
                | TyKind::Enum(applied)
                | TyKind::NativeObject(applied) => {
                    if public {
                        require(self.public_nominals.contains_key(&applied.declaration))?;
                    }
                    let record = self
                        .dependency_nominals
                        .get(&applied.declaration)
                        .ok_or(TypeTransformError::InvalidContract)?;
                    self.binders(
                        applied.declaration.clone(),
                        &record.generic_params,
                        &record.bounds,
                    )?;
                    if public && matches!((ty).kind(), TyKind::Struct(_) | TyKind::ValueStruct(_)) {
                        self.layout_candidates(
                            applied.declaration.clone(),
                            self.public_nominals[&applied.declaration],
                        )?;
                        require(self.exact_layouts.contains(&(
                            applied.declaration.clone(),
                            applied.arguments.as_slice(),
                        )))?;
                    }
                }
                TyKind::Trait(applied) => {
                    if public {
                        require(self.public_traits.contains_key(&applied.declaration))?;
                    }
                    let contract = self
                        .traits
                        .get(&applied.declaration)
                        .ok_or(TypeTransformError::InvalidContract)?;
                    self.binders(
                        applied.declaration.clone(),
                        &contract.generic_params,
                        &contract.bounds,
                    )?;
                    require(dynamic_interface_valid(
                        &[],
                        applied,
                        &|id| self.traits.get(id).copied(),
                        self.cancel,
                    )?)?;
                }
                TyKind::Host(host) => {
                    require(host.arguments.is_empty() && host.associated_types.is_empty())?;
                    let id = &host.declaration;
                    if public {
                        require(self.public_nominals.contains_key(id))?;
                    }
                    let record = self
                        .dependency_nominals
                        .get(id)
                        .ok_or(TypeTransformError::InvalidContract)?;
                    require(
                        matches!(record.kind, TypeDefKind::Host(_))
                            && record.generic_params.is_empty(),
                    )?;
                }
                TyKind::Parameter(_) | TyKind::SelfType(_) | TyKind::Projection { .. } => {
                    return Err(TypeTransformError::InvalidContract);
                }
                _ => {}
            }
            children(ty, &mut pending);
        }
        checked.borrow_mut().insert(ty.clone());
        Ok(())
    }

    fn layout_candidates(
        &self,
        id: DefinitionId,
        record: &'a TypeDef,
    ) -> Result<(), TypeTransformError> {
        if self.layouts_checked.borrow().contains(&id) {
            return Ok(());
        }
        self.check_cancel()?;
        let template = record
            .generic_params
            .iter()
            .map(GenericParam::as_type)
            .collect::<Vec<_>>();
        for layout in self.layouts.get(&id).into_iter().flatten() {
            self.check_cancel()?;
            require(
                record.kind == TypeDefKind::Struct
                    && layout.arguments.len() == template.len()
                    && (layout.arguments == template
                        || layout.arguments.iter().all(Ty::is_concrete)),
            )?;
            require(layout.types_valid(self.cancel))?;
            require(struct_matches(
                layout,
                record,
                FieldProof::Local,
                self.cancel,
            )?)?;
            if layout.arguments.iter().all(Ty::is_concrete) {
                let applied = NominalTy {
                    declaration: id.clone(),
                    arguments: layout.arguments.clone(),
                    associated_types: Default::default(),
                };
                // Walk every nested nominal obligation without demanding layouts
                // recursively. Module verification already admits executable fields;
                // a dependency proof must not export a private declaration.
                self.concrete(&Ty::structure(applied), false)?;
            }
        }
        self.layouts_checked.borrow_mut().insert(id);
        Ok(())
    }
}

fn children<'a>(ty: &'a Ty, pending: &mut Vec<&'a Ty>) {
    match ty.kind() {
        TyKind::Struct(applied)
        | TyKind::ValueStruct(applied)
        | TyKind::Enum(applied)
        | TyKind::NativeObject(applied)
        | TyKind::Trait(applied) => {
            pending.extend(&applied.arguments);
            pending.extend(applied.associated_types.values());
        }

        TyKind::Tuple(items) => pending.extend(items),
        TyKind::Function { params, result } => {
            pending.extend(params);
            pending.push(result);
        }
        TyKind::Array(item) | TyKind::Range(item, _) => pending.push(item),

        TyKind::Projection {
            receiver,
            interface,
            arguments,
            ..
        } => {
            pending.push(receiver);
            pending.extend(&interface.arguments);
            pending.extend(interface.associated_types.values());
            pending.extend(arguments);
        }
        TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => {}
        TyKind::Builtin(_) | TyKind::Host(_) | TyKind::SelfType(_) | TyKind::Parameter(_) => {}
    }
}

fn require(valid: bool) -> Result<(), TypeTransformError> {
    if valid {
        Ok(())
    } else {
        Err(TypeTransformError::InvalidContract)
    }
}
