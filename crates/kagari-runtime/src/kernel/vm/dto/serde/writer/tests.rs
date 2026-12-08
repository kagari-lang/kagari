use std::{cell::Cell, fmt};

use kagari_base::cancellation::CancellationToken;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use serde::{Serialize, Serializer, ser::SerializeStruct};

use crate::kernel::{
    code::{
        StagedProgram,
        aggregate::FieldTag,
        tests::{empty_product, verify},
    },
    vm::{
        Fault, Vm,
        dto::types::{Conversion, DtoLimits},
    },
};

use super::{Shape, Writer};

struct Formatted<'a>(&'a Cell<usize>);

impl fmt::Display for Formatted<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for _ in 0..4 {
            self.0.set(self.0.get() + 1);
            formatter.write_str("é")?;
        }
        Ok(())
    }
}

impl Serialize for Formatted<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[test]
fn failed_formatting_and_duplicate_fields_bound_effects_before_publish() {
    let cancel = CancellationToken::default();
    let linked = StagedProgram::link(verify(empty_product("serde-limits")), &cancel).unwrap();
    let mut vm = Vm::dedicated(linked.image, Default::default());
    let string = Ty::builtin(BuiltinType::String);
    let calls = Cell::new(0);
    let limits = DtoLimits {
        max_string_bytes: 2,
        ..Default::default()
    };
    vm.with_execution([0, 0], &cancel, |execution| {
        let mut scope = Conversion::new(execution, limits);
        let writer = Writer {
            scope: &mut scope,
            expected: &string,
            depth: 0,
        };
        let failure = Formatted(&calls).serialize(writer);
        assert!(matches!(failure, Err(error) if matches!(error.0, Fault::DtoStringLimit)));
        assert_eq!(calls.get(), 2);
        Ok::<_, Fault>(())
    })
    .unwrap();

    calls.set(0);
    vm.with_execution([0, 0], &cancel, |execution| {
        let mut scope = Conversion::new(execution, limits);
        let writer = Writer {
            scope: &mut scope,
            expected: &string,
            depth: 0,
        };
        let shape = Shape {
            tag: FieldTag::Struct,
            fields: vec![string.clone()],
            names: vec!["value".into()],
            variant: None,
            reports_failure: false,
        };
        let mut record = writer.compound(shape, 2).unwrap();
        record.serialize_field("value", "é").unwrap();
        let failure = record
            .serialize_field("value", &Formatted(&calls))
            .unwrap_err();
        assert!(failure.to_string().contains("duplicate field"));
        assert_eq!(calls.get(), 0);
        Ok::<_, Fault>(())
    })
    .unwrap();
}
