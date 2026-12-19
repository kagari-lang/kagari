use kagari_runtime::compact::RuntimeLimits;

/// Runtime pins CallFrame to 24 bytes in vm.rs. Each execution
/// engine supplies its own bank high-water marks for the fixture.
pub(super) fn limits(frames: usize, [refs, scalars]: [usize; 2]) -> RuntimeLimits {
    RuntimeLimits {
        max_stack_bytes: 24 * frames + refs * size_of::<usize>() + scalars * size_of::<u64>(),
        ..Default::default()
    }
}
