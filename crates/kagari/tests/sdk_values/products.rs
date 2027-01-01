use std::num::NonZeroU64;

use kagari::prelude::*;
use kagari_runtime::compact::gc_stress::Schedule;

#[derive(Debug, Clone, PartialEq, KagariValue)]
#[kagari(value_struct)]
struct Empty {}

#[derive(Debug, Clone, PartialEq, KagariValue)]
#[kagari(value_struct)]
struct Single {
    n: i32,
}

#[derive(Debug, Clone, PartialEq, KagariValue)]
#[kagari(value_struct)]
struct Pair {
    x: i32,
    y: i64,
}

#[derive(Debug, Clone, PartialEq, KagariValue)]
#[kagari(value_struct)]
struct Row {
    point: Pair,
    weight: f64,
    marker: (),
    flag: bool,
}

#[derive(Debug, Clone, PartialEq, KagariValue)]
#[kagari(value_struct)]
struct Page {
    name: String,
    empty: Vec<Empty>,
    singles: Vec<Single>,
    pairs: Vec<Pair>,
    rows: Vec<Row>,
}

#[test]
fn product_arrays_survive_stripping_reload_and_collection() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("data", |m| {
            m.value_type::<Page>()?;
            m.func("copy_pages", |pages: Vec<Page>| pages)
        })?
        .build()?;
    let source = include_str!("../fixtures/sdk/values/products.kgr");
    let point = Pair { x: -7, y: 1 << 40 };
    let page = Page {
        name: "alpha".into(),
        empty: vec![Empty {}, Empty {}],
        singles: vec![Single { n: 13 }, Single { n: -8 }],
        pairs: vec![point.clone(), Pair { x: 0, y: -3 }],
        rows: vec![Row {
            point,
            weight: 1.25,
            marker: (),
            flag: true,
        }],
    };
    let pages = vec![page.clone(), page];
    let bytes = engine.export_bytes(source)?;
    for (reload, program) in [
        (false, engine.load_bytes(&bytes)?),
        (true, engine.compile(source)?),
    ] {
        let echo = program.bind::<(Vec<Page>,), Root<Vec<Page>>>("echo")?;
        let read = program.bind::<(Root<Vec<Page>>,), i64>("read")?;
        let mut actor = program.actor();
        actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
        let root = actor.call(echo, (pages.clone(),))?;
        assert_eq!(actor.call(read, (&root,))?, 1 << 40);
        if reload {
            program.reload_source(&source.replace("point.y", "point.y + 1"))?;
            assert_eq!(actor.call(read, (&root,))?, (1 << 40) + 1);
        }
        assert_eq!(actor.snapshot(&root)?, pages);
        assert!(actor.gc_stress_statistics().unwrap().completed > 0);
    }
    Ok(())
}

#[cfg(feature = "std-collections")]
#[test]
fn value_struct_map_field_uses_registered_operations() -> kagari::Result<()> {
    use std::collections::HashMap;
    #[derive(Debug, PartialEq, KagariValue)]
    #[kagari(value_struct)]
    struct Board {
        #[kagari(as = "std::collections::HashMap")]
        scores: HashMap<i32, i64>,
    }

    let engine = Engine::builder()
        .with_std_modules([StdModule::Collections])
        .module("data", ModuleBuilder::value_type::<Board>)?
        .build()?;
    let program = super::load_record_package(
        &engine,
        include_str!("../fixtures/sdk/values/value-map.kgr"),
    )?;
    let echo = program.bind::<(Board,), Board>("echo")?;
    let scores = HashMap::from([(1, 17), (3, 41)]);
    assert_eq!(
        program
            .actor()
            .call(
                echo,
                (Board {
                    scores: scores.clone()
                },)
            )?
            .scores,
        scores
    );
    Ok(())
}
