//! Derive Host and Native binding metadata, record schemas, and owned conversions.
mod host;
mod native;
mod schema;
mod shared;
mod support;
mod value;
use proc_macro::TokenStream;
use syn::{DeriveInput, Error, parse_macro_input};

/// Supply typed field adapters for an explicitly registered Kagari Host struct.
/// Fields are writable by default; `#[kagari(readonly)]` omits the setter and
/// `#[kagari(skip)]` omits the field entirely. The provider owns the declaration.
#[proc_macro_derive(HostType, attributes(kagari))]
pub fn host_type(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    host::expand(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Prove a nongeneric Rust struct contains only recursively supported Native
/// data. The struct must also implement `Copy`, `Debug`, and `Send`.
#[proc_macro_derive(NativeData)]
pub fn native_data(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    native::expand_data(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Register a fixed-size, edge-free payload under the enclosing module.
/// The Rust name is the default. Use `#[kagari(name = "Counter")]` to rename it,
/// or bind an exact declaration with `path` or a Native `target` descriptor.
#[proc_macro_derive(NativeType, attributes(kagari))]
pub fn native_type(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    native::expand_native(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Prove that every field of a named, nongeneric struct is safe to share in
/// a snapshot. The struct cannot have its own destructor. Each field gets a
/// `shared_<field>()` selector with the same visibility. `#[kagari(skip)]`
/// omits the selector while retaining the field's snapshot check.
#[proc_macro_derive(SharedType, attributes(kagari))]
pub fn shared_type(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    shared::expand(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Identify an opaque Native carrier by `#[kagari(path = "game::damage::Config")]`
/// or an explicit `#[kagari(target = path::TO_NATIVE_TARGET)]` descriptor.
#[proc_macro_derive(KagariType, attributes(kagari))]
pub fn kagari_type(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    native::expand_type(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Derive ordinary named-struct or unit/tuple-enum schema and owned conversion.
/// Fields remain independent Rust values; no methods, traits or GC-to-Rust loans
/// are exposed. Install the derived graph with `HostPackage::bind_derived_record`.
/// `#[kagari(name = "ShortName")]` overrides the short script name.
/// Use `#[kagari(value_struct)]` for an immutable Script value struct.
///
/// ```compile_fail
/// use kagari_derive::KagariValue;
/// #[derive(KagariValue)]
/// #[kagari(value_struct)]
/// enum Invalid { Item }
/// ```
#[proc_macro_derive(KagariValue, attributes(kagari))]
pub fn kagari_value(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    value::expand(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Derive a finite static schema for the optional `SerdeRecord<S, T>` adapter.
/// Supported Serde names and unconditional skip/default agree with serialization;
/// changing/tagged/borrowed/custom representations require a manual converter.
#[proc_macro_derive(KagariSchema, attributes(kagari, serde))]
pub fn kagari_schema(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    schema::expand(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}
