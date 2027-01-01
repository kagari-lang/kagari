//! Source declarations in authored order. All views borrow a single lowering.
//! Imports are separate leaves. Methods and associated members are reached
//! from their owner. Locals inside bodies are outside this inventory.

use crate::{
    Declarations, Module,
    attributes::Attributes,
    syntax::{Generics, WrittenType},
};
use kagari_hir::hir::{
    attribute::{AssociatedOwner, AttributeTarget},
    ids::{ConstId, UseId},
    item::{
        Item, adt,
        behavior::{self, ImplMethod, TraitMethod},
        function::{FunctionImplementation, FunctionKind},
        module::Import,
    },
    writeability::Writeability,
};
use kagari_source::identity::FileSpan;
use kagari_types::visibility::Visibility;

impl<'a> Declarations<'a> {
    /// All top-level declarations in module order, then source order.
    pub fn items(&self) -> impl Iterator<Item = Declaration<'a>> + '_ {
        self.modules().flat_map(Module::declarations)
    }

    /// Script structs, including unit and value structs.
    pub fn structs(&self) -> impl Iterator<Item = Declaration<'a>> + '_ {
        self.items().filter(|d| matches!(d.item, Item::Struct(_)))
    }

    /// Free functions, including declarations supplied by a provider.
    pub fn functions(&self) -> impl Iterator<Item = Declaration<'a>> + '_ {
        self.items().filter(|d| matches!(d.item, Item::Function(_)))
    }
}

impl<'a> Module<'a> {
    /// Top-level items, excluding imports, associated items and locals.
    pub fn declarations(self) -> impl ExactSizeIterator<Item = Declaration<'a>> + 'a {
        self.view
            .items()
            .items
            .iter()
            .map(move |&item| self.declaration(item))
    }

    /// Visit each written `use` once even if it imports several names.
    pub fn imports(self) -> impl ExactSizeIterator<Item = ImportGroup<'a>> + 'a {
        self.view.items().uses.iter().map(move |decl| ImportGroup {
            module: self,
            id: decl.id,
        })
    }

    pub(crate) fn declaration(self, item: Item) -> Declaration<'a> {
        Declaration { module: self, item }
    }

    fn const_site(self, id: ConstId) -> FileSpan {
        self.location(self.hir().expr_span(self.hir().const_initializer(id)))
    }
}

/// A single `use` with shared attributes and one or more leaves.
#[derive(Clone, Copy, Debug)]
pub struct ImportGroup<'a> {
    module: Module<'a>,
    id: UseId,
}

impl<'a> ImportGroup<'a> {
    pub fn span(self) -> FileSpan {
        self.attributes().owner_span()
    }

    pub fn attributes(self) -> Attributes<'a> {
        Attributes::new(self.module, AttributeTarget::Use(self.id))
    }

    /// Path, namespace, local alias, visibility and exact leaf site.
    /// A public leaf describes a re-export.
    pub fn leaves(self) -> impl ExactSizeIterator<Item = (&'a Import, FileSpan)> + 'a {
        self.module
            .hir()
            .use_leaves(self.id)
            .map(move |(import, site)| (import, self.module.location(site.leaf)))
    }
}

/// A declaration or an associated method in a specific source revision.
#[derive(Clone, Copy, Debug)]
pub struct Declaration<'a> {
    pub(crate) module: Module<'a>,
    pub(crate) item: Item,
}

/// Information specific to each declaration kind. An omitted return type
/// remains absent. Initializer locations never require evaluating the body.
#[derive(Clone, Copy, Debug)]
pub enum Kind<'a> {
    Module {
        inline: bool,
    },
    Struct {
        is_value: bool,
        is_unit: bool,
    },
    NativeType {
        is_host: bool,
    },
    Enum,
    TypeAlias {
        target: Option<WrittenType<'a>>,
    },
    Function {
        is_async: bool,
        implementation: FunctionImplementation,
        result: Option<WrittenType<'a>>,
    },
    Trait,
    Impl {
        trait_ref: Option<WrittenType<'a>>,
        receiver: Option<WrittenType<'a>>,
    },
    Const {
        ty: Option<WrittenType<'a>>,
        initializer: FileSpan,
    },
    Static {
        ty: Option<WrittenType<'a>>,
        writeability: Writeability,
        initializer: Option<FileSpan>,
    },
}

impl<'a> Declaration<'a> {
    pub fn module(self) -> Module<'a> {
        self.module
    }

    pub fn span(self) -> FileSpan {
        self.attributes().owner_span()
    }

    pub fn attributes(self) -> Attributes<'a> {
        Attributes::new(self.module, AttributeTarget::Item(self.item))
    }

    /// An implementation has no separate name or visibility.
    pub fn name(self) -> Option<&'a str> {
        self.header().map(|(name, _)| name)
    }

    pub fn visibility(self) -> Option<Visibility> {
        self.header().map(|(_, visibility)| visibility)
    }

    fn header(self) -> Option<(&'a str, Visibility)> {
        let items = self.module.view.items();
        let (name, visibility) = match self.item {
            Item::Struct(id) => {
                let s = &items.structs[id.index()];
                (&s.name, s.visibility)
            }
            Item::NativeType(id) => {
                let t = &items.native_types[id.index()];
                (&t.name, t.visibility)
            }
            Item::TypeAlias(id) => {
                let t = &items.type_aliases[id.index()];
                (&t.name, t.visibility)
            }
            Item::Enum(id) => {
                let e = &items.enums[id.index()];
                (&e.name, e.visibility)
            }
            Item::Trait(id) => {
                let t = &items.traits[id.index()];
                (&t.name, t.visibility)
            }
            Item::Impl(_) => return None,
            Item::Function(id) => {
                let f = &items.functions[id.index()];
                (&f.name, f.visibility)
            }
            Item::Module(id) => {
                let m = &items.modules[id.index()];
                (&m.name, m.visibility)
            }
            Item::Const(id) => {
                let c = &items.consts[id.index()];
                (&c.name, c.visibility)
            }
            Item::Static(id) => {
                let s = &items.statics[id.index()];
                (&s.name, s.visibility)
            }
        };
        Some((name, visibility))
    }

    pub fn kind(self) -> Kind<'a> {
        let module = self.module;
        let items = module.view.items();
        match self.item {
            Item::Struct(id) => {
                let s = &items.structs[id.index()];
                Kind::Struct {
                    is_value: s.is_value,
                    is_unit: s.is_unit,
                }
            }
            Item::NativeType(id) => Kind::NativeType {
                is_host: items.native_types[id.index()].is_host,
            },
            Item::Enum(_) => Kind::Enum,
            Item::TypeAlias(id) => Kind::TypeAlias {
                target: items.type_aliases[id.index()]
                    .target
                    .map(|ty| module.ty(ty)),
            },
            Item::Function(id) => {
                let f = &items.functions[id.index()];
                Kind::Function {
                    is_async: f.is_async,
                    implementation: f.implementation,
                    result: f.return_type.map(|ty| module.ty(ty)),
                }
            }
            Item::Trait(_) => Kind::Trait,
            Item::Impl(id) => {
                let implementation = &items.impls[id.index()];
                Kind::Impl {
                    trait_ref: implementation.trait_ref.as_ref().map(|r| module.ty(r.ty)),
                    receiver: implementation.for_type.map(|ty| module.ty(ty)),
                }
            }
            Item::Module(id) => Kind::Module {
                inline: items.modules[id.index()].inline,
            },
            Item::Const(id) => Kind::Const {
                ty: items.consts[id.index()].ty.map(|ty| module.ty(ty)),
                initializer: module.const_site(id),
            },
            Item::Static(id) => {
                let s = &items.statics[id.index()];
                Kind::Static {
                    ty: s.ty.map(|ty| module.ty(ty)),
                    writeability: s.writeability,
                    initializer: module
                        .hir()
                        .static_initializer_span(id)
                        .map(|site| module.location(site)),
                }
            }
        }
    }

    /// The declaring trait or implementation of a method.
    pub fn owner(self) -> Option<Self> {
        let Item::Function(id) = self.item else {
            return None;
        };
        let item = match self.module.view.items().functions[id.index()].kind {
            FunctionKind::TraitMethod(id) => Item::Trait(id),
            FunctionKind::ImplMethod(id) => Item::Impl(id),
            FunctionKind::User | FunctionKind::Local { .. } => return None,
        };
        Some(self.module.declaration(item))
    }

    pub fn generics(self) -> Generics<'a> {
        let module = self.module;
        let items = module.view.items();
        let (parameters, predicates) = match self.item {
            Item::Struct(id) => {
                let s = &items.structs[id.index()];
                (&s.generic_params, &s.bounds)
            }
            Item::NativeType(id) => {
                let t = &items.native_types[id.index()];
                (&t.generic_params, &t.bounds)
            }
            Item::Enum(id) => {
                let e = &items.enums[id.index()];
                (&e.generic_params, &e.bounds)
            }
            Item::TypeAlias(id) => {
                let a = &items.type_aliases[id.index()];
                (&a.generic_params, &a.bounds)
            }
            Item::Function(id) => {
                let f = &items.functions[id.index()];
                // Lowering prefixes method parameters with the owner's
                // binders. The owner's where clause also stays on the owner.
                let inherited = self
                    .owner()
                    .map_or(0, |owner| owner.generics().parameters.len());
                return Generics {
                    module,
                    parameters: &f.generic_params[inherited..],
                    predicates: &f.bounds,
                };
            }
            Item::Trait(id) => {
                let t = &items.traits[id.index()];
                (&t.generic_params, &t.bounds)
            }
            Item::Impl(id) => {
                let i = &items.impls[id.index()];
                (&i.generic_params, &i.bounds)
            }
            Item::Static(_) | Item::Const(_) | Item::Module(_) => {
                return Generics {
                    module,
                    parameters: &[],
                    predicates: &[],
                };
            }
        };
        Generics {
            module,
            parameters,
            predicates,
        }
    }

    /// Struct or provider fields. Visibility is preserved, including private fields.
    pub fn fields(self) -> impl ExactSizeIterator<Item = Field<'a>> + 'a {
        let items = self.module.view.items();
        let fields: &[_] = match self.item {
            Item::Struct(id) => &items.structs[id.index()].fields,
            Item::NativeType(id) => &items.native_types[id.index()].fields,
            _ => &[],
        };
        fields.iter().map(move |field| Field { owner: self, field })
    }

    pub fn variants(self) -> impl ExactSizeIterator<Item = Variant<'a>> + 'a {
        let variants: &[_] = match self.item {
            Item::Enum(id) => &self.module.view.items().enums[id.index()].variants,
            _ => &[],
        };
        variants.iter().map(move |variant| Variant {
            owner: self,
            variant,
        })
    }

    /// Function parameters, including an explicit `self` at position zero.
    pub fn parameters(self) -> impl ExactSizeIterator<Item = Parameter<'a>> + 'a {
        let parameters: &[_] = match self.item {
            Item::Function(id) => &self.module.view.items().functions[id.index()].params,
            _ => &[],
        };
        parameters.iter().map(move |param| Parameter {
            name: &param.name,
            ty: (param.name != "self").then(|| self.module.ty(param.ty)),
            span: self
                .module
                .location(self.module.hir().parameter_site(param.id).full),
        })
    }

    /// Supertraits on a trait, or required interfaces on a provider type.
    pub fn supertraits(self) -> impl ExactSizeIterator<Item = WrittenType<'a>> + 'a {
        let items = self.module.view.items();
        let refs: &[_] = match self.item {
            Item::Trait(id) => &items.traits[id.index()].supertraits,
            Item::NativeType(id) => &items.native_types[id.index()].trait_bounds,
            _ => &[],
        };
        self.module.traits(refs)
    }

    /// Directly written methods. Synthesized implementations are semantic facts.
    pub fn methods(self) -> impl Iterator<Item = Self> + 'a {
        let items = self.module.view.items();
        let (trait_methods, impl_methods): (&[TraitMethod], &[ImplMethod]) = match self.item {
            Item::Trait(id) => (&items.traits[id.index()].methods, &[]),
            Item::Impl(id) => (&[], &items.impls[id.index()].methods),
            _ => (&[], &[]),
        };
        trait_methods
            .iter()
            .map(|m| m.function)
            .chain(impl_methods.iter().map(|m| m.function))
            .map(move |id| self.module.declaration(Item::Function(id)))
    }

    pub fn associated_types(self) -> impl Iterator<Item = AssociatedType<'a>> + 'a {
        let items = self.module.view.items();
        let group = match self.item {
            Item::Trait(id) => Some((
                AssociatedOwner::Trait(id),
                &items.traits[id.index()].associated_types,
            )),
            Item::Impl(id) => Some((
                AssociatedOwner::Impl(id),
                &items.impls[id.index()].associated_types,
            )),
            _ => None,
        };
        group.into_iter().flat_map(move |(owner, members)| {
            members.iter().enumerate().map(move |(index, member)| {
                let target = AttributeTarget::AssociatedType { owner, index };
                AssociatedType {
                    member,
                    attributes: Attributes::new(self.module, target),
                }
            })
        })
    }

    pub fn associated_consts(self) -> impl Iterator<Item = AssociatedConst<'a>> + 'a {
        let items = self.module.view.items();
        let group = match self.item {
            Item::Trait(id) => Some((
                AssociatedOwner::Trait(id),
                &items.traits[id.index()].associated_consts,
            )),
            Item::Impl(id) => Some((
                AssociatedOwner::Impl(id),
                &items.impls[id.index()].associated_consts,
            )),
            _ => None,
        };
        group.into_iter().flat_map(move |(owner, members)| {
            members.iter().enumerate().map(move |(index, member)| {
                let target = AttributeTarget::AssociatedConst { owner, index };
                AssociatedConst {
                    member,
                    attributes: Attributes::new(self.module, target),
                }
            })
        })
    }
}

/// Function or method parameter with its full source site.
#[derive(Clone, Copy, Debug)]
pub struct Parameter<'a> {
    pub name: &'a str,
    /// Receivers have no written type. The owner supplies the receiver context.
    pub ty: Option<WrittenType<'a>>,
    pub span: FileSpan,
}

impl Parameter<'_> {
    pub fn is_receiver(self) -> bool {
        self.ty.is_none()
    }
}

/// One script or provider field, including `val` or `var`.
#[derive(Clone, Copy, Debug)]
pub struct Field<'a> {
    pub(crate) owner: Declaration<'a>,
    pub(crate) field: &'a adt::Field,
}

impl<'a> Field<'a> {
    pub fn owner(self) -> Declaration<'a> {
        self.owner
    }

    pub fn name(self) -> &'a str {
        &self.field.name
    }

    pub fn visibility(self) -> Visibility {
        self.field.visibility
    }

    pub fn writeability(self) -> Writeability {
        self.field.writeability
    }

    pub fn ty(self) -> WrittenType<'a> {
        self.owner.module.ty(self.field.ty)
    }

    pub fn attributes(self) -> Attributes<'a> {
        Attributes::new(self.owner.module, AttributeTarget::Field(self.field.id))
    }

    pub fn span(self) -> FileSpan {
        self.attributes().owner_span()
    }
}

/// One enum variant. Payload labels are absent on positional variants.
#[derive(Clone, Copy, Debug)]
pub struct Variant<'a> {
    pub(crate) owner: Declaration<'a>,
    pub(crate) variant: &'a adt::Variant,
}

impl<'a> Variant<'a> {
    pub fn owner(self) -> Declaration<'a> {
        self.owner
    }

    pub fn name(self) -> &'a str {
        &self.variant.name
    }

    pub fn payload(self) -> impl ExactSizeIterator<Item = (Option<&'a str>, WrittenType<'a>)> + 'a {
        let labels = self.variant.shape.labels();
        self.variant
            .payload
            .iter()
            .enumerate()
            .map(move |(index, &ty)| {
                (
                    labels.map(|names| names[index].as_str()),
                    self.owner.module.ty(ty),
                )
            })
    }

    /// Outer attributes on this variant in source order.
    pub fn attributes(self) -> Attributes<'a> {
        Attributes::new(self.owner.module, AttributeTarget::Variant(self.variant.id))
    }

    pub fn span(self) -> FileSpan {
        self.attributes().owner_span()
    }
}

/// A required type, trait default or implementation definition.
#[derive(Clone, Copy, Debug)]
pub struct AssociatedType<'a> {
    pub(crate) member: &'a behavior::AssociatedType,
    attributes: Attributes<'a>,
}

impl<'a> AssociatedType<'a> {
    pub fn name(self) -> &'a str {
        &self.member.name
    }

    pub fn ty(self) -> Option<WrittenType<'a>> {
        self.member.ty.map(|ty| self.attributes.module().ty(ty))
    }

    pub fn generics(self) -> Generics<'a> {
        Generics {
            module: self.attributes.module(),
            parameters: &self.member.generic_params,
            predicates: &self.member.parameter_bounds,
        }
    }

    pub fn bounds(self) -> impl ExactSizeIterator<Item = WrittenType<'a>> + 'a {
        self.attributes.module().traits(&self.member.bounds)
    }

    pub fn attributes(self) -> Attributes<'a> {
        self.attributes
    }

    pub fn span(self) -> FileSpan {
        self.attributes.owner_span()
    }
}

/// A required, defaulted or defined associated constant.
#[derive(Clone, Copy, Debug)]
pub struct AssociatedConst<'a> {
    pub(crate) member: &'a behavior::AssociatedConst,
    attributes: Attributes<'a>,
}

impl<'a> AssociatedConst<'a> {
    pub fn name(self) -> &'a str {
        &self.member.name
    }

    pub fn ty(self) -> WrittenType<'a> {
        self.attributes.module().ty(self.member.ty)
    }

    pub fn initializer(self) -> Option<FileSpan> {
        self.member
            .initializer
            .map(|id| self.attributes.module().const_site(id))
    }

    pub fn attributes(self) -> Attributes<'a> {
        self.attributes
    }

    pub fn span(self) -> FileSpan {
        self.attributes.owner_span()
    }
}
