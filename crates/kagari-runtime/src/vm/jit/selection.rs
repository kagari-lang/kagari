//! Resolve one native activation against its frozen publication.
use super::NativeActivation;
use crate::{
    code::{
        BodyIndex, PreparedFunc, Selection,
        compiled::{NativeEntry, NativeTier},
    },
    vm::Execution,
};

impl<'drive> Execution<'drive> {
    #[inline]
    fn native_state(&self) -> Option<&NativeActivation<'drive>> {
        #[cfg(test)]
        if self.before_instruction.is_some() {
            return None;
        }
        self.native.as_ref()
    }

    pub(in crate::vm) fn native_enabled(&self, fresh: bool, entry: Option<&PreparedFunc>) -> bool {
        let Some(state) = self.native_state() else {
            return false;
        };
        let code = &self.image.compiled;
        if fresh
            && state.actor.exclusions.is_empty()
            && let Some(tiered) = code.backend()
            && tiered.sampling()
            && let Some(&frame) = self.scratch.frames.last()
            && let Some(address) = entry.unwrap_or_else(|| self.body(frame)).native_index()
            && let Some(body) = state.view.and_then(|view| {
                view.lookup(
                    address.index(),
                    (frame.image != 0).then(|| self.resolved(frame).body.id()),
                )
            })
        {
            tiered.sample_body(body, state.view, frame.image != 0);
        }
        state.publication != 0 && code.dispatch_enabled()
    }

    #[inline]
    pub(in crate::vm) fn select_native_entry<'body>(
        &self,
        retained: Option<&Selection>,
        index: BodyIndex,
        prepared: &'body PreparedFunc,
    ) -> Option<(NativeEntry<'body>, bool)>
    where
        'drive: 'body,
    {
        let state = self.native_state()?;
        if state.publication == 0 {
            return None;
        }
        let Some(view) = state.view else {
            let code = prepared.aot.get()?;
            let current = retained.is_none()
                && state.actor.exclusions.is_empty()
                && self.scratch.reentry_failure.is_none()
                && self.image.compiled.current_aot(code);
            return Some((
                NativeEntry {
                    tier: NativeTier::Aot,
                    code,
                    current,
                    rebound: None,
                },
                false,
            ));
        };
        let id = retained.map_or_else(
            || self.image.code.resolved(index).body.id(),
            |s| s.body.id(),
        );
        let (code, current, rebound) = view.machine(id)?;
        let adopted = retained.is_none();
        let current = current && (adopted || code.entry().allows_retained_current());
        if !state.actor.exclusions.is_empty() && state.actor.exclusions.binary_search(&id).is_ok() {
            return None;
        }
        // The adopted image cannot change during synchronous execution.
        // The same binding is eligible at reservation and actual entry.
        let private = state.actor.exclusions.is_empty() && self.scratch.reentry_failure.is_none();
        #[cfg(feature = "jit-call-controls")]
        let private = private && !state.actor.public_entries;
        let rebound = if private && !current { rebound } else { None };
        Some((
            NativeEntry {
                tier: NativeTier::Jit,
                code,
                current,
                rebound,
            },
            private,
        ))
    }
}
