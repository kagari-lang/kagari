//! Admission and publication of single-document edits on the syntax lane.

use crate::{
    handlers::{DocumentRequest, refactoring},
    main_loop::MainLoop,
    state::text::OpenDocument,
};
use kagari_source::{
    identity::{FileId, Revision},
    source::SourceFile,
};

pub(super) struct Input {
    file: FileId,
    revision: Revision,
    lifetime: Lifetime,
}

enum Lifetime {
    Formatting(Option<u64>),
    Versioned(OpenDocument),
}

impl MainLoop<'_> {
    pub(super) fn text_edit_input(
        &self,
        request: &DocumentRequest,
        file: &SourceFile,
    ) -> Option<Input> {
        let open = self.text.open.get(&file.id());
        let lifetime = match request {
            DocumentRequest::SyntaxEdit(_) | DocumentRequest::OnTypeFormatting(_) => {
                // On-type has no version on the wire. Pin the open version at
                // admission, including same-byte advances before publication.
                let live = open?;
                if live.uri.as_str() != request.uri().as_str()
                    || matches!(request, DocumentRequest::SyntaxEdit(edit) if live.version != edit.document.version)
                    || !self.syntax_editable(file)
                {
                    return None;
                }
                Lifetime::Versioned(live.clone())
            }
            _ => Lifetime::Formatting(open.map(|doc| doc.epoch)),
        };
        Some(Input {
            file: file.id(),
            revision: file.revision(),
            lifetime,
        })
    }

    pub(super) fn text_edit_current(&self, input: &Input) -> bool {
        let snapshot = self.text.snapshot();
        let Some(file) = snapshot.file(input.file) else {
            return false;
        };
        let open = self.text.open.get(&input.file);
        file.revision() == input.revision
            && match &input.lifetime {
                Lifetime::Formatting(epoch) => open.map(|doc| doc.epoch) == *epoch,
                Lifetime::Versioned(captured) => {
                    open == Some(captured) && self.syntax_editable(file)
                }
            }
    }

    fn syntax_editable(&self, file: &SourceFile) -> bool {
        refactoring::editable(
            file,
            self.roots
                .entries
                .values()
                .filter_map(|root| root.graph.as_deref()),
        )
    }
}
