//! Derive authored declarations from closed registration facts. Source admission
//! checks these documents against the independently installed executable records.
use super::{ProviderSpec, resolve::Demands};
use crate::{Error, Result, error::EmbeddingError};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{NativeDeclaration, TypeDeclaration, TypeDefKind};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::MAX_SOURCE_DOCUMENT_BYTES,
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use kagari_types::{
    scalar::BuiltinType,
    surface::builtin_type_spec,
    ty::{Ty, TyKind},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

#[derive(Default)]
struct Document<'a> {
    children: BTreeSet<&'a str>,
    provider: Option<&'a ProviderSpec>,
}

fn too_large() -> Error {
    Error::Configuration("rendered provider document exceeds source coordinate range".into())
}

pub(super) fn render(
    providers: &[ProviderSpec],
    demands: &Demands,
    cancel: &CancellationToken,
) -> Result<SourceSnapshot> {
    let mut tree = BTreeMap::<ModuleIdentity, Document>::new();
    for provider in providers {
        cancel.check()?;
        let owner = &provider.executable.identity;
        tree.entry(owner.clone()).or_default().provider = Some(provider);
        for (i, segment) in owner.segments().enumerate() {
            let parent = owner.prefix(i).expect("proper module prefix");
            tree.entry(parent).or_default().children.insert(segment);
        }
    }
    let mut scopes = BTreeMap::new();
    let mut documents = Vec::new();
    for (owner, document) in tree {
        cancel.check()?;
        let scope = scopes
            .entry(owner.package().clone())
            .or_insert_with(PackageScope::default);
        let mut body = String::new();
        for child in document.children {
            writeln!(body, "pub mod {child};").unwrap();
        }
        if let Some(spec) = document.provider {
            let mut writer = Writer {
                demands,
                owner: &owner,
                scope,
                body: &mut body,
            };
            writer.declarations(spec, cancel)?;
        }
        let key = format!(
            "provider://{}/{}.kgr",
            owner.package(),
            owner.segments().collect::<Vec<_>>().join("/")
        );
        if body.len() > MAX_SOURCE_DOCUMENT_BYTES {
            return Err(too_large());
        }
        documents.push(CapturedSource {
            key: key.clone(),
            display_name: key,
            module: owner,
            text: body,
        });
    }
    let packages =
        PackageEnvironment::new(scopes).map_err(|error| Error::Configuration(error.to_string()))?;
    Ok(SourceDatabase::new("/")
        .map_err(EmbeddingError::from)?
        .replace_captured(documents, packages, cancel)
        .map_err(EmbeddingError::from)?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FunctionKind {
    Free,
    Method,
    Index,
}

struct Writer<'a> {
    demands: &'a Demands,
    owner: &'a ModuleIdentity,
    scope: &'a mut PackageScope,
    body: &'a mut String,
}

impl Writer<'_> {
    fn declarations(&mut self, spec: &ProviderSpec, cancel: &CancellationToken) -> Result<()> {
        let module = &spec.executable;
        for schema in module
            .host_schemas
            .iter()
            .chain(&module.native_storage)
            .chain(&spec.records)
        {
            cancel.check()?;
            let def = &schema.definition;
            if let Some(fields) = spec
                .snapshots
                .get(&def.name)
                .filter(|items| !items.is_empty())
            {
                writeln!(self.body, "pub native struct {} {{", def.name).unwrap();
                for (name, &index) in fields {
                    cancel.check()?;
                    let getter = module
                        .native_declarations
                        .get(index)
                        .ok_or_else(|| Error::Configuration("missing snapshot getter".into()))?;
                    write!(self.body, "    pub val {name}: ").unwrap();
                    self.ty(&getter.function.signature.return_type)?;
                    self.body.push_str(",\n");
                }
                self.body.push_str("}\n");
            } else {
                self.schema(schema)?;
            }
        }
        let mut methods = BTreeMap::<u32, Vec<&NativeDeclaration>>::new();
        for function in &module.native_declarations {
            cancel.check()?;
            if function.declaration.depth() == 1 {
                self.function(function, FunctionKind::Free)?;
            } else {
                let id = function
                    .declaration
                    .parent()
                    .and_then(DefinitionId::occurrence)
                    .ok_or_else(|| {
                        Error::Configuration("method has no implementation identity".into())
                    })?;
                methods.entry(id).or_default().push(function);
            }
        }
        for (occurrence, group) in methods {
            let index = spec.index_impls.contains(&occurrence);
            let signature = &group[0].function.signature;
            let receiver = signature
                .params
                .first()
                .ok_or_else(|| Error::Configuration("missing method receiver".into()))?;
            self.body.push_str("impl ");
            if index {
                self.body.push_str("core::ops::Index<u64> for ");
            }
            self.ty(&receiver.ty)?;
            self.body.push_str(" {\n");
            if index {
                self.body.push_str("    type Output = ");
                self.ty(&signature.return_type)?;
                self.body.push_str(";\n");
            }
            for function in group {
                self.function(
                    function,
                    if index {
                        FunctionKind::Index
                    } else {
                        FunctionKind::Method
                    },
                )?;
            }
            self.body.push_str("}\n");
        }
        Ok(())
    }

    fn schema(&mut self, schema: &TypeDeclaration) -> Result<()> {
        let def = &schema.definition;
        let kind = match def.kind {
            TypeDefKind::NativeStorage(_) | TypeDefKind::Native(_) => {
                writeln!(self.body, "pub native struct {};", def.name).unwrap();
                return Ok(());
            }
            TypeDefKind::Struct => "struct",
            TypeDefKind::ValueStruct => "value struct",
            TypeDefKind::Host(_) => "host struct",
            TypeDefKind::Enum => "enum",
        };
        writeln!(self.body, "pub {kind} {} {{", def.name).unwrap();
        for field in &def.fields {
            let keyword = if field.mutable { "var" } else { "val" };
            write!(self.body, "    pub {keyword} {}: ", field.name).unwrap();
            if let Some(demand) = self
                .demands
                .get(&(schema.declaration.clone(), field.name.clone()))
            {
                // Use the public re-export, never a private implementation module.
                let TyKind::Struct(map) = field.ty.kind() else {
                    return Err(Error::Configuration(format!(
                        "invalid collection for {demand}"
                    )));
                };
                self.body.push_str(demand.path());
                self.sequence("<", &map.arguments, ">")?;
            } else {
                self.ty(&field.ty)?;
            }
            self.body.push_str(",\n");
        }
        for variant in &def.variants {
            write!(self.body, "    {}", variant.name).unwrap();
            if !variant.payload.is_empty() {
                let labels = variant.shape.labels();
                self.body
                    .push_str(if labels.is_some() { " { " } else { "(" });
                for (index, ty) in variant.payload.iter().enumerate() {
                    if index != 0 {
                        self.body.push_str(", ")
                    }
                    if let Some(labels) = labels {
                        let label = labels
                            .get(index)
                            .ok_or_else(|| Error::Configuration("missing variant label".into()))?;
                        write!(self.body, "{label}: ").unwrap();
                    }
                    self.ty(ty)?;
                }
                self.body
                    .push_str(if labels.is_some() { " }" } else { ")" });
            }
            self.body.push_str(",\n");
        }
        self.body.push_str("}\n");
        Ok(())
    }

    fn function(&mut self, function: &NativeDeclaration, kind: FunctionKind) -> Result<()> {
        let method = kind != FunctionKind::Free;
        let signature = &function.function.signature;
        if method {
            self.body.push_str("    ")
        }
        if kind != FunctionKind::Index {
            self.body.push_str("pub ");
        }
        write!(self.body, "native fn {}(", signature.name).unwrap();
        for (i, param) in signature.params.iter().enumerate() {
            if i > 0 {
                self.body.push_str(", ")
            }
            if method && i == 0 {
                self.body.push_str("self");
                continue;
            }
            write!(self.body, "{}: ", param.name).unwrap();
            self.ty(&param.ty)?;
        }
        self.body.push(')');
        if !matches!(
            signature.return_type.kind(),
            TyKind::Builtin(BuiltinType::Unit)
        ) {
            self.body.push_str(" -> ");
            self.ty(&signature.return_type)?;
        }
        self.body.push_str(";\n");
        Ok(())
    }

    fn nominal(&mut self, id: &DefinitionId) -> Result<()> {
        // A small portable reference can expand to the same long qualified
        // name many times. Stop during expansion, before finishing the file.
        if self.body.len() > MAX_SOURCE_DOCUMENT_BYTES {
            return Err(too_large());
        }
        let owner = id.module();
        if owner != self.owner {
            if owner.package().as_str() == "kagari-core" {
                self.body.push_str("core::");
            } else if owner.package().as_str() == "kagari-alloc" {
                self.body.push_str("alloc::");
            } else if owner.package() == self.owner.package() {
                self.body.push_str("crate::");
            } else {
                let package = owner.package();
                self.scope
                    .dependency_aliases
                    .insert(package.as_str().to_owned(), package.clone());
                write!(self.body, "{package}::").unwrap();
            }
            for segment in owner.segments() {
                write!(self.body, "{segment}::").unwrap()
            }
        }
        self.body.push_str(
            id.name()
                .ok_or_else(|| Error::Configuration("unnamed provider type".into()))?,
        );
        Ok(())
    }

    fn ty(&mut self, ty: &Ty) -> Result<()> {
        match ty.kind() {
            TyKind::Builtin(BuiltinType::String) => self.body.push_str("alloc::string::String"),
            TyKind::Builtin(kind) => self.body.push_str(
                builtin_type_spec(*kind)
                    .ok_or_else(|| Error::Configuration("unrenderable builtin type".into()))?
                    .name,
            ),
            TyKind::Host(t)
            | TyKind::Struct(t)
            | TyKind::ValueStruct(t)
            | TyKind::Enum(t)
            | TyKind::NativeObject(t) => {
                self.nominal(&t.declaration)?;
                if !t.arguments.is_empty() {
                    self.sequence("<", &t.arguments, ">")?;
                }
            }
            TyKind::Function { params, result } => {
                self.sequence("fn(", params, ") -> ")?;
                self.ty(result)?;
            }
            TyKind::Tuple(items) => {
                self.sequence("(", items, if items.len() == 1 { ",)" } else { ")" })?
            }
            TyKind::Array(item) => {
                self.body.push('[');
                self.ty(item)?;
                self.body.push(']');
            }
            _ => {
                return Err(Error::Configuration(format!(
                    "unsupported provider type {ty:?}"
                )));
            }
        }
        Ok(())
    }

    fn sequence(&mut self, open: &str, items: &[Ty], close: &str) -> Result<()> {
        self.body.push_str(open);
        for (index, ty) in items.iter().enumerate() {
            if index != 0 {
                self.body.push_str(", ")
            }
            self.ty(ty)?;
        }
        self.body.push_str(close);
        Ok(())
    }
}
