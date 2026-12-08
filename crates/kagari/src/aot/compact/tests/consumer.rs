//! Standalone `aot-load` witness compiled by the Compact deployment test.
use kagari::aot::compact::CompactAotBundle;
use kagari_runtime::compact::{Engine, Limits};
use std::{env, path::Path};

fn main() {
    let mut paths = env::args_os().skip(1);
    let cancel = Default::default();
    let engine = Engine::default();
    let mut load = || {
        let path = paths.next().expect("trusted test bundle path");
        // SAFETY: the parent generated and linked the fixed scalar programs and
        // keeps the bundles immutable until the child exits.
        let bundle = unsafe { CompactAotBundle::load(Path::new(&path), &cancel) }.unwrap();
        assert!(bundle.artifact().source_package().is_none());
        bundle
            .link(&engine, &cancel)
            .unwrap()
            .runtime(Limits::default())
    };
    let mut answer = load();
    let mut overflow = load();
    drop(engine);
    let answer = answer.run_entry(&cancel).unwrap().scalar::<i32>().unwrap();
    assert_eq!(answer, 42);
    let overflow = overflow.run_entry(&cancel).err().expect("checked overflow");
    assert_eq!(overflow.to_string(), "integer overflow");
    let pc = overflow.location().unwrap().word_pc();
    assert_eq!(pc, 4);
    println!("Compact DLL VM: {answer}; {overflow} at Compact word PC {pc}");
}
