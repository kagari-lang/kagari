//! Keep projected dense selections distinct from residual switch edges.
use super::{Function, width};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{
        check_cancel,
        column::{Encoding, Packed},
    },
    diagnostic::BackendCompileError,
};
use kagari_exec::jit::Selection;
use std::{collections::BTreeSet, fmt::Write};

impl Function<'_> {
    pub(super) fn switch(
        &mut self,
        n: usize,
        slot: u32,
        cases: &[(u64, usize)],
        default: usize,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let bits = width(self.carrier(slot)?)?;
        let mut targets = BTreeSet::from([default]);
        writeln!(
            self.ir,
            "  switch i{bits} %v{slot}, label %e{n}_{default} ["
        )
        .unwrap();
        for &(key, target) in cases {
            check_cancel(cancel)?;
            targets.insert(target);
            writeln!(self.ir, "    i{bits} {}, label %e{n}_{target}", key as i64).unwrap();
        }
        writeln!(self.ir, "  ]").unwrap();
        // A projected block has one outgoing tuple per distinct successor,
        // including when nonadjacent keys share a destination.
        for target in targets {
            check_cancel(cancel)?;
            self.edge(n, target);
        }
        Ok(())
    }

    pub(super) fn selection(
        &mut self,
        n: usize,
        table: &Selection,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let [first, second] = table.dst;
        let len = table.values.len();
        let miss = table.default;
        let low = table.low;
        let key = table.slot;
        let read = self.next_id();
        // Modular rebasing maps signed keys across zero to consecutive
        // unsigned offsets. Only a hit defines the selected SSA values.
        writeln!(
            self.ir,
            "  %index{n} = sub i32 %v{key}, {low}
  %hit{n} = icmp ult i32 %index{n}, {len}
  br i1 %hit{n}, label %read{read}, label %e{n}_{miss}
read{read}:
  %offset{n} = zext i32 %index{n} to i64"
        )
        .unwrap();
        match Encoding::choose(&table.values, cancel)? {
            Encoding::Packed(Packed {
                width,
                bits,
                signed,
            }) => {
                writeln!(
                    self.ir,
                    "  %shift{n} = mul i64 %offset{n}, {width}
  %lane{n} = lshr i64 {bits}, %shift{n}"
                )
                .unwrap();
                if width == 32 {
                    writeln!(self.ir, "  %v{first} = trunc i64 %lane{n} to i32").unwrap();
                } else {
                    let ext = if signed { "sext" } else { "zext" };
                    writeln!(
                        self.ir,
                        "  %small{n} = trunc i64 %lane{n} to i{width}
  %v{first} = {ext} i{width} %small{n} to i32"
                    )
                    .unwrap();
                }
            }
            Encoding::Data { byte } => {
                let bits = if byte { 8 } else { 32 };
                let (body, pc) = table.site;
                let array = format!("[{len} x i{bits}]");
                let column = format!("@column_{body}_{pc}");
                write!(self.data, "{column} = internal constant {array} [").unwrap();
                for (i, &value) in table.values.iter().enumerate() {
                    check_cancel(cancel)?;
                    if i != 0 {
                        self.data.push_str(", ");
                    }
                    write!(self.data, "i{bits} {value}").unwrap();
                }
                writeln!(self.data, "], align 4").unwrap();
                writeln!(
                    self.ir,
                    "  %cell{n} = getelementptr {array}, ptr {column}, i64 0, i64 %offset{n}"
                )
                .unwrap();
                if byte {
                    writeln!(
                        self.ir,
                        "  %byte{n} = load i8, ptr %cell{n}
  %v{first} = zext i8 %byte{n} to i32"
                    )
                    .unwrap();
                } else {
                    writeln!(self.ir, "  %v{first} = load i32, ptr %cell{n}").unwrap();
                }
            }
        }
        if first != second {
            writeln!(self.ir, "  %v{second} = add i32 %v{first}, 0").unwrap();
        }
        writeln!(self.ir, "  br label %e{n}_{}", table.target).unwrap();
        Ok(())
    }
}
