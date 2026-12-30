use super::source_expression;
use crate::{compile, counted_entries, link_jit, opcode_pc};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_runtime::error::RuntimeErrorKind;

#[test]
fn reports_the_nearest_private_requester() {
    const URI: &str = "memory:///script-failure.kgr";
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/script-failure.kgr");
    let cancel = CancellationToken::default();
    let product = compile(URI, SOURCE, &cancel);
    let pc = opcode_pc(&product, "check", Opcode::CallDirect);
    let program = link_jit(product, &cancel);
    let outer = program.bind::<(bool,), i32>("outer").unwrap();
    let mut actor = program.runtime(Default::default());
    // outer → check → Core assert: only outer enters through Runtime on the private path.
    for (public, entries) in [(true, 3), (false, 1)] {
        actor.set_public_jit_entries(public);
        actor.start_backend_observation();
        let before = actor.jit_entries();
        let error = actor.call(outer, (false,)).unwrap_err();
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!(
            (counts.interpreted, counts.jit, counts.aot),
            (0, entries, 0)
        );
        assert_eq!(actor.jit_entries() - before, counted_entries(entries, 3));
        assert_eq!(error.kind(), RuntimeErrorKind::AssertionFailed);
        let site = error.location().unwrap();
        assert_eq!(site.function().declaration.name(), Some("check"));
        assert_eq!(site.word_pc(), pc);
        assert_eq!(
            source_expression(site.source().unwrap(), URI, SOURCE),
            "assert(ok)"
        );
        assert_eq!(actor.call(outer, (true,)).unwrap(), 43);
    }
}
