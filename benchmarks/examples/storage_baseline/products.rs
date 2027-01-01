use std::fmt::Write;

use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_exec::heap::ArrayKind;

pub(super) const WIDTHS: [usize; 5] = [2, 3, 4, 16, 17];

pub(super) fn source() -> String {
    let mut text = String::from(include_str!("controls.kgr"));
    for width in WIDTHS {
        writeln!(text, "\nvalue struct Row{width} {{").unwrap();
        for field in 0..width {
            writeln!(text, "    val f{field}: i32,").unwrap();
        }
        writeln!(
            text,
            "}}\n\npub fn product{width}(n: i32) -> i32 {{
    val values: Vec<Row{width}> = Vec::with_capacity(n as u64);
    var i = 0;
    while i < n {{
        val x = i % 97;
        values.push(Row{width} {{"
        )
        .unwrap();
        for field in 0..width {
            writeln!(text, "            f{field}: x + {field},").unwrap();
        }
        writeln!(
            text,
            "        }});
        i += 1;
    }}
    var sum = 0;
    i = 0;
    while i < n {{
        val row = values[i as u64];"
        )
        .unwrap();
        for field in 0..width {
            writeln!(text, "        sum += row.f{field};").unwrap();
        }
        writeln!(
            text,
            "        i += 1;
    }}
    sum
}}"
        )
        .unwrap();
    }
    text
}

pub(super) fn verify(program: &VerifiedCompactProgram) {
    for width in WIDTHS {
        let name = format!("Row{width}");
        let row = program
            .program()
            .modules
            .iter()
            .flat_map(|m| &m.layouts)
            .filter_map(|l| l.structure())
            .find(|r| r.name() == Some(name.as_str()))
            .unwrap();
        assert!(row.is_value);
        let layout = program
            .storage_layouts()
            .product_for(&row.application())
            .unwrap();
        assert_eq!(layout.stride(), 4 * width);
        assert!(
            layout
                .scalar_fields()
                .unwrap()
                .eq((0..width).map(|i| (4 * i, ArrayKind::I32)))
        );
    }
}
