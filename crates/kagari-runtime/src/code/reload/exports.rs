//! Public names resolve to exact closed applications. Alias cycles consume one
//! path segment per step. Publication compares pairs of namespaces only once.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_bytecode::{
    evidence::{Cell, Import, Target},
    program::{CompactProgram, TypedConstant, contract::ExportTarget, sections::Subject},
};
use kagari_exec::{
    decode_limits::MAX_TABLE_RECORDS,
    exec_types::ConcreteFunctionIdentity,
    exports::path::{PublicPathError, validate_path},
};
use kagari_types::{callable::Signature, ty::Ty};

use crate::code::{LinkError, poll, reflection::FunctionMetadata};

#[derive(Debug, Default)]
pub(in crate::code) struct Exports {
    entry: Option<(ConcreteFunctionIdentity, Signature)>,
    names: HashMap<ModuleIdentity, Namespace>,
    members: HashMap<(Ty, String, Vec<Ty>), Member>,
}

#[derive(Debug, Default)]
struct Namespace {
    realization_of: Option<PackageId>,
    reachable: bool,
    modules: BTreeMap<String, ModuleIdentity>,
    types: HashMap<String, BTreeMap<Vec<Ty>, Ty>>,
    values: HashMap<String, BTreeMap<Vec<Ty>, Value>>,
}

#[derive(Debug)]
enum Value {
    Function(Arc<FunctionMetadata>),
    Native(Import),
    Constant(Arc<TypedConstant>),
    Static(Cell),
}

impl Value {
    fn compatible(&self, candidate: &Value) -> bool {
        match (self, candidate) {
            (Self::Function(old), Self::Function(new)) => old.signature == new.signature,
            (Self::Native(a), Self::Native(b)) => a == b,
            (Self::Constant(a), Self::Constant(b)) => a == b,
            (Self::Static(a), Self::Static(b)) => a == b,
            _ => false,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::code) struct Member {
    pub(in crate::code) target: Target,
    pub(in crate::code) has_receiver: bool,
}

impl Exports {
    pub(super) fn capture(
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let entry = program.entry.map(|id| {
            let body = &program.functions[id.index()];
            (body.identity.clone(), body.signature.clone())
        });
        let mut result = Self {
            entry,
            ..Self::default()
        };
        let mut functions = HashMap::new();
        let mut constants = HashMap::new();
        let mut names = HashMap::new();
        for item in program.reflection.iter().flatten() {
            poll(cancel)?;
            names.insert(&item.subject, item.name.as_str());
        }
        for module in &program.modules {
            poll(cancel)?;
            let ns = result.names.entry(module.identity.clone()).or_default();
            ns.realization_of.clone_from(&module.realization_of);
            for export in &module.exports {
                poll(cancel)?;
                let name = &export.name;
                let (arguments, value) = match &export.target {
                    ExportTarget::Module(id) => {
                        ns.modules
                            .insert(name.clone(), program.modules[id.index()].identity.clone());
                        continue;
                    }
                    ExportTarget::Type { ty, inputs } => {
                        ns.types
                            .entry(name.clone())
                            .or_default()
                            .insert(inputs.clone(), ty.clone());
                        continue;
                    }
                    ExportTarget::Function(id) => {
                        let body = &program.functions[id.index()];
                        let meta = functions.entry(*id).or_insert_with(|| {
                            let label = |subject: Subject| {
                                names.get(&subject).map(|name| (*name).to_owned())
                            };
                            Arc::new(FunctionMetadata {
                                declaration: body.identity.declaration.clone(),
                                arguments: body.identity.arguments.clone(),
                                name: label(Subject::Function(*id)),
                                parameters: (0..body.signature.params.len())
                                    .map(|i| label(Subject::Parameter(*id, i as u32)))
                                    .collect(),
                                signature: body.signature.clone(),
                            })
                        });
                        (
                            body.identity.arguments.clone(),
                            Value::Function(Arc::clone(meta)),
                        )
                    }
                    ExportTarget::Native(row) => {
                        let key = program.import(*row).ok_or(LinkError::IncompatibleExports)?;
                        (key.instance.arguments.clone(), Value::Native(key))
                    }
                    ExportTarget::Constant(row) => {
                        let value = constants.entry(*row).or_insert_with(|| {
                            Arc::new(
                                program.modules[row.owner.index()].constants[row.index as usize]
                                    .clone(),
                            )
                        });
                        (vec![], Value::Constant(Arc::clone(value)))
                    }
                    ExportTarget::Static(row) => {
                        let item = &program.modules[row.owner.index()].statics[row.index as usize];
                        (item.arguments.clone(), Value::Static(item.into()))
                    }
                    ExportTarget::Member {
                        receiver,
                        arguments,
                        has_receiver,
                        target,
                    } => {
                        let key = (receiver.clone(), name.clone(), arguments.clone());
                        let target = program
                            .target(*target)
                            .ok_or(LinkError::IncompatibleExports)?;
                        // A Native member selects its supplying application. An
                        // importer's separate slot proves the right to invoke it.
                        result.members.insert(
                            key,
                            Member {
                                target,
                                has_receiver: *has_receiver,
                            },
                        );
                        continue;
                    }
                };
                ns.values
                    .entry(name.clone())
                    .or_default()
                    .insert(arguments, value);
            }
        }
        // A dependency can supply definitions without being a public query
        // start. Only export edges from this publication's root grant that.
        let mut pending = vec![program.root];
        while let Some(id) = pending.pop() {
            poll(cancel)?;
            let module = &program.modules[id.index()];
            let ns = result
                .names
                .get_mut(&module.identity)
                .expect("captured module");
            if ns.reachable {
                continue;
            }
            ns.reachable = true;
            for item in &module.exports {
                poll(cancel)?;
                if let ExportTarget::Module(target) = item.target {
                    pending.push(target);
                }
            }
        }
        Ok(result)
    }

    pub(in crate::code) fn bindings(&self) -> impl Iterator<Item = ConcreteFunctionIdentity> + '_ {
        self.entry.iter().map(|(id, _)| id.clone()).chain(
            self.names
                .values()
                .flat_map(|ns| ns.values.values())
                .filter_map(|values| {
                    let Value::Function(meta) = values.get(&[] as &[Ty])? else {
                        return None;
                    };
                    Some(ConcreteFunctionIdentity {
                        declaration: meta.declaration.clone(),
                        arguments: vec![],
                        generated: None,
                    })
                }),
        )
    }

    pub(in crate::code) fn member(
        &self,
        receiver: &Ty,
        name: &str,
        args: &[Ty],
    ) -> Option<&Member> {
        self.members
            .get(&(receiver.clone(), name.to_owned(), args.to_vec()))
    }

    pub(in crate::code) fn members(
        &self,
    ) -> impl Iterator<Item = (&(Ty, String, Vec<Ty>), &Member)> {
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

    pub(in crate::code) fn function(
        &self,
        root: &ModuleIdentity,
        path: &str,
        arguments: &[Ty],
    ) -> Result<&FunctionMetadata, PublicPathError> {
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

    pub(in crate::code) fn types(
        &self,
        root: &ModuleIdentity,
        path: &str,
    ) -> Result<&BTreeMap<Vec<Ty>, Ty>, PublicPathError> {
        let (ns, name) = self.resolve(root, path)?;
        ns.types.get(name).ok_or_else(|| ns.missing(name))
    }

    pub(in crate::code) fn exposes(&self, ty: &Ty) -> bool {
        self.names.values().any(|ns| {
            ns.reachable
                && ns
                    .types
                    .values()
                    .any(|items| items.values().any(|value| value == ty))
        })
    }

    pub(super) fn check(&self, old: &Self, cancel: &CancellationToken) -> Result<(), LinkError> {
        let error = || LinkError::IncompatibleExports;
        if old.entry.is_some() && old.entry != self.entry {
            return Err(error());
        }
        for (key, item) in &old.members {
            poll(cancel)?;
            let next = self.members.get(key).ok_or_else(error)?;
            let equal = match (&item.target, &next.target) {
                (Target::Native(a), Target::Native(b)) => a.instance == b.instance,
                _ => item.target == next.target,
            };
            if !equal || item.has_receiver != next.has_receiver {
                return Err(error());
            }
        }
        let mut walk = Walk {
            remaining: MAX_TABLE_RECORDS,
            seen: HashSet::new(),
            pending: Vec::new(),
            cancel,
        };
        for (id, namespace) in &old.names {
            let Some(current) = self.names.get(id) else {
                return Err(LinkError::MissingModule(id.clone()));
            };
            if namespace.realization_of != current.realization_of {
                return Err(LinkError::MissingModule(id.clone()));
            }
            if namespace.reachable && !current.reachable {
                return Err(error());
            }
            walk.enqueue(id, id)?;
        }
        while let Some((left, right)) = walk.pending.pop() {
            let a = &old.names[left];
            let b = self.names.get(right).ok_or_else(error)?;
            for (name, items) in &a.values {
                let candidates = b.values.get(name).ok_or_else(error)?;
                for (args, old) in items {
                    walk.charge()?;
                    if !old.compatible(candidates.get(args).ok_or_else(error)?) {
                        return Err(error());
                    }
                }
            }
            for (name, items) in &a.types {
                let candidates = b.types.get(name).ok_or_else(error)?;
                for (args, old) in items {
                    walk.charge()?;
                    if candidates.get(args) != Some(old) {
                        return Err(error());
                    }
                }
            }
            for (name, left) in &a.modules {
                walk.enqueue(left, b.modules.get(name).ok_or_else(error)?)?;
            }
        }
        Ok(())
    }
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

struct Walk<'a> {
    remaining: usize,
    seen: HashSet<(&'a ModuleIdentity, &'a ModuleIdentity)>,
    pending: Vec<(&'a ModuleIdentity, &'a ModuleIdentity)>,
    cancel: &'a CancellationToken,
}

impl<'a> Walk<'a> {
    fn charge(&mut self) -> Result<(), LinkError> {
        poll(self.cancel)?;
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or(LinkError::ExportComparisonLimit)?;
        Ok(())
    }

    fn enqueue(
        &mut self,
        left: &'a ModuleIdentity,
        right: &'a ModuleIdentity,
    ) -> Result<(), LinkError> {
        self.charge()?;
        if self.seen.insert((left, right)) {
            self.pending.push((left, right));
        }
        Ok(())
    }
}
