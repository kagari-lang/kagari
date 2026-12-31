//! M1–M4 and L1–L4 ordered payloads. All graph references pass through
//! the same relocation cursor, including function extensions in word order.

mod patch;
mod sections;

use super::{
    Error, SHORT, check_cancel,
    io::{Output, reserve},
    limit, names,
    relocation::Relocation,
    require,
    types::{EXPANDED_TYPE, Pool, signature},
};
use crate::{
    patch::Part,
    program::{
        CompactFunction, CompactModule, CompactTarget, CompactVTable, ConstantOperand, ModuleRef,
        TypedConstant,
        contract::{BodyRole, ExportTarget, Key, Row, ServiceRole, Shape},
    },
    word::{CompactOp, DecodedInstruction},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::SlotType, declarations::reference::ReferenceAccess,
    decode_limits::MAX_NESTED_RECORDS, exec_types::ConcreteFunctionIdentity, ids::FunctionRef,
};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};

pub(super) struct Writer<'p, 'c> {
    pool: &'p mut Pool,
    map: Relocation<'p>,
    pub(super) out: Output<'c>,
}

impl<'p, 'c> Writer<'p, 'c> {
    pub(super) fn new(
        pool: &'p mut Pool,
        map: Relocation<'p>,
        cancel: &'c CancellationToken,
    ) -> Self {
        Self::append(pool, map, Output::new(cancel))
    }

    pub(super) fn append(pool: &'p mut Pool, map: Relocation<'p>, out: Output<'c>) -> Self {
        Self { pool, map, out }
    }

    fn text(&mut self, value: &str) -> Result<(), Error> {
        self.pool.expansion.charge(value.len())?;
        self.out.u(self.map.string(self.pool.string(value)?)?)
    }

    fn m(&mut self, id: ModuleRef) -> Result<(), Error> {
        self.out.u(self.map.module(id.index() as u32)?)
    }

    fn f(&mut self, id: FunctionRef) -> Result<(), Error> {
        self.out.u(self.map.function(id.index() as u32)?)
    }

    fn ty(&mut self, ty: &Ty) -> Result<(), Error> {
        let id = self.pool.ty(ty, self.out.cancel)?;
        self.out.u(self.map.ty(id)?)
    }

    fn interface(&mut self, view: &NominalTy) -> Result<(), Error> {
        let arguments = view.arguments.len().checked_mul(8);
        let outputs = view.associated_types.len().checked_mul(64);
        let bytes = arguments
            .zip(outputs)
            .and_then(|(a, b)| a.checked_add(b))
            .ok_or(Error::Limit("dictionary reference expansion"))?;
        self.pool.expansion.charge(bytes)?;
        self.ty(&Ty::interface(view.clone()))
    }

    fn write_signature(&mut self, sig: &Signature, owner: &DefinitionId) -> Result<(), Error> {
        self.pool
            .expansion
            .charge(size_of_val(sig.params.as_slice()))?;
        self.ty(&signature(sig)).map_err(|error| match error {
            Error::Limit(EXPANDED_TYPE) => Error::SignatureLimit {
                owner: Box::new(owner.clone()),
                limit: MAX_NESTED_RECORDS,
            },
            error => error,
        })
    }

    fn types(&mut self, types: &[Ty]) -> Result<(), Error> {
        self.out.count(types.len())?;
        for item in types {
            check_cancel(self.out.cancel)?;
            self.ty(item)?;
        }
        Ok(())
    }

    fn access(&mut self, access: Visibility) -> Result<(), Error> {
        self.out.b(match access {
            Visibility::Private => 0,
            Visibility::PublicCrate => 1,
            Visibility::Public => 2,
            Visibility::PublicSuper => return Err(Error::Invalid("non-executable visibility")),
        })
    }

    fn row(&mut self, row: Row) -> Result<(), Error> {
        self.m(row.owner)?;
        self.out.u(row.index)
    }

    fn key(&mut self, key: &Key) -> Result<(), Error> {
        require(!key.symbol.is_empty(), "empty key symbol")?;
        self.out
            .u(self.map.module(self.pool.module(&key.owner)?)?)?;
        self.text(&key.symbol)?;
        self.types(&key.arguments)
    }

    fn definition(
        &mut self,
        id: &DefinitionId,
        kind: DefinitionKind,
        args: &[Ty],
    ) -> Result<u32, Error> {
        let owner = self.pool.module(id.module())?;
        self.out.u(self.map.module(owner)?)?;
        self.text(&names::symbol(id, kind)?)?;
        self.types(args)?;
        Ok(owner)
    }

    pub(super) fn entry(
        &mut self,
        id: &ConcreteFunctionIdentity,
        access: Visibility,
    ) -> Result<u32, Error> {
        let owner = self.callable(id)?;
        self.access(access)?;
        Ok(owner)
    }

    fn callable(&mut self, id: &ConcreteFunctionIdentity) -> Result<u32, Error> {
        require(id.generated.is_none(), "non-compact callable key")?;
        self.definition(&id.declaration, DefinitionKind::Function, &id.arguments)
    }

    fn target(&mut self, value: CompactTarget) -> Result<(), Error> {
        match value {
            CompactTarget::Function(id) => {
                self.out.b(0)?;
                self.f(id)
            }
            CompactTarget::Native(row) => {
                self.out.b(1)?;
                self.row(row)
            }
        }
    }

    fn targets(&mut self, values: &[CompactTarget]) -> Result<(), Error> {
        self.out.count(values.len())?;
        for &target in values {
            self.target(target)?;
        }
        Ok(())
    }

    fn constant(&mut self, item: &TypedConstant) -> Result<(), Error> {
        self.ty(&Ty::builtin(item.ty))?;
        if let (BuiltinType::String, ConstantOperand::Str(value)) = (item.ty, &item.value) {
            return self.out.u(self.map.string(self.pool.literal(value)?)?);
        }
        let bits = item
            .scalar_bits()
            .ok_or(Error::Invalid("typed constant payload"))?;
        let n = match item.ty {
            BuiltinType::Unit => 0,
            BuiltinType::Bool | BuiltinType::I8 | BuiltinType::U8 => 1,
            BuiltinType::I16 | BuiltinType::U16 => 2,
            BuiltinType::Char | BuiltinType::I32 | BuiltinType::U32 | BuiltinType::F32 => 4,
            BuiltinType::I64 | BuiltinType::U64 | BuiltinType::F64 => 8,
            _ => return Err(Error::Invalid("typed constant payload")),
        };
        self.out.bytes(&bits.to_le_bytes()[..n])
    }

    fn slots(&mut self, items: &[SlotType]) -> Result<(), Error> {
        self.out.count(items.len())?;
        for slot in items {
            self.out.flag(matches!(slot, SlotType::Cell(_)))?;
            self.ty(slot.semantic_type())?;
        }
        Ok(())
    }

    pub(super) fn body(
        mut self,
        body: &CompactFunction,
        decoded: Option<&[DecodedInstruction]>,
    ) -> Result<Output<'c>, Error> {
        self.out.b(1)?;
        self.payload(body, decoded)?;
        Ok(self.out)
    }

    /// Encode the non-word fragments now, while the manifest dictionaries
    /// are open. Retain only changed extensions for the later word stream.
    pub(super) fn deferred_body(
        mut self,
        body: &CompactFunction,
        decoded: &[DecodedInstruction],
        edits: &mut Vec<(u32, CompactOp)>,
    ) -> Result<(Output<'c>, usize), Error> {
        self.out.b(1)?;
        self.before_words(body)?;
        let at = self.out.bytes.len();
        self.map
            .extensions(&body.words, decoded, self.out.cancel, |index, word| {
                reserve(edits, 1)?;
                edits.push((index as u32, word));
                Ok(())
            })?;
        self.after_words(body)?;
        Ok((self.out, at))
    }

    fn payload(
        &mut self,
        body: &CompactFunction,
        decoded: Option<&[DecodedInstruction]>,
    ) -> Result<(), Error> {
        self.before_words(body)?;
        self.map.write_words(&body.words, decoded, &mut self.out)?;
        self.after_words(body)
    }

    fn before_words(&mut self, body: &CompactFunction) -> Result<(), Error> {
        self.write_signature(&body.signature, &body.identity.declaration)?;
        self.out.b(match body.role {
            BodyRole::Ordinary => 0,
            BodyRole::Captured => 1,
            BodyRole::Resume => 2,
            BodyRole::Helper => 3,
            BodyRole::Initializer => 4,
        })?;
        self.slots(&body.refs)?;
        self.slots(&body.scalars)?;
        self.out.u(body.max_out_refs.into())?;
        self.out.u(body.max_out_scalars.into())?;
        self.out.count(body.words.len())
    }

    fn after_words(&mut self, body: &CompactFunction) -> Result<(), Error> {
        self.out.count(body.switches.len())?;
        for table in &body.switches {
            self.out.count(table.cases.len())?;
            for case in &table.cases {
                self.constant(&case.choice)?;
                self.out.w(case.offset as u32)?;
            }
            self.out.w(table.default as u32)?;
        }
        self.out.count(body.interface_calls.len())?;
        for call in &body.interface_calls {
            self.interface(&call.interface)?;
            self.out.u(call.method_slot)?;
        }
        Ok(())
    }

    pub(super) fn module(mut self, module: &CompactModule) -> Result<Output<'c>, Error> {
        self.out.b(0)?;
        self.module_rows(module, None)?;
        Ok(self.out)
    }

    fn module_rows(&mut self, module: &CompactModule, part: Option<&Part>) -> Result<(), Error> {
        self.out.count(module.constants.len())?;
        for item in &module.constants {
            check_cancel(self.out.cancel)?;
            self.constant(item)?;
        }
        if let Some(part) = part {
            self.out.count(part.public_constants.len())?;
            for name in &part.public_constants {
                check_cancel(self.out.cancel)?;
                self.text(name)?;
            }
        }
        self.types(&module.structures)?;
        self.types(&module.enumerations)?;
        if let Some(part) = part {
            self.out.count(part.cell_refs.len())?;
            for key in &part.cell_refs {
                self.key(key)?;
            }
        }
        self.out.count(module.statics.len())?;
        for cell in &module.statics {
            let spec = &cell.contract;
            self.definition(&spec.declaration, DefinitionKind::Static, &cell.arguments)?;
            self.pool.expansion.charge(
                spec.declaration
                    .name()
                    .ok_or(Error::Invalid("static name"))?
                    .len(),
            )?;
            self.access(spec.visibility)?;
            self.out.flag(spec.mutable)?;
            self.ty(&spec.ty)?;
            self.f(cell.initializer)?;
            self.out.flag(cell.permitted.is_some())?;
            if let Some(allowed) = &cell.permitted {
                self.out.count(allowed.len())?;
                for &id in allowed {
                    self.f(id)?;
                }
            }
        }
        if let Some(part) = part {
            self.out.count(part.row_refs.len())?;
            for (receiver, view) in &part.row_refs {
                check_cancel(self.out.cancel)?;
                self.ty(receiver)?;
                self.ty(view)?;
            }
        }
        self.out.count(module.vtables.len())?;
        for row in &module.vtables {
            match row {
                CompactVTable::Definition(table) => {
                    if part.is_none() {
                        self.out.b(0)?;
                    }
                    self.access(table.access)?;
                    self.ty(&table.receiver)?;
                    self.interface(&table.view)?;
                    self.targets(&table.targets)?;
                    self.out.count(table.parents.len())?;
                    for &parent in &table.parents {
                        self.row(parent)?;
                    }
                }
                CompactVTable::Alias(row) => {
                    require(part.is_none(), "alias in patch definitions")?;
                    self.out.b(1)?;
                    self.row(*row)?;
                }
            }
        }
        if let Some(part) = part {
            self.out.count(part.import_refs.len())?;
            for key in &part.import_refs {
                self.callable(key)?;
            }
        }
        self.out.count(module.native_imports.len())?;
        for import in &module.native_imports {
            self.entry(&import.instance, import.access)?;
            self.write_signature(&import.signature, &import.instance.declaration)?;
            self.out.b(match import.receiver_access {
                None => 0,
                Some(ReferenceAccess::Shared) => 1,
                Some(ReferenceAccess::Mutable) => 2,
            })?;
            self.targets(&import.callbacks)?;
            self.out.flag(import.result_adapter.is_some())?;
            if let Some(row) = import.result_adapter {
                self.row(row)?;
            }
        }
        self.out.count(module.host_fields.len())?;
        for field in &module.host_fields {
            self.ty(&field.owner)?;
            self.out
                .u(self.map.string(self.pool.literal(&field.binding)?)?)?;
            self.ty(&field.ty)?;
            self.out
                .b(u8::from(field.read) | (u8::from(field.write) << 1))?;
        }
        self.out.count(module.exports.len())?;
        for export in &module.exports {
            self.text(&export.name)?;
            self.export(&export.target)?;
        }
        self.out.count(module.layouts.len())?;
        for layout in &module.layouts {
            self.ty(&layout.ty())?;
            self.access(layout.access)?;
            self.shape(&layout.shape)?;
        }
        self.out.count(module.interfaces.len())?;
        for view in &module.interfaces {
            self.interface(&view.interface)?;
            self.access(view.access)?;
            self.out.count(view.parents.len())?;
            for parent in &view.parents {
                self.interface(parent)?;
            }
            self.out.count(view.methods.len())?;
            for method in &view.methods {
                self.text(&method.symbol)?;
                self.write_signature(&method.signature, &view.interface.declaration)?;
            }
        }
        Ok(())
    }

    fn export(&mut self, target: &ExportTarget) -> Result<(), Error> {
        match target {
            ExportTarget::Module(module) => {
                // Scope resolution may append implicit suppliers to a patch.
                // An explicit module export must name the original directory.
                require(module.index() < self.pool.modules.len(), "module index")?;
                self.out.b(0)?;
                self.m(*module)
            }
            ExportTarget::Function(id) => {
                self.out.b(1)?;
                self.f(*id)
            }
            ExportTarget::Type { ty, inputs } => {
                self.out.b(2)?;
                self.ty(ty)?;
                self.types(inputs)
            }
            ExportTarget::Static(row) => {
                self.out.b(3)?;
                self.row(*row)
            }
            ExportTarget::Native(row) => {
                self.out.b(4)?;
                self.row(*row)
            }
            ExportTarget::Constant(row) => {
                self.out.b(5)?;
                self.row(*row)
            }
            ExportTarget::Member {
                receiver,
                arguments,
                has_receiver,
                target,
            } => {
                self.out.b(6)?;
                self.ty(receiver)?;
                self.types(arguments)?;
                self.out.flag(*has_receiver)?;
                self.target(*target)
            }
        }
    }

    fn shape(&mut self, shape: &Shape) -> Result<(), Error> {
        match shape {
            Shape::Structure(layout) => {
                self.pool
                    .expansion
                    .charge(size_of_val(layout.arguments.as_slice()))?;
                limit(layout.fields.len(), SHORT, "struct fields")?;
                self.out.count(layout.fields.len())?;
                for field in &layout.fields {
                    self.text(&field.name)?;
                    self.pool.expansion.charge(field.name.len())?;
                    self.access(field.visibility)?;
                    self.out.flag(field.mutable)?;
                    self.ty(&field.ty)?;
                }
            }
            Shape::Enumeration { layout, units } => {
                self.pool
                    .expansion
                    .charge(size_of_val(layout.arguments.as_slice()))?;
                require(layout.variants.len() == units.len(), "variant shape count")?;
                self.out.count(layout.variants.len())?;
                for (variant, &unit) in layout.variants.iter().zip(units) {
                    self.text(
                        variant
                            .declaration
                            .name()
                            .ok_or(Error::Invalid("missing variant name"))?,
                    )?;
                    self.out.b(if unit {
                        0
                    } else if let Some(labels) = variant.shape.labels() {
                        let count = variant.payload.len();
                        self.pool.expansion.charge(
                            count
                                .checked_mul(size_of::<String>())
                                .ok_or(Error::Limit("variant labels"))?,
                        )?;
                        // M4 represents named payloads by position only.
                        self.pool.expansion.normalized |= labels.len() != count;
                        for (index, name) in labels.iter().enumerate() {
                            check_cancel(self.out.cancel)?;
                            if *name != index.to_string() {
                                self.pool.expansion.normalized = true;
                                break;
                            }
                        }
                        2
                    } else {
                        1
                    })?;
                    self.types(&variant.payload)?;
                }
            }
            Shape::Service { binding, role, .. } => {
                self.key(binding)?;
                self.out.b(match role {
                    ServiceRole::Host => 0,
                    ServiceRole::Traced => 1,
                    ServiceRole::Storage => 2,
                    ServiceRole::Future => 3,
                    ServiceRole::Task => 4,
                })?;
            }
        }
        Ok(())
    }
}
