use crate::{
    function::{MirFunction, MirModule, MirTy},
    instruction::{
        CallTarget, Constant, ConstructionTarget as MirConstruction, Instruction, MirValue,
        OperationResult, RuntimeHelper,
    },
    verify::{
        Context, MirVerificationError, MirVerificationErrorKind as Error, constant_fits,
        suspension::invalid_retained_slot,
    },
};
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    call_contracts::interface::slot_template,
    contracts::{self, ContractError},
    declarations::{FieldDef, TypeDefKind, host::HostFieldRef, native::NativeStorageLayout},
    exec_types::{PublicItem, trait_contract, type_contract},
    native_import::foundation::FoundationNative,
    numeric_exec::NumericSignature,
    operations::{self, BinaryOp, UnaryOp, range_operands_valid},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind, matching::matches_except_projections, validation::types_in_scope},
};
use std::collections::HashSet;

pub(super) fn verify(
    module: &MirModule,
    function: &MirFunction,
    instruction: &Instruction,
    context: Context<'_>,
) -> Result<(), MirVerificationError> {
    let contract = |error| context.error(Error::Contract(error));
    let exact = |value, ty: &Ty, reason| expect_value(function, value, ty, reason, context);
    let value_ty = |value: MirValue| match function.temp_type(value.temp) {
        Some(MirTy::Value(ty)) => Ok(ty),
        _ => Err(invalid_type(context, "expected an ordinary MIR value")),
    };
    // The instruction names a declaration and arguments. Its checked
    // layout supplies the category. Compare the existing register type
    // without allocating a second application for every field access.
    let struct_operand = |value: MirValue, owner: &NominalTy, reason, error| {
        let layout = module
            .structure(owner)
            .ok_or_else(|| context.error(error))?;
        let actual = value_ty(value)?;
        context.expect(value.ty, semantic_representation(actual), reason)?;
        let valid = match actual.kind() {
            TyKind::Struct(item) => !layout.is_value && item == owner,
            TyKind::ValueStruct(item) => layout.is_value && item == owner,
            _ => false,
        };
        if !valid {
            return Err(invalid_type(context, reason));
        }
        Ok(layout)
    };
    let call_dst =
        |dst, result: &Ty| exact_result(function, dst, result, "call destination", context);

    let aggregate = match instruction {
        Instruction::MakeStruct { structure, .. } => Some(structure),
        Instruction::MakeEnum { enumeration, .. }
        | Instruction::TestEnumVariant { enumeration, .. }
        | Instruction::ReadEnumPayload { enumeration, .. } => Some(enumeration),
        Instruction::ReadAggregateField { field, .. }
        | Instruction::WriteAggregateField { field, .. } => Some(&field.owner),
        _ => None,
    };
    if let Some(aggregate) = aggregate
        && (!aggregate.associated_types.is_empty()
            || !types_in_scope(&aggregate.arguments, &[], context.cancel))
    {
        return Err(context.error(Error::InvalidStructInitializer));
    }
    if let Instruction::MakeArray { element, .. } | Instruction::RepeatArray { element, .. } =
        instruction
        && !types_in_scope([element], &[], context.cancel)
    {
        context.check_cancel()?;
        return Err(contract(ContractError::InvalidOperation {
            reason: "invalid array element type",
        }));
    }
    match instruction {
        Instruction::MakeFuture {
            dst,
            function: target,
            arguments,
            future,
        } => {
            let invalid = || context.error(Error::InvalidCall(*target));
            let callee = module.functions.get(target.index()).ok_or_else(invalid)?;
            let TyKind::NativeObject(nominal) = future.kind() else {
                return Err(invalid());
            };
            if nominal.arguments.len() != 1
                || !nominal.associated_types.is_empty()
                || function.semantic.registers.get(&dst.temp.index()) != Some(future)
                || !callee.effects.may_suspend
                || !callee
                    .instance
                    .matches_creation(Some(&function.instance), true)
                || callee.semantic.result.as_ref() != nominal.arguments.first()
                || arguments.len() != callee.params.len()
            {
                return Err(invalid());
            }
            if nominal.declaration.module() == &module.identity
                && type_contract(
                    &module.identity,
                    &module.abi.public_items,
                    &nominal.declaration,
                )
                .is_none_or(|ty| ty.kind != TypeDefKind::NativeStorage(NativeStorageLayout::Future))
            {
                return Err(invalid());
            }
            context.expect(dst.ty, ValueType::HeapObject, "Future destination")?;
            for (index, (argument, parameter)) in arguments.iter().zip(&callee.params).enumerate() {
                context.expect(argument.ty, parameter.ty, "Future capture")?;
                if invalid_retained_slot(argument.ty, callee.semantic.params.get(&index))
                    || !callee.semantic.params.contains_key(&index)
                    || function.temp_type(argument.temp) != callee.local_type(parameter.local)
                {
                    return Err(invalid());
                }
            }
        }
        Instruction::Await { dst, value, future } => {
            let invalid = || {
                contract(ContractError::InvalidOperation {
                    reason: "invalid Future or Task await contract",
                })
            };
            let TyKind::NativeObject(nominal) = future.kind() else {
                return Err(invalid());
            };
            if nominal.arguments.len() != 1
                || !nominal.associated_types.is_empty()
                || function.semantic.registers.get(&value.temp.index()) != Some(future)
            {
                return Err(invalid());
            }
            if nominal.declaration.module() == &module.identity {
                let ty = type_contract(
                    &module.identity,
                    &module.abi.public_items,
                    &nominal.declaration,
                );
                if ty.is_none_or(|ty| {
                    !matches!(
                        ty.kind,
                        TypeDefKind::NativeStorage(
                            NativeStorageLayout::Future | NativeStorageLayout::Task
                        )
                    )
                }) {
                    return Err(invalid());
                }
            }
            // Imported roles are checked in the complete program dependency closure.
            context.expect(value.ty, ValueType::HeapObject, "awaitable")?;
            exact_result(
                function,
                *dst,
                &nominal.arguments[0],
                "await output",
                context,
            )?;
        }
        Instruction::Convert {
            dst,
            src,
            conversion,
        } => {
            let (input, output) = conversion.contract().ok_or_else(|| {
                contract(ContractError::InvalidOperation {
                    reason: "invalid numeric conversion",
                })
            })?;
            exact(*src, &input, "conversion source")?;
            exact(*dst, &output, "conversion destination")?;
        }
        Instruction::Numeric {
            dst,
            operation,
            lhs,
            rhs,
        } => {
            let NumericSignature {
                left,
                right,
                output: result,
            } = operation.contract().ok_or_else(|| {
                contract(ContractError::InvalidOperation {
                    reason: "invalid numeric contract",
                })
            })?;
            exact(*lhs, &left, "numeric input")?;
            exact(*dst, &result, "numeric output")?;
            match (right, rhs) {
                (Some(ty), Some(value)) => exact(*value, &ty, "numeric rhs")?,
                (None, None) => {}
                _ => {
                    return Err(contract(ContractError::InvalidOperation {
                        reason: "numeric arity",
                    }));
                }
            }
        }
        Instruction::LoadConst { dst, constant } => {
            let representation = match constant {
                Constant::Unit => ValueType::Unit,
                Constant::Bool(_) => ValueType::Bool,
                Constant::I32(_) => ValueType::I32,
                Constant::I64(_) => ValueType::I64,
                Constant::U64(_) => ValueType::U64,
                Constant::F32(_) => ValueType::F32,
                Constant::F64(_) => ValueType::F64,
                Constant::Str(_) => ValueType::Str,
                Constant::Char(_) => ValueType::Char,
            };
            context.expect(dst.ty, representation, "constant destination")?;
            if !constant_fits(constant, value_ty(*dst)?) {
                return Err(invalid_type(
                    context,
                    "constant does not fit its exact destination type",
                ));
            }
        }
        Instruction::LoadLocal { dst, local } => {
            context.expect(dst.ty, context.local(function, *local)?, "local load")?
        }
        Instruction::StoreLocal { local, src } => {
            context.expect(src.ty, context.local(function, *local)?, "local store")?
        }
        Instruction::LoadModule { dst, slot } => {
            let slot = module
                .module_slots
                .get(slot.index())
                .ok_or_else(|| context.error(Error::InvalidModuleSlot))?;
            context.expect(
                dst.ty,
                semantic_representation(&slot.contract.ty),
                "module load",
            )?;
            if function.semantic.registers.get(&dst.temp.index()) != Some(&slot.contract.ty) {
                return Err(context.error(Error::InvalidModuleSlot));
            }
        }
        Instruction::StoreModule { slot, src } => {
            let slot = module
                .module_slots
                .get(slot.index())
                .ok_or_else(|| context.error(Error::InvalidModuleSlot))?;
            context.expect(
                src.ty,
                semantic_representation(&slot.contract.ty),
                "module store",
            )?;
            if !slot.contract.mutable
                || function.semantic.registers.get(&src.temp.index()) != Some(&slot.contract.ty)
            {
                return Err(context.error(Error::InvalidModuleSlot));
            }
        }
        Instruction::Move { dst, src } => context.expect(dst.ty, src.ty, "move destination")?,
        Instruction::Unary { dst, op, operand } => {
            contracts::unary_result(*op, operand.ty).map_err(contract)?;
            let input = value_ty(*operand)?;
            if *op == UnaryOp::Neg
                && matches!(input.kind(), TyKind::Builtin(ty) if ty.integer_layout().is_some_and(|(_, signed)| !signed))
            {
                return Err(invalid_type(context, "negation requires a signed operand"));
            }
            exact(*dst, input, "unary destination")?;
        }
        Instruction::Binary { dst, op, lhs, rhs } => {
            context.expect(
                dst.ty,
                contracts::binary_result(*op, lhs.ty, rhs.ty).map_err(contract)?,
                "binary destination",
            )?;
            let left = value_ty(*lhs)?;
            let right = value_ty(*rhs)?;
            match op {
                BinaryOp::Numeric(operation) => {
                    let signature = operation
                        .contract()
                        .ok_or_else(|| invalid_type(context, "invalid numeric binary contract"))?;
                    exact(*lhs, &signature.left, "binary numeric lhs")?;
                    exact(
                        *rhs,
                        signature
                            .right
                            .as_ref()
                            .ok_or_else(|| invalid_type(context, "numeric binary requires rhs"))?,
                        "binary numeric rhs",
                    )?;
                    exact(*dst, &signature.output, "binary numeric result")?;
                }
                BinaryOp::IdentityEq | BinaryOp::IdentityNotEq => {
                    if !operations::object_identity_type(left)
                        || !operations::object_identity_type(right)
                    {
                        return Err(context.error(Error::UnsupportedCall));
                    }
                    exact(*dst, &Ty::builtin(BuiltinType::Bool), "identity result")?;
                }
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => {
                    exact(*rhs, left, "arithmetic rhs")?;
                    exact(*dst, left, "arithmetic result")?;
                }
                _ => {
                    exact(*rhs, left, "comparison rhs")?;
                    exact(*dst, &Ty::builtin(BuiltinType::Bool), "comparison result")?;
                }
            }
        }
        Instruction::Call { dst, callee, args } => match callee {
            CallTarget::Function(target) => {
                let callee = module
                    .functions
                    .get(target.index())
                    .ok_or_else(|| context.error(Error::InvalidCall(*target)))?;
                if callee.effects.may_suspend {
                    return Err(context.error(Error::InvalidCall(*target)));
                }
                if args.len() != callee.params.len() {
                    return Err(context.error(Error::CallArity {
                        expected: callee.params.len(),
                        found: args.len(),
                    }));
                }
                for (arg, param) in args.iter().zip(&callee.params) {
                    context.expect(arg.ty, param.ty, "call argument")?;
                    if function.temp_type(arg.temp) != callee.local_type(param.local) {
                        return Err(context.error(Error::InvalidCall(*target)));
                    }
                }
                let result = callee
                    .semantic
                    .result
                    .as_ref()
                    .ok_or_else(|| context.error(Error::InvalidCall(*target)))?;
                call_dst(*dst, result)?;
            }
            CallTarget::SourceFunction(callee) => {
                if args.len() != callee.params.len() {
                    return Err(context.error(Error::CallArity {
                        expected: callee.params.len(),
                        found: args.len(),
                    }));
                }
                for (arg, param) in args.iter().zip(&callee.params) {
                    context.expect(arg.ty, *param, "source call argument")?;
                }
                context.expect(dst.representation(), callee.return_type, "call dst")?;
            }
            CallTarget::InterfaceMethod(call) => {
                let invalid = || context.error(Error::InvalidInterfaceTable);
                let [receiver, operands @ ..] = args.as_slice() else {
                    return Err(invalid());
                };
                if !matches!(value_ty(*receiver)?.kind(), TyKind::Trait(_)) {
                    return Err(invalid_type(context, "interface receiver"));
                }
                // The linked check has the selected view, including all projected
                // outputs and the exact path from a child to a parent slot.
                if call.interface.declaration.module() == &module.identity {
                    let contract = trait_contract(
                        &module.identity,
                        &module.abi.public_items,
                        &module.abi.trait_contracts,
                        &call.interface.declaration,
                    )
                    .ok_or_else(invalid)?;
                    let template = slot_template(
                        &call.interface,
                        contract,
                        call.method_slot as usize,
                        context.cancel,
                    )
                    .map_err(|_| invalid())?;
                    if operands.len() != template.params.len() {
                        return Err(context.error(Error::CallArity {
                            expected: template.params.len() + 1,
                            found: args.len(),
                        }));
                    }
                    for (arg, param) in operands.iter().zip(&template.params) {
                        let actual = value_ty(*arg)?;
                        if !matches_except_projections(param, actual, context.cancel)
                            .unwrap_or(false)
                        {
                            return Err(invalid_type(context, "interface call argument"));
                        }
                        exact(*arg, actual, "interface call argument")?;
                    }
                    if template.result.contains_projection() {
                        let actual = match *dst {
                            OperationResult::Value(value) => value_ty(value)?,
                            OperationResult::DiscardUnit => &Ty::builtin(BuiltinType::Unit),
                            OperationResult::Diverges => &Ty::builtin(BuiltinType::Never),
                        };
                        if !matches_except_projections(&template.result, actual, context.cancel)
                            .unwrap_or(false)
                        {
                            return Err(invalid_type(context, "interface call result"));
                        }
                        call_dst(*dst, actual)?;
                    } else {
                        call_dst(*dst, &template.result)?;
                    }
                }
            }
            CallTarget::RuntimePrimitive(intrinsic) => {
                contracts::verify_intrinsic(
                    dst.representation(),
                    *intrinsic,
                    &args.iter().map(|v| v.ty).collect::<Vec<_>>(),
                )
                .map_err(contract)?;
            }
            CallTarget::Native(import) => {
                contracts::verify_native_call(
                    dst.representation(),
                    import,
                    &args.iter().map(|v| v.ty).collect::<Vec<_>>(),
                )
                .map_err(contract)?;
                if dst.value().is_none() && FoundationNative::for_id(&import.binding).is_some() {
                    return Err(invalid_type(
                        context,
                        "invalid foundation native call types",
                    ));
                }
                for (arg, param) in args.iter().zip(&import.signature.params) {
                    exact(*arg, param, "native call argument")?;
                }
                call_dst(*dst, &import.signature.result)?;
            }

            CallTarget::Value(_) | CallTarget::RuntimeHelper(RuntimeHelper::DynamicCall) => {
                return Err(context.error(Error::UnsupportedCall));
            }
            CallTarget::Closure {
                value,
                params,
                return_type,
            } => {
                context.expect(value.ty, ValueType::HeapObject, "closure callee")?;
                if args.len() != params.len() {
                    return Err(context.error(Error::CallArity {
                        expected: params.len(),
                        found: args.len(),
                    }));
                }
                for (arg, ty) in args.iter().zip(params) {
                    context.expect(arg.ty, *ty, "closure argument")?;
                }
                let TyKind::Function { params, result } = value_ty(*value)?.kind() else {
                    return Err(invalid_type(
                        context,
                        "closure callee must have a function type",
                    ));
                };
                if params.len() != args.len() || semantic_representation(result) != *return_type {
                    return Err(invalid_type(
                        context,
                        "closure signature does not match its call contract",
                    ));
                }
                for (arg, param) in args.iter().zip(params) {
                    exact(*arg, param, "closure call argument")?;
                }
                call_dst(*dst, result)?;
            }
        },
        Instruction::MakeRange {
            dst,
            start,
            end,
            ty,
        } => {
            context.expect(dst.ty, ValueType::HeapObject, "range destination")?;
            if !range_operands_valid(ty, start.map(|v| v.ty), end.map(|v| v.ty)) {
                return Err(contract(ContractError::InvalidOperation {
                    reason: "invalid range operands",
                }));
            }
        }
        Instruction::RepeatArray {
            dst,
            element,
            value,
            count,
        } => {
            context.expect(dst.ty, ValueType::HeapObject, "repeat array destination")?;
            exact(
                *dst,
                &Ty::array(Box::new(element.clone())),
                "repeat array destination",
            )?;
            exact(*count, &Ty::builtin(BuiltinType::U64), "repeat array count")?;
            exact(*value, element, "repeat array element")?;
        }
        Instruction::MakeArray {
            dst,
            element,
            elements,
        } => {
            exact(
                *dst,
                &Ty::array(Box::new(element.clone())),
                "array destination",
            )?;
            for value in elements {
                context.check_cancel()?;
                exact(*value, element, "array element")?;
            }
        }
        Instruction::MakeTuple { dst, elements } => {
            let TyKind::Tuple(types) = value_ty(*dst)?.kind() else {
                return Err(invalid_type(
                    context,
                    "tuple destination must have a tuple type",
                ));
            };
            if types.len() != elements.len() {
                return Err(invalid_type(context, "tuple initializer arity"));
            }
            for (value, ty) in elements.iter().zip(types) {
                context.check_cancel()?;
                exact(*value, ty, "tuple element")?;
            }
        }
        Instruction::MakeSourceFunction { dst, target } => {
            context.expect(dst.ty, ValueType::HeapObject, "named function destination")?;
            if target.generated.is_some() {
                return Err(invalid_type(context, "expected a named source function"));
            }
        }
        Instruction::MakeClosure {
            dst,
            function: target,
            captures,
        } => {
            context.expect(dst.ty, ValueType::HeapObject, "closure destination")?;
            let callee = module
                .functions
                .get(target.index())
                .ok_or_else(|| context.error(Error::InvalidCall(*target)))?;
            if callee.effects.may_suspend
                || !callee
                    .instance
                    .matches_creation(Some(&function.instance), false)
            {
                return Err(context.error(Error::InvalidCall(*target)));
            }
            if captures.len() > callee.params.len() {
                return Err(context.error(Error::CallArity {
                    expected: callee.params.len(),
                    found: captures.len(),
                }));
            }
            for (capture, param) in captures.iter().zip(&callee.params) {
                context.expect(capture.ty, param.ty, "closure capture")?;
                let source = function.semantic.registers.get(&capture.temp.index());
                if invalid_retained_slot(capture.ty, source)
                    || function.temp_type(capture.temp) != callee.local_type(param.local)
                {
                    return Err(context.error(Error::InvalidCall(*target)));
                }
            }
        }
        Instruction::MakeCell { dst, .. } => {
            context.expect(dst.ty, ValueType::HeapObject, "cell destination")?
        }
        Instruction::ReadCell { cell, .. } | Instruction::WriteCell { cell, .. } => {
            context.expect(cell.ty, ValueType::HeapObject, "cell handle")?
        }
        Instruction::UpcastInterface {
            dst,
            value,
            source,
            target,
        } => {
            exact(
                *dst,
                &Ty::interface(target.clone()),
                "interface destination",
            )?;
            exact(*value, &Ty::interface(source.clone()), "interface receiver")?;
            if !types_in_scope(
                [
                    &Ty::interface(source.clone()),
                    &Ty::interface(target.clone()),
                ],
                &[],
                context.cancel,
            ) {
                return Err(context.error(Error::InvalidInterfaceTable));
            }
        }
        Instruction::MakeInterface {
            dst,
            value,
            target:
                MirConstruction::Declared {
                    implementation,
                    arguments,
                    ..
                },
        } => {
            if !matches!(value_ty(*dst)?.kind(), TyKind::Trait(_)) {
                return Err(context.error(Error::InvalidInterfaceTable));
            }
            let table = module.abi.public_items.iter().find_map(|item| match item {
                PublicItem::InterfaceTable(table) if &table.key == implementation => Some(table),
                _ => None,
            });
            let Some(table) = table else {
                if implementation.module() != &module.identity {
                    // The complete program verifier proves imported table identity,
                    // signature and dependency reachability.
                    return Ok(());
                }
                return Err(context.error(Error::InvalidInterfaceTable));
            };
            let table = table
                .instantiate(arguments, &[])
                .ok_or_else(|| context.error(Error::InvalidInterfaceTable))?;
            // Even local impls can project an output through an imported
            // implementation. The linked check resolves both complete types.
            for (slot, template, reason) in [
                (*value, &table.for_type, "interface receiver"),
                (*dst, &table.trait_type, "interface destination"),
            ] {
                if !template.contains_projection() {
                    exact(slot, template, reason)?;
                    continue;
                }
                let actual = value_ty(slot)?;
                context.expect(slot.ty, semantic_representation(actual), reason)?;
                if !matches_except_projections(template, actual, context.cancel).unwrap_or(false) {
                    context.check_cancel()?;
                    return Err(invalid_type(context, reason));
                }
            }
        }

        Instruction::MakeEnum {
            dst,
            enumeration,
            variant,
            fields,
        } => {
            exact(
                *dst,
                &Ty::enumeration(enumeration.clone()),
                "enum destination",
            )?;
            let variant = module
                .enumerations
                .iter()
                .find(|layout| {
                    layout.declaration == enumeration.declaration
                        && layout.arguments == enumeration.arguments
                })
                .and_then(|layout| layout.variants.get(*variant).cloned())
                .ok_or_else(|| context.error(Error::InvalidEnumInitializer))?;
            if fields.len() != variant.payload.len() {
                return Err(context.error(Error::InvalidEnumInitializer));
            }
            for (value, ty) in fields.iter().zip(&variant.payload) {
                context.check_cancel()?;
                exact(*value, ty, "enum payload")?;
            }
        }
        Instruction::TestEnumVariant {
            dst,
            value,
            enumeration,
            variant,
        } => {
            exact(
                *value,
                &Ty::enumeration(enumeration.clone()),
                "enum pattern value",
            )?;
            exact(*dst, &Ty::builtin(BuiltinType::Bool), "enum pattern result")?;
            module
                .enumerations
                .iter()
                .find(|layout| {
                    layout.declaration == enumeration.declaration
                        && layout.arguments == enumeration.arguments
                })
                .and_then(|layout| layout.variants.get(*variant).cloned())
                .ok_or_else(|| context.error(Error::InvalidEnumInitializer))?;
        }
        Instruction::ReadEnumPayload {
            dst,
            value,
            enumeration,
            variant,
            index,
        } => {
            exact(
                *value,
                &Ty::enumeration(enumeration.clone()),
                "enum pattern value",
            )?;
            let payload = module
                .enumerations
                .iter()
                .find(|layout| {
                    layout.declaration == enumeration.declaration
                        && layout.arguments == enumeration.arguments
                })
                .and_then(|layout| layout.variants.get(*variant).cloned())
                .and_then(|variant| variant.payload.get(*index).cloned())
                .ok_or_else(|| context.error(Error::InvalidEnumInitializer))?;
            exact(*dst, &payload, "enum pattern payload")?;
        }
        Instruction::MakeStruct {
            dst,
            structure,
            fields,
        } => {
            let layout = struct_operand(
                *dst,
                structure,
                "struct destination",
                Error::InvalidStructInitializer,
            )?;
            if fields.len() != layout.fields.len() {
                return Err(context.error(Error::InvalidStructInitializer));
            }
            let mut seen = HashSet::new();
            for field in fields {
                context.check_cancel()?;
                let target = layout
                    .fields
                    .get(field.slot)
                    .ok_or_else(|| context.error(Error::InvalidStructInitializer))?;
                if !seen.insert(field.slot) {
                    return Err(context.error(Error::InvalidStructInitializer));
                }
                exact(field.value, &target.ty, "struct field initializer")?;
            }
        }
        Instruction::ReadAggregateField { dst, base, field } => {
            let layout = struct_operand(*base, &field.owner, "field base", Error::InvalidField)?;
            let target = layout
                .fields
                .get(field.slot)
                .ok_or_else(|| context.error(Error::InvalidField))?;
            exact(*dst, &target.ty, "field read")?;
        }
        Instruction::WriteAggregateField { base, field, value } => {
            let layout = struct_operand(*base, &field.owner, "field base", Error::InvalidField)?;
            let target = layout
                .fields
                .get(field.slot)
                .ok_or_else(|| context.error(Error::InvalidField))?;
            if !target.mutable {
                return Err(context.error(Error::ReadOnlyField));
            }
            exact(*value, &target.ty, "field write")?;
        }
        Instruction::ReadAggregateIndex { base, index, dst }
        | Instruction::WriteAggregateIndex {
            base,
            index,
            value: dst,
        } => {
            if !matches!(value_ty(*index)?.kind(), TyKind::Builtin(ty) if ty.integer_layout().is_some())
            {
                return Err(invalid_type(context, "aggregate index must be an integer"));
            }
            match value_ty(*base)?.kind() {
                TyKind::Array(element) => exact(*dst, element, "array indexed value")?,
                // Heterogeneous tuple reads are checked against the SSA index definition.
                TyKind::Tuple(_)
                    if matches!(instruction, Instruction::ReadAggregateIndex { .. }) => {}
                TyKind::Tuple(_) => {
                    return Err(invalid_type(
                        context,
                        "tuple update must produce a new SSA value",
                    ));
                }
                _ => return Err(invalid_type(context, "invalid indexed aggregate")),
            }
        }
        Instruction::HostGetField {
            dst,
            receiver,
            field,
        } => {
            let field = resolve_host_field(module, function, *receiver, field, context)?;
            if !field.host_policy.is_some_and(|policy| policy.readable) {
                return Err(context.error(Error::InvalidField));
            }
            verify_host_field_value(function, *dst, field, context)?;
        }
        Instruction::HostSetField {
            receiver,
            field,
            value,
        } => {
            let field = resolve_host_field(module, function, *receiver, field, context)?;
            if !field.mutable {
                return Err(context.error(Error::ReadOnlyField));
            }
            verify_host_field_value(function, *value, field, context)?;
        }
    }
    Ok(())
}

fn resolve_host_field<'m>(
    module: &'m MirModule,
    function: &MirFunction,
    receiver: MirValue,
    field: &HostFieldRef,
    context: Context<'_>,
) -> Result<&'m FieldDef, MirVerificationError> {
    let owner = field.owner();
    if !matches!(function.temp_type(receiver.temp), Some(MirTy::Value(ty))
        if matches!(ty.kind(), TyKind::Host(host) if host.arguments.is_empty() && &host.declaration == owner))
    {
        return Err(context.error(Error::InvalidHostInterface));
    }
    let schema = module
        .external_types
        .iter()
        .find(|schema| &schema.declaration == owner)
        .ok_or_else(|| context.error(Error::InvalidHostInterface))?;
    let definition = field
        .resolve(schema)
        .map_err(|_| context.error(Error::InvalidField))?;
    if !definition
        .visibility
        .allows(owner.module(), &module.identity)
    {
        return Err(context.error(Error::InvalidField));
    }
    Ok(definition)
}

fn verify_host_field_value(
    function: &MirFunction,
    value: MirValue,
    field: &FieldDef,
    context: Context<'_>,
) -> Result<(), MirVerificationError> {
    if function.temp_type(value.temp) != Some(MirTy::Value(&field.ty)) {
        return Err(
            context.error(Error::Contract(ContractError::InvalidOperation {
                reason: "Host field value has incompatible semantic type",
            })),
        );
    }
    Ok(())
}

pub(super) fn expect_value(
    function: &MirFunction,
    value: MirValue,
    expected: &Ty,
    reason: &'static str,
    context: Context<'_>,
) -> Result<(), MirVerificationError> {
    context.expect(value.ty, semantic_representation(expected), reason)?;
    if function.temp_type(value.temp) != Some(MirTy::Value(expected)) {
        return Err(invalid_type(context, reason));
    }
    Ok(())
}

fn exact_result(
    function: &MirFunction,
    dst: OperationResult,
    result: &Ty,
    reason: &'static str,
    context: Context<'_>,
) -> Result<(), MirVerificationError> {
    if let Some(value) = dst.value() {
        expect_value(function, value, result, reason, context)
    } else {
        context.expect(
            dst.representation(),
            semantic_representation(result),
            reason,
        )
    }
}

pub(super) fn invalid_type(context: Context<'_>, reason: &'static str) -> MirVerificationError {
    context.error(Error::Contract(ContractError::InvalidOperation { reason }))
}
