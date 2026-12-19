//! One stable virtual source identity for all edits of the SDK diamond.

use kagari_base::cancellation::CancellationToken;
use kagari_package::{modules::VirtualSources, project::ProjectInputs, snapshot::ProgramInputs};
use std::{fs, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Edit {
    Unchanged,
    Body,
    Signature,
    Specialization,
    Shift,
}

impl Edit {
    pub(super) fn score(self) -> i32 {
        match self {
            Self::Body => 43,
            Self::Signature => 41,
            _ => 42,
        }
    }

    pub(super) fn tree(self, cancel: &CancellationToken) -> VirtualSources {
        let root =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/kagari/tests/fixtures/sdk/graph");
        let files = ["", "combat/", "loot/", "rules/"]
            .into_iter()
            .flat_map(|dir| {
                ["Kagari.toml", "src/lib.kgr"].map(|name| {
                    let path = format!("{dir}{name}");
                    let text = fs::read_to_string(root.join(&path)).unwrap();
                    let revised = match (self, path.as_str()) {
                        (Self::Body, "combat/src/lib.kgr") => text.replace("19 +", "20 +"),
                        (Self::Signature, "combat/src/lib.kgr") => text
                            .replace("points()", "points(base: i32)")
                            .replace("19 +", "base +"),
                        (Self::Signature, "src/lib.kgr") => {
                            text.replace("combat::points()", "combat::points(18)")
                        }
                        (Self::Specialization, "combat/src/lib.kgr") => text
                            .replace("bonus::<i32>", "bonus::<f64>")
                            .replace("bonus(1)", "bonus(1.0)"),
                        (Self::Shift, "rules/src/lib.kgr") => format!("// Shared rules\n{text}"),
                        _ => return (path, text.into()),
                    };
                    assert_ne!(text, revised);
                    (path, revised.into())
                })
            });
        VirtualSources::new(files, cancel)
            .unwrap()
            .with_source_id("bench/diamond")
            .unwrap()
    }
}

pub(super) fn capture(tree: &VirtualSources, cancel: &CancellationToken) -> ProjectInputs {
    ProjectInputs::load(tree, "", &Default::default(), cancel).unwrap()
}

pub(super) fn input(project: &ProjectInputs) -> &ProgramInputs {
    assert_eq!(project.programs().len(), 1);
    project.programs().values().next().unwrap()
}
