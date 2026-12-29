//! Optional reflection labels follow the current binding, including through aliases.
use crate::code::{LinkError, Published, poll, reflection::FunctionMetadata};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::{CompactProgram, contract::BodyRole, sections::Subject};
use kagari_exec::exports::path::PublicPathError;
use kagari_types::{ty::Ty, visibility::Visibility};
use std::sync::Arc;

#[derive(Debug)]
pub(in crate::code) struct Labels {
    name: Option<String>,
    parameters: Vec<Option<String>>,
}

impl Labels {
    /// Move verified labels to their wire positions before consuming the bodies.
    /// Only bindings supplied by this input can acquire or lose labels.
    pub(in crate::code) fn collect(
        program: &mut CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Vec<Option<Arc<Self>>>, LinkError> {
        let mut rows = Vec::new();
        let Some(items) = program.reflection.take() else {
            return Ok(rows);
        };
        rows.try_reserve_exact(program.functions.len())
            .map_err(|_| LinkError::Allocation("reflection labels"))?;
        rows.resize_with(program.functions.len(), || None);
        for item in items {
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
            let row = rows[id.index()].get_or_insert_with(|| {
                Arc::new(Self {
                    name: None,
                    parameters: vec![None; body.signature.params.len()],
                })
            });
            let labels = Arc::get_mut(row).expect("unpublished labels");
            let place = match parameter {
                None => &mut labels.name,
                Some(index) => &mut labels.parameters[index as usize],
            };
            *place = Some(item.name);
        }
        Ok(rows)
    }
}

impl Published {
    pub(crate) fn function_metadata(
        &self,
        path: &str,
        arguments: &[Ty],
    ) -> Result<FunctionMetadata, PublicPathError> {
        let identity =
            self.reload
                .catalog
                .exports()
                .function(&self.reload.root, path, arguments)?;
        let slot = self
            .function_ref(identity)
            .ok_or(PublicPathError::InvalidGraph)?;
        let binding = self
            .revision
            .code
            .active_funcs
            .get(slot.index())
            .ok_or(PublicPathError::InvalidGraph)?;
        let function = binding
            .target
            .unit
            .body(binding.target.local)
            .ok_or(PublicPathError::InvalidGraph)?;
        let labels = binding.labels.as_deref();
        Ok(FunctionMetadata {
            declaration: identity.declaration.clone(),
            arguments: identity.arguments.clone(),
            signature: function.signature.clone(),
            name: labels.and_then(|labels| labels.name.clone()),
            parameters: labels.map_or_else(
                || vec![None; function.signature.params.len()],
                |labels| labels.parameters.clone(),
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::{
        Published,
        tests::{add_body, emit, empty_product, patch, verify},
    };
    use kagari_bytecode::{
        patch::{Function, Part, Patch},
        program::{
            ModuleRef,
            contract::{Export, ExportTarget},
            sections::Item,
        },
        word::{Opcode, Operands},
    };
    use kagari_exec::ids::FunctionRef;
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
        let base = Published::link(verify(program.clone()), &cancel).unwrap();
        let original = base.reload.catalog.exports();
        assert!(!original.exposes(&ty));

        // Local M0 stays hidden. The bridge's edge to the leaf and the body
        // of F0 are absent from this input and must resolve in the base.
        let mut owner = Part::new(root.clone());
        owner.module.exports = vec![link("api", 2), alias("second")];
        let delta = Patch {
            modules: vec![
                Part::new(root.child("hidden").unwrap()),
                owner,
                Part::new(root.child("bridge").unwrap()),
            ],
            functions: vec![Function::Reference(
                program.functions[index].identity.clone(),
            )],
            ..Patch::default()
        };
        let added = patch::prepare(&base, &delta, &cancel).unwrap();
        assert!(added.next.reload.catalog.exports().exposes(&ty));
        assert!(!added.next.reload.catalog.exports().exposes(&hidden_ty));
        assert!(!original.exposes(&ty));
        assert_eq!(
            original.function(&root, "second", &[]),
            Err(PublicPathError::NotFound)
        );
        let mut replacement = Patch {
            modules: vec![Part::new(root.clone())],
            functions: vec![Function::Replace(program.functions[index].clone())],
            reflection: labels("new"),
            ..Patch::default()
        };
        let changed = patch::prepare(&added.next, &replacement, &cancel).unwrap();
        replacement.reflection = None;
        let stripped = patch::prepare(&changed.next, &replacement, &cancel).unwrap();
        let label =
            |program: &Published, name: &str| program.function_metadata(name, &[]).unwrap().name;
        for name in ["first", "second"] {
            assert_eq!(label(&added.next, name).as_deref(), Some("old"));
            assert_eq!(label(&changed.next, name).as_deref(), Some("new"));
            assert_eq!(label(&stripped.next, name), None);
        }
    }
}
