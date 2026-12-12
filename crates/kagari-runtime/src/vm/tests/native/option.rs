use std::sync::Arc;

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::verify::{VerifiedCompactProgram, VerifyError};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{NativeDeclaration, executable::ExecutableModule},
    layout::EnumLayout,
};
use kagari_types::{language::binding, scalar::BuiltinType, ty::Ty};

use crate::{
    code::{Bindings, LinkError, StagedProgram},
    native::{
        binding::{
            Managed, ManagedOutput, NativeEnum, NativeFault, NativeFn, NativeLinkFault,
            NativeNominalSchema, ReferenceType,
        },
        generic::{GenericAdapter, GenericParam, GenericResult},
    },
    vm::{
        Argument, Fault, Limits, Value, Vm,
        dto::types::Dto,
        native::{
            NativeCtx,
            generic::{GenericCtx, GenericOutput},
        },
    },
};

use super::{compile_with, core_native, declaration, function, native_import, param, verify};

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

const OPTIONAL_TEXT: GenericParam =
    GenericParam::exact::<NativeEnum<OptionSchema, (&'static str,)>>();

const PROJECT_PARAMS: &[GenericParam] = &[
    OPTIONAL_TEXT,
    GenericParam::exact::<NativeEnum<OptionSchema, (i32,)>>(),
];

fn project_text<'scope>(
    cx: &mut GenericCtx<'scope, '_>,
) -> Result<GenericOutput<'scope>, NativeFault> {
    let value = cx.arg(0)?;
    let other = cx.arg(1)?;
    // The image also contains Option<(String, bool)> for a different import.
    assert!(matches!(
        cx.enum_variant::<OptionSchema, (Managed<Pair>,)>("Some"),
        Err(NativeFault::Failed(
            "generic Native value has the wrong exact type or output shape"
        ))
    ));
    let some = cx.enum_variant::<OptionSchema, (&'static str,)>("Some")?;
    let number = cx.enum_variant::<OptionSchema, (i32,)>("Some")?;
    let rebuilt = cx
        .with_temp_value(|child| {
            assert!(child.enum_is_variant(&other, &number)?);
            // Both applications have the same tag, but only one authorizes this field.
            assert!(matches!(
                child.enum_is_variant(&value, &number),
                Err(NativeFault::Failed(
                    "generic Native value has the wrong exact type or output shape"
                ))
            ));
            let payload = child.enum_field(&value, &some, 0)?;
            assert!(matches!(
                child.construct_enum(&number, [&payload]),
                Err(NativeFault::Failed(
                    "generic Native value has the wrong exact type or output shape"
                ))
            ));
            child.construct_enum(&some, [&payload]).map(Some)
        })?
        .unwrap();
    assert!(cx.enum_is_variant(&rebuilt, &some)?);
    assert!(!cx.same_reference(&value, &rebuilt)?);
    Ok(GenericOutput::Value(rebuilt))
}

fn declarations(owner: &ModuleIdentity) -> [NativeDeclaration; 4] {
    let maybe = |name: &str, parameter: &str, input: BuiltinType, payload: Ty| {
        let input = Ty::builtin(input);
        declaration(
            native_import(
                owner,
                name,
                vec![],
                vec![input.clone()],
                binding::option(payload),
            ),
            vec![param(parameter, input)],
            vec![],
        )
    };
    let number = Ty::builtin(BuiltinType::I32);
    let text = Ty::builtin(BuiltinType::String);
    let optional_number = binding::option(number.clone());
    let optional_text = binding::option(text.clone());
    [
        maybe("maybe_number", "mode", BuiltinType::I32, number),
        maybe("maybe_text", "present", BuiltinType::Bool, text),
        maybe("maybe_pair", "present", BuiltinType::Bool, Pair::ty()),
        declaration(
            native_import(
                owner,
                "project_text",
                vec![],
                vec![optional_text.clone(), optional_number.clone()],
                optional_text.clone(),
            ),
            vec![
                param("value", optional_text),
                param("number", optional_number),
            ],
            vec![],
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
fn source_free_native_option_uses_checked_boxed_layouts() {
    let cancel = CancellationToken::default();
    let draft = compile_with(URI, SOURCE, provider, &cancel);
    let [number, text, pair, project] = declarations(&draft.modules[draft.root.index()].identity);
    let pair_declaration = pair.declaration.clone();
    let bind = |nested| {
        let mut native = core_native(&cancel);
        native.bind::<MaybeNumber>(number.clone()).unwrap();
        native.bind::<MaybeText>(text.clone()).unwrap();
        native.bind::<MaybePair>(pair.clone()).unwrap();
        native
            .bind_configured(
                project.clone(),
                GenericAdapter::plain(
                    PROJECT_PARAMS,
                    GenericResult::Value(OPTIONAL_TEXT),
                    project_text,
                )
                .with_nominals(nested),
            )
            .unwrap();
        Arc::new(native)
    };

    // An explicit request cannot borrow authority from another import either.
    const UNREACHABLE: &[GenericParam] = &[GenericParam::exact::<
        NativeEnum<OptionSchema, (Managed<Pair>,)>,
    >()];
    let excessive = Bindings {
        native: Some(bind(UNREACHABLE)),
        ..Bindings::default()
    };
    assert_eq!(
        StagedProgram::link_with_bindings(verify(&draft, &cancel), excessive, &cancel).unwrap_err(),
        LinkError::NativeImport {
            declaration: project.declaration.clone(),
            source: NativeLinkFault::Mismatch,
        },
    );
    let native = bind(&[]);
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
    let [number, text, projected] =
        ["number", "text", "projected"].map(|name| function(&verified, name).1);
    let linked = StagedProgram::link_with_bindings(verified, bindings(), &cancel).unwrap();
    let [number, text, projected] =
        [number, text, projected].map(|identity| linked.bind_named(&identity).unwrap());
    let mut vm = Vm::dedicated(linked.image, Limits::default());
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

    for (entry, args, present) in [
        (&text, &[Argument::Scalar(1)][..], true),
        (&text, &[Argument::Scalar(0)][..], false),
        (&projected, &[][..], true),
    ] {
        let Value::Ref(result) = vm.run_named(entry, args, &cancel).unwrap() else {
            panic!("Option<String> must have a boxed result in both variants");
        };
        assert_eq!(result.ty(), &binding::option(string.clone()));
        // SAFETY: execution finished. Only the actor root owns the box, and
        // only the box owns the String allocated by the Native adapter.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        let slot = vm.heap.root_slot(result.root()).unwrap();
        // SAFETY: the rooted box owns its tail and all edges through inspection.
        unsafe {
            assert_eq!(vm.heap.layout_tag(slot).unwrap(), u16::from(!present));
            assert!(vm.heap.scalars(slot).unwrap().is_empty());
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
