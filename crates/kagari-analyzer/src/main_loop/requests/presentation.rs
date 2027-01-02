//! Capability-gated refresh requests for already delivered editor results.

use crate::{
    handlers::{code_lens::Capture as LensCapture, lifecycle::Lifecycle},
    main_loop::MainLoop,
};
use kagari_analyzer::workspace::discovery::CommittedProjectGraph;
use kagari_source::identity::FileId;
use lsp_server::{Request, RequestId};
use lsp_types::request::{CodeLensRefresh, InlayHintRefreshRequest, Request as RequestMethod};

pub(super) struct LensRefresh {
    id: RequestId,
    dirty: bool,
}

impl MainLoop<'_> {
    pub(in crate::main_loop) fn refresh_presentation(&mut self, hints: bool, lenses: bool) {
        if hints && self.client.refresh_inlay_hints {
            self.send_refresh(InlayHintRefreshRequest::METHOD);
        }
        if lenses && self.client.refresh_code_lenses {
            if let Some(refresh) = &mut self.requests.lens_refresh {
                // The client may already have re-queried the earlier graph.
                refresh.dirty = true;
            } else {
                self.requests.lens_refresh = Some(LensRefresh {
                    id: self.send_refresh(CodeLensRefresh::METHOD),
                    dirty: false,
                });
            }
        }
    }

    fn send_refresh(&mut self, method: &str) -> RequestId {
        self.requests.next += 1;
        let id = RequestId::from(format!("kagari-presentation-{}", self.requests.next));
        self.outgoing
            .push(Request::new(id.clone(), method.to_owned(), ()).into());
        id
    }

    pub(in crate::main_loop) fn lens_refresh_response(&mut self, id: &RequestId) -> bool {
        let Some(refresh) = self
            .requests
            .lens_refresh
            .take_if(|refresh| refresh.id == *id)
        else {
            return false;
        };
        if refresh.dirty && self.lifecycle == Lifecycle::Running {
            self.refresh_presentation(false, true);
        }
        true
    }

    pub(in crate::main_loop) fn runnable_bindings_changed(
        &self,
        before: Option<&CommittedProjectGraph>,
        after: Option<&CommittedProjectGraph>,
    ) -> bool {
        // Compare this root's votes, not revisions or discovery IDs. Even a
        // non-member binding can disqualify a runnable in another root.
        fn votes(
            graph: Option<&CommittedProjectGraph>,
            file: FileId,
        ) -> impl Iterator<Item = (&str, bool, bool)> {
            graph.into_iter().flat_map(move |graph| {
                graph
                    .authored_modules(file)
                    .map(|(package, module, member)| (package, module.is_root(), member))
            })
        }

        if !self.client.refresh_code_lenses || !self.config.code_lens.runnables {
            return false;
        }
        let sources = self.text.snapshot();
        self.text.open.iter().any(|(&id, open)| {
            let Some(file) = sources.file(id) else {
                return false;
            };
            let lens =
                LensCapture::new(id, Some(open), self.client.commands, self.config.code_lens);
            let declaration =
                |graph: &CommittedProjectGraph| graph.contains_declaration_path(file.name());
            lens.needs_target(file)
                && (votes(before, id).ne(votes(after, id))
                    || before.is_some_and(declaration) != after.is_some_and(declaration))
        })
    }
}
