//! LSP hierarchy items carry exact declaration and physical anchor identities.

use crate::{
    handlers::{RequestInput, symbols::module_label},
    language::offset,
    library::document_uri,
    protocol::source_name,
};
use kagari_analyzer::ide::hierarchy::{
    CallDirection, CallRelation, Hierarchy, HierarchyItem, HierarchyKind, TypeDirection, item,
    prepare,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::{DefinitionId, DefinitionSegment},
    },
};
use kagari_source::{identity::FileSpan, source::SourceFile};
use lsp_types::{
    CallHierarchyIncomingCall, CallHierarchyItem, CallHierarchyOutgoingCall, Location, Position,
    Range, SymbolKind, TypeHierarchyItem, Uri,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, from_value, to_value};

#[derive(Serialize, Deserialize)]
struct ItemData {
    anchor: Uri,
    package: String,
    module: Vec<String>,
    segments: Vec<Segment>,
    selection: FileSpan,
}

#[derive(Serialize, Deserialize)]
struct Segment {
    kind: DefinitionKind,
    name: String,
    occurrence: u32,
}

impl ItemData {
    fn new(anchor: Uri, item: &HierarchyItem) -> Self {
        let definition = &item.definition;
        let module = definition.module();
        Self {
            anchor,
            package: module.package().as_str().to_owned(),
            module: module.segments().map(str::to_owned).collect(),
            segments: definition
                .segments()
                .into_iter()
                .map(|segment| Segment {
                    kind: segment.kind,
                    name: segment.name.to_owned(),
                    occurrence: segment.occurrence,
                })
                .collect(),
            selection: item.selection,
        }
    }

    fn definition(&self) -> Option<DefinitionId> {
        let module = ModuleIdentity::new(
            self.package.as_str(),
            self.module.iter().map(String::as_str),
        )
        .ok()?;
        DefinitionId::from_segments(
            module,
            self.segments.iter().map(|segment| DefinitionSegment {
                kind: segment.kind,
                name: &segment.name,
                occurrence: segment.occurrence,
            }),
        )
        .ok()
    }
}

/// Bundled declarations can have a URI while living outside the physical
/// document database. In that case admission still starts at a live editor source.
pub(crate) fn anchor_uri(data: Option<&Value>, fallback: &Uri) -> Result<Uri, String> {
    Ok(decode_data(data)?.map_or_else(|| fallback.clone(), |data| data.anchor))
}

fn decode_data(value: Option<&Value>) -> Result<Option<ItemData>, String> {
    value
        .cloned()
        .map(from_value)
        .transpose()
        .map_err(|error| format!("invalid hierarchy data: {error}"))
}

pub(super) fn prepare_call(
    source: &SourceFile,
    request: &RequestInput<'_>,
    position: Position,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let project = Projection { source, request };
    let item = project.prepare(position, HierarchyKind::Call, cancel)?;
    encode(
        item.and_then(|item| project.call_item(&item))
            .map(|item| vec![item]),
    )
}

pub(super) fn prepare_type(
    source: &SourceFile,
    request: &RequestInput<'_>,
    position: Position,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let project = Projection { source, request };
    let item = project.prepare(position, HierarchyKind::Type, cancel)?;
    encode(
        item.and_then(|item| project.type_item(&item))
            .map(|item| vec![item]),
    )
}

pub(super) fn incoming_calls(
    source: &SourceFile,
    request: &RequestInput<'_>,
    selected: CallHierarchyItem,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let project = Projection { source, request };
    let Some(calls) = project.calls(&selected, CallDirection::Incoming, cancel)? else {
        return Ok(Value::Null);
    };
    encode(
        calls
            .into_iter()
            .filter_map(|edge| {
                let (from, from_ranges) = project.call_edge(edge)?;
                Some(CallHierarchyIncomingCall { from, from_ranges })
            })
            .collect::<Vec<_>>(),
    )
}

pub(super) fn outgoing_calls(
    source: &SourceFile,
    request: &RequestInput<'_>,
    selected: CallHierarchyItem,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let project = Projection { source, request };
    let Some(calls) = project.calls(&selected, CallDirection::Outgoing, cancel)? else {
        return Ok(Value::Null);
    };
    encode(
        calls
            .into_iter()
            .filter_map(|edge| {
                let (to, from_ranges) = project.call_edge(edge)?;
                Some(CallHierarchyOutgoingCall { to, from_ranges })
            })
            .collect::<Vec<_>>(),
    )
}

pub(super) fn supertypes(
    source: &SourceFile,
    request: &RequestInput<'_>,
    selected: TypeHierarchyItem,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    Projection { source, request }.related_types(selected, TypeDirection::Super, cancel)
}

pub(super) fn subtypes(
    source: &SourceFile,
    request: &RequestInput<'_>,
    selected: TypeHierarchyItem,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    Projection { source, request }.related_types(selected, TypeDirection::Sub, cancel)
}

struct Projection<'a, 'input> {
    source: &'a SourceFile,
    request: &'a RequestInput<'input>,
}

impl Projection<'_, '_> {
    fn prepare(
        &self,
        position: Position,
        kind: HierarchyKind,
        cancel: &CancellationToken,
    ) -> Result<Option<HierarchyItem>, String> {
        let Some(offset) = offset(self.source, position) else {
            return Ok(None);
        };
        prepare(self.request.views, self.source.id(), offset, kind, cancel)
            .map_err(|error| error.to_string())
    }

    fn root(
        &self,
        payload: Option<&Value>,
        uri: &Uri,
        selected: Range,
        kind: HierarchyKind,
        cancel: &CancellationToken,
    ) -> Result<Option<HierarchyItem>, String> {
        let Some(data) = decode_data(payload)? else {
            return Ok(None);
        };
        let Some(definition) = data.definition() else {
            return Ok(None);
        };
        let workspace = self
            .request
            .workspace
            .ok_or("hierarchy request has no admitted workspace")?;
        // Clients may escape a drive colon or other path bytes on the way
        // back. Compare the same validated source keys used on didOpen.
        let source = source_name(uri)?;
        for view in &workspace.views {
            let item = item(view, &definition, kind, cancel).map_err(|error| error.to_string())?;
            if let Some(item) = item
                && item.selection == data.selection
                && let Some(location) = self.location(item.selection)
                && location.range == selected
                && source_name(&location.uri)? == source
            {
                return Ok(Some(item));
            }
        }
        Ok(None)
    }

    fn workspace(&self) -> Result<Hierarchy<'_>, String> {
        let workspace = self
            .request
            .workspace
            .ok_or("hierarchy request has no admitted workspace")?;
        Ok(Hierarchy::new(
            &workspace.views,
            &workspace.physical,
            self.request.lexical,
        ))
    }

    fn calls(
        &self,
        selected: &CallHierarchyItem,
        direction: CallDirection,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<CallRelation>>, String> {
        let Some(root) = self.root(
            selected.data.as_ref(),
            &selected.uri,
            selected.selection_range,
            HierarchyKind::Call,
            cancel,
        )?
        else {
            return Ok(None);
        };
        self.workspace()?
            .calls(&root, direction, cancel)
            .map(Some)
            .map_err(|error| error.to_string())
    }

    fn related_types(
        &self,
        selected: TypeHierarchyItem,
        direction: TypeDirection,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        let Some(root) = self.root(
            selected.data.as_ref(),
            &selected.uri,
            selected.selection_range,
            HierarchyKind::Type,
            cancel,
        )?
        else {
            return Ok(Value::Null);
        };
        let items = self
            .workspace()?
            .related_types(&root, direction, cancel)
            .map_err(|error| error.to_string())?;
        encode(
            items
                .iter()
                .filter_map(|item| self.type_item(item))
                .collect::<Vec<_>>(),
        )
    }

    fn location(&self, site: FileSpan) -> Option<Location> {
        self.request.workspace?.location(site)
    }

    fn coordinates(&self, item: &HierarchyItem) -> Option<ItemCoordinates> {
        let selection = self.location(item.selection)?;
        let full = self.location(item.range)?;
        let anchor = document_uri(self.source)?;
        let kind = match item.definition.kind()? {
            DefinitionKind::Function => SymbolKind::FUNCTION,
            DefinitionKind::Method => SymbolKind::METHOD,
            DefinitionKind::Trait => SymbolKind::INTERFACE,
            DefinitionKind::Enum => SymbolKind::ENUM,
            DefinitionKind::Struct | DefinitionKind::HostType | DefinitionKind::NativeType => {
                SymbolKind::STRUCT
            }
            _ => return None,
        };
        Some(ItemCoordinates {
            uri: selection.uri,
            range: full.range,
            selection: selection.range,
            kind,
            detail: module_label(
                &self.request.workspace?.graphs,
                item.selection.file,
                item.definition.module(),
            ),
            data: to_value(ItemData::new(anchor, item)).ok()?,
        })
    }

    fn call_item(&self, item: &HierarchyItem) -> Option<CallHierarchyItem> {
        let item_site = self.coordinates(item)?;
        Some(CallHierarchyItem {
            name: item.name.clone(),
            kind: item_site.kind,
            tags: None,
            detail: item_site.detail,
            uri: item_site.uri,
            range: item_site.range,
            selection_range: item_site.selection,
            data: Some(item_site.data),
        })
    }

    fn type_item(&self, item: &HierarchyItem) -> Option<TypeHierarchyItem> {
        let item_site = self.coordinates(item)?;
        Some(TypeHierarchyItem {
            name: item.name.clone(),
            kind: item_site.kind,
            tags: None,
            detail: item_site.detail,
            uri: item_site.uri,
            range: item_site.range,
            selection_range: item_site.selection,
            data: Some(item_site.data),
        })
    }

    fn call_edge(&self, edge: CallRelation) -> Option<(CallHierarchyItem, Vec<Range>)> {
        let item = self.call_item(&edge.item)?;
        let ranges: Vec<_> = edge
            .ranges
            .into_iter()
            .filter_map(|span| self.location(span).map(|location| location.range))
            .collect();
        (!ranges.is_empty()).then_some((item, ranges))
    }
}

struct ItemCoordinates {
    uri: Uri,
    range: Range,
    selection: Range,
    kind: SymbolKind,
    detail: Option<String>,
    data: Value,
}

fn encode(value: impl Serialize) -> Result<Value, String> {
    to_value(value).map_err(|error| error.to_string())
}
