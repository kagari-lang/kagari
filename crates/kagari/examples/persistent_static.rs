//! Persistent state, fixed recipes and current helper calls through the source embedding API.
//! Run: cargo run -p kagari --example persistent_static --no-default-features --features source

use kagari::{Engine, Executable, Runtime, SharedProgram, advanced::CancellationToken};

const V1: &str = r#"
struct Box { var value: i32 }
static var COUNT: i32 = 0;
static val BOX: Box = Box { value: 1 };
static val CALLBACK: fn() -> i32 = || version() + COUNT;
static val READY: i32 = version();
static val LATE: i32 = version();

fn version() -> i32 { 10 }
pub fn next() -> i32 { COUNT += 1; COUNT }
pub fn bump_object() -> i32 { BOX.value += 1; BOX.value }
pub fn object() -> i32 { BOX.value }
pub fn callback() -> i32 { CALLBACK() }
pub fn current_code() -> i32 { version() + COUNT }
pub fn ready() -> i32 { READY }
pub fn late() -> i32 { LATE }
"#;

fn call(actor: &mut Runtime, program: &SharedProgram, entry: &str) -> i32 {
    actor
        .call_with_cancel(
            program.bind::<(), i32>(entry).unwrap(),
            (),
            &Default::default(),
        )
        .unwrap()
}

fn main() {
    let cancel = CancellationToken::default();
    let engine = Engine::builder().require_patch_support().build().unwrap();
    let program = engine.compile(V1).unwrap().into_shared();
    let mut runtime = program.actor();
    let retained_current_code = program.bind::<(), i32>("current_code").unwrap();

    assert_eq!(call(&mut runtime, &program, "next"), 1);
    assert_eq!(call(&mut runtime, &program, "ready"), 10);
    let before = (
        call(&mut runtime, &program, "next"),
        call(&mut runtime, &program, "bump_object"),
        call(&mut runtime, &program, "callback"),
    );
    assert_eq!(before, (2, 2, 12));
    println!(
        "V1: counter={}, static val object's field={}, callback={}",
        before.0, before.1, before.2
    );

    // Keep every static declaration and direct initializer expression unchanged.
    // Ordinary helper bodies may change, including helpers called by cold recipes.
    let v2 = V1.replace("fn version() -> i32 { 10 }", "fn version() -> i32 { 20 }");
    program.reload_source_with_cancel(&v2, &cancel).unwrap();

    // Reload neither resets COUNT nor replaces BOX. A val binding still permits
    // mutation of the object's var field; old and new code share the same object.
    assert_eq!(call(&mut runtime, &program, "object"), 2);
    assert_eq!(call(&mut runtime, &program, "ready"), 10);
    let after = (
        call(&mut runtime, &program, "next"),
        call(&mut runtime, &program, "bump_object"),
        call(&mut runtime, &program, "callback"),
        call(&mut runtime, &program, "current_code"),
    );
    assert_eq!(after, (3, 3, 23, 23));
    assert_eq!(call(&mut runtime, &program, "object"), 3);
    assert_eq!(call(&mut runtime, &program, "current_code"), 23);
    // CALLBACK retains its closure body, but its call to version selects V2.
    // A named function binding likewise follows the current implementation.
    assert_eq!(
        runtime
            .call_with_cancel(retained_current_code, (), &cancel)
            .unwrap(),
        23
    );
    println!(
        "After reload: counter={}, object={}, retained callback calling V2={}, V2 code={}",
        after.0, after.1, after.2, after.3
    );

    // LATE still enters V1's original recipe, whose ordinary call selects V2's helper.
    // In contrast, READY above keeps its already initialized value of 10.
    let late = call(&mut runtime, &program, "late");
    assert_eq!(late, 20);
    println!("First read of untouched LATE after reload: {late} (V1 recipe, V2 helper)");

    // A separate runtime installs new cells rather than reusing this installation.
    let fresh = engine.compile(&v2).unwrap().into_shared();
    let mut fresh_runtime = fresh.actor();
    let installed = (
        call(&mut fresh_runtime, &fresh, "next"),
        call(&mut fresh_runtime, &fresh, "object"),
        call(&mut fresh_runtime, &fresh, "callback"),
        call(&mut fresh_runtime, &fresh, "late"),
    );
    assert_eq!(installed, (1, 1, 21, 20));
    assert_eq!(call(&mut fresh_runtime, &fresh, "ready"), 20);
    assert_eq!(call(&mut runtime, &program, "current_code"), 23);
    println!(
        "Fresh V2 installation: counter={}, object={}, callback={}, LATE={}",
        installed.0, installed.1, installed.2, installed.3
    );
}
