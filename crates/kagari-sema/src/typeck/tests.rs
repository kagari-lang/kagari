//! Test-only comparisons of retained signature facts.

use crate::typeck::{ModuleSignatures, table::TypeTable};
use kagari_hir::{hir::ids::LoweringId, test_support::param_id};

impl ModuleSignatures {
    pub(crate) fn assert_same_source_facts(
        &self,
        other: &Self,

        arena: LoweringId,
        other_arena: LoweringId,
    ) {
        let this = self;
        let mut functions = this.functions.clone();
        for function in &mut functions {
            for param in &mut function.params {
                assert_eq!(param.id.arena(), arena);
                param.id = param_id(other_arena, param.id.owner(), param.id.index());
            }
        }
        for function in &other.functions {
            for param in &function.params {
                assert_eq!(param.id.arena(), other_arena);
            }
        }
        assert_eq!(functions, other.functions);
        assert_eq!(this.type_bounds, other.type_bounds);
        assert_eq!(this.statics, other.statics);
        TypeTable::from_signatures(this.signature_facts.clone()).assert_same_source_facts(
            &TypeTable::from_signatures(other.signature_facts.clone()),
            arena,
            other_arena,
        );
    }
}
