//! Allocation windows require one isolated, thread-local counting allocator.
// Shared preparation keeps verifier and linker failures observable.
#[path = "../../src/authored_standard.rs"]
mod authored_standard;
#[path = "../standard_library.rs"]
mod standard_library;
use kagari_stdlib::{io, namespaces, portable, source};
#[path = "../../../kagari-runtime/tests/support/bytecode.rs"]
mod bytecode_fixture;
#[path = "../../src/tests/support/checked_provider.rs"]
mod checked_provider;
#[path = "../../../kagari-runtime/tests/native_allocations_counter.rs"]
mod native_allocations_counter;

mod interface_allocations;
mod native_allocations;
