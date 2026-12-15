use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_runtime::compact::RuntimeLimits;

/// Minimum storage for these fixtures' direct calls at the start of
/// each outgoing bank. Callees reuse that window. Runtime pins CallFrame
/// to 24 bytes in vm.rs and stores each root in one pointer-sized slot.
pub(super) fn scratch_for(product: &VerifiedCompactProgram, chain: &[&str]) -> RuntimeLimits {
    let (mut refs, mut scalars) = (0, 0);
    let (mut root_end, mut scalar_end) = (0, 0);
    for &name in chain {
        let body = product
            .program()
            .functions
            .iter()
            .find(|f| f.identity.declaration.name() == Some(name))
            .unwrap_or_else(|| panic!("missing fixture body {name}"));
        refs += body.refs.len();
        scalars += body.scalars.len();
        root_end = root_end.max(refs + usize::from(body.max_out_refs));
        scalar_end = scalar_end.max(scalars + usize::from(body.max_out_scalars));
    }
    RuntimeLimits {
        bytes: 24 * chain.len() + root_end * size_of::<usize>() + scalar_end * size_of::<u64>(),
        ..Default::default()
    }
}
