//! Negative compile fixture: include as a sibling of `kernel::host` in a
//! scratch harness (not in the runtime build). Both functions must fail with
//! a scope lifetime error, not a visibility or setup error.

use std::{mem, sync::Arc};

use super::host::{HostAccess, HostSchema, HostStore, ScopedHost};

fn escape(store: &mut HostStore, schema: &Arc<HostSchema>, value: &mut i32) {
    let mut escaped: Option<ScopedHost<'_>> = None;
    store
        .scope_host(schema, value, |_, handle| escaped = Some(handle))
        .unwrap();
    drop(escaped);
}

fn swap(
    store: &mut HostStore,
    schema: &Arc<HostSchema>,
    value: &mut i32,
    outside: &mut HostAccess<'_>,
) {
    store
        .scope_host(schema, value, |mut access, _| {
            mem::swap(outside, &mut access);
        })
        .unwrap();
}
