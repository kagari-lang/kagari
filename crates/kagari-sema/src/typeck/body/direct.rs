//! Try body checking without non-local inference, then commit or retry as a unit.

use super::{BodyChecker, BodyContract, CheckingMode, solving::InferenceRoot};
use crate::typeck::{BodyTypeEnv, state::TypeCheckState};
use kagari_types::ty::Ty;
use smallvec::SmallVec;
use std::mem;

impl BodyChecker<'_> {
    pub(super) fn check_root(
        &mut self,
        root: InferenceRoot,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        if self.cancelled() {
            return Ty::unknown();
        }
        // Lexical conflicts belong to this root, not to an inference trial or retry.
        self.diagnostics.extend(
            self.names
                .binding_conflicts(&self.lowered.module, root.body_owner()),
        );
        #[cfg(test)]
        if tests::force_solve() {
            tests::record(self.function_name, tests::Route::Forced);
            return self.solve_root(root, env, expected);
        }
        if let Some(ty) = self.try_direct(root, env, expected) {
            #[cfg(test)]
            tests::record(self.function_name, tests::Route::Direct);
            return ty;
        }
        if self.cancelled() {
            #[cfg(test)]
            tests::record(self.function_name, tests::Route::Cancelled);
            return Ty::unknown();
        }
        #[cfg(test)]
        tests::record(self.function_name, tests::Route::Fallback);
        self.solve_root(root, env, expected)
    }

    fn try_direct(
        &mut self,
        root: InferenceRoot,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Option<Ty> {
        if !env.locals.is_empty()
            || !env.local_writeability.is_empty()
            || !env.exprs.is_empty()
            || !self.type_table.inference_holes.is_empty()
            || !self.type_table.resolving_types.is_empty()
        {
            return None;
        }
        let owner = root.body_owner();
        let mut work = TypeCheckState::from_facts(self.type_table.trial_body(owner));
        let mut diagnostics = SmallVec::new();
        // Move the entry environment rather than copying it. A traversal only
        // adds local bindings, writeability and expression facts at this level;
        // nested callable/branch contexts own their separate environments.
        let mut working_env = mem::take(env);
        let mut trial = BodyChecker::new(
            self.lowered,
            self.names,
            self.queries.inputs,
            &mut diagnostics,
            &mut work,
            BodyContract {
                name: self.function_name,
                result: self.expected_return.clone(),
                context: self.context,
                scope: self.scope.clone(),
                span: self.body_span,
            },
        );
        trial.record_reads(self.queries.recorder);
        trial.mode = CheckingMode::Direct;
        trial.async_body = self.async_body;
        let ty = trial.infer_root(root, &mut working_env, expected);
        #[cfg(test)]
        if trial.needs_inference {
            tests::cancel_retry(self.function_name, self.cancel);
        }
        self.stopped = trial.cancelled();
        let commit = !self.stopped && !trial.needs_inference;
        let query_error = trial.query_error.get();
        drop(trial);
        if commit && self.type_table.commit_trial_body(owner, work.into_facts()) {
            if let Some(error) = query_error {
                self.query_error.set(Some(error));
            }
            *env = working_env;
            self.diagnostics.extend(diagnostics);
            Some(ty)
        } else {
            working_env.locals = Default::default();
            working_env.local_writeability = Default::default();
            working_env.exprs = Default::default();
            *env = working_env;
            None
        }
    }
}

#[cfg(test)]
mod tests;
