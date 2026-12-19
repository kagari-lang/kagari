//! Public names resolve to exact closed applications. Alias cycles consume one
//! path segment per step.
use std::{collections::HashMap, sync::Arc};

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    evidence::Target,
    program::{
        CompactProgram, CompactTarget,
        contract::{BodyRole, ExportTarget},
        sections::Subject,
    },
};
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity,
    exports::path::{PublicPathError, validate_path},
    ids::FunctionRef,
};
use kagari_types::{callable::Signature, ty::Ty, visibility::Visibility};
use rpds::{HashTrieMapSync, RedBlackTreeMapSync};

use crate::code::{LinkError, poll, reflection::FunctionMetadata};

#[derive(Debug, Clone, Default)]
pub(in crate::code) struct Exports {
    names: HashTrieMapSync<ModuleIdentity, Namespace>,
    members: HashTrieMapSync<(Ty, String, Vec<Ty>), Member>,
    labels: HashTrieMapSync<ConcreteFunctionIdentity, Labels>,
}

#[derive(Debug, PartialEq, Eq)]
struct Function {
    identity: ConcreteFunctionIdentity,
    signature: Signature,
}

#[derive(Debug)]
struct Labels {
    name: Option<String>,
    parameters: Vec<Option<String>>,
}

#[derive(Debug, Clone, Default)]
struct Namespace {
    reachable: bool,
    modules: RedBlackTreeMapSync<String, ModuleIdentity>,
    types: HashTrieMapSync<String, RedBlackTreeMapSync<Vec<Ty>, Ty>>,
    values: HashTrieMapSync<String, RedBlackTreeMapSync<Vec<Ty>, Value>>,
}

#[derive(Debug)]
enum Value {
    Function(Arc<Function>),
    Other,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::code) struct Member {
    pub(in crate::code) target: Target,
    pub(in crate::code) has_receiver: bool,
}

impl Exports {
    pub(in crate::code) fn capture(
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut result = Self::default();
        result.extend(
            program,
            &program.modules[program.root.index()].identity,
            |_| None,
            cancel,
        )?;
        Ok(result)
    }

    /// The verified input adds fresh names. Use the installed root even when
    /// the change has its own local module numbering or no modules at all.
    pub(super) fn extend<'a>(
        &mut self,
        program: &'a CompactProgram,
        root: &ModuleIdentity,
        installed: impl Fn(FunctionRef) -> Option<(&'a ConcreteFunctionIdentity, &'a Signature)>,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let resolve = |id: FunctionRef| {
            program
                .functions
                .get(id.index())
                .map(|body| (&body.identity, &body.signature))
                .or_else(|| installed(id))
                .ok_or(LinkError::IncompatibleExports)
        };
        self.describe(program, cancel)?;
        let mut functions = HashMap::new();
        let mut pending = Vec::new();
        for module in &program.modules {
            poll(cancel)?;
            if module.exports.is_empty() && self.names.contains_key(&module.identity) {
                continue;
            }
            let mut ns = self
                .names
                .get(&module.identity)
                .cloned()
                .unwrap_or_default();
            for export in &module.exports {
                poll(cancel)?;
                let name = &export.name;
                let (arguments, value) = match &export.target {
                    ExportTarget::Module(id) => {
                        let target = &program.modules[id.index()].identity;
                        if ns.reachable {
                            enqueue(&mut pending, target)?;
                        }
                        ns.modules.insert_mut(name.clone(), target.clone());
                        continue;
                    }
                    ExportTarget::Type { ty, inputs } => {
                        insert(&mut ns.types, name, inputs.clone(), ty.clone());
                        continue;
                    }
                    ExportTarget::Function(id) => {
                        let (identity, signature) = resolve(*id)?;
                        let function = functions.entry(*id).or_insert_with(|| {
                            Arc::new(Function {
                                identity: identity.clone(),
                                signature: signature.clone(),
                            })
                        });
                        (
                            identity.arguments.clone(),
                            Value::Function(Arc::clone(function)),
                        )
                    }
                    ExportTarget::Native(row) => {
                        let key = program.import(*row).ok_or(LinkError::IncompatibleExports)?;
                        (key.instance.arguments.clone(), Value::Other)
                    }
                    ExportTarget::Constant(_) => (vec![], Value::Other),
                    ExportTarget::Static(row) => {
                        let item = &program.modules[row.owner.index()].statics[row.index as usize];
                        (item.arguments.clone(), Value::Other)
                    }
                    ExportTarget::Member {
                        receiver,
                        arguments,
                        has_receiver,
                        target,
                    } => {
                        let key = (receiver.clone(), name.clone(), arguments.clone());
                        let target = match *target {
                            CompactTarget::Function(id) => Target::Script(resolve(id)?.0.clone()),
                            CompactTarget::Native(row) => Target::Native(
                                program.import(row).ok_or(LinkError::IncompatibleExports)?,
                            ),
                        };
                        // A Native member selects its supplying application. An
                        // importer's separate slot proves the right to invoke it.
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
                insert(&mut ns.values, name, arguments, value);
            }
            self.names.insert_mut(module.identity.clone(), ns);
        }
        // Only new edges from reachable namespaces and the initial root can
        // expose existing modules. Traverse their old and new edges together.
        if !self.names[root].reachable {
            enqueue(&mut pending, root)?;
        }
        while let Some(id) = pending.pop() {
            poll(cancel)?;
            if self.names[&id].reachable {
                continue;
            }
            let ns = self.names.get_mut(&id).expect("captured module");
            ns.reachable = true;
            for target in ns.modules.values() {
                poll(cancel)?;
                enqueue(&mut pending, target)?;
            }
        }
        Ok(())
    }

    /// Labels belong to the application, independently of its aliases. A
    /// replacement with stripped tools clears only that body's old labels.
    fn describe(
        &mut self,
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let mut descriptions = HashMap::new();
        for item in program.reflection.iter().flatten() {
            poll(cancel)?;
            let (id, parameter) = match item.subject {
                Subject::Function(id) => (id, None),
                Subject::Parameter(id, index) => (id, Some(index)),
                _ => continue,
            };
            let body = &program.functions[id.index()];
            if body.role != BodyRole::Ordinary || body.access != Visibility::Public {
                continue;
            }
            let labels = descriptions.entry(id).or_insert_with(|| Labels {
                name: None,
                parameters: vec![None; body.signature.params.len()],
            });
            let place = match parameter {
                None => &mut labels.name,
                Some(index) => &mut labels.parameters[index as usize],
            };
            *place = Some(item.name.clone());
        }
        if !self.labels.is_empty() {
            for (index, body) in program.functions.iter().enumerate() {
                poll(cancel)?;
                if body.role == BodyRole::Ordinary
                    && body.access == Visibility::Public
                    && !descriptions.contains_key(&FunctionRef::new(index))
                    && self.labels.contains_key(&body.identity)
                {
                    self.labels.remove_mut(&body.identity);
                }
            }
        }
        for (id, labels) in descriptions {
            poll(cancel)?;
            self.labels
                .insert_mut(program.functions[id.index()].identity.clone(), labels);
        }
        Ok(())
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

    fn callable(
        &self,
        root: &ModuleIdentity,
        path: &str,
        arguments: &[Ty],
    ) -> Result<&Function, PublicPathError> {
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

    pub(in crate::code) fn function(
        &self,
        root: &ModuleIdentity,
        path: &str,
        arguments: &[Ty],
    ) -> Result<&ConcreteFunctionIdentity, PublicPathError> {
        Ok(&self.callable(root, path, arguments)?.identity)
    }

    pub(in crate::code) fn metadata(
        &self,
        root: &ModuleIdentity,
        path: &str,
        arguments: &[Ty],
    ) -> Result<FunctionMetadata, PublicPathError> {
        let function = self.callable(root, path, arguments)?;
        let labels = self.labels.get(&function.identity);
        Ok(FunctionMetadata {
            declaration: function.identity.declaration.clone(),
            arguments: function.identity.arguments.clone(),
            signature: function.signature.clone(),
            name: labels.and_then(|labels| labels.name.clone()),
            parameters: labels.map_or_else(
                || vec![None; function.signature.params.len()],
                |labels| labels.parameters.clone(),
            ),
        })
    }

    pub(in crate::code) fn types(
        &self,
        root: &ModuleIdentity,
        path: &str,
    ) -> Result<&RedBlackTreeMapSync<Vec<Ty>, Ty>, PublicPathError> {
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
}

fn enqueue(pending: &mut Vec<ModuleIdentity>, id: &ModuleIdentity) -> Result<(), LinkError> {
    pending
        .try_reserve(1)
        .map_err(|_| LinkError::Allocation("reachable namespaces"))?;
    pending.push(id.clone());
    Ok(())
}

fn insert<T>(
    names: &mut HashTrieMapSync<String, RedBlackTreeMapSync<Vec<Ty>, T>>,
    name: &str,
    arguments: Vec<Ty>,
    value: T,
) {
    if let Some(items) = names.get_mut(name) {
        items.insert_mut(arguments, value);
    } else {
        let mut items = RedBlackTreeMapSync::default();
        items.insert_mut(arguments, value);
        names.insert_mut(name.to_owned(), items);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::{
        StagedProgram,
        tests::{add_body, emit, empty_product, verify},
    };
    use kagari_bytecode::{
        program::{ModuleRef, contract::Export, sections::Item},
        word::{Opcode, Operands},
    };
    use kagari_types::scalar::BuiltinType;

    #[test]
    fn new_aliases_follow_installed_edges_and_application_labels_across_patches() {
        let cancel = CancellationToken::default();
        let mut program = empty_product("patch-exports");
        let root = program.modules[0].identity.clone();
        let link = |name: &str, index| Export {
            name: name.into(),
            target: ExportTarget::Module(ModuleRef::new(index)),
        };
        let mut bridge = program.modules[0].clone();
        bridge.identity = root.child("bridge").unwrap();
        let mut leaf = program.modules[0].clone();
        leaf.identity = root.child("leaf").unwrap();
        let mut hidden = program.modules[0].clone();
        hidden.identity = root.child("hidden").unwrap();
        let ty = Ty::builtin(BuiltinType::I32);
        let hidden_ty = Ty::builtin(BuiltinType::Bool);
        hidden.exports.push(Export {
            name: "Flag".into(),
            target: ExportTarget::Type {
                ty: hidden_ty.clone(),
                inputs: vec![],
            },
        });
        leaf.exports = vec![
            link("leaf", 2),
            Export {
                name: "Count".into(),
                target: ExportTarget::Type {
                    ty: ty.clone(),
                    inputs: vec![],
                },
            },
        ];
        bridge.dependencies.push(ModuleRef::new(2));
        bridge.exports = vec![link("bridge", 1), link("nested", 2)];
        program.modules[0]
            .dependencies
            .extend([ModuleRef::new(1), ModuleRef::new(3)]);
        program.modules.extend([bridge, leaf, hidden]);
        let index = add_body(&mut program, "work", Ty::builtin(BuiltinType::Unit));
        let body = &mut program.functions[index];
        body.access = Visibility::Public;
        emit(body, Opcode::ReturnUnit, Operands::None);
        let id = FunctionRef::new(index);
        let alias = |name: &str| Export {
            name: name.into(),
            target: ExportTarget::Function(id),
        };
        program.modules[0].exports.push(alias("first"));
        let labels = |label: &str| {
            Some(vec![Item {
                subject: Subject::Function(id),
                name: label.into(),
                attributes: vec![],
            }])
        };
        program.reflection = labels("old");
        let slots = [Some(id)];
        let base = StagedProgram::link(verify(program.clone()), &cancel).unwrap();
        let original = &base.reload.exports;
        assert!(!original.exposes(&ty));

        // Local M0 stays hidden. The bridge's edge to the leaf and the body
        // of F0 are absent from this input and must resolve in the base.
        let mut delta = empty_product("patch-exports");
        let mut owner = delta.modules[0].clone();
        owner.exports = vec![link("api", 2), alias("second")];
        let mut bridge = delta.modules[0].clone();
        bridge.identity = root.child("bridge").unwrap();
        delta.modules[0].identity = root.child("hidden").unwrap();
        delta.modules.extend([owner, bridge]);
        let added = original.patch(&delta, &base, &slots, &cancel).unwrap();
        assert!(added.exposes(&ty));
        assert!(!added.exposes(&hidden_ty));
        assert!(!original.exposes(&ty));
        assert_eq!(
            original.function(&root, "second", &[]),
            Err(PublicPathError::NotFound)
        );
        let mut replacement = empty_product("patch-exports");
        replacement.functions = program.functions;
        replacement.reflection = labels("new");
        let changed = added.patch(&replacement, &base, &slots, &cancel).unwrap();
        assert!(added.names.ptr_eq(&changed.names));
        replacement.reflection = None;
        let stripped = changed.patch(&replacement, &base, &slots, &cancel).unwrap();
        let label =
            |exports: &Exports, name: &str| exports.metadata(&root, name, &[]).unwrap().name;
        for name in ["first", "second"] {
            assert_eq!(label(&added, name).as_deref(), Some("old"));
            assert_eq!(label(&changed, name).as_deref(), Some("new"));
            assert_eq!(label(&stripped, name), None);
        }
    }
}
