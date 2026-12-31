//! Decode type references in read order. The executable catalog resolves
//! aggregate operands after collecting their owner definitions.

mod patch;
mod sections;

use super::{
    COUNT, Error, SHORT, check_cancel,
    io::{Input, read_list, reserve},
    names,
    relocation::Relocation,
    require,
};
use crate::{
    patch::Part,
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
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    abi::representation::SlotType,
    declarations::reference::ReferenceAccess,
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
use std::sync::Arc;

/// Absence on the wire is lossless; dropping a supplied map is not.
pub(crate) enum DebugSection {
    Complete,
    Discarded,
    Deferred(DeferredDebug),
}

/// Immutable F6 inputs in the original graph's index space. No executable
/// tables, source text or mutable expansion balance survive in the attachment.
#[derive(Debug)]
pub(crate) struct DeferredDebug {
    payload: Vec<u8>,
    strings: Vec<Arc<str>>,
    functions: usize,
    allowance: usize,
}

pub(super) struct Tables {
    pub(super) strings: Vec<Arc<str>>,
    pub(super) modules: Vec<ModuleIdentity>,
    pub(super) types: Vec<Ty>,
    pub(super) functions: usize,
}

pub(super) struct Reader<'a, 'c, 't> {
    pub(super) input: Input<'a, 'c>,
    tables: &'t Tables,
    map: Relocation<'t>,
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
        read_list(n, self.input.cancel, || f(self))
    }

    fn text(&mut self) -> Result<String, Error> {
        let name = self.string()?;
        self.input.budget.owned(name.len())?;
        Ok(name.to_string())
    }

    fn string(&mut self) -> Result<&'t Arc<str>, Error> {
        let id = self.map.string(self.input.u()?)?;
        self.tables
            .strings
            .get(id as usize)
            .ok_or(Error::Invalid("string index"))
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

    fn borrowed_ty(&mut self) -> Result<&'t Ty, Error> {
        let id = self.map.ty(self.input.u()?)?;
        self.tables
            .types
            .get(id as usize)
            .ok_or(Error::Invalid("type index"))
    }

    fn ty(&mut self) -> Result<Ty, Error> {
        self.borrowed_ty().cloned()
    }

    fn interface(&mut self) -> Result<NominalTy, Error> {
        let ty = self.borrowed_ty()?;
        let TyKind::Trait(view) = ty.kind() else {
            return Err(Error::Invalid("interface type required"));
        };
        self.input
            .budget
            .owned(view.arguments.len() * 8 + view.associated_types.len() * 64)?;
        Ok(view.clone())
    }

    fn signature(&mut self) -> Result<Signature, Error> {
        let ty = self.borrowed_ty()?;
        let TyKind::Function { params, result } = ty.kind() else {
            return Err(Error::Invalid("signature type required"));
        };
        self.input.budget.owned(params.len() * size_of::<Ty>())?;
        Ok(Signature {
            params: params.clone(),
            result: result.as_ref().clone(),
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

    fn declaration(&mut self, kind: DefinitionKind) -> Result<(DefinitionId, Vec<Ty>), Error> {
        let owner = self.m()?;
        let symbol = self.string()?;
        require(!symbol.is_empty(), "empty key symbol")?;
        self.input.budget.owned(symbol.len())?;
        let declaration = names::definition(&self.tables.modules[owner.index()], kind, symbol)?;
        Ok((declaration, self.list(COUNT, Self::ty)?))
    }

    fn key(&mut self) -> Result<Key, Error> {
        let owner = self.m()?;
        let symbol = self.text()?;
        require(!symbol.is_empty(), "empty key symbol")?;
        Ok(Key {
            owner: self.tables.modules[owner.index()].clone(),
            symbol,
            arguments: self.list(COUNT, Self::ty)?,
        })
    }

    pub(super) fn entry(&mut self) -> Result<(ConcreteFunctionIdentity, Visibility), Error> {
        Ok((self.callable()?, self.access()?))
    }

    fn callable(&mut self) -> Result<ConcreteFunctionIdentity, Error> {
        let (declaration, arguments) = self.declaration(DefinitionKind::Function)?;
        Ok(ConcreteFunctionIdentity {
            declaration,
            arguments,
            generated: None,
        })
    }

    fn target(&mut self) -> Result<CompactTarget, Error> {
        if self.input.flag()? {
            Ok(CompactTarget::Native(self.row()?))
        } else {
            Ok(CompactTarget::Function(self.f()?))
        }
    }

    fn constant(&mut self) -> Result<TypedConstant, Error> {
        let ty = self.borrowed_ty()?;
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
            BuiltinType::String => ConstantOperand::Str(self.string()?.clone()),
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
        let body = self.payload(identity, access)?;
        self.finish()?;
        Ok(body)
    }

    fn payload(
        &mut self,
        identity: ConcreteFunctionIdentity,
        access: Visibility,
    ) -> Result<CompactFunction, Error> {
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
        let count = self.input.word_count()?;
        let mut words = Vec::new();
        reserve(&mut words, count)?;
        for i in 0..count {
            if i % 256 == 0 {
                check_cancel(self.input.cancel)?;
            }
            words.push(CompactOp(self.input.w()?));
        }
        self.map.words(&mut words, self.input.cancel)?;
        let switches = self.list(SHORT, |reader| {
            Ok(SwitchTable {
                cases: reader.list(COUNT, |r| {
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
    ) -> Result<CompactModule, Error> {
        require(self.input.b()? == 0, "expected module record")?;
        let module = self.module_rows(identity, dependencies, None)?;
        self.finish()?;
        Ok(module)
    }

    fn module_rows(
        &mut self,
        identity: ModuleIdentity,
        dependencies: Vec<ModuleRef>,
        mut part: Option<&mut Part>,
    ) -> Result<CompactModule, Error> {
        let constants = self.list(COUNT, Self::constant)?;
        if let Some(part) = part.as_deref_mut() {
            part.public_constants = self.list(COUNT, Self::text)?;
        }
        let structures = self.list(SHORT, Self::ty)?;
        let enumerations = self.list(SHORT, Self::ty)?;
        if let Some(part) = part.as_deref_mut() {
            part.cell_refs = self.list(SHORT, Self::key)?;
        }
        let statics = self.list(SHORT, Self::cell)?;
        if let Some(part) = part.as_deref_mut() {
            part.row_refs = self.list(SHORT, |r| Ok((r.ty()?, r.ty()?)))?;
        }
        let vtables = self.list(SHORT, |r| {
            if part.is_none() && r.input.flag()? {
                Ok(CompactVTable::Alias(r.row()?))
            } else {
                Ok(CompactVTable::Definition(Table {
                    access: r.access()?,
                    receiver: r.ty()?,
                    view: r.interface()?,
                    targets: r.list(COUNT, Self::target)?,
                    parents: r.list(COUNT, Self::row)?,
                }))
            }
        })?;
        if let Some(part) = part {
            part.import_refs = self.list(SHORT, Self::callable)?;
        }
        let native_imports = self.list(SHORT, |r| {
            let (instance, access) = r.entry()?;
            let signature = r.signature()?;
            let receiver_access = match r.input.b()? {
                0 => None,
                1 => Some(ReferenceAccess::Shared),
                2 => Some(ReferenceAccess::Mutable),
                _ => return Err(Error::Invalid("Native receiver loan")),
            };
            let callbacks = r.list(COUNT, Self::target)?;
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
            let binding = r.string()?.clone();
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
        let exports = self.list(COUNT, Self::export)?;
        let layouts = self.list(COUNT, Self::layout)?;
        let interfaces = self.list(COUNT, |r| {
            Ok(View {
                interface: r.interface()?,
                access: r.access()?,
                parents: r.list(COUNT, Self::interface)?,
                methods: r.list(COUNT, |r| {
                    Ok(Method {
                        symbol: r.text()?,
                        signature: r.signature()?,
                    })
                })?,
            })
        })?;
        Ok(CompactModule {
            realization_of: None,
            identity,
            dependencies,
            layouts,
            interfaces,
            exports,
            structures,
            enumerations,
            constants,
            statics,
            vtables,
            native_imports,
            host_fields,
        })
    }

    fn cell(&mut self) -> Result<Static, Error> {
        let (declaration, arguments) = self.declaration(DefinitionKind::Static)?;
        let name = declaration.name().ok_or(Error::Invalid("static name"))?;
        self.input.budget.owned(name.len())?;
        let name = name.to_owned();
        let contract = StaticContract {
            supplier: declaration.module().clone(),
            declaration,
            name,
            visibility: self.access()?,
            mutable: self.input.flag()?,
            ty: self.ty()?,
        };
        let initializer = self.f()?;
        let permitted = self
            .input
            .flag()?
            .then(|| self.list(COUNT, Self::f))
            .transpose()?;
        Ok(Static {
            contract,
            arguments,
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
                inputs: self.list(COUNT, Self::ty)?,
            },
            3 => ExportTarget::Static(self.row()?),
            4 => ExportTarget::Native(self.row()?),
            5 => ExportTarget::Constant(self.row()?),
            6 => ExportTarget::Member {
                receiver: self.ty()?,
                arguments: self.list(COUNT, Self::ty)?,
                has_receiver: self.input.flag()?,
                target: self.target()?,
            },
            _ => return Err(Error::Invalid("export target")),
        };
        Ok(Export { name, target })
    }

    fn layout(&mut self) -> Result<Layout, Error> {
        let ty = self.borrowed_ty()?;
        if let TyKind::Struct(item) | TyKind::ValueStruct(item) | TyKind::Enum(item) = ty.kind() {
            self.input
                .budget
                .owned(size_of_val(item.arguments.as_slice()))?;
        }
        let access = self.access()?;
        let shape = match ty.kind() {
            TyKind::Struct(item) | TyKind::ValueStruct(item) => {
                let fields = self.list(SHORT, |r| {
                    let name = r.text()?;
                    r.input.budget.owned(name.len())?;
                    Ok(StructFieldLayout {
                        declaration: names::child(&item.declaration, DefinitionKind::Field, &name)?,
                        name,
                        visibility: r.access()?,
                        mutable: r.input.flag()?,
                        ty: r.ty()?,
                    })
                })?;
                Shape::Structure(StructLayout {
                    is_value: matches!(ty.kind(), TyKind::ValueStruct(_)),
                    declaration: item.declaration.clone(),
                    arguments: item.arguments.clone(),
                    fields,
                })
            }
            TyKind::Enum(item) => {
                let mut units = vec![];
                let variants = self.list(SHORT, |r| {
                    let name = r.string()?;
                    r.input.budget.owned(name.len())?;
                    let declaration =
                        names::child(&item.declaration, DefinitionKind::Variant, name)?;
                    let tag = r.input.b()?;
                    let payload = r.list(COUNT, Self::ty)?;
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
                Shape::Service {
                    ty: ty.clone(),
                    binding,
                    role,
                }
            }
            _ => return Err(Error::Invalid("layout type")),
        };
        Ok(Layout { access, shape })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::io::Budget;
    use kagari_base::cancellation::CancellationToken;

    #[test]
    fn repeated_strings_share_storage_but_each_signature_owns_its_parameters() {
        let cancel = CancellationToken::default();
        let budget = Budget::new(1);
        let string = Ty::builtin(BuiltinType::String);
        let parameters = 256 / size_of::<Ty>();
        let tables = Tables {
            strings: vec!["a".repeat(1024).into()],
            types: vec![
                string.clone(),
                Ty::new(TyKind::Function {
                    params: vec![string.clone(); parameters],
                    result: Box::new(string.clone()),
                }),
            ],
            modules: vec![],
            functions: 0,
        };
        let mut reader = Reader::new(
            Input::new(&[0, 0, 0, 0, 1, 1], &cancel, &budget),
            &tables,
            Relocation::global(),
        );
        for _ in 0..2 {
            let ConstantOperand::Str(value) = reader.constant().unwrap().value else {
                panic!("expected string");
            };
            assert!(Arc::ptr_eq(&value, &tables.strings[0]));
        }
        let signature = reader.signature().unwrap();
        assert_eq!(signature.params, vec![string; parameters]);
        assert!(matches!(
            reader.signature(),
            Err(Error::Limit("dictionary reference expansion"))
        ));
    }
}
