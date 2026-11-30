//! Builtin array contracts and direct native associations belong to core::array.
pub(super) mod operations;
use crate::{
    catalog::documentation,
    foundation::{
        Entry, arrays::operations as arrays, bound, comparison::partial_eq_requirements, interface,
        override_entry, raw,
    },
    source::Binding,
};
use kagari_runtime::{
    error::RuntimeError,
    native::{
        assembly::{
            authoring::PendingBinding,
            draft::{ModuleDraft, TraitImplementation},
        },
        binding::{Codec, NativeBinding, NativeResult},
        declarations::MethodDecl,
        types::Type,
    },
};
use kagari_types::ty::Ty;

type Accessor = (&'static str, fn() -> Type, Entry);

const ACCESSORS: [Accessor; 2] = [
    ("len", Type::u64, arrays::length),
    ("is_empty", Type::bool, arrays::is_empty),
];

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    for (name, _, callback) in ACCESSORS {
        bindings.push(Binding::method(
            "impl<T> [T]",
            name,
            PendingBinding::implementation_send(accessor_binding(callback)),
        ));
    }
    bindings.push(Binding::method(
        "impl<T> Index<u64> for [T]",
        "index",
        raw(2, arrays::index),
    ));
    bindings.push(
        Binding::method(
            "impl<T> PartialEq for [T] where T: PartialEq",
            "eq",
            raw(2, arrays::equal),
        )
        .with_requirements(|signature, catalog| {
            let Some(Ty::Array(element)) =
                signature.records().params.first().map(|param| &param.ty)
            else {
                return Err(RuntimeError::metadata_conflict("array equality receiver"));
            };
            partial_eq_requirements(
                signature.definitions(),
                catalog,
                vec![element.as_ref().clone()],
            )
        }),
    );
}

fn accessor_binding(callback: Entry) -> NativeBinding {
    NativeBinding::new(vec![Codec::Value], Codec::Value, callback)
}

pub(super) fn declare(module: &mut ModuleDraft<'_>) -> NativeResult<()> {
    module.inherent_with(
        1,
        |arguments| Type::array(arguments[0].clone()),
        |_, methods| {
            for (name, result, callback) in ACCESSORS {
                methods.define(
                    MethodDecl::instance(name)
                        .returns(result())
                        .documentation(documentation::example(
                            if name == "len" {
                                "Return the number of entries."
                            } else {
                                "Return whether the collection has no entries."
                            },
                            &format!(
                                "fn example(values: [i32]) {{ val result = values.{name}(); }}"
                            ),
                        ))
                        .implementation_send(accessor_binding(callback)),
                )?;
            }
            Ok(())
        },
    )?;
    let index = interface(module, "Index", 1)?;
    let output = module.reference_associated_type(&index, "Output", 0)?;
    let entry = override_entry(module, &index, "index", 0, raw(2, arrays::index))?
        .documentation("Return the element at the given index; an out-of-bounds index traps.");
    module.trait_implementation_with(1, |arguments| {
        Ok(TraitImplementation {
            receiver: Type::array(arguments[0].clone())?,
            interface: output.bind(index.apply([Type::u64()])?, arguments[0].clone())?,
            bounds: vec![],
            bindings: vec![],
        }
        .with_overrides([entry]))
    })?;
    let equal = interface(module, "PartialEq", 0)?;
    let member = module.reference_method(&equal, "eq", 0)?;
    let entry = override_entry(module, &equal, "eq", 0, raw(2, arrays::equal))?.documentation("Compare lengths, then compare elements in order using their selected PartialEq implementation.");
    module.trait_implementation_with(1, |arguments| {
        Ok(TraitImplementation {
            receiver: Type::array(arguments[0].clone())?,
            interface: equal.apply([])?,
            bounds: vec![bound(&arguments[0], equal.apply([])?)],
            bindings: vec![],
        }
        .with_overrides([entry.requires(member.requirement(
            arguments[0].clone(),
            equal.apply([])?,
            [],
        )?)]))
    })
}

pub(super) const MODULE_DOCS: (&str, &str) = (
    "Builtin shared arrays have construction-time fixed length and checked element access.",
    "fn length(values: Vec<i32>) -> u64 { values.len() }",
);
