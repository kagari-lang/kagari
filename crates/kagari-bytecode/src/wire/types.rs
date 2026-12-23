//! Graph dictionaries. Types are a flat postorder DAG. Validate the
//! expanded cost of every vertex before creating any recursive value.

use super::{
    COUNT, Error, check_cancel,
    io::{Budget, Input, Output, reserve},
    limit, names, require,
};
use crate::{
    program::{CompactModule, contract::nominal},
    word::numeric::TYPES,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::decode_limits::MAX_NESTED_RECORDS;
use kagari_types::{
    callable::Signature,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

pub(super) const EXPANDED_TYPE: &str = "expanded type";

#[derive(Default)]
pub(super) struct Pool {
    pub(super) modules: HashMap<ModuleIdentity, u32>,
    pub(super) strings: Vec<Arc<str>>,
    string_ids: HashMap<Arc<str>, u32>,
    literal_ids: HashMap<*const u8, (Arc<str>, u32)>,
    types: Vec<Record>,
    pub(super) type_ids: HashMap<Ty, u32>,
    pub(super) values: Vec<Ty>,
    sizes: Vec<usize>,
}

impl Pool {
    pub(super) fn new<'a>(
        modules: impl IntoIterator<Item = &'a CompactModule>,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        let mut pool = Self::default();
        for (i, module) in modules.into_iter().enumerate() {
            check_cancel(cancel)?;
            pool.modules
                .try_reserve(1)
                .map_err(|_| Error::Limit("allocation"))?;
            require(
                pool.modules
                    .insert(
                        module.identity.clone(),
                        u32::try_from(i).map_err(|_| Error::Limit("module index"))?,
                    )
                    .is_none(),
                "duplicate module identity",
            )?;
        }
        Ok(pool)
    }

    pub(super) fn module(&self, id: &ModuleIdentity) -> Result<u32, Error> {
        self.modules
            .get(id)
            .copied()
            .ok_or(Error::Invalid("missing module identity"))
    }

    pub(super) fn string(&mut self, value: &str) -> Result<u32, Error> {
        if let Some(&id) = self.string_ids.get(value) {
            return Ok(id);
        }
        self.add_string(Arc::from(value))
    }

    pub(super) fn literal(&mut self, value: &Arc<str>) -> Result<u32, Error> {
        let key = value.as_ptr();
        if let Some((_, id)) = self.literal_ids.get(&key) {
            return Ok(*id);
        }
        let id = match self.string_ids.get(value.as_ref()) {
            Some(&id) => id,
            None => self.add_string(value.clone())?,
        };
        self.literal_ids
            .try_reserve(1)
            .map_err(|_| Error::Limit("literal index allocation"))?;
        // Own the exact identity until every relocation using this pool ends.
        self.literal_ids.insert(key, (value.clone(), id));
        Ok(id)
    }

    fn add_string(&mut self, value: Arc<str>) -> Result<u32, Error> {
        let id = u32::try_from(self.strings.len()).map_err(|_| Error::Limit("string index"))?;
        reserve(&mut self.strings, 1)?;
        self.string_ids
            .try_reserve(1)
            .map_err(|_| Error::Limit("allocation"))?;
        self.strings.push(value.clone());
        self.string_ids.insert(value, id);
        Ok(id)
    }

    pub(super) fn ty(&mut self, ty: &Ty, cancel: &CancellationToken) -> Result<u32, Error> {
        if let Some(&id) = self.type_ids.get(ty) {
            return Ok(id);
        }
        let mut pending = vec![(ty, false)];
        while let Some((value, post)) = pending.pop() {
            check_cancel(cancel)?;
            if self.type_ids.contains_key(value) {
                continue;
            }
            if !post {
                pending.push((value, true));
                let start = pending.len();
                value.for_each_child(|child| pending.push((child, false)));
                pending[start..].reverse();
                // Every pending child and parent contributes at least one
                // node, including repeated edges to an interned type.
                limit(pending.len(), MAX_NESTED_RECORDS, EXPANDED_TYPE)?;
                continue;
            }
            let record = self.record(value)?;
            let n = record.size(&self.sizes)?;
            reserve(&mut self.sizes, 1)?;
            reserve(&mut self.types, 1)?;
            reserve(&mut self.values, 1)?;
            self.type_ids
                .try_reserve(1)
                .map_err(|_| Error::Limit("allocation"))?;
            self.sizes.push(n);
            let id = u32::try_from(self.types.len()).map_err(|_| Error::Limit("type index"))?;
            self.type_ids.insert(value.clone(), id);
            self.types.push(record);
            self.values.push(value.clone());
        }
        Ok(self.type_ids[ty])
    }

    fn record(&mut self, ty: &Ty) -> Result<Record, Error> {
        let child = |t: &Ty| self.type_ids[t];
        Ok(match ty.kind() {
            TyKind::Builtin(kind) => Record::Builtin(*kind),
            TyKind::Array(element) => Record::Array(child(element)),
            TyKind::Tuple(fields) => Record::Tuple(fields.iter().map(child).collect()),
            TyKind::Function { params, result } => {
                Record::Function(params.iter().map(child).collect(), child(result))
            }
            TyKind::Range(element, kind) => {
                Record::Range(*kind, (*kind != RangeKind::Full).then(|| child(element)))
            }
            TyKind::Host(item)
            | TyKind::Struct(item)
            | TyKind::ValueStruct(item)
            | TyKind::Enum(item)
            | TyKind::Trait(item)
            | TyKind::NativeObject(item) => {
                let tag = match ty.kind() {
                    TyKind::Struct(_) => 0x13,
                    TyKind::ValueStruct(_) => 0x18,
                    TyKind::Enum(_) => 0x14,
                    TyKind::Trait(_) => 0x15,
                    TyKind::Host(_) => 0x17,
                    _ => 0x16,
                };
                require(
                    tag == 0x15 || item.associated_types.is_empty(),
                    "outputs on non-interface type",
                )?;
                let args = item.arguments.iter().map(child).collect();
                let mut outputs = item
                    .associated_types
                    .iter()
                    .map(|(member, actual)| {
                        Ok((names::member(&item.declaration, member)?, child(actual)))
                    })
                    .collect::<Result<Vec<_>, Error>>()?;
                outputs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
                let outputs = outputs
                    .into_iter()
                    .map(|(name, actual)| Ok((self.string(&name)?, actual)))
                    .collect::<Result<_, Error>>()?;
                self.named(tag, &item.declaration, args, outputs)?
            }
            _ => return Err(Error::Invalid("open or unresolved type")),
        })
    }

    fn named(
        &mut self,
        tag: u8,
        id: &DefinitionId,
        args: Vec<u32>,
        outputs: Vec<(u32, u32)>,
    ) -> Result<Record, Error> {
        Ok(Record::Nominal {
            tag,
            owner: self.module(id.module())?,
            symbol: self.string(&names::symbol(id, kind(tag))?)?,
            args,
            outputs,
        })
    }

    pub(super) fn write_types(&self, out: &mut Output<'_>) -> Result<(), Error> {
        out.count(self.types.len())?;
        for record in &self.types {
            check_cancel(out.cancel)?;
            record.write(out)?;
        }
        Ok(())
    }
}

pub(super) fn signature(sig: &Signature) -> Ty {
    Ty::new(TyKind::Function {
        params: sig.params.clone(),
        result: Box::new(sig.result.clone()),
    })
}

fn kind(tag: u8) -> DefinitionKind {
    match tag {
        0x13 | 0x18 => DefinitionKind::Struct,
        0x14 => DefinitionKind::Enum,
        0x15 => DefinitionKind::Trait,
        0x16 => DefinitionKind::NativeType,
        0x17 => DefinitionKind::HostType,
        _ => unreachable!(),
    }
}

enum Record {
    Builtin(BuiltinType),
    Array(u32),
    Tuple(Vec<u32>),
    Function(Vec<u32>, u32),
    Range(RangeKind, Option<u32>),
    Nominal {
        tag: u8,
        owner: u32,
        symbol: u32,
        args: Vec<u32>,
        outputs: Vec<(u32, u32)>,
    },
}

impl Record {
    fn size(&self, earlier: &[usize]) -> Result<usize, Error> {
        let mut n = 1usize;
        let mut edge = |id: u32| {
            n = n.saturating_add(
                *earlier
                    .get(id as usize)
                    .ok_or(Error::Invalid("non-backward type edge"))?,
            );
            limit(n, MAX_NESTED_RECORDS, EXPANDED_TYPE)
        };
        match self {
            Self::Builtin(_) | Self::Range(_, None) => {}
            Self::Array(t) | Self::Range(_, Some(t)) => edge(*t)?,
            Self::Tuple(fields) => {
                for &t in fields {
                    edge(t)?;
                }
            }
            Self::Function(params, ret) => {
                for &t in params {
                    edge(t)?;
                }
                edge(*ret)?;
            }
            Self::Nominal { args, outputs, .. } => {
                for &t in args {
                    edge(t)?;
                }
                for &(_, t) in outputs {
                    edge(t)?;
                }
            }
        }
        Ok(n)
    }

    fn write(&self, out: &mut Output<'_>) -> Result<(), Error> {
        let list = |out: &mut Output<'_>, values: &[u32]| -> Result<(), Error> {
            out.count(values.len())?;
            for &id in values {
                out.u(id)?;
            }
            Ok(())
        };
        match self {
            Self::Builtin(kind) => out.b(match kind {
                BuiltinType::String => 13,
                BuiltinType::Never => 14,
                _ => TYPES
                    .iter()
                    .position(|b| b == kind)
                    .ok_or(Error::Invalid("builtin type"))? as u8,
            }),
            Self::Array(id) => {
                out.b(0x0f)?;
                out.u(*id)
            }
            Self::Tuple(fields) => {
                out.b(0x10)?;
                list(out, fields)
            }
            Self::Function(params, result) => {
                out.b(0x11)?;
                list(out, params)?;
                out.u(*result)
            }
            Self::Range(kind, ty) => {
                out.b(0x12)?;
                out.b(u8::from(kind.has_start())
                    | u8::from(kind.has_end()) << 1
                    | u8::from(kind.inclusive()) << 2)?;
                if let Some(id) = ty {
                    out.u(*id)?;
                }
                Ok(())
            }
            Self::Nominal {
                tag,
                owner,
                symbol,
                args,
                outputs,
            } => {
                out.b(*tag)?;
                out.u(*owner)?;
                out.u(*symbol)?;
                list(out, args)?;
                if *tag == 0x15 {
                    out.count(outputs.len())?;
                    for &(name, actual) in outputs {
                        out.u(name)?;
                        out.u(actual)?;
                    }
                }
                Ok(())
            }
        }
    }

    fn read(input: &mut Input<'_, '_>) -> Result<Self, Error> {
        let tag = input.b()?;
        Ok(match tag {
            0..=12 => Self::Builtin(TYPES[tag as usize]),
            13 => Self::Builtin(BuiltinType::String),
            14 => Self::Builtin(BuiltinType::Never),
            0x0f => Self::Array(input.u()?),
            0x10 => Self::Tuple(input.list(MAX_NESTED_RECORDS, Input::u)?),
            0x11 => Self::Function(input.list(MAX_NESTED_RECORDS, Input::u)?, input.u()?),
            0x12 => {
                let bits = input.b()?;
                require(bits < 8, "range kind")?;
                let kind = RangeKind::from_parts(bits & 1 != 0, bits & 2 != 0, bits & 4 != 0)
                    .ok_or(Error::Invalid("range kind"))?;
                Self::Range(kind, if bits == 0 { None } else { Some(input.u()?) })
            }
            0x13..=0x18 => Self::Nominal {
                tag,
                owner: input.u()?,
                symbol: input.u()?,
                args: input.list(MAX_NESTED_RECORDS, Input::u)?,
                outputs: if tag == 0x15 {
                    input.list(MAX_NESTED_RECORDS, |input| Ok((input.u()?, input.u()?)))?
                } else {
                    vec![]
                },
            },
            _ => return Err(Error::Invalid("type tag")),
        })
    }
}

pub(super) struct RawTypes(Vec<Record>);

impl RawTypes {
    pub(super) fn read(input: &mut Input<'_, '_>) -> Result<Self, Error> {
        let mut sizes = vec![];
        let records = input.list(COUNT, |input| {
            let record = Record::read(input)?;
            let size = record.size(&sizes)?;
            reserve(&mut sizes, 1)?;
            sizes.push(size);
            Ok(record)
        })?;
        Ok(Self(records))
    }

    pub(super) fn resolve(
        self,
        modules: &[ModuleIdentity],
        strings: &[Arc<str>],
        budget: &Budget,
        cancel: &CancellationToken,
    ) -> Result<Vec<Ty>, Error> {
        let mut types = Vec::<Ty>::new();
        reserve(&mut types, self.0.len())?;
        let mut distinct = HashSet::new();
        distinct
            .try_reserve(self.0.len())
            .map_err(|_| Error::Limit("allocation"))?;
        let string = |idx: u32| {
            let name = strings
                .get(idx as usize)
                .ok_or(Error::Invalid("unknown type symbol"))?;
            budget.owned(name.len())?;
            Ok::<_, Error>(name)
        };
        for record in self.0 {
            check_cancel(cancel)?;
            // All type edges and expanded sizes were checked while reading.
            let child = |id: u32| types[id as usize].clone();
            let ty = match record {
                Record::Builtin(kind) => Ty::builtin(kind),
                Record::Array(id) => Ty::array(Box::new(child(id))),
                Record::Tuple(fields) => Ty::tuple(fields.into_iter().map(child).collect()),
                Record::Function(params, result) => Ty::new(TyKind::Function {
                    params: params.into_iter().map(child).collect(),
                    result: Box::new(child(result)),
                }),
                Record::Range(kind, element) => {
                    let item = element
                        .map(child)
                        .unwrap_or_else(|| Ty::builtin(BuiltinType::Unit));
                    require(
                        kind == RangeKind::Full
                            || matches!(item.kind(),TyKind::Builtin(b) if b.integer_layout().is_some()),
                        "range element",
                    )?;
                    Ty::range(Box::new(item), kind)
                }
                Record::Nominal {
                    tag,
                    owner,
                    symbol,
                    args,
                    outputs,
                } => {
                    let module = modules
                        .get(owner as usize)
                        .ok_or(Error::Invalid("unknown type owner"))?;
                    let id = names::definition(module, kind(tag), string(symbol)?)?;
                    let mut item = nominal(&id, &[]);
                    item.arguments = args.into_iter().map(child).collect();
                    let mut previous = None;
                    for (key, actual) in outputs {
                        let name = string(key)?;
                        require(
                            previous.is_none_or(|p| p < name),
                            "unsorted or duplicate output binding",
                        )?;
                        previous = Some(name);
                        let key = names::member_id(&id, name)?;
                        require(
                            item.associated_types.insert(key, child(actual)).is_none(),
                            "duplicate output binding",
                        )?;
                    }
                    match tag {
                        0x13 => Ty::structure(item),
                        0x18 => Ty::value_struct(item),
                        0x14 => Ty::enumeration(item),
                        0x15 => Ty::interface(item),
                        0x16 => Ty::native_object(item),
                        0x17 => Ty::new(TyKind::Host(item)),
                        _ => unreachable!(),
                    }
                }
            };
            require(distinct.insert(ty.clone()), "duplicate graph type")?;
            types.push(ty);
        }
        Ok(types)
    }
}
