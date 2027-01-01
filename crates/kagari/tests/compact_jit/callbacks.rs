use std::num::NonZeroU64;

use kagari::{CallbackRoot, Engine, JitMode, NativeCtx, NativeFault, Root};
use kagari_derive::KagariValue;
use kagari_runtime::compact::gc_stress::Schedule;

#[derive(Debug, PartialEq, KagariValue)]
struct Counter {
    points: i32,
    history: Vec<i32>,
}

type Get = CallbackRoot<(), Root<Counter>>;
type Edit = CallbackRoot<(Root<Counter>, Vec<i32>), Root<Counter>>;

fn update(cx: &mut NativeCtx<'_, '_>, get: Get, edit: Edit) -> Result<(), NativeFault> {
    let original = cx.call_callback(&get, ())?;
    let alias = cx.call_callback(&edit, (&original, vec![7, 2]))?;
    let result = cx.call_callback(&edit, (&alias, vec![20, 3]))?;
    *cx.actor_data_mut::<Option<Root<Counter>>>()? = Some(result);
    Ok(())
}

#[test]
fn reentrant_alias_writes_and_live_outer_references_survive_collection() -> kagari::Result<()> {
    let source = include_str!("../fixtures/embedding/jit/callback-alias.kgr");
    for jit in [false, true] {
        let mut builder = Engine::builder().module("app", |m| {
            m.value_type::<Counter>()?;
            m.func_with_ctx("update", update)
        })?;
        if jit {
            builder = builder.with_jit(JitMode::Eager);
        }
        let program = builder.build()?.compile(source)?;
        let run = program.bind::<(Root<Counter>,), i32>("run")?;
        let mut actor = program.actor_with_data(None::<Root<Counter>>);
        let original = actor.root(Counter {
            points: 10,
            history: vec![5, 1],
        })?;
        actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
        actor.start_backend_observation();
        let before = actor.jit_entries();
        assert_eq!(actor.call(run, (&original,))?, 33);
        let counts = actor.take_backend_observation().unwrap();
        // The caller, getter and both edits must all take the intended route.
        let expected = if jit { (0, 4, 0) } else { (4, 0, 0) };
        assert_eq!((counts.interpreted, counts.jit, counts.aot), expected);
        assert_eq!(actor.jit_entries() - before, expected.1);
        let stats = actor.gc_stress_statistics().unwrap();
        assert!(stats.completed >= 4 && stats.minors > 0, "{stats:?}");

        let alias = actor
            .actor_data_mut::<Option<Root<Counter>>>()
            .unwrap()
            .take()
            .unwrap();
        actor.collect_idle()?;
        let expected = Counter {
            points: 42,
            history: vec![37, 6],
        };
        assert_eq!(actor.snapshot(&original)?, expected);
        assert_eq!(actor.snapshot(&alias)?, expected);
    }
    Ok(())
}
