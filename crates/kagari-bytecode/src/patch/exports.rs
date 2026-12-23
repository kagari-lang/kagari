//! The checked namespace is also the installation's collision index.
//! No body, debug label or previous publication is reachable from a name.
use super::{Contracts, Reference, directory::CAPACITY};
use crate::{
    catalog::check,
    evidence::Target,
    program::{CompactProgram, CompactTarget, TypedConstant, contract::ExportTarget},
    verify::{Rule, VerifiedCompactProgram, VerifyError},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity,
    exports::path::{PublicPathError, validate_path},
    ids::FunctionRef,
};
use kagari_types::ty::Ty;
use rpds::{HashTrieMapSync, RedBlackTreeMapSync};

#[derive(Debug, Clone, Default)]
pub struct Exports {
    names: HashTrieMapSync<ModuleIdentity, Namespace>,
    members: HashTrieMapSync<(Ty, String, Vec<Ty>), Member>,
}

#[derive(Debug, Clone, Default)]
struct Namespace {
    reachable: bool,
    exposed: bool,
    modules: RedBlackTreeMapSync<String, ModuleIdentity>,
    types: HashTrieMapSync<String, RedBlackTreeMapSync<Vec<Ty>, Ty>>,
    values: HashTrieMapSync<String, Values>,
}

#[derive(Debug, Clone)]
enum Value {
    Function(ConcreteFunctionIdentity),
    Constant(TypedConstant),
    Other,
}

#[derive(Debug, Clone)]
enum Values {
    Plain(Value),
    Applied(RedBlackTreeMapSync<Vec<Ty>, Value>),
}

impl Values {
    fn get(&self, arguments: &[Ty]) -> Option<&Value> {
        match self {
            Self::Plain(value) => arguments.is_empty().then_some(value),
            Self::Applied(values) => values.get(arguments),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Member {
    pub target: Target,
    pub has_receiver: bool,
}

impl Contracts {
    pub fn exports(&self) -> &Exports {
        &self.installed.exports
    }

    pub fn exposed(&self, owner: &ModuleIdentity) -> bool {
        self.exports().names.get(owner).is_some_and(|n| n.exposed)
    }

    pub fn has_constant(&self, owner: &ModuleIdentity, name: &str) -> bool {
        self.exports().constant(owner, name).is_some()
    }

    pub fn exports_value(&self, owner: &ModuleIdentity, name: &str, arguments: &[Ty]) -> bool {
        self.exports().value(owner, name, arguments).is_some()
    }

    pub fn exports_type(&self, owner: &ModuleIdentity, name: &str, inputs: &[Ty]) -> bool {
        self.exports()
            .names
            .get(owner)
            .and_then(|n| n.types.get(name))
            .is_some_and(|t| t.contains_key(inputs))
    }

    pub fn exports_member(&self, receiver: &Ty, name: &str, arguments: &[Ty]) -> bool {
        self.exports().member(receiver, name, arguments).is_some()
    }

    pub fn exports_module(&self, owner: &ModuleIdentity, name: &str) -> bool {
        self.exports()
            .names
            .get(owner)
            .is_some_and(|n| n.modules.contains_key(name))
    }
}

impl Exports {
    /// Execution-only installation with no patch directory.
    pub fn new(
        product: &VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        let mut exports = Self::default();
        exports.extend(product.program(), &[], true, cancel)?;
        Ok(exports)
    }

    fn value(&self, owner: &ModuleIdentity, name: &str, arguments: &[Ty]) -> Option<&Value> {
        self.names.get(owner)?.values.get(name)?.get(arguments)
    }

    pub(super) fn constant(&self, owner: &ModuleIdentity, name: &str) -> Option<&TypedConstant> {
        let Value::Constant(value) = self.value(owner, name, &[])? else {
            return None;
        };
        Some(value)
    }

    pub(super) fn extend(
        &mut self,
        program: &CompactProgram,
        refs: &[Reference],
        initial: bool,
        cancel: &CancellationToken,
    ) -> Result<(), VerifyError> {
        let mut pending = Vec::new();
        let application = |f: FunctionRef| {
            program.functions.get(f.index()).map_or_else(
                || &refs[f.index() - program.functions.len()].identity,
                |body| &body.identity,
            )
        };
        for (owner, module) in program.modules.iter().enumerate() {
            check(cancel)?;
            if !initial && module.exports.is_empty() {
                continue;
            }
            let mut ns = self
                .names
                .get(&module.identity)
                .cloned()
                .unwrap_or_default();
            for export in &module.exports {
                check(cancel)?;
                let name = &export.name;
                let (args, value) = match &export.target {
                    ExportTarget::Module(id) => {
                        let target = &program.modules[id.index()].identity;
                        if !initial {
                            fresh(!ns.modules.contains_key(name))?;
                        }
                        if ns.reachable {
                            enqueue(&mut pending, target)?;
                        }
                        ns.exposed |= id.index() == owner;
                        ns.modules.insert_mut(name.clone(), target.clone());
                        continue;
                    }
                    ExportTarget::Type { inputs, ty } => {
                        if let Some(types) = ns.types.get_mut(name) {
                            if !initial {
                                fresh(!types.contains_key(inputs))?;
                            }
                            types.insert_mut(inputs.clone(), ty.clone());
                        } else {
                            let mut types = RedBlackTreeMapSync::default();
                            types.insert_mut(inputs.clone(), ty.clone());
                            ns.types.insert_mut(name.clone(), types);
                        }
                        continue;
                    }
                    ExportTarget::Function(id) => {
                        let key = application(*id);
                        (&key.arguments[..], Value::Function(key.clone()))
                    }
                    ExportTarget::Constant(r) => {
                        let item = if r.owner.index() == owner {
                            Value::Constant(module.constants[r.index as usize].clone())
                        } else {
                            Value::Other
                        };
                        (&[][..], item)
                    }
                    ExportTarget::Native(r) => (
                        &program.modules[r.owner.index()].native_imports[r.index as usize]
                            .instance
                            .arguments[..],
                        Value::Other,
                    ),
                    ExportTarget::Static(r) => (
                        &program.modules[r.owner.index()].statics[r.index as usize].arguments[..],
                        Value::Other,
                    ),
                    ExportTarget::Member {
                        receiver,
                        arguments,
                        has_receiver,
                        target,
                    } => {
                        let key = (receiver.clone(), name.clone(), arguments.clone());
                        if !initial {
                            fresh(!self.members.contains_key(&key))?;
                        }
                        let target = match *target {
                            CompactTarget::Function(id) => Target::Script(application(id).clone()),
                            CompactTarget::Native(row) => {
                                Target::Native(program.import(row).expect("verified member import"))
                            }
                        };
                        self.members.insert_mut(
                            key,
                            Member {
                                target,
                                has_receiver: *has_receiver,
                            },
                        );
                        continue;
                    }
                };
                if let Some(values) = ns.values.get_mut(name) {
                    if !initial {
                        fresh(values.get(args).is_none())?;
                    }
                    if let Values::Plain(old) = values {
                        let mut map = RedBlackTreeMapSync::default();
                        map.insert_mut(Vec::new(), old.clone());
                        *values = Values::Applied(map);
                    }
                    let Values::Applied(map) = values else {
                        unreachable!()
                    };
                    map.insert_mut(args.to_vec(), value);
                } else {
                    let values = if args.is_empty() {
                        Values::Plain(value)
                    } else {
                        let mut map = RedBlackTreeMapSync::default();
                        map.insert_mut(args.to_vec(), value);
                        Values::Applied(map)
                    };
                    ns.values.insert_mut(name.clone(), values);
                }
            }
            self.names.insert_mut(module.identity.clone(), ns);
        }
        if initial {
            enqueue(
                &mut pending,
                &program.modules[program.root.index()].identity,
            )?;
        }
        while let Some(id) = pending.pop() {
            check(cancel)?;
            if self.names[&id].reachable {
                continue;
            }
            let ns = self.names.get_mut(&id).expect("captured module");
            ns.reachable = true;
            for target in ns.modules.values() {
                check(cancel)?;
                enqueue(&mut pending, target)?;
            }
        }
        Ok(())
    }

    pub fn member(&self, receiver: &Ty, name: &str, args: &[Ty]) -> Option<&Member> {
        self.members
            .get(&(receiver.clone(), name.to_owned(), args.to_vec()))
    }

    pub fn members(&self) -> impl Iterator<Item = (&(Ty, String, Vec<Ty>), &Member)> {
        self.members.iter()
    }

    fn resolve<'a>(
        &self,
        start: &ModuleIdentity,
        path: &'a str,
    ) -> Result<(&Namespace, &'a str), PublicPathError> {
        validate_path(path)?;
        let mut ns = self.names.get(start).ok_or(PublicPathError::InvalidGraph)?;
        let mut parts = path.split("::").peekable();
        while let Some(name) = parts.next() {
            if parts.peek().is_none() {
                return Ok((ns, name));
            }
            let next = ns.modules.get(name).ok_or(PublicPathError::NotFound)?;
            ns = self.names.get(next).ok_or(PublicPathError::InvalidGraph)?;
        }
        Err(PublicPathError::InvalidPath)
    }

    pub fn function(
        &self,
        root: &ModuleIdentity,
        path: &str,
        arguments: &[Ty],
    ) -> Result<&ConcreteFunctionIdentity, PublicPathError> {
        let (ns, name) = self.resolve(root, path)?;
        if let Some(values) = ns.values.get(name) {
            return match values.get(arguments) {
                Some(Value::Function(meta)) => Ok(meta),
                Some(_) => Err(PublicPathError::WrongTargetKind),
                None => Err(PublicPathError::NotFound),
            };
        }
        Err(ns.missing(name))
    }

    pub fn types(
        &self,
        root: &ModuleIdentity,
        path: &str,
    ) -> Result<&RedBlackTreeMapSync<Vec<Ty>, Ty>, PublicPathError> {
        let (ns, name) = self.resolve(root, path)?;
        ns.types.get(name).ok_or_else(|| ns.missing(name))
    }

    pub fn exposes(&self, ty: &Ty) -> bool {
        self.names.values().any(|ns| {
            ns.reachable
                && ns
                    .types
                    .values()
                    .any(|items| items.values().any(|value| value == ty))
        })
    }
}

fn enqueue(pending: &mut Vec<ModuleIdentity>, id: &ModuleIdentity) -> Result<(), VerifyError> {
    pending.try_reserve(1).map_err(|_| CAPACITY)?;
    pending.push(id.clone());
    Ok(())
}

fn fresh(vacant: bool) -> Result<(), VerifyError> {
    Rule::Update.require(vacant, "installed export collision")
}

impl Namespace {
    fn missing(&self, name: &str) -> PublicPathError {
        if self.modules.contains_key(name)
            || self.types.contains_key(name)
            || self.values.contains_key(name)
        {
            PublicPathError::WrongTargetKind
        } else {
            PublicPathError::NotFound
        }
    }
}
