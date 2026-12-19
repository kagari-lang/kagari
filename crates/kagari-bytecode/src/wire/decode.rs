//! Resolve references in read order. Forward layout references are materialized
//! only after the owner definitions have been collected for all modules.

mod sections;

use super::{
    Error, SHORT, check_cancel,
    io::{Budget, Input},
    names,
    relocation::Relocation,
    require,
};
use crate::{
    program::{
        CompactFunction, CompactModule, CompactTarget, CompactVTable, ConstantOperand, ModuleRef,
        SwitchCase, SwitchTable, TypedConstant,
        contract::{
            BodyRole, Call, Export, ExportTarget, HostField, Key, Layout, Method, Native, Row,
            ServiceRole, Shape, Static, Table, View,
        },
    },
    word::{CompactOp, MAX_INTERFACE_CONTRACT},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity},
};
use kagari_exec::{
    abi::representation::SlotType,
    declarations::reference::ReferenceAccess,
    decode_limits::MAX_TABLE_RECORDS,
    exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
    layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
    statics::StaticContract,
};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
    variant::VariantShape,
    visibility::Visibility,
};
use std::collections::HashMap;

pub(super) struct Tables {
    pub(super) strings: Vec<String>,
    pub(super) modules: Vec<ModuleIdentity>,
    pub(super) types: Vec<Ty>,
    pub(super) functions: usize,
}

pub(super) struct Reader<'a, 'c, 't> {
    pub(super) input: Input<'a, 'c>,
    tables: &'t Tables,
    map: Relocation<'t>,
}

pub(super) struct ModuleOperands {
    structures: Vec<Ty>,
    enumerations: Vec<Ty>,
}

impl<'a, 'c, 't> Reader<'a, 'c, 't> {
    pub(super) fn new(input: Input<'a, 'c>, tables: &'t Tables, map: Relocation<'t>) -> Self {
        Self { input, tables, map }
    }

    fn finish(self) -> Result<(), Error> {
        self.input.finish()?;
        self.map.finish()
    }

    fn list<T>(
        &mut self,
        max: usize,
        mut f: impl FnMut(&mut Self) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        let n = self.input.count(max)?;
        self.input.budget.owned(n.saturating_mul(size_of::<T>()))?;
        let mut result = Vec::with_capacity(n.min(4096));
        for i in 0..n {
            if i % 256 == 0 {
                check_cancel(self.input.cancel)?;
            }
            result.push(f(self)?);
        }
        Ok(result)
    }

    fn text(&mut self) -> Result<String, Error> {
        let id = self.map.string(self.input.u()?)?;
        let name = self
            .tables
            .strings
            .get(id as usize)
            .ok_or(Error::Invalid("string index"))?;
        self.input.budget.owned(name.len())?;
        Ok(name.clone())
    }

    fn m(&mut self) -> Result<ModuleRef, Error> {
        let id = self.map.module(self.input.u()?)? as usize;
        require(id < self.tables.modules.len(), "module index")?;
        Ok(ModuleRef::new(id))
    }

    fn f(&mut self) -> Result<FunctionRef, Error> {
        let id = self.map.function(self.input.u()?)? as usize;
        require(id < self.tables.functions, "function index")?;
        Ok(FunctionRef::new(id))
    }

    fn ty(&mut self) -> Result<Ty, Error> {
        let id = self.map.ty(self.input.u()?)?;
        self.tables
            .types
            .get(id as usize)
            .cloned()
            .ok_or(Error::Invalid("type index"))
    }

    fn interface(&mut self) -> Result<NominalTy, Error> {
        let ty = self.ty()?;
        let TyKind::Trait(view) = ty.kind() else {
            return Err(Error::Invalid("interface type required"));
        };
        self.input
            .budget
            .owned(view.arguments.len() * 8 + view.associated_types.len() * 64)?;
        Ok(view.clone())
    }

    fn signature(&mut self) -> Result<Signature, Error> {
        let ty = self.ty()?;
        let TyKind::Function { params, result } = ty.kind() else {
            return Err(Error::Invalid("signature type required"));
        };
        self.input.budget.owned(params.len() * size_of::<Ty>())?;
        Ok(Signature {
            params: params.clone(),
            result: *result.clone(),
        })
    }

    fn access(&mut self) -> Result<Visibility, Error> {
        match self.input.b()? {
            0 => Ok(Visibility::Private),
            1 => Ok(Visibility::PublicCrate),
            2 => Ok(Visibility::Public),
            _ => Err(Error::Invalid("access tag")),
        }
    }

    fn row(&mut self) -> Result<Row, Error> {
        Ok(Row {
            owner: self.m()?,
            index: self.input.u()?,
        })
    }

    fn key(&mut self) -> Result<Key, Error> {
        let owner = self.m()?;
        let symbol = self.text()?;
        require(!symbol.is_empty(), "empty key symbol")?;
        Ok(Key {
            owner: self.tables.modules[owner.index()].clone(),
            symbol,
            arguments: self.list(MAX_TABLE_RECORDS, Self::ty)?,
        })
    }

    pub(super) fn entry(&mut self) -> Result<(ConcreteFunctionIdentity, Visibility), Error> {
        let key = self.key()?;
        let declaration = names::definition(&key.owner, DefinitionKind::Function, &key.symbol)?;
        Ok((
            ConcreteFunctionIdentity {
                declaration,
                arguments: key.arguments,
                generated: None,
            },
            self.access()?,
        ))
    }

    fn target(&mut self) -> Result<CompactTarget, Error> {
        if self.input.flag()? {
            Ok(CompactTarget::Native(self.row()?))
        } else {
            Ok(CompactTarget::Function(self.f()?))
        }
    }

    fn constant(&mut self) -> Result<TypedConstant, Error> {
        let ty = self.ty()?;
        let TyKind::Builtin(ty) = *ty.kind() else {
            return Err(Error::Invalid("constant type"));
        };
        let value = match ty {
            BuiltinType::Unit => ConstantOperand::Unit,
            BuiltinType::Bool => ConstantOperand::Bool(self.input.flag()?),
            BuiltinType::I8 => ConstantOperand::I32(i32::from(self.input.b()? as i8)),
            BuiltinType::I16 => {
                ConstantOperand::I32(i32::from(i16::from_le_bytes(self.input.fixed()?)))
            }
            BuiltinType::I32 => ConstantOperand::I32(self.input.w()? as i32),
            BuiltinType::I64 => ConstantOperand::I64(self.input.q()? as i64),
            BuiltinType::U8 => ConstantOperand::I64(self.input.b()?.into()),
            BuiltinType::U16 => {
                ConstantOperand::I64(u16::from_le_bytes(self.input.fixed()?).into())
            }
            BuiltinType::U32 => ConstantOperand::I64(self.input.w()?.into()),
            BuiltinType::U64 => ConstantOperand::U64(self.input.q()?),
            BuiltinType::F32 => ConstantOperand::F32(f32::from_bits(self.input.w()?)),
            BuiltinType::F64 => ConstantOperand::F64(f64::from_bits(self.input.q()?)),
            BuiltinType::Char => ConstantOperand::Char(
                char::from_u32(self.input.w()?).ok_or(Error::Invalid("invalid Char"))?,
            ),
            BuiltinType::String => ConstantOperand::Str(self.text()?),
            BuiltinType::Never => return Err(Error::Invalid("Never constant")),
        };
        Ok(TypedConstant { ty, value })
    }

    fn slot(&mut self) -> Result<SlotType, Error> {
        let cell = self.input.flag()?;
        let ty = self.ty()?;
        Ok(if cell {
            SlotType::Cell(ty)
        } else {
            SlotType::Value(ty)
        })
    }

    pub(super) fn body(
        mut self,
        identity: ConcreteFunctionIdentity,
        access: Visibility,
    ) -> Result<CompactFunction, Error> {
        require(self.input.b()? == 1, "expected body record")?;
        let signature = self.signature()?;
        let role = match self.input.b()? {
            0 => BodyRole::Ordinary,
            1 => BodyRole::Captured,
            2 => BodyRole::Resume,
            3 => BodyRole::Helper,
            4 => BodyRole::Initializer,
            _ => return Err(Error::Invalid("unknown body role")),
        };
        let refs = self.list(SHORT, Self::slot)?;
        let scalars = self.list(SHORT, Self::slot)?;
        let max_out_refs = self.input.short()?;
        let max_out_scalars = self.input.short()?;
        let mut words = Vec::new();
        for i in 0..self.input.word_count()? {
            if i % 256 == 0 {
                check_cancel(self.input.cancel)?;
            }
            words.push(CompactOp(self.input.w()?));
        }
        self.map.words(&mut words, self.input.cancel)?;
        let switches = self.list(SHORT, |reader| {
            Ok(SwitchTable {
                cases: reader.list(MAX_TABLE_RECORDS, |r| {
                    Ok(SwitchCase {
                        choice: r.constant()?,
                        offset: r.input.w()? as i32,
                    })
                })?,
                default: reader.input.w()? as i32,
            })
        })?;
        let interface_calls = self.list(MAX_INTERFACE_CONTRACT as usize + 1, |r| {
            Ok(Call {
                interface: r.interface()?,
                method_slot: r.input.u()?,
            })
        })?;
        self.finish()?;
        Ok(CompactFunction {
            identity,
            access,
            role,
            signature,
            refs,
            scalars,
            max_out_refs,
            max_out_scalars,
            words,
            switches,
            interface_calls,
            debug: Default::default(),
        })
    }

    pub(super) fn module(
        mut self,
        identity: ModuleIdentity,
        dependencies: Vec<ModuleRef>,
    ) -> Result<(CompactModule, ModuleOperands), Error> {
        require(self.input.b()? == 0, "expected module record")?;
        let constants = self.list(MAX_TABLE_RECORDS, Self::constant)?;
        let operands = ModuleOperands {
            structures: self.list(SHORT, Self::ty)?,
            enumerations: self.list(SHORT, Self::ty)?,
        };
        let statics = self.list(SHORT, Self::cell)?;
        let vtables = self.list(SHORT, |r| {
            if r.input.flag()? {
                Ok(CompactVTable::Alias(r.row()?))
            } else {
                Ok(CompactVTable::Definition(Table {
                    access: r.access()?,
                    receiver: r.ty()?,
                    view: r.interface()?,
                    targets: r.list(MAX_TABLE_RECORDS, Self::target)?,
                    parents: r.list(MAX_TABLE_RECORDS, Self::row)?,
                }))
            }
        })?;
        let native_imports = self.list(SHORT, |r| {
            let (instance, access) = r.entry()?;
            let signature = r.signature()?;
            let receiver_access = match r.input.b()? {
                0 => None,
                1 => Some(ReferenceAccess::Shared),
                2 => Some(ReferenceAccess::Mutable),
                _ => return Err(Error::Invalid("Native receiver loan")),
            };
            let callbacks = r.list(MAX_TABLE_RECORDS, Self::target)?;
            let result_adapter = r.input.flag()?.then(|| r.row()).transpose()?;
            Ok(Native {
                instance,
                access,
                signature,
                receiver_access,
                callbacks,
                result_adapter,
            })
        })?;
        let host_fields = self.list(SHORT, |r| {
            let owner = r.ty()?;
            let TyKind::Host(_) = owner.kind() else {
                return Err(Error::Invalid("Host field owner"));
            };
            let binding = r.text()?;
            let ty = r.ty()?;
            let rights = r.input.b()?;
            require((1..=3).contains(&rights), "Host field rights")?;
            Ok(HostField {
                owner,
                binding,
                ty,
                read: rights & 1 != 0,
                write: rights & 2 != 0,
            })
        })?;
        let exports = self.list(MAX_TABLE_RECORDS, Self::export)?;
        let layouts = self.list(MAX_TABLE_RECORDS, Self::layout)?;
        let interfaces = self.list(MAX_TABLE_RECORDS, |r| {
            Ok(View {
                interface: r.interface()?,
                access: r.access()?,
                parents: r.list(MAX_TABLE_RECORDS, Self::interface)?,
                methods: r.list(MAX_TABLE_RECORDS, |r| {
                    Ok(Method {
                        symbol: r.text()?,
                        signature: r.signature()?,
                    })
                })?,
            })
        })?;
        self.finish()?;
        Ok((
            CompactModule {
                realization_of: None,
                identity,
                dependencies,
                layouts,
                interfaces,
                exports,
                structures: vec![],
                enumerations: vec![],
                constants,
                statics,
                vtables,
                native_imports,
                host_fields,
            },
            operands,
        ))
    }

    fn cell(&mut self) -> Result<Static, Error> {
        let key = self.key()?;
        let declaration = names::definition(&key.owner, DefinitionKind::Static, &key.symbol)?;
        let name = declaration
            .name()
            .ok_or(Error::Invalid("static name"))?
            .to_owned();
        let contract = StaticContract {
            declaration,
            supplier: key.owner,
            name,
            visibility: self.access()?,
            mutable: self.input.flag()?,
            ty: self.ty()?,
        };
        let initializer = self.f()?;
        let permitted = self
            .input
            .flag()?
            .then(|| self.list(MAX_TABLE_RECORDS, Self::f))
            .transpose()?;
        Ok(Static {
            contract,
            arguments: key.arguments,
            initializer,
            permitted,
        })
    }

    fn export(&mut self) -> Result<Export, Error> {
        let name = self.text()?;
        let target = match self.input.b()? {
            0 => ExportTarget::Module(self.m()?),
            1 => ExportTarget::Function(self.f()?),
            2 => ExportTarget::Type {
                ty: self.ty()?,
                inputs: self.list(MAX_TABLE_RECORDS, Self::ty)?,
            },
            3 => ExportTarget::Static(self.row()?),
            4 => ExportTarget::Native(self.row()?),
            5 => ExportTarget::Constant(self.row()?),
            6 => ExportTarget::Member {
                receiver: self.ty()?,
                arguments: self.list(MAX_TABLE_RECORDS, Self::ty)?,
                has_receiver: self.input.flag()?,
                target: self.target()?,
            },
            _ => return Err(Error::Invalid("export target")),
        };
        Ok(Export { name, target })
    }

    fn layout(&mut self) -> Result<Layout, Error> {
        let ty = self.ty()?;
        let access = self.access()?;
        let shape = match ty.kind() {
            TyKind::Struct(item) => {
                let fields = self.list(SHORT, |r| {
                    let name = r.text()?;
                    Ok(StructFieldLayout {
                        declaration: names::child(&item.declaration, DefinitionKind::Field, &name)?,
                        name,
                        visibility: r.access()?,
                        mutable: r.input.flag()?,
                        ty: r.ty()?,
                    })
                })?;
                Shape::Structure(StructLayout {
                    declaration: item.declaration.clone(),
                    arguments: item.arguments.clone(),
                    fields,
                })
            }
            TyKind::Enum(item) => {
                let mut units = vec![];
                let variants = self.list(SHORT, |r| {
                    let declaration =
                        names::child(&item.declaration, DefinitionKind::Variant, &r.text()?)?;
                    let tag = r.input.b()?;
                    let payload = r.list(MAX_TABLE_RECORDS, Self::ty)?;
                    let shape = match tag {
                        0 if payload.is_empty() => VariantShape::Positional,
                        1 => VariantShape::Positional,
                        2 => {
                            r.input.budget.owned(payload.len() * size_of::<String>())?;
                            VariantShape::Named((0..payload.len()).map(|i| i.to_string()).collect())
                        }
                        _ => return Err(Error::Invalid("variant shape")),
                    };
                    units.push(tag == 0);
                    Ok(EnumVariantLayout {
                        declaration,
                        payload,
                        shape,
                    })
                })?;
                Shape::Enumeration {
                    layout: EnumLayout {
                        declaration: item.declaration.clone(),
                        arguments: item.arguments.clone(),
                        variants,
                    },
                    units,
                }
            }
            TyKind::Host(_) | TyKind::NativeObject(_) => {
                let binding = self.key()?;
                let role = match self.input.b()? {
                    0 => ServiceRole::Host,
                    1 => ServiceRole::Traced,
                    2 => ServiceRole::Storage,
                    3 => ServiceRole::Future,
                    4 => ServiceRole::Task,
                    _ => return Err(Error::Invalid("unknown service role")),
                };
                Shape::Service { ty, binding, role }
            }
            _ => return Err(Error::Invalid("layout type")),
        };
        Ok(Layout { access, shape })
    }
}

/// Only owner definitions are serialized. The execution operand vectors
/// borrow their logical shape from those definitions after forward resolution.
pub(super) fn resolve_layouts(
    modules: &mut [CompactModule],
    operands: Vec<ModuleOperands>,
    budget: &Budget,
    cancel: &CancellationToken,
) -> Result<(), Error> {
    let mut layouts = HashMap::new();
    for module in modules.iter() {
        for item in &module.layouts {
            check_cancel(cancel)?;
            let bytes = match &item.shape {
                Shape::Structure(def) => {
                    def.fields
                        .iter()
                        .map(|f| f.name.len() + size_of::<StructFieldLayout>())
                        .sum::<usize>()
                        + def.arguments.len() * size_of::<Ty>()
                }
                Shape::Enumeration { layout, .. } => {
                    layout
                        .variants
                        .iter()
                        .map(|v| v.payload.len() * 40 + size_of::<EnumVariantLayout>())
                        .sum::<usize>()
                        + layout.arguments.len() * size_of::<Ty>()
                }
                Shape::Service { .. } => continue,
            };
            require(
                layouts.insert(item.ty(), (&item.shape, bytes)).is_none(),
                "duplicate layout definition",
            )?;
        }
    }
    let mut resolved = Vec::new();
    for pending in operands {
        let mut structs = Vec::new();
        for ty in pending.structures {
            check_cancel(cancel)?;
            let Some((Shape::Structure(item), bytes)) = layouts.get(&ty) else {
                return Err(Error::Invalid("unknown struct operand layout"));
            };
            budget.owned(*bytes)?;
            structs.push(item.clone());
        }
        let mut enums = Vec::new();
        for ty in pending.enumerations {
            check_cancel(cancel)?;
            let Some((Shape::Enumeration { layout, .. }, bytes)) = layouts.get(&ty) else {
                return Err(Error::Invalid("unknown enum operand layout"));
            };
            budget.owned(*bytes)?;
            enums.push(layout.clone());
        }
        resolved.push((structs, enums));
    }
    drop(layouts);
    for (module, (structs, enums)) in modules.iter_mut().zip(resolved) {
        module.structures = structs;
        module.enumerations = enums;
    }
    Ok(())
}
