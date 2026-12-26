use std::path::Path;
use zed_extension_api::{
    Command, Extension, LanguageServerId, Os, Result, Worktree, current_platform,
    register_extension, serde_json::Value, settings::LspSettings,
};

const ANALYZER: &str = "kagari-analyzer";

// Zed resolves relative commands in the extension's private work directory.
fn bundled_analyzer() -> Option<String> {
    let path = match current_platform().0 {
        Os::Windows => "bin/kagari-analyzer.exe",
        _ => "bin/kagari-analyzer",
    };
    Path::new(path).is_file().then(|| path.to_owned())
}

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
            .filter(|path| !path.trim().is_empty())
            .or_else(bundled_analyzer)
            .or_else(|| worktree.which(ANALYZER))
            .ok_or_else(|| {
                format!(
                    "Install the complete Kagari package or set lsp.{ANALYZER}.binary.path in Zed"
                )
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
