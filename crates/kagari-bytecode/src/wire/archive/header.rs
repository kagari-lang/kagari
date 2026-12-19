//! F4 directories. Parse all owners before constructing nominal applications.
//! The body and module maps remain local to their respective pool records.

use super::{
    Digest,
    directory::{Directory, Role},
};
use crate::{
    program::ModuleRef,
    wire::{
        Error, WRAPPING, check_cancel,
        decode::{Reader, Tables},
        io::{Budget, Input},
        names,
        relocation::{Maps, Relocation},
        require,
        types::RawTypes,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_exec::{
    decode_limits::{MAX_FUNCTIONS, MAX_MODULES, MAX_TABLE_RECORDS},
    exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
};
use kagari_types::{arithmetic::OverflowPolicy, visibility::Visibility};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug)]
pub(super) enum Supply {
    Local,
    Companion(Digest),
    Platform(Digest),
}

pub(super) struct Package {
    pub(super) id: PackageId,
    pub(super) supply: Supply,
}

#[derive(Default)]
pub(super) struct Location {
    pub(super) supplier: usize,
    pub(super) ordinal: usize,
    pub(super) maps: Maps,
}

impl Location {
    fn read(input: &mut Input<'_, '_>) -> Result<Self, Error> {
        Ok(Self {
            supplier: input.u()? as usize,
            ordinal: input.u()? as usize,
            maps: Maps::read(input)?,
        })
    }

    pub(super) fn validate(&self, tables: &Tables) -> Result<(), Error> {
        let maps = &self.maps;
        for (indices, limit) in [
            (&maps.strings, tables.strings.len()),
            (&maps.modules, tables.modules.len()),
            (&maps.types, tables.types.len()),
            (&maps.functions, tables.functions),
        ] {
            require(
                indices.iter().all(|&slot| (slot as usize) < limit),
                "relocation outside graph",
            )?;
        }
        Ok(())
    }
}

pub(super) struct ModuleEntry {
    pub(super) package: usize,
    pub(super) dependencies: Vec<ModuleRef>,
    pub(super) location: Location,
}

pub(super) struct FunctionEntry {
    pub(super) identity: ConcreteFunctionIdentity,
    pub(super) access: Visibility,
    pub(super) location: Location,
}

pub(super) struct Header {
    pub(super) root: ModuleRef,
    pub(super) overflow: OverflowPolicy,
    pub(super) packages: Vec<Package>,
    pub(super) modules: Vec<ModuleEntry>,
    pub(super) functions: Vec<FunctionEntry>,
    pub(super) tables: Tables,
    pub(super) entry: Option<FunctionRef>,
}

impl Header {
    pub(super) fn read<'a, 'c>(
        bytes: &'a [u8],
        directory: &Directory<'_>,
        cancel: &'c CancellationToken,
        budget: &'c Budget,
    ) -> Result<(Self, Input<'a, 'c>), Error> {
        let mut input = Input::new(bytes, cancel, budget);
        let root = input.w()?;
        let overflow = OverflowPolicy::from_checks(root & WRAPPING == 0);
        let root = ModuleRef::new((root & !WRAPPING) as usize);
        let mut unique = HashSet::new();
        let strings = input.list(MAX_TABLE_RECORDS, |input| {
            let value = input.text()?;
            require(unique.insert(value), "duplicate graph string")?;
            Ok(value.to_owned())
        })?;
        let text = |id: u32| {
            strings
                .get(id as usize)
                .map(String::as_str)
                .ok_or(Error::Invalid("graph string index"))
        };
        let mut identifiers = HashSet::new();
        let packages = input.list(MAX_TABLE_RECORDS, |input| {
            let name = text(input.u()?)?;
            require(
                !name.is_empty() && identifiers.insert(name),
                "empty or duplicate package",
            )?;
            let supply = match input.b()? {
                0 if identifiers.len() == 1 || directory.role == Role::Application => Supply::Local,
                1 if directory.role == Role::Root => Supply::Companion(input.fixed()?),
                2 => Supply::Platform(input.fixed()?),
                _ => return Err(Error::Invalid("package supply")),
            };
            Ok(Package {
                id: PackageId::new(name),
                supply,
            })
        })?;
        require(
            packages
                .first()
                .is_some_and(|p| p.id == directory.id && matches!(p.supply, Supply::Local)),
            "root package identity",
        )?;
        let raw = RawTypes::read(&mut input)?;
        let mut owners = Vec::new();
        let mut names = HashSet::new();
        let mut identities = HashSet::new();
        let modules = input.list(MAX_MODULES, |input| {
            let package = input.u()? as usize;
            let group = packages
                .get(package)
                .ok_or(Error::Invalid("module package"))?;
            let name = text(input.u()?)?;
            require(names.insert((package, name)), "duplicate module name")?;
            budget.owned(name.len() + group.id.as_str().len())?;
            let realizations = directory
                .role
                .realizations(package, owners.len(), root.index());
            let id = names::module(
                group.id.as_str(),
                name,
                realizations.then_some(&identifiers),
            )?;
            require(identities.insert(id.clone()), "duplicate module identity")?;
            owners.push(id);
            let dependencies =
                input.list(MAX_MODULES, |input| Ok(ModuleRef::new(input.u()? as usize)))?;
            let location = Location::read(input)?;
            Ok(ModuleEntry {
                package,
                dependencies,
                location,
            })
        })?;
        require(
            modules.get(root.index()).is_some_and(|m| m.package == 0),
            "root module index or package",
        )?;
        let types = raw.resolve(&owners, &strings, budget, cancel)?;
        let count = input.count(MAX_FUNCTIONS)?;
        let tables = Tables {
            strings,
            modules: owners,
            types,
            functions: count,
        };
        let mut entries = Reader::new(input, &tables, Relocation::global());
        let mut functions = Vec::with_capacity(count);
        for _ in 0..count {
            check_cancel(cancel)?;
            let (identity, access) = entries.entry()?;
            let location = Location::read(&mut entries.input)?;
            functions.push(FunctionEntry {
                identity,
                access,
                location,
            });
        }
        let mut input = entries.input;
        let entry = input
            .flag()?
            .then(|| input.u().map(|id| FunctionRef::new(id as usize)))
            .transpose()?;
        for location in modules
            .iter()
            .map(|module| &module.location)
            .chain(functions.iter().map(|function| &function.location))
        {
            check_cancel(cancel)?;
            location.validate(&tables)?;
        }
        Ok((
            Self {
                root,
                overflow,
                packages,
                modules,
                functions,
                tables,
                entry,
            },
            input,
        ))
    }

    pub(super) fn records(&self) -> impl Iterator<Item = (Subject, &Location)> {
        self.modules
            .iter()
            .enumerate()
            .map(|(i, m)| (Subject::Module(i), &m.location))
            .chain(
                self.functions
                    .iter()
                    .enumerate()
                    .map(|(i, f)| (Subject::Body(i), &f.location)),
            )
    }

    pub(super) fn owner(&self, subject: Subject) -> &ModuleIdentity {
        match subject {
            Subject::Module(i) => &self.tables.modules[i],
            Subject::Body(i) => self.functions[i].identity.module(),
        }
    }

    pub(super) fn location(&self, subject: Subject) -> &Location {
        match subject {
            Subject::Module(i) => &self.modules[i].location,
            Subject::Body(i) => &self.functions[i].location,
        }
    }

    pub(super) fn location_mut(&mut self, subject: Subject) -> &mut Location {
        match subject {
            Subject::Module(i) => &mut self.modules[i].location,
            Subject::Body(i) => &mut self.functions[i].location,
        }
    }

    /// Equal bytes alone cannot authorize a platform record. Compare the
    /// selected logical owner and every resolved dictionary entry as well.
    pub(super) fn same_binding(&self, a: Subject, other: &Header, b: Subject) -> bool {
        let function = |left: usize, right: usize| {
            self.functions[left].identity == other.functions[right].identity
                && self.functions[left].access == other.functions[right].access
        };
        let module = |left: usize, right: usize| {
            self.tables
                .modules
                .get(left)
                .is_some_and(|id| Some(id) == other.tables.modules.get(right))
        };
        match (a, b) {
            (Subject::Module(i), Subject::Module(j)) => {
                let left = &self.modules[i].dependencies;
                let right = &other.modules[j].dependencies;
                if !module(i, j)
                    || left.len() != right.len()
                    || !left
                        .iter()
                        .zip(right)
                        .all(|(x, y)| module(x.index(), y.index()))
                {
                    return false;
                }
            }
            (Subject::Body(i), Subject::Body(j)) if function(i, j) => {}
            _ => return false,
        }
        let lhs = &self.location(a).maps;
        let rhs = &other.location(b).maps;
        fn same(left: &[u32], right: &[u32], eq: impl Fn(usize, usize) -> bool) -> bool {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(&x, &y)| eq(x as usize, y as usize))
        }
        same(&lhs.strings, &rhs.strings, |i, j| {
            self.tables.strings[i] == other.tables.strings[j]
        }) && same(&lhs.modules, &rhs.modules, module)
            && same(&lhs.types, &rhs.types, |i, j| {
                self.tables.types[i] == other.tables.types[j]
            })
            && same(&lhs.functions, &rhs.functions, function)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Subject {
    Module(usize),
    Body(usize),
}
