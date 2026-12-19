//! Translate name resolution to exact applications. No lookup on an emitted
//! product can instantiate a template or acquire a new provider capability.
use super::{Links, Scopes, definitions::declaration, invalid};
use crate::bytecode::compact_emit::{EmitError, check_cancel};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::program::{
    CompactProgram, CompactTarget, ConstantOperand, ModuleRef, TypedConstant,
    contract::{Export, ExportTarget, Row},
    sections::{Item, Subject},
};
use kagari_exec::{
    declarations::ConstDef,
    exec_types::{ConcreteFunctionIdentity, PublicItem, inherent::InherentTable},
    exports::TypeExport,
    ids::FunctionRef,
    native_import::foundation::FoundationNative,
};
use kagari_mir::program::VerifiedMirProgram;
use kagari_types::{
    language::constructors::NativeTypeConstructor,
    scalar::BuiltinType,
    ty::{Ty, TyKind, substitution::TypeSubstitution},
    visibility::Visibility,
};
use std::collections::{HashMap, HashSet};

pub(super) fn access(
    mir: &VerifiedMirProgram,
    scopes: &Scopes,
    cancel: &CancellationToken,
) -> Result<HashMap<DefinitionId, Visibility>, EmitError> {
    let mut result = HashMap::new();
    for module in mir.modules() {
        let root = DefinitionId::root(module.identity.clone())
            .map_err(|_| invalid(cancel, "module name"))?;
        for item in &module.abi.named_declarations {
            check_cancel(cancel)?;
            result.insert(
                item.declaration.clone(),
                scopes.resolve(&module.identity, item.visibility),
            );
        }
        for item in &module.abi.public_items {
            check_cancel(cancel)?;
            let simple = match item {
                PublicItem::Type(def) => Some((def.kind.definition_kind(), def.name.as_str())),
                PublicItem::Trait(def) => Some((DefinitionKind::Trait, def.name.as_str())),
                PublicItem::Function(f) => {
                    Some((DefinitionKind::Function, f.signature.name.as_str()))
                }
                _ => None,
            };
            if let Some((kind, name)) = simple {
                result.insert(
                    root.child(kind, name, 0)
                        .map_err(|_| invalid(cancel, "application name"))?,
                    Visibility::Public,
                );
            }
            let (owner, methods) = match item {
                PublicItem::InherentTable(table) => (&table.declaration, &table.methods),
                PublicItem::InterfaceTable(table) => {
                    let Some(id) = table.key.authored() else {
                        continue;
                    };
                    (id, &table.methods)
                }
                _ => continue,
            };
            for method in methods {
                check_cancel(cancel)?;
                result.insert(
                    owner
                        .child(DefinitionKind::Method, &method.signature.name, 0)
                        .map_err(|_| invalid(cancel, "method name"))?,
                    Visibility::Public,
                );
            }
        }
    }
    Ok(result)
}

struct Members<'a> {
    declarations: HashMap<&'a DefinitionId, &'a InherentTable>,
    emitted: HashSet<(Ty, String, Vec<Ty>)>,
}

impl Members<'_> {
    fn project(
        &mut self,
        body: &ConcreteFunctionIdentity,
        target: CompactTarget,
        cancel: &CancellationToken,
    ) -> Result<Option<Export>, EmitError> {
        let id = &body.declaration;
        let Some(table) = id.parent().and_then(|id| self.declarations.get(id)) else {
            return Ok(None);
        };
        let Some(method) = table
            .methods
            .iter()
            .find(|m| Some(m.signature.name.as_str()) == id.name())
        else {
            return Ok(None);
        };
        let Some((receiver_args, arguments)) =
            body.arguments.split_at_checked(table.generic_params.len())
        else {
            return Err(invalid(cancel, "member argument arity"));
        };
        let mut substitution = TypeSubstitution::default();
        for (param, ty) in table.generic_params.iter().zip(receiver_args) {
            substitution.bind(&param.owner, param.position, ty);
        }
        let receiver = substitution
            .apply(&table.for_type, cancel)
            .map_err(|_| invalid(cancel, "member receiver"))?;
        let name = method.signature.name.clone();
        if !self
            .emitted
            .insert((receiver.clone(), name.clone(), arguments.to_vec()))
        {
            return Ok(None);
        }
        let has_receiver = method
            .signature
            .params
            .first()
            .is_some_and(|p| p.name == "self");
        Ok(Some(Export {
            name,
            target: ExportTarget::Member {
                receiver,
                arguments: arguments.to_vec(),
                has_receiver,
                target,
            },
        }))
    }
}

impl Links<'_> {
    pub(super) fn members(
        &self,
        program: &mut CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        for (owner, module) in self.mir.modules().iter().enumerate() {
            let mut members = Members {
                declarations: HashMap::new(),
                emitted: HashSet::new(),
            };
            for item in &module.abi.public_items {
                check_cancel(cancel)?;
                if let PublicItem::InherentTable(table) = item {
                    if declaration(&table.for_type)
                        .is_some_and(|(id, _)| self.access.get(id) != Some(&Visibility::Public))
                    {
                        continue;
                    }
                    members.declarations.insert(&table.declaration, table);
                }
            }
            for function in &module.functions {
                check_cancel(cancel)?;
                let target = CompactTarget::Function(self.function_ref(owner, function.id));
                if let Some(item) = members.project(&function.instance, target, cancel)? {
                    program.modules[owner].exports.push(item)
                }
            }
            if members.declarations.is_empty() {
                continue;
            }
            for (importer, imports) in self.natives.iter().enumerate() {
                for (index, native) in imports.values.iter().enumerate() {
                    check_cancel(cancel)?;
                    if native.binding.module() != &module.identity
                        || FoundationNative::for_id(&native.binding).is_some()
                    {
                        continue;
                    }
                    let target = CompactTarget::Native(Row::new(ModuleRef::new(importer), index));
                    if let Some(item) = members.project(&native.instance, target, cancel)? {
                        program.modules[owner].exports.push(item);
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn exports(
        &self,
        program: &mut CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        let mut labels = Vec::new();
        let mut functions = HashMap::<_, Vec<FunctionRef>>::new();
        let mut types = HashMap::<DefinitionId, Vec<Ty>>::new();
        let mut data = HashMap::new();
        for (owner, module) in self.mir.modules().iter().enumerate() {
            for f in &module.functions {
                check_cancel(cancel)?;
                if f.instance.generated.is_none() {
                    functions
                        .entry(&f.instance.declaration)
                        .or_default()
                        .push(self.function_ref(owner, f.id));
                }
            }
            let product = &mut program.modules[owner];
            for layout in &product.layouts {
                check_cancel(cancel)?;
                if let Some(id) = layout.declaration() {
                    types.entry(id.clone()).or_default().push(layout.ty());
                }
            }
            for view in &product.interfaces {
                check_cancel(cancel)?;
                types
                    .entry(view.interface.declaration.clone())
                    .or_default()
                    .push(Ty::interface(view.interface.clone()));
            }
            let id = ModuleRef::new(owner);
            for (index, slot) in product.statics.iter().enumerate() {
                check_cancel(cancel)?;
                if slot.contract.supplier == module.identity
                    && slot.contract.visibility == Visibility::Public
                {
                    let target = ExportTarget::Static(Row::new(id, index));
                    data.insert(slot.contract.declaration.clone(), target.clone());
                    product.exports.push(Export {
                        name: slot.contract.name.clone(),
                        target,
                    });
                }
            }
            for item in &module.abi.public_items {
                check_cancel(cancel)?;
                if let PublicItem::Function(decl) = item {
                    let signature = &decl.signature;
                    let id = DefinitionId::root(module.identity.clone())
                        .and_then(|root| root.child(DefinitionKind::Function, &signature.name, 0))
                        .map_err(|_| invalid(cancel, "function label"))?;
                    for &function in functions.get(&id).into_iter().flatten() {
                        check_cancel(cancel)?;
                        labels.push(Item {
                            subject: Subject::Function(function),
                            name: signature.name.clone(),
                            attributes: vec![],
                        });
                        for (index, param) in signature.params.iter().enumerate() {
                            check_cancel(cancel)?;
                            labels.push(Item {
                                subject: Subject::Parameter(function, index as u32),
                                name: param.name.clone(),
                                attributes: vec![],
                            });
                        }
                    }
                }
                if let PublicItem::Const(item) = item {
                    let key = DefinitionId::root(module.identity.clone())
                        .and_then(|root| root.child(DefinitionKind::Const, &item.name, 0))
                        .map_err(|_| invalid(cancel, "constant symbol"))?;
                    let value = constant(item)
                        .ok_or_else(|| invalid(cancel, "unrepresentable public constant"))?;
                    let target = ExportTarget::Constant(Row::new(id, product.constants.len()));
                    data.insert(key, target.clone());
                    product.constants.push(value);
                    product.exports.push(Export {
                        name: item.name.clone(),
                        target,
                    });
                }
            }
        }
        program.reflection = (!labels.is_empty()).then_some(labels);
        let source = self.mir.exports();
        if let Some(entry) = &source.entry {
            program.entry = Some(
                *functions
                    .get(entry)
                    .and_then(|items| {
                        items
                            .iter()
                            .find(|f| program.functions[f.index()].identity.arguments.is_empty())
                    })
                    .ok_or_else(|| invalid(cancel, "entry application"))?,
            );
        }
        let mut exposed = HashSet::new();
        for (owner, namespace) in &source.namespaces {
            let index = self.modules[owner];
            for (name, identity) in &namespace.modules {
                check_cancel(cancel)?;
                let id = self.module_ref(identity);
                if exposed.insert(id) {
                    program.modules[id.index()].exports.push(Export {
                        name: "$module".to_string(),
                        target: ExportTarget::Module(id),
                    });
                }
                program.modules[index].exports.push(Export {
                    name: name.clone(),
                    target: ExportTarget::Module(id),
                });
            }
            let exports = &mut program.modules[index].exports;
            for (name, key) in &namespace.data {
                check_cancel(cancel)?;
                // The defining row already exposes its own name. An alias
                // uses that exact constant or static even across packages.
                if key.module() != owner || key.name() != Some(name) {
                    let target = data
                        .get(key)
                        .ok_or_else(|| invalid(cancel, "public data owner"))?;
                    exports.push(Export {
                        name: name.clone(),
                        target: target.clone(),
                    });
                }
            }
            for (name, key) in &namespace.functions {
                check_cancel(cancel)?;
                for id in functions.get(key).into_iter().flatten() {
                    exports.push(Export {
                        name: name.clone(),
                        target: ExportTarget::Function(*id),
                    });
                }
            }
            for (name, source) in &namespace.types {
                check_cancel(cancel)?;
                let mut export = |ty: Ty, inputs: Vec<Ty>| {
                    exports.push(Export {
                        name: name.clone(),
                        target: ExportTarget::Type { ty, inputs },
                    })
                };
                match source {
                    TypeExport::Declaration(id) => {
                        for ty in types.get(id).into_iter().flatten() {
                            check_cancel(cancel)?;
                            let mut inputs = declaration(ty).expect("nominal type").1.to_vec();
                            if let TyKind::Trait(view) = ty.kind() {
                                inputs.extend(view.associated_types.values().cloned());
                            }
                            export(ty.clone(), inputs);
                        }
                        match NativeTypeConstructor::from_definition(id) {
                            Some(NativeTypeConstructor::String) => {
                                export(Ty::builtin(BuiltinType::String), vec![])
                            }
                            Some(NativeTypeConstructor::Range(kind))
                                if NativeTypeConstructor::Range(kind).arity() == 0 =>
                            {
                                export(
                                    Ty::range(Box::new(Ty::builtin(BuiltinType::Unit)), kind),
                                    vec![],
                                )
                            }
                            _ => {}
                        }
                    }
                    TypeExport::Closed(ty) => export(ty.clone(), vec![]),
                    TypeExport::OpenAlias { .. } => {}
                }
            }
        }
        Ok(())
    }
}

// This input is the sealed MIR constant vocabulary. Compact has only the
// typed, bit-exact literal. The textual spelling never reaches its consumer.
fn constant(item: &ConstDef) -> Option<TypedConstant> {
    let TyKind::Builtin(ty) = *item.ty.kind() else {
        return None;
    };
    let text = item.value.splitn(3, ':').nth(2).unwrap_or_default();
    let value = match ty {
        BuiltinType::Unit => ConstantOperand::Unit,
        BuiltinType::Bool => ConstantOperand::Bool(text == "1"),
        BuiltinType::Char => {
            ConstantOperand::Char(char::from_u32(u32::from_str_radix(text, 16).ok()?)?)
        }
        BuiltinType::String => ConstantOperand::Str(text.split_once(':')?.1.to_owned()),
        BuiltinType::I8 | BuiltinType::I16 | BuiltinType::I32 => {
            ConstantOperand::I32(text.parse().ok()?)
        }
        BuiltinType::I64 | BuiltinType::U8 | BuiltinType::U16 | BuiltinType::U32 => {
            ConstantOperand::I64(text.parse().ok()?)
        }
        BuiltinType::U64 => ConstantOperand::U64(text.parse().ok()?),
        BuiltinType::F32 => {
            ConstantOperand::F32(f32::from_bits(u32::from_str_radix(text, 16).ok()?))
        }
        BuiltinType::F64 => {
            ConstantOperand::F64(f64::from_bits(u64::from_str_radix(text, 16).ok()?))
        }
        BuiltinType::Never => return None,
    };
    Some(TypedConstant { ty, value })
}
