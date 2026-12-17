use std::sync::Arc;

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::verify::{VerifiedCompactProgram, VerifyError};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{NativeDeclaration, executable::ExecutableModule},
    layout::EnumLayout,
};
use kagari_source::source::SourceFile;
use kagari_types::{language::binding, scalar::BuiltinType, ty::Ty};

use crate::{
    code::{Bindings, LinkError, StagedProgram},
    native::binding::{
        Managed, ManagedOutput, NativeEnum, NativeFault, NativeFn, NativeLinkFault,
        NativeNominalSchema, NativeRef, NativeStruct, ReferenceType, typed,
    },
    vm::{
        Argument, Fault, RuntimeLimits, Value, Vm,
        dto::types::Dto,
        native::{NativeCtx, enumeration::NativeEnumVariant},
    },
};

use super::{compile_file, core_native, declaration, function, native_import, param, verify};

const URI: &str = "compact-kernel-native-option.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-native-option.kgr");

struct MaybeNumber;

impl NativeFn for MaybeNumber {
    type Args = (i32,);
    type Output = Option<i32>;

    fn call(cx: &mut NativeCtx<'_, '_>, (mode,): Self::Args) -> Result<Self::Output, NativeFault> {
        if mode == 2 {
            cx.cancel().cancel();
        }
        Ok((mode != 0).then_some(42))
    }
}

struct MaybeText;

impl NativeFn for MaybeText {
    type Args = (bool,);
    type Output = Option<String>;

    fn call(
        _: &mut NativeCtx<'_, '_>,
        (present,): Self::Args,
    ) -> Result<Self::Output, NativeFault> {
        Ok(present.then(|| "native payload".to_owned()))
    }
}

type Pair = Dto<(String, bool)>;

struct MaybePair;

impl NativeFn for MaybePair {
    type Args = (bool,);
    type Output = Option<ManagedOutput<Pair>>;

    fn call(
        cx: &mut NativeCtx<'_, '_>,
        (present,): Self::Args,
    ) -> Result<Self::Output, NativeFault> {
        present
            .then(|| cx.encode_dto(("pair payload".to_owned(), true)))
            .transpose()
    }
}

struct OptionSchema;

impl NativeNominalSchema for OptionSchema {
    const PACKAGE: &'static str = "kagari-core";
    const MODULE: &'static [&'static str] = &["option"];
    const NAME: &'static str = "Option";
}

struct Batch;

impl NativeNominalSchema for Batch {
    const PACKAGE: &'static str = "native-option-test";
    const MODULE: &'static [&'static str] = &[];
    const NAME: &'static str = "Batch";
}

type OptionalText = NativeEnum<OptionSchema, (&'static str,)>;
type OptionalNumber = NativeEnum<OptionSchema, (i32,)>;

type Flag = NativeEnum<OptionSchema, (bool,)>;
type NestedFlag = NativeEnum<OptionSchema, (Managed<Flag>,)>;

struct ProjectFlag;

impl NativeFn for ProjectFlag {
    type Args = (Managed<NestedFlag>,);
    type Output = Option<ManagedOutput<NestedFlag>>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (state,): (NativeRef<'call, Managed<NestedFlag>>,),
    ) -> Result<Self::Output, NativeFault> {
        let some = NativeEnumVariant::new::<OptionSchema>("Some");
        let child = cx.enum_field(&state, &some, 0)?;
        cx.construct_enum(&some, [child]).map(Some)
    }
}

struct ProjectText;

impl NativeFn for ProjectText {
    type Args = (
        Managed<OptionalText>,
        Managed<OptionalNumber>,
        Managed<NativeEnum<Batch>>,
    );
    type Output = ManagedOutput<OptionalText>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (text, number, batch): (
            NativeRef<'call, Managed<OptionalText>>,
            NativeRef<'call, Managed<OptionalNumber>>,
            NativeRef<'call, Managed<NativeEnum<Batch>>>,
        ),
    ) -> Result<Self::Output, NativeFault> {
        let some = NativeEnumVariant::new::<OptionSchema>("Some");
        let items = NativeEnumVariant::new::<Batch>("Items");
        assert!(cx.enum_is_variant(&batch, &items)?);
        assert!(matches!(
            cx.enum_is_variant(&text, &items),
            Err(NativeFault::Failed(
                "Native enum variant belongs to a different declaration"
            ))
        ));
        let value: i32 = cx.enum_scalar_field(&number, &some, 0)?;
        assert_eq!(value, 42);
        // Both applications have the same tag, but not the same payload type.
        let payload = cx.enum_field(&text, &some, 0)?;
        assert!(matches!(
            cx.construct_enum::<OptionSchema, (i32,), _>(&some, [payload]),
            Err(NativeFault::Execution(error)) if matches!(error.fault, Fault::InvalidAggregateLayout)
        ));
        let payload = cx.enum_field(&text, &some, 0)?;
        cx.construct_enum(&some, [payload])
    }
}

struct Metadata;

impl NativeNominalSchema for Metadata {
    const PACKAGE: &'static str = Batch::PACKAGE;
    const MODULE: &'static [&'static str] = Batch::MODULE;
    const NAME: &'static str = "Metadata";
}

type Record = NativeStruct<Metadata>;
type OptionalRecord = NativeEnum<OptionSchema, (Managed<Record>,)>;

struct WrapMetadata;

impl NativeFn for WrapMetadata {
    type Args = (Managed<Record>,);
    type Output = Option<ManagedOutput<Record>>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (record,): (NativeRef<'call, Managed<Record>>,),
    ) -> Result<Self::Output, NativeFault> {
        cx.return_reference(&record).map(Some)
    }
}

struct ProjectMetadata;

impl NativeFn for ProjectMetadata {
    type Args = (Managed<OptionalRecord>, Managed<OptionalRecord>);
    type Output = ManagedOutput<OptionalRecord>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (record, absent): (
            NativeRef<'call, Managed<OptionalRecord>>,
            NativeRef<'call, Managed<OptionalRecord>>,
        ),
    ) -> Result<Self::Output, NativeFault> {
        let some = NativeEnumVariant::new::<OptionSchema>("Some");
        assert!(cx.enum_is_variant(&record, &some)?);
        assert!(!cx.enum_is_variant(&absent, &some)?);
        assert!(matches!(cx.enum_field(&absent, &some, 1),
            Err(NativeFault::Execution(error)) if matches!(error.fault, Fault::WrongEnumVariant { expected: 0, actual: 1 })));
        let value = cx.enum_field(&record, &some, 0)?;
        cx.construct_enum(&some, [value])
    }
}

fn declarations(owner: &ModuleIdentity) -> [NativeDeclaration; 7] {
    let maybe = |name: &str, parameter: &str, input: BuiltinType, payload: Ty| {
        let input = Ty::builtin(input);
        declaration(
            native_import(owner, name, vec![input.clone()], binding::option(payload)),
            vec![param(parameter, input)],
        )
    };
    let number = Ty::builtin(BuiltinType::I32);
    let text = Ty::builtin(BuiltinType::String);
    let optional_number = binding::option(number.clone());
    let optional_text = binding::option(text.clone());
    let batch = NativeEnum::<Batch>::ty();
    let record = Record::ty();
    let optional_record = OptionalRecord::ty();
    [
        maybe("maybe_number", "mode", BuiltinType::I32, number),
        maybe("maybe_text", "present", BuiltinType::Bool, text),
        maybe("maybe_pair", "present", BuiltinType::Bool, Pair::ty()),
        declaration(
            native_import(
                owner,
                "project_text",
                vec![
                    optional_text.clone(),
                    optional_number.clone(),
                    batch.clone(),
                ],
                optional_text.clone(),
            ),
            vec![
                param("value", optional_text),
                param("number", optional_number),
                param("batch", batch),
            ],
        ),
        declaration(
            native_import(
                owner,
                "wrap_metadata",
                vec![record.clone()],
                optional_record.clone(),
            ),
            vec![param("value", record)],
        ),
        declaration(
            native_import(
                owner,
                "project_metadata",
                vec![optional_record.clone(); 2],
                optional_record.clone(),
            ),
            vec![
                param("value", optional_record.clone()),
                param("absent", optional_record),
            ],
        ),
        declaration(
            native_import(
                owner,
                "project_flag",
                vec![NestedFlag::ty()],
                binding::option(NestedFlag::ty()),
            ),
            vec![param("value", NestedFlag::ty())],
        ),
    ]
}

fn provider(identity: ModuleIdentity) -> ExecutableModule {
    ExecutableModule {
        native_declarations: declarations(&identity).into(),
        identity,
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

#[test]
fn source_free_native_option_uses_checked_scalar_and_reference_layouts() {
    let cancel = CancellationToken::default();
    let owner = ModuleIdentity::new(Batch::PACKAGE, Batch::MODULE).unwrap();
    let file = SourceFile::new_in_module(URI, SOURCE, owner).unwrap();
    let draft = compile_file(file, provider, &cancel);
    let root = &draft.modules[draft.root.index()];
    let [
        number,
        text,
        pair,
        project,
        wrap,
        project_record,
        project_flag,
    ] = declarations(&root.identity);
    let pair_declaration = pair.declaration.clone();
    let native = {
        let mut native = core_native(&cancel);
        native
            .bind_operation(number, typed::<MaybeNumber>())
            .unwrap();
        native.bind_operation(text, typed::<MaybeText>()).unwrap();
        native.bind_operation(pair, typed::<MaybePair>()).unwrap();
        native
            .bind_operation(project, typed::<ProjectText>())
            .unwrap();
        native
            .bind_operation(wrap, typed::<WrapMetadata>())
            .unwrap();
        native
            .bind_operation(project_record, typed::<ProjectMetadata>())
            .unwrap();
        native
            .bind_operation(project_flag, typed::<ProjectFlag>())
            .unwrap();
        Arc::new(native)
    };

    let bindings = || Bindings {
        native: Some(native.clone()),
        ..Bindings::default()
    };

    let option = binding::option_declaration();
    let string = Ty::builtin(BuiltinType::String);
    let pair = Pair::ty();
    let is_pair_layout =
        |layout: &EnumLayout| layout.declaration == option && layout.arguments == [pair.clone()];
    let mut missing = draft.clone();
    for module in &mut missing.modules {
        // Core constructs Option<String> itself. Only this fixture's pass-through
        // pair application can be removed without invalidating aggregate bytecode.
        for layout in module
            .enumerations
            .iter_mut()
            .filter(|layout| is_pair_layout(layout))
        {
            let other = Ty::builtin(BuiltinType::I64);
            layout.arguments[0] = other.clone();
            layout.variants[0].payload[0] = other;
        }
    }
    assert_eq!(
        StagedProgram::link_with_bindings(verify(&missing, &cancel), bindings(), &cancel)
            .unwrap_err(),
        LinkError::NativeImport {
            declaration: pair_declaration,
            source: NativeLinkFault::Missing,
        },
    );

    let mut forged = draft.clone();
    for module in &mut forged.modules {
        for layout in module
            .enumerations
            .iter_mut()
            .filter(|layout| is_pair_layout(layout))
        {
            layout.variants[0].payload[0] = Ty::builtin(BuiltinType::I32);
        }
    }
    assert!(matches!(
        VerifiedCompactProgram::new(forged, &cancel),
        Err(VerifyError::InvalidProduct(
            "enum layout ABI" | "foreign layout ABI"
        )),
    ));

    let verified = verify(&draft, &cancel);
    let [number, text, projected, roundtrip] =
        ["number", "text", "projected", "roundtrip"].map(|name| function(&verified, name).1);
    let linked = StagedProgram::link_with_bindings(verified, bindings(), &cancel).unwrap();
    let [number, text, projected, roundtrip] =
        [number, text, projected, roundtrip].map(|identity| linked.bind_named(&identity).unwrap());
    let mut vm = Vm::dedicated(linked.image, RuntimeLimits::default());
    let cancelled = CancellationToken::default();
    let result = vm.run_named(&number, &[Argument::Scalar(2)], &cancelled);
    if EXECUTION_CANCELLATION {
        assert!(matches!(result, Err(error) if matches!(error.fault, Fault::Cancelled)));
    } else {
        assert!(matches!(result, Ok(Value::Scalar(42))));
    }
    assert!(cancelled.check().is_err());
    for (mode, expected) in [(1, 42), (0, -1_i64 as u64)] {
        assert!(matches!(
            vm.run_named(&number, &[Argument::Scalar(mode)], &cancel),
            Ok(Value::Scalar(value)) if value == expected
        ));
    }

    if cfg!(target_pointer_width = "64") {
        assert_eq!(
            vm.heap.live_bytes(),
            0,
            "neither scalar variant needs a box"
        );
    }

    vm.heap.set_min_gc_threshold(1);
    assert!(matches!(
        vm.run_named(&roundtrip, &[], &cancel).unwrap(),
        Value::Scalar(17)
    ));

    for (entry, args, present) in [
        (&text, &[Argument::Scalar(1)][..], true),
        (&text, &[Argument::Scalar(0)][..], false),
        (&projected, &[][..], true),
    ] {
        let Value::Ref(result) = vm.run_named(entry, args, &cancel).unwrap() else {
            panic!("Option<String> must use the managed result bank");
        };
        assert_eq!(result.ty(), &binding::option(string.clone()));
        // SAFETY: execution finished. The actor root keeps the Option
        // and any String payload alive across collection.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        let slot = vm.heap.root_slot(result.root()).unwrap();
        assert_eq!(
            slot.is_inline(),
            !present && cfg!(target_pointer_width = "64")
        );
        // SAFETY: the rooted value retains its payload through inspection.
        unsafe {
            assert_eq!(vm.heap.layout_tag(slot).unwrap(), u16::from(!present));
            assert!(vm.heap.value_scalars(slot, &mut 0).unwrap().is_empty());
            let refs = vm.heap.refs(slot).unwrap();
            if present {
                let [payload] = refs else {
                    panic!("Some<String> needs exactly one traced edge");
                };
                assert_eq!(vm.heap.string(*payload).unwrap(), "native payload");
            } else {
                assert!(refs.is_empty());
            }
        }
    }
}
