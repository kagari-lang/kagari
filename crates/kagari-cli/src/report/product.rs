//! Products enter the report only after their own publication succeeds.
use serde::Serialize;
use serde_json::to_writer;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub(crate) struct Product {
    pub name: String,
    pub kind: &'static str,
    pub path: PathBuf,
    pub dependencies: Vec<(String, PathBuf)>,
    pub project: bool,
}

impl Product {
    pub fn standalone(name: &str, kind: &'static str, path: &Path) -> Self {
        Self {
            name: name.into(),
            kind,
            path: path.into(),
            dependencies: Vec::new(),
            project: false,
        }
    }

    pub(super) fn write_json(&self, output: &mut impl Write) -> io::Result<()> {
        #[derive(Serialize)]
        struct Artifact<'a> {
            #[serde(rename = "type")]
            record: &'static str,
            context: &'a str,
            kind: &'static str,
            path: &'a Path,
            dependencies: Vec<&'a Path>,
        }
        to_writer(
            &mut *output,
            &Artifact {
                record: "artifact",
                context: &self.name,
                kind: self.kind,
                path: &self.path,
                dependencies: self
                    .dependencies
                    .iter()
                    .map(|(_, path)| path.as_path())
                    .collect(),
            },
        )?;
        writeln!(output)
    }

    pub(super) fn write_text(&self, output: &mut impl Write) -> io::Result<()> {
        if self.project {
            writeln!(output, "built {}: {}", self.name, self.path.display())?;
        } else if self.kind == "aot" {
            writeln!(output, "built native bundle {}", self.path.display())?;
        } else {
            writeln!(output, "built {}", self.path.display())?;
        }
        for (name, path) in &self.dependencies {
            writeln!(output, "  dependency {name}: {}", path.display())?;
        }
        Ok(())
    }
}
