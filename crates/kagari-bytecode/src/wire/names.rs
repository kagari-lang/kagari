//! Opaque, reversible local names. No binder, location, selector recipe or
//! implementation proof is read from a symbol. Only the installed registry
//! can give a qualified binding any additional meaning.

use super::{Error, require};
use crate::program::contract::callable_symbol;
use kagari_base::identity::{
    DefinitionKind, MAX_IDENTITY_PATH_SEGMENTS, ModuleIdentity, definition::DefinitionId,
};
use std::{collections::HashSet, fmt::Write, str::FromStr};

// A plain local identifier can itself be a spelling used for a structured
// identifier. Reserve only complete canonical spellings. An extra '@' quotes
// a collision, including a collision that is already quoted.
fn qualified_part(name: &str) -> Option<&str> {
    let rest = name.strip_prefix('@')?.trim_start_matches('@');
    Some(&name[name.len() - rest.len() - 1..])
}

fn plain(name: &str, structured: impl FnOnce(&str) -> bool) -> String {
    if qualified_part(name).is_some_and(structured) {
        format!("@{name}")
    } else {
        name.to_owned()
    }
}

fn unpack<T>(name: &str, structured: impl FnOnce(&str) -> Option<T>) -> Result<T, &str> {
    if let Some(tail) = qualified_part(name)
        && let Some(id) = structured(tail)
    {
        return if tail == name {
            Ok(id)
        } else {
            Err(&name[1..])
        };
    }
    Err(name)
}

fn root_name(package: &str) -> &str {
    if package.starts_with('@') {
        "@root"
    } else {
        package
    }
}

fn path_name(owner: &ModuleIdentity, package: &str) -> String {
    let namespace = if owner.package() == package {
        ""
    } else {
        owner.package().as_str()
    };
    let mut name = format!("@{}:{namespace}", namespace.len());
    for part in owner.segments() {
        write!(name, "{}:{part}", part.len()).unwrap();
    }
    name
}

fn structured_module(
    package: &str,
    name: &str,
    realizations: Option<&HashSet<&str>>,
) -> Option<ModuleIdentity> {
    if name == root_name(package) {
        return Some(ModuleIdentity::root(package));
    }
    let mut tail = name.strip_prefix('@')?;
    let n = number::<usize>(&mut tail)?;
    let (namespace, mut tail) = tail.split_at_checked(n)?;
    let local = namespace.is_empty();
    if !local && realizations.is_none_or(|declared| declared.contains(namespace)) {
        return None;
    }
    let mut parts = Vec::new();
    while !tail.is_empty() {
        let n = number::<usize>(&mut tail)?;
        let (part, rest) = tail.split_at_checked(n)?;
        if part.is_empty() || parts.len() >= MAX_IDENTITY_PATH_SEGMENTS {
            return None;
        }
        parts.push(part);
        tail = rest;
    }
    if local && parts.len() < 2 {
        return None;
    }
    let id = ModuleIdentity::new(if local { package } else { namespace }, parts).ok()?;
    (path_name(&id, package) == name).then_some(id)
}

pub(super) fn module_name(
    owner: &ModuleIdentity,
    package: &str,
    realizations: Option<&HashSet<&str>>,
) -> String {
    if owner.package() != package || owner.path_len() > 1 {
        return path_name(owner, package);
    }
    let Some(segment) = owner.segment(0) else {
        return root_name(package).to_owned();
    };
    if !package.starts_with('@') && segment.trim_start_matches('@') == package {
        return format!("@{segment}");
    }
    plain(segment, |s| {
        structured_module(package, s, realizations).is_some()
    })
}

pub(super) fn module(
    package: &str,
    name: &str,
    realizations: Option<&HashSet<&str>>,
) -> Result<ModuleIdentity, Error> {
    require(!package.is_empty() && !name.is_empty(), "empty module name")?;
    if name == root_name(package) {
        return Ok(ModuleIdentity::root(package));
    }
    let raw = if !package.starts_with('@') && name.trim_start_matches('@') == package {
        &name[1..]
    } else {
        match unpack(name, |s| structured_module(package, s, realizations)) {
            Ok(id) => return Ok(id),
            Err(raw) => raw,
        }
    };
    ModuleIdentity::new(package, [raw]).map_err(|_| Error::Limit("module name"))
}

const KINDS: &[DefinitionKind] = &[
    DefinitionKind::Function,
    DefinitionKind::Method,
    DefinitionKind::Impl,
    DefinitionKind::Struct,
    DefinitionKind::Enum,
    DefinitionKind::Trait,
    DefinitionKind::Static,
    DefinitionKind::Const,
    DefinitionKind::Field,
    DefinitionKind::Variant,
    DefinitionKind::AssociatedType,
    DefinitionKind::NativeType,
    DefinitionKind::HostType,
    DefinitionKind::Module,
    DefinitionKind::TypeAlias,
];

fn valid_kind(id: &DefinitionId, default: DefinitionKind) -> bool {
    if default == DefinitionKind::Function {
        callable_symbol(id)
    } else {
        id.kind() == Some(default)
    }
}

pub(crate) fn symbol(id: &DefinitionId, default: DefinitionKind) -> Result<String, Error> {
    let name = id.name().ok_or(Error::Invalid("missing symbol"))?;
    // A compound spelling of another kind decodes as a literal name.
    require(valid_kind(id, default), "symbol kind")?;
    if id.depth() == 1 && id.kind() == Some(default) && id.occurrence() == Some(0) {
        require(!name.is_empty(), "empty local symbol")?;
        let root = id.parent().unwrap();
        return Ok(plain(name, |s| {
            structured_symbol(root, s, default).is_some()
        }));
    }
    compound(id)
}

fn compound(id: &DefinitionId) -> Result<String, Error> {
    let mut key = String::from("@");
    for item in id.segments() {
        let kind = KINDS
            .iter()
            .position(|&kind| kind == item.kind)
            .ok_or(Error::Invalid("symbol kind"))?;
        write!(
            key,
            "{kind}:{}:{}:{}",
            item.occurrence,
            item.name.len(),
            item.name
        )
        .unwrap();
    }
    Ok(key)
}

pub(super) fn definition(
    module: &ModuleIdentity,
    default: DefinitionKind,
    name: &str,
) -> Result<DefinitionId, Error> {
    require(!name.is_empty(), "empty local symbol")?;
    let root = DefinitionId::root(module.clone()).map_err(|_| Error::Limit("module path"))?;
    match unpack(name, |s| structured_symbol(&root, s, default)) {
        Ok(id) => Ok(id),
        Err(raw) => child(&root, default, raw),
    }
}

fn structured_symbol(
    root: &DefinitionId,
    name: &str,
    default: DefinitionKind,
) -> Option<DefinitionId> {
    let id = qualified(root, name)?;
    if id.depth() == 1 && id.kind() == Some(default) && id.occurrence() == Some(0) {
        return None;
    }
    if !valid_kind(&id, default) {
        return None;
    }
    (compound(&id).ok()? == name).then_some(id)
}

fn number<T: FromStr>(text: &mut &str) -> Option<T> {
    let (field, rest) = text.split_once(':')?;
    *text = rest;
    field.parse().ok()
}

fn qualified(root: &DefinitionId, name: &str) -> Option<DefinitionId> {
    let mut s = name.strip_prefix('@')?;
    let mut id = root.clone();
    while !s.is_empty() {
        let kind = KINDS.get(number::<usize>(&mut s)?)?;
        let occurrence = number(&mut s)?;
        let length = number(&mut s)?;
        let (field, rest) = s.split_at_checked(length)?;
        id = id.child(*kind, field, occurrence).ok()?;
        s = rest;
    }
    Some(id)
}

pub(super) fn child(
    parent: &DefinitionId,
    kind: DefinitionKind,
    name: &str,
) -> Result<DefinitionId, Error> {
    require(!name.is_empty(), "empty member name")?;
    parent
        .child(kind, name, 0)
        .map_err(|_| Error::Limit("member identity depth"))
}

pub(super) fn member(view: &DefinitionId, id: &DefinitionId) -> Result<String, Error> {
    if id.parent() == Some(view) && id.occurrence() == Some(0) {
        let name = id.name().ok_or(Error::Invalid("member name"))?;
        require(!name.is_empty(), "empty member name")?;
        return Ok(plain(name, |s| inherited(view, s).is_some()));
    }
    inherited_key(id)
}

fn inherited_key(id: &DefinitionId) -> Result<String, Error> {
    let package = id.module().package().as_str();
    let module = module_name(id.module(), package, None);
    let symbol = symbol(id, DefinitionKind::AssociatedType)?;
    Ok(format!(
        "@{}:{package}{}:{module}{symbol}",
        package.len(),
        module.len()
    ))
}

pub(super) fn member_id(view: &DefinitionId, name: &str) -> Result<DefinitionId, Error> {
    match unpack(name, |s| inherited(view, s)) {
        Ok(key) => Ok(key),
        Err(raw) => child(view, DefinitionKind::AssociatedType, raw),
    }
}

fn inherited(view: &DefinitionId, name: &str) -> Option<DefinitionId> {
    if let Some(mut tail) = name.strip_prefix('@')
        && let Some(size) = number::<usize>(&mut tail)
        && let Some((package, mut tail)) = tail.split_at_checked(size)
        && let Some(size) = number::<usize>(&mut tail)
        && let Some((path, id)) = tail.split_at_checked(size)
        && let Ok(owner) = module(package, path, None)
        && let Ok(key) = definition(&owner, DefinitionKind::AssociatedType, id)
        && (key.parent() != Some(view) || key.occurrence() != Some(0))
        && inherited_key(&key).as_deref().ok() == Some(name)
    {
        return Some(key);
    }
    None
}
