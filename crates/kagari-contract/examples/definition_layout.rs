//! Representation sizes only; execution and artifact sizes require integration.
use kagari_types::ty::{GenericParam, NominalTy, Ty};

fn main() {
    println!(
        "{{\"binder_bytes\":{},\"type_bytes\":{},\"nominal_bytes\":{}}}",
        size_of::<GenericParam>(),
        size_of::<Ty>(),
        size_of::<NominalTy>(),
    );
}
