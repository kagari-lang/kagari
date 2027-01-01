//! Install the same immutable source table as Value data or a retained snapshot.
//! Setup ends with a live actor and a root. Each execution reuses that root.
use std::{sync::Arc, time::Instant};

use kagari::{Engine, KagariValue, Result, Root, Shared, SharedType};

use super::sample;

#[derive(Clone, KagariValue, SharedType)]
struct Row {
    price: i32,
    damage: i32,
    delay: i32,
    range: i32,
}

#[derive(Clone, KagariValue, SharedType)]
struct Table {
    rows: Vec<Row>,
}

#[derive(SharedType)]
struct Numbers {
    data: Vec<i32>,
}

impl Table {
    fn new(count: i32) -> Self {
        Self {
            rows: (0..count)
                .map(|price| Row {
                    price,
                    damage: 3,
                    delay: 7,
                    range: 11,
                })
                .collect(),
        }
    }
}

fn workload<Q: FnMut(u64, bool) -> i32>(kind: &str, rows: i32, mut prepare: impl FnMut() -> Q) {
    let mut query = sample(&format!("setup_{kind},rows={rows}"), &mut prepare, |_| {});
    for (count, all) in [(rows / 16, false), (rows, false), (rows, true)] {
        let fields = if all { 4 } else { 1 };
        let expected = count * (count - 1) / 2 + if all { 21 * count } else { 0 };
        sample(
            &format!("read_{kind},rows={rows},read={count},fields={fields}"),
            || query(count as u64, all),
            |result| assert_eq!(*result, expected),
        );
        // Measure the tradeoff with the actor still live. A collection can
        // release allocations from earlier calls during a warm scan.
        for passes in [1, 8] {
            let label =
                format!("total_{kind},rows={rows},read={count},fields={fields},passes={passes}");
            let _ = sample(
                &label,
                || {
                    let mut scan = prepare();
                    let mut sum = 0;
                    for _ in 0..passes {
                        sum += scan(count as u64, all);
                    }
                    (scan, sum)
                },
                |(_, sum)| assert_eq!(*sum, expected * passes),
            );
        }
    }
}

pub(super) fn run() -> Result<()> {
    let start = Instant::now();
    let engine = Engine::builder()
        .module("data", |m| m.value_type::<Table>())?
        .module("snapshots", |m| {
            m.shared_type::<Table>()?;
            m.shared_type::<Row>()?;
            m.shared_type::<Numbers>()
        })?
        .build()?;
    let program = engine.compile(include_str!("tables.kgr"))?;
    println!(
        "table_setup,install_compile_ns={}",
        start.elapsed().as_nanos()
    );
    let value = program.bind::<(Root<Table>, u64, bool), i32>("read_value")?;
    let shared = program.bind::<(Root<Shared<Table>>, u64, bool), i32>("read_shared")?;
    let scalar = program.bind::<(Root<Shared<Row>>, u64), i32>("scalar")?;
    let index = program.bind::<(Root<Shared<Numbers>>, u64), i32>("index")?;
    let numeric = program.bind::<(u64,), i32>("numeric")?;
    let mut actor = program.actor();
    let row = actor.root(Shared::from_arc(Arc::new(Row {
        price: 13,
        damage: 3,
        delay: 7,
        range: 11,
    })))?;
    let numbers = actor.root(Shared::from_arc(Arc::new(Numbers {
        data: (0..4096).collect(),
    })))?;
    sample(
        "held_row,count=4096",
        || actor.call(scalar, (&row, 4096)).unwrap(),
        |sum| assert_eq!(*sum, 4096 * 13),
    );
    sample(
        "index_i32,count=4096",
        || actor.call(index, (&numbers, 4096)).unwrap(),
        |sum| assert_eq!(*sum, 4096 * 4095 / 2),
    );
    sample(
        "numeric,count=4096",
        || actor.call(numeric, (4096,)).unwrap(),
        |sum| assert_eq!(*sum, 4096 * 13),
    );
    for rows in [16, 4096] {
        let source = sample(
            &format!("source,rows={rows}"),
            || Arc::new(Table::new(rows)),
            |table| assert_eq!(table.rows.len(), rows as usize),
        );
        workload("value", rows, || {
            let mut actor = program.actor();
            let table = actor.root(source.as_ref().clone()).unwrap();
            move |count, all| actor.call(value, (&table, count, all)).unwrap()
        });
        workload("shared", rows, || {
            let mut actor = program.actor();
            let table = actor.root(Shared::from_arc(source.clone())).unwrap();
            move |count, all| actor.call(shared, (&table, count, all)).unwrap()
        });
    }
    Ok(())
}
