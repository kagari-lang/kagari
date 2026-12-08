use zed_extension_api::{
    Command, Extension, LanguageServerId, Result, Worktree, register_extension, serde_json::Value,
    settings::LspSettings,
};

const ANALYZER: &str = "kagari-analyzer";

struct Kagari;

impl Extension for Kagari {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> Result<Command> {
        let binary = LspSettings::for_worktree(language_server_id.as_ref(), worktree)?.binary;
        let command = binary
            .as_ref()
            .and_then(|settings| settings.path.clone())
            .or_else(|| worktree.which(ANALYZER))
            .ok_or_else(|| {
                format!("Install {ANALYZER} on PATH or set lsp.{ANALYZER}.binary.path in Zed")
            })?;
        let (args, env) = binary.map_or_else(
            || (Vec::new(), Vec::new()),
            |settings| {
                (
                    settings.arguments.unwrap_or_default(),
                    settings.env.unwrap_or_default().into_iter().collect(),
                )
            },
        );
        Ok(Command { command, args, env })
    }

    fn language_server_workspace_configuration(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> Result<Option<Value>> {
        Ok(LspSettings::for_worktree(language_server_id.as_ref(), worktree)?.settings)
    }
}

register_extension!(Kagari);
