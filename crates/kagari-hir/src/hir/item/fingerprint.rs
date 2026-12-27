//! BLAKE3 over ordered, span-free module headers and executable bodies.

mod attribute;

use blake3::Hasher;
use kagari_types::{names::NameNamespace, variant::VariantShape, visibility::Visibility};

use crate::hir::{
    attribute::{AssociatedOwner, AttributeTarget},
    ids::{BodyOwner, FunctionId, GenericParamId, HirOwner, TypeRefId},
    item::{
        Item, Module,
        adt::Field,
        behavior::{AssociatedConst, AssociatedType, TraitBound, TraitRef},
        function::{FunctionImplementation, FunctionKind},
        module::{Import, ImportLeaf},
        storage::ConstItem,
    },
    ty::{TypeArgument, TypeArguments, TypeKind},
    writeability::Writeability,
};

use self::attribute::AttributeTargets;

impl Module {
    /// Computes the BLAKE3 fingerprint of this module's lowered headers and type syntax.
    ///
    /// Includes authored order as retained in the header collections, imports, and
    /// attributes attached to headers. Excludes source identity, spans, child module
    /// contents, local functions, local statics and executable bodies. Whether a trait member has
    /// a default is part of its header; the default's contents are not.
    ///
    /// This is a syntax fingerprint, not a digest of checked declarations or a
    /// persistent cache format. It is recomputed from the current HIR on each call.
    ///
    /// # Panics
    ///
    /// Panics for an invalid declaration slot or a foreign, invalid, or body-owned
    /// type reference in the header tree.
    pub fn items_fingerprint(&self) -> [u8; 32] {
        self.header_digest(&self.headers.items)
    }

    /// Compare inputs to other modules' type signatures. Ordinary free script
    /// functions occupy only the value namespace. Their callers, exports and
    /// the edited module's own contracts still require the full item inventory.
    pub fn same_type_headers(&self, other: &Self) -> bool {
        fn type_items(module: &Module) -> Vec<Item> {
            module
                .headers
                .items
                .iter()
                .copied()
                .filter(|item| {
                    let Item::Function(id) = item else {
                        return true;
                    };
                    let function = &module.headers.functions[id.index()];
                    function.kind != FunctionKind::User
                        || function.implementation != FunctionImplementation::Script
                })
                .collect()
        }

        // Attributes can establish language items even on a free function.
        self.headers.attributes.is_empty()
            && other.headers.attributes.is_empty()
            && self.header_digest(&type_items(self)) == other.header_digest(&type_items(other))
    }

    fn header_digest(&self, items: &[Item]) -> [u8; 32] {
        let headers = &self.headers;
        let mut hash = Hasher::new();
        hash.update(b"kagari.hir.module-items\0v1\0");
        let mut encoder = HeaderEncoder {
            hash: &mut hash,
            module: self,
            attributes: AttributeTargets::new(&headers.attributes),
            type_refs: None,
        };
        encoder.sequence(items.iter().copied(), HeaderEncoder::item);
        encoder.sequence(headers.uses.iter(), |e, declaration| {
            e.attributes.visit(AttributeTarget::Use(declaration.id));
            e.sequence(
                headers.imports[declaration.imports.clone()].iter(),
                HeaderEncoder::import,
            );
        });
        encoder.attributes(&headers.attributes);
        *hash.finalize().as_bytes()
    }

    /// Fingerprints one declaration independently of module order. Type references
    /// are returned in structural order so a semantic consumer can compare the
    /// declarations chosen by identical written paths in two different scopes.
    /// Positional parameter names of concrete free script functions are body
    /// bindings. Compare them separately before reusing checked body facts.
    pub fn item_contract(&self, item: Item, refs: &mut Vec<TypeRefId>) -> [u8; 32] {
        refs.clear();
        let mut hash = Hasher::new();
        let mut encoder = HeaderEncoder {
            hash: &mut hash,
            module: self,
            attributes: AttributeTargets::default(),
            type_refs: Some(refs),
        };
        encoder.item(item);
        *hash.finalize().as_bytes()
    }

    /// Computes the BLAKE3 digest of the lowered executable body at this declaration
    /// slot, or returns `None` if the slot has no body in this module.
    ///
    /// Includes retained recovery syntax, local static headers and initializers,
    /// and named local function signatures, attributes and bodies. Excludes the
    /// selected owner's own header, spans, global slots and resolved bindings.
    /// This is a structural fingerprint, not a standalone semantic cache key or
    /// a persistence format. It is recomputed on demand from the current HIR.
    ///
    /// # Panics
    ///
    /// Panics if a named-local link has no matching header or declared script body,
    /// or if its signature contains a foreign or invalid type reference.
    pub fn body_content_hash(&self, owner: BodyOwner) -> Option<[u8; 32]> {
        let mut hash = Hasher::new();
        hash.update(b"kagari.hir.body\0v1\0");
        HeaderEncoder {
            hash: &mut hash,
            module: self,
            attributes: AttributeTargets::default(),
            type_refs: None,
        }
        .body(owner)?;
        Some(*hash.finalize().as_bytes())
    }
}

struct HeaderEncoder<'a> {
    hash: &'a mut Hasher,
    module: &'a Module,
    attributes: AttributeTargets,
    type_refs: Option<&'a mut Vec<TypeRefId>>,
}

impl HeaderEncoder<'_> {
    fn tag(&mut self, value: u8) {
        self.hash.update(&[value]);
    }

    fn number(&mut self, value: usize) {
        self.hash.update(&(value as u64).to_le_bytes());
    }

    fn text(&mut self, value: &str) {
        self.number(value.len());
        self.hash.update(value.as_bytes());
    }

    fn sequence<T>(
        &mut self,
        values: impl ExactSizeIterator<Item = T>,
        mut encode: impl FnMut(&mut Self, T),
    ) {
        self.number(values.len());
        for value in values {
            encode(self, value);
        }
    }

    fn optional<T>(&mut self, value: Option<T>, encode: impl FnOnce(&mut Self, T)) {
        match value {
            None => self.tag(0),
            Some(value) => {
                self.tag(1);
                encode(self, value);
            }
        }
    }

    fn name(&mut self, visibility: Visibility, name: &str) {
        self.visibility(visibility);
        self.text(name);
    }

    fn visibility(&mut self, visibility: Visibility) {
        self.tag(match visibility {
            Visibility::Private => 0,
            Visibility::PublicSuper => 1,
            Visibility::Public => 2,
            Visibility::PublicCrate => 3,
        });
    }

    fn writeability(&mut self, writeability: Writeability) {
        self.tag(match writeability {
            Writeability::Val => 0,
            Writeability::Var => 1,
        });
    }

    fn item(&mut self, item: Item) {
        let headers = &self.module.headers;
        self.attributes.visit(AttributeTarget::Item(item));
        match item {
            Item::TypeAlias(id) => {
                self.tag(0);
                let item = &headers.type_aliases[id.index()];
                self.name(item.visibility, &item.name);
                self.generics(&item.generic_params, &item.bounds);
                self.optional(item.target, Self::ty);
            }
            Item::NativeType(id) => {
                self.tag(1);
                let item = &headers.native_types[id.index()];
                self.name(item.visibility, &item.name);
                self.tag(u8::from(item.is_host));
                self.generics(&item.generic_params, &item.bounds);
                self.trait_refs(&item.trait_bounds);
                self.sequence(item.fields.iter(), Self::field);
            }
            Item::Function(id) => {
                self.tag(2);
                self.function(id);
            }
            Item::Const(id) => {
                self.tag(3);
                self.constant(self.module.constant(id));
            }
            Item::Static(id) => {
                self.tag(4);
                let item = self.module.static_item(id);
                self.name(item.visibility, &item.name);
                self.writeability(item.writeability);
                self.optional(item.ty, Self::ty);
            }
            Item::Module(id) => {
                self.tag(5);
                let item = &headers.modules[id.index()];
                self.name(item.visibility, &item.name);
                self.tag(u8::from(item.inline));
            }
            Item::Struct(id) => {
                self.tag(6);
                let item = &headers.structs[id.index()];
                self.tag(u8::from(item.is_value));
                // The constructor changes source lookup, not the live type's layout.
                if self.type_refs.is_none() {
                    self.tag(u8::from(item.is_unit));
                }
                self.name(item.visibility, &item.name);
                self.generics(&item.generic_params, &item.bounds);
                self.sequence(item.fields.iter(), Self::field);
            }
            Item::Enum(id) => {
                self.tag(7);
                let item = &headers.enums[id.index()];
                self.name(item.visibility, &item.name);
                self.generics(&item.generic_params, &item.bounds);
                self.sequence(item.variants.iter(), |e, variant| {
                    e.attributes.visit(AttributeTarget::Variant(variant.id));
                    e.text(&variant.name);
                    let labels = match &variant.shape {
                        VariantShape::Positional => None,
                        VariantShape::Named(labels) => Some(labels),
                    };
                    e.optional(labels, |e, labels| {
                        e.sequence(labels.iter().map(String::as_str), Self::text);
                    });
                    e.sequence(variant.payload.iter().copied(), Self::ty);
                });
            }
            Item::Trait(id) => {
                self.tag(8);
                let item = &headers.traits[id.index()];
                self.name(item.visibility, &item.name);
                self.generics(&item.generic_params, &item.bounds);
                self.trait_refs(&item.supertraits);
                self.associated_members(
                    AssociatedOwner::Trait(id),
                    &item.associated_consts,
                    &item.associated_types,
                );
                self.sequence(item.methods.iter(), |e, method| {
                    e.text(&method.name);
                    e.tag(u8::from(method.has_default));
                    e.method(method.function);
                });
            }
            Item::Impl(id) => {
                self.tag(9);
                let item = &headers.impls[id.index()];
                self.generics(&item.generic_params, &item.bounds);
                self.optional(item.trait_ref.as_ref(), |e, reference| e.ty(reference.ty));
                self.optional(item.for_type, Self::ty);
                self.associated_members(
                    AssociatedOwner::Impl(id),
                    &item.associated_consts,
                    &item.associated_types,
                );
                self.sequence(item.methods.iter(), |e, method| {
                    e.text(&method.name);
                    e.method(method.function);
                });
            }
        }
    }

    fn method(&mut self, id: FunctionId) {
        self.attributes
            .visit(AttributeTarget::Item(Item::Function(id)));
        self.function(id);
    }

    fn body(&mut self, owner: BodyOwner) -> Option<()> {
        let functions = self.module.nodes.encode_body(owner, self.hash)?;
        // The frozen statements refer to indexes in this list. The module IDs
        // select the content to encode; they are never themselves encoded.
        self.sequence(functions.iter().copied(), |e, id| {
            e.function(id);
            e.local_function_attributes(id);
            let function = &e.module.headers.functions[id.index()];
            if function.implementation == FunctionImplementation::Script {
                e.body(BodyOwner::Function(id))
                    .expect("script local function has a body");
            }
        });
        self.sequence(
            self.module.nodes.local_statics(owner).iter().copied(),
            |e, id| {
                e.item(Item::Static(id));
                e.body(BodyOwner::Static(id))
                    .expect("local static has an initializer");
            },
        );
        Some(())
    }

    fn function(&mut self, id: FunctionId) {
        let function = &self.module.headers.functions[id.index()];
        self.name(function.visibility, &function.name);
        self.tag(u8::from(function.is_async));
        self.tag(match function.implementation {
            FunctionImplementation::Required => 0,
            FunctionImplementation::Script => 1,
            FunctionImplementation::Native => 2,
        });
        self.generics(&function.generic_params, &function.bounds);
        // Only item_contract records references. Keep all names in module
        // fingerprints and nested declarations embedded in a body hash.
        let positional = self.type_refs.is_some()
            && function.implementation == FunctionImplementation::Script
            && function.generic_params.is_empty()
            && matches!(
                function.kind,
                FunctionKind::User | FunctionKind::Local { .. }
            );
        self.sequence(function.params.iter(), |e, parameter| {
            if !positional {
                e.text(&parameter.name);
            }
            e.ty(parameter.ty);
        });
        self.optional(function.return_type, Self::ty);
    }

    fn constant(&mut self, item: &ConstItem) {
        self.name(item.visibility, &item.name);
        self.optional(item.ty, Self::ty);
    }

    fn field(&mut self, field: &Field) {
        self.attributes.visit(AttributeTarget::Field(field.id));
        self.name(field.visibility, &field.name);
        self.writeability(field.writeability);
        self.ty(field.ty);
    }

    fn associated_members(
        &mut self,
        owner: AssociatedOwner,
        constants: &[AssociatedConst],
        types: &[AssociatedType],
    ) {
        self.sequence(constants.iter().enumerate(), |e, (index, member)| {
            e.attributes
                .visit(AttributeTarget::AssociatedConst { owner, index });
            e.text(&member.name);
            e.ty(member.ty);
            // The link only selects a declaration header, never its initializer expression.
            e.optional(member.initializer, |e, id| {
                e.constant(e.module.constant(id))
            });
        });
        self.sequence(types.iter().enumerate(), |e, (index, member)| {
            e.attributes
                .visit(AttributeTarget::AssociatedType { owner, index });
            e.text(&member.name);
            e.generics(&member.generic_params, &member.parameter_bounds);
            e.trait_refs(&member.bounds);
            e.optional(member.ty, Self::ty);
        });
    }

    fn import(&mut self, import: &Import) {
        self.tag(match import.namespace {
            None => 0,
            Some(NameNamespace::Type) => 1,
            Some(NameNamespace::Value) => 2,
        });
        self.visibility(import.visibility);
        self.sequence(import.path.segments().into_iter(), Self::text);
        match &import.kind {
            ImportLeaf::Named { alias } => {
                self.tag(0);
                self.optional(alias.as_deref(), Self::text);
            }
            ImportLeaf::Glob => self.tag(1),
        }
    }

    fn generics(&mut self, parameters: &[GenericParamId], bounds: &[TraitBound]) {
        self.sequence(parameters.iter().copied(), |e, id| {
            let parameter = e.module.headers.generic_parameter(id);
            e.text(&parameter.name);
            e.trait_refs(&parameter.bounds);
        });
        self.sequence(bounds.iter(), |e, bound| {
            e.text(&bound.target);
            e.ty(bound.target_ref);
            e.trait_refs(&bound.traits);
        });
    }

    fn trait_refs(&mut self, references: &[TraitRef]) {
        self.sequence(references.iter(), |e, reference| e.ty(reference.ty));
    }

    fn ty(&mut self, id: TypeRefId) {
        if let Some(refs) = &mut self.type_refs {
            refs.push(id);
        }
        assert_eq!(
            id.owner(),
            HirOwner::Declaration,
            "body type in module header"
        );
        match self.module.type_ref(id).kind {
            TypeKind::Named(path) => {
                self.tag(0);
                self.sequence(path.iter(), Self::text);
            }
            TypeKind::Generic {
                path,
                arguments,
                callable_syntax,
            } => {
                self.tag(1);
                self.sequence(path.iter(), Self::text);
                self.tag(u8::from(callable_syntax));
                self.type_arguments(arguments);
            }
            TypeKind::Projection {
                arguments,
                receiver,
                trait_ref,
                member,
            } => {
                self.tag(2);
                self.ty(receiver);
                self.ty(trait_ref);
                self.text(member);
                self.type_arguments(arguments);
            }
            TypeKind::Tuple(elements) => {
                self.tag(3);
                self.sequence(elements.iter(), Self::ty);
            }
            TypeKind::Array(element) => {
                self.tag(4);
                self.ty(element);
            }
            TypeKind::Function { params, result } => {
                self.tag(5);
                self.sequence(params.iter(), Self::ty);
                self.ty(result);
            }
        }
    }

    fn type_arguments(&mut self, arguments: TypeArguments<'_>) {
        self.sequence(arguments.entries(), |e, argument| match argument {
            TypeArgument::Positional(ty) => {
                e.tag(0);
                e.ty(ty);
            }
            TypeArgument::Binding(name, ty) => {
                e.tag(1);
                e.text(name);
                e.ty(ty);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use crate::{hir::item::Module, lower::lower_module, tests::common::lower_ok};
    use kagari_source::source::SourceFile;

    #[test]
    fn unit_struct_form_changes_source_lookup_but_not_live_layout() {
        let contract =
            |module: &Module| module.item_contract(module.headers.items[0], &mut Vec::new());
        for (prefix, is_value) in [("", false), ("value ", true)] {
            let header = format!("pub {prefix}struct Tag<T> where T: Read");
            let record = lower_ok(&format!("{header} {{}}"));
            let missing = lower_module(&SourceFile::new("missing.kgr", &header));
            let unit = lower_ok(&format!("{header};"));
            for (module, is_unit) in [
                (&record.module, false),
                (&missing.module, false),
                (&unit.module, true),
            ] {
                let item = &module.headers.structs[0];
                assert_eq!(item.is_unit, is_unit);
                assert_eq!(item.is_value, is_value);
                assert!(item.fields.is_empty());
                assert_eq!(item.generic_params.len(), 1);
                assert_eq!(item.bounds.len(), 1);
            }
            assert_ne!(
                record.module.items_fingerprint(),
                unit.module.items_fingerprint()
            );
            assert_eq!(contract(&record.module), contract(&unit.module));
        }
    }
}
