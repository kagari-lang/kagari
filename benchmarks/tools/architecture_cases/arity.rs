use kagari::{Engine, HostType, JitMode, Value, advanced::CancellationToken, module::HostContract};
use kagari_bytecode::artifact::CompactArtifact;

#[derive(HostType)]
struct Report {
    base: i32,
}

fn exercise(engine: Engine, source: &str, unique: bool) {
    let token = CancellationToken::default();
    let contract = engine.host_contract().unwrap().to_bytes(&token).unwrap();
    assert_eq!(
        HostContract::from_bytes(&contract, &token)
            .unwrap()
            .to_bytes(&token)
            .unwrap(),
        contract
    );
    let bytes = engine.export_bytes(source).unwrap();
    let (_, attachment) = CompactArtifact::from_bytes(&bytes, &token)
        .unwrap()
        .into_parts();
    assert!(attachment.is_none());
    let linked = engine.load_bytes(&bytes).unwrap();
    let run = linked.bind_scoped::<Report, (), i32>("run").unwrap();
    let mut actor = linked.actor();
    let mut report = Report { base: 500 };
    for n in 0..2 {
        let before = report.base;
        assert_eq!(actor.scope_host(&run, &mut report, ()).unwrap(), before + 1);
        assert_eq!(report.base, before + i32::from(unique));
        println!(
            "stripped bytes={} unique={unique} run={n} result={} state={} jit_entries={}",
            bytes.len(),
            before + 1,
            report.base,
            actor.jit_entries()
        );
    }
    assert_eq!(actor.jit_entries(), if cfg!(jit) { 2 } else { 0 });
}

// Each generated signature must exercise the real typed adapter. The receiver and
// cancellation token are deliberately outside the user argument count.
macro_rules! arities {
    ([$(($arg:ident, $num:literal, $kind:ty, $val:literal))*],
        ($shared:ident, $unique:ident) $(, $rest:tt)*) => {
        #[test]
        fn $shared() {
            let registration = Engine::builder().module("game", |m| {
                m.host_type::<Report>()?;
                m.method("Report", "score", |r: &Report $(, $arg: i32)*| {
                    $(assert_eq!($arg, $num);)*
                    r.base + 1
                })
            }).expect("method registration");
            #[cfg(jit)]
            let registration = registration.with_jit(JitMode::Eager);
            let engine = registration.build().expect("engine installation");
            let source = concat!("use game::Report; pub fn run(r: Report) -> i32 { r.score(",
                stringify!($($num),*), ") }");
            exercise(engine, source, false);
        }

        #[test]
        fn $unique() {
            let registration = Engine::builder().module("game", |m| {
                m.host_type::<Report>()?;
                m.method("Report", "score", |token: &CancellationToken, r: &mut Report $(, $arg: $kind)*| {
                    assert!(token.check().is_ok());
                    $(assert_eq!($arg, $val);)*
                    r.base += 1;
                    r.base
                })
            }).expect("method registration");
            #[cfg(jit)]
            let registration = registration.with_jit(JitMode::Eager);
            let engine = registration.build().expect("engine installation");
            let source = concat!("use game::Report; pub fn run(r: Report) -> i32 { r.score(",
                stringify!($($val),*), ") }");
            exercise(engine, source, true);
        }

        arities!(@next [$(($arg, $num, $kind, $val))*] $($rest),*);
    };
    (@next [$($prefix:tt)*] $next:tt, $($rest:tt),+) => {
        arities!([$($prefix)* $next], $($rest),+);
    };
    (@next [$($prefix:tt)*]) => {};
}

arities!(
    [],
    (shared_00, unique_mixed_00),
    (a0, 3, i32, 3),
    (shared_01, unique_mixed_01),
    (a1, 10, &str, "sentinel_1"),
    (shared_02, unique_mixed_02),
    (a2, 17, i32, 17),
    (shared_03, unique_mixed_03),
    (a3, 24, i32, 24),
    (shared_04, unique_mixed_04),
    (a4, 31, &str, "sentinel_4"),
    (shared_05, unique_mixed_05),
    (a5, 38, i32, 38),
    (shared_06, unique_mixed_06),
    (a6, 45, i32, 45),
    (shared_07, unique_mixed_07),
    (a7, 52, &str, "sentinel_7"),
    (shared_08, unique_mixed_08),
    (a8, 59, i32, 59),
    (shared_09, unique_mixed_09),
    (a9, 66, i32, 66),
    (shared_10, unique_mixed_10),
    (a10, 73, &str, "sentinel_10"),
    (shared_11, unique_mixed_11),
    (a11, 80, i32, 80),
    (shared_12, unique_mixed_12),
    (a12, 87, i32, 87),
    (shared_13, unique_mixed_13),
    (a13, 94, &str, "sentinel_13"),
    (shared_14, unique_mixed_14),
    (a14, 101, i32, 101),
    (shared_15, unique_mixed_15),
    (a15, 108, i32, 108),
    (shared_16, unique_mixed_16)
);

#[test]
fn wide_dynamic() {
    let engine = Engine::builder().build().unwrap();
    let bytes = engine.export_bytes(include_str!("wide.kgr")).unwrap();
    let p = engine.load_bytes(&bytes).unwrap();
    let f = p.function("dot").unwrap();
    let mut a = p.actor();
    let values = (1..=17).map(Value::I32).collect::<Vec<_>>();
    assert!(a.call_dynamic(&f, &values[..16]).is_err());
    assert!(matches!(a.call_dynamic(&f, &values), Ok(Value::I32(1785))));
    println!("17 Script arguments via dynamic entry → 1785, short input rejected");
}
