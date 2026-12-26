//! Dispatch token computation and admit cache publication at its exact inputs.

use crate::{
    handlers::semantic_tokens::{TokenRequest, TokenResult},
    main_loop::{Event, MainLoop, requests::DocumentStamp},
};
use kagari_sema::db::ProjectView;
use kagari_source::source::SourceFile;
use lsp_server::{ErrorCode, RequestId, Response};
use std::sync::Arc;

pub(in crate::main_loop) struct TokenReply {
    pub(super) id: RequestId,
    pub(super) serial: u64,
    stamp: DocumentStamp,
    result: Result<TokenResult, String>,
}

impl MainLoop<'_> {
    pub(super) fn dispatch_semantic_tokens(
        &mut self,
        id: RequestId,
        request: TokenRequest,
        input: Arc<SourceFile>,
        views: Vec<Arc<ProjectView>>,
        cache: Option<&'static str>,
    ) {
        let stamp = self.document_stamp(&input);
        let active = self.requests.active.get_mut(&id).expect("active request");
        active.trace.cache = cache;
        let serial = active.serial;
        let cancel = active.cancel.clone();
        let Some(work) = self
            .tokens
            .work(request, input.id(), stamp.open.is_some(), serial)
        else {
            self.respond(Response::new_err(
                id,
                ErrorCode::MethodNotFound as i32,
                "semantic token request was not negotiated".into(),
            ));
            return;
        };

        let emit = self.emit.clone();
        let reply_id = id.clone();
        #[cfg(test)]
        let hook = self.hooks.request.clone();
        if let Err(error) = self.interactive.submit(move || {
            #[cfg(test)]
            if let Some(hook) = hook {
                hook(&reply_id, &views);
            }
            if cancel.check().is_err() {
                return;
            }
            let result = work.run(&input, &views, &cancel);
            let _ = emit.send(Event::TokenReply(Box::new(TokenReply {
                id: reply_id,
                serial,
                stamp,
                result,
            })));
        }) {
            self.respond(Response::new_err(
                id,
                ErrorCode::RequestFailed as i32,
                error,
            ));
        }
    }

    pub(in crate::main_loop) fn finish_semantic_tokens(&mut self, reply: TokenReply) {
        if self
            .requests
            .active
            .get(&reply.id)
            .is_none_or(|active| active.serial != reply.serial)
        {
            return;
        }
        if self
            .world
            .sources
            .file(reply.stamp.file)
            .or_else(|| self.text.libraries.get(&reply.stamp.file))
            .is_none_or(|live| self.document_stamp(live) != reply.stamp)
        {
            self.respond(Response::new_err(
                reply.id,
                ErrorCode::ContentModified as i32,
                "semantic token inputs changed".into(),
            ));
            return;
        }
        let response = match reply.result {
            Ok(result) => {
                if let Some(entry) = result.entry {
                    self.tokens.commit(reply.stamp.file, entry);
                }
                Response::new_ok(reply.id, result.response)
            }
            Err(error) => Response::new_err(reply.id, ErrorCode::RequestFailed as i32, error),
        };
        self.respond(response);
    }
}
